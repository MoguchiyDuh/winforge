use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;

use crate::action::task::{self, TaskMap};
use crate::action::{self, Status, command};
use crate::schema::{Action, Pack};
use crate::sys;

pub const WORKERS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Target {
    pub pack: usize,
    pub tweak: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionEval {
    pub status: Status,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TweakEval {
    pub status: Status,
    pub actions: Vec<ActionEval>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusMsg {
    Evaluated {
        generation: u64,
        target: Target,
        eval: TweakEval,
    },
    Idle {
        generation: u64,
    },
}

pub trait Evaluator: Send + Sync + 'static {
    fn begin(&self, _gen: u64) {}

    fn prime(&self, _targets: &[Target]) {}

    fn eval(&self, target: Target) -> TweakEval;
}

pub fn roll_up(actions: &[ActionEval]) -> Status {
    let mut any_unknown = false;
    let mut all_applied = true;
    let mut all_default = true;
    let mut any_present = false;
    let mut any_neutral = false;
    for eval in actions {
        match eval.status {
            Status::Absent => continue,
            Status::Neutral => {
                any_neutral = true;
                continue;
            }
            Status::Applied => {
                any_present = true;
                all_default = false;
            }
            Status::Default => {
                any_present = true;
                all_applied = false;
            }
            Status::Unknown => {
                any_present = true;
                any_unknown = true;
            }
            Status::Mixed => {
                any_present = true;
                all_applied = false;
                all_default = false;
            }
        }
    }
    if !any_present {
        if any_neutral {
            return Status::Applied;
        }
        return Status::Absent;
    }
    if any_unknown {
        return Status::Unknown;
    }
    if all_applied {
        return Status::Applied;
    }
    if all_default {
        return Status::Default;
    }
    return Status::Mixed;
}

pub fn all_targets(packs: &[Pack]) -> Vec<Target> {
    let mut targets = Vec::new();
    for (pack, entry) in packs.iter().enumerate() {
        for tweak in 0..entry.tweak.len() {
            targets.push(Target { pack, tweak });
        }
    }
    return targets;
}

pub fn pack_targets(packs: &[Pack], index: usize) -> Vec<Target> {
    let mut targets = Vec::new();
    let Some(pack) = packs.get(index) else {
        return targets;
    };
    for tweak in 0..pack.tweak.len() {
        targets.push(Target { pack: index, tweak });
    }
    return targets;
}

pub fn order(packs: &[Pack], visible: Option<usize>, first: &[Target]) -> Vec<Target> {
    let mut ordered: Vec<Target> = Vec::new();
    let mut seen: HashSet<Target> = HashSet::new();
    for target in first {
        if !valid(packs, *target) || !seen.insert(*target) {
            continue;
        }
        ordered.push(*target);
    }
    if let Some(index) = visible {
        for target in pack_targets(packs, index) {
            if seen.insert(target) {
                ordered.push(target);
            }
        }
    }
    for target in all_targets(packs) {
        if seen.insert(target) {
            ordered.push(target);
        }
    }
    return ordered;
}

fn valid(packs: &[Pack], target: Target) -> bool {
    return packs
        .get(target.pack)
        .is_some_and(|pack| target.tweak < pack.tweak.len());
}

const CHECK_BATCH: usize = 8;

enum ChunkState {
    Pending,
    Running,
    Ready(Vec<Option<i32>>),
}

struct CheckChunk {
    scripts: Vec<String>,
    state: Mutex<ChunkState>,
    ready: Condvar,
}

struct CheckPlan {
    chunks: Vec<Arc<CheckChunk>>,
    index: HashMap<String, (usize, usize)>,
}

impl CheckPlan {
    fn empty() -> CheckPlan {
        return CheckPlan {
            chunks: Vec::new(),
            index: HashMap::new(),
        };
    }

    fn lookup(&self, script: &str) -> Option<(usize, usize)> {
        return self.index.get(script).copied();
    }
}

fn build_check_plan(packs: &[Pack], targets: &[Target]) -> CheckPlan {
    let mut seen: HashSet<String> = HashSet::new();
    let mut scripts: Vec<String> = Vec::new();
    for target in targets {
        let Some(tweak) = packs
            .get(target.pack)
            .and_then(|pack| pack.tweak.get(target.tweak))
        else {
            continue;
        };
        for action in &tweak.action {
            if let Action::Command(act) = action
                && seen.insert(act.check.clone())
            {
                scripts.push(act.check.clone());
            }
        }
    }
    let mut chunks: Vec<Arc<CheckChunk>> = Vec::new();
    let mut index = HashMap::new();
    for chunk_scripts in scripts.chunks(CHECK_BATCH) {
        let chunk_index = chunks.len();
        for (position, script) in chunk_scripts.iter().enumerate() {
            index.insert(script.clone(), (chunk_index, position));
        }
        chunks.push(Arc::new(CheckChunk {
            scripts: chunk_scripts.to_vec(),
            state: Mutex::new(ChunkState::Pending),
            ready: Condvar::new(),
        }));
    }
    return CheckPlan { chunks, index };
}

fn chunk_code(
    chunk: &CheckChunk,
    position: usize,
    run: &dyn Fn(&[String]) -> Vec<Option<i32>>,
) -> Option<i32> {
    let mut state = lock(&chunk.state);
    loop {
        if matches!(&*state, ChunkState::Pending) {
            *state = ChunkState::Running;
            drop(state);
            let results = run(&chunk.scripts);
            let mut ready = lock(&chunk.state);
            *ready = ChunkState::Ready(results);
            chunk.ready.notify_all();
            state = ready;
            continue;
        }
        if let ChunkState::Ready(results) = &*state {
            return results.get(position).copied().flatten();
        }
        state = chunk
            .ready
            .wait(state)
            .unwrap_or_else(|err| err.into_inner());
    }
}

pub struct RealEvaluator {
    packs: Arc<Vec<Pack>>,
    tasks: Mutex<TaskCache>,
    checks: Mutex<Arc<CheckPlan>>,
}

enum TaskCache {
    Pending,
    Failed,
    Ready(Arc<TaskMap>),
}

impl RealEvaluator {
    pub fn new(packs: Arc<Vec<Pack>>) -> RealEvaluator {
        return RealEvaluator {
            packs,
            tasks: Mutex::new(TaskCache::Pending),
            checks: Mutex::new(Arc::new(CheckPlan::empty())),
        };
    }

    fn task_map(&self) -> Option<Arc<TaskMap>> {
        let mut cache = lock(&self.tasks);
        match &*cache {
            TaskCache::Ready(map) => return Some(Arc::clone(map)),
            TaskCache::Failed => return None,
            TaskCache::Pending => {}
        }
        match task::bulk_query() {
            Ok(map) => {
                sys::log(&format!("status: bulk task query read {} tasks", map.len()));
                let map = Arc::new(map);
                *cache = TaskCache::Ready(Arc::clone(&map));
                return Some(map);
            }
            Err(err) => {
                sys::log(&format!(
                    "status: bulk task query failed ({err}); per-task fallback"
                ));
                *cache = TaskCache::Failed;
                return None;
            }
        }
    }
}

impl Evaluator for RealEvaluator {
    fn begin(&self, _gen: u64) {
        *lock(&self.tasks) = TaskCache::Pending;
        *lock(&self.checks) = Arc::new(CheckPlan::empty());
    }

    fn prime(&self, targets: &[Target]) {
        *lock(&self.checks) = Arc::new(build_check_plan(&self.packs, targets));
    }

    fn eval(&self, target: Target) -> TweakEval {
        let Some(pack) = self.packs.get(target.pack) else {
            return TweakEval {
                status: Status::Unknown,
                actions: Vec::new(),
            };
        };
        let Some(tweak) = pack.tweak.get(target.tweak) else {
            return TweakEval {
                status: Status::Unknown,
                actions: Vec::new(),
            };
        };
        let oneway = tweak.oneway();
        let map = if tweak
            .action
            .iter()
            .any(|item| matches!(item, Action::Task(_)))
        {
            self.task_map()
        } else {
            None
        };
        let plan = Arc::clone(&lock(&self.checks));
        let mut actions = Vec::with_capacity(tweak.action.len());
        for item in &tweak.action {
            let eval = match item {
                Action::Task(act) => {
                    let (status, value) = task::current_with(map.as_deref(), act, oneway);
                    ActionEval { status, value }
                }
                Action::Command(act) => {
                    let (status, value) = match plan.lookup(&act.check) {
                        Some((chunk_index, position)) => {
                            let chunk = Arc::clone(&plan.chunks[chunk_index]);
                            let code = chunk_code(&chunk, position, &|scripts| {
                                sys::run_scripts_batch_scan(scripts, sys::TIMEOUT_SCRIPT)
                                    .unwrap_or_else(|_| vec![None; scripts.len()])
                            });
                            command::status_for_code(code)
                        }
                        None => command::current(act),
                    };
                    ActionEval { status, value }
                }
                other => {
                    let (status, value) = action::current(other, oneway);
                    ActionEval { status, value }
                }
            };
            actions.push(eval);
        }
        let status = roll_up(&actions);
        return TweakEval { status, actions };
    }
}

struct Item {
    target: Target,
    claimed: bool,
}

struct Queue {
    generation: u64,
    items: Vec<Item>,
    inflight: usize,
    idle_sent: Option<u64>,
}

struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

pub struct Service {
    shared: Arc<Shared>,
    evaluator: Arc<dyn Evaluator>,
    tx: Sender<StatusMsg>,
}

impl Service {
    pub fn start(evaluator: Arc<dyn Evaluator>) -> (Service, Receiver<StatusMsg>) {
        return Service::start_with(evaluator, WORKERS);
    }

    pub fn start_with(
        evaluator: Arc<dyn Evaluator>,
        workers: usize,
    ) -> (Service, Receiver<StatusMsg>) {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                generation: 0,
                items: Vec::new(),
                inflight: 0,
                idle_sent: None,
            }),
            ready: Condvar::new(),
        });
        for _ in 0..workers.max(1) {
            let shared = Arc::clone(&shared);
            let evaluator = Arc::clone(&evaluator);
            let tx = tx.clone();
            thread::spawn(move || worker(shared, evaluator, tx));
        }
        return (
            Service {
                shared,
                evaluator,
                tx,
            },
            rx,
        );
    }

    pub fn submit(&self, order: Vec<Target>) -> u64 {
        let mut seen: HashSet<Target> = HashSet::new();
        let targets: Vec<Target> = order
            .into_iter()
            .filter(|target| seen.insert(*target))
            .collect();
        let items: Vec<Item> = targets
            .iter()
            .map(|target| Item {
                target: *target,
                claimed: false,
            })
            .collect();
        let mut queue = lock(&self.shared.queue);
        queue.generation += 1;
        let generation = queue.generation;
        self.evaluator.begin(generation);
        self.evaluator.prime(&targets);
        queue.items = items;
        let empty = queue.items.is_empty();
        queue.idle_sent = if empty { Some(generation) } else { None };
        drop(queue);
        if empty {
            let _ = self.tx.send(StatusMsg::Idle { generation });
            return generation;
        }
        self.shared.ready.notify_all();
        return generation;
    }

    pub fn generation(&self) -> u64 {
        return lock(&self.shared.queue).generation;
    }

    pub fn pending(&self) -> usize {
        return lock(&self.shared.queue)
            .items
            .iter()
            .filter(|item| !item.claimed)
            .count();
    }
}

fn worker(shared: Arc<Shared>, evaluator: Arc<dyn Evaluator>, tx: Sender<StatusMsg>) {
    loop {
        let (generation, target) = claim(&shared);
        let eval = evaluator.eval(target);
        if tx
            .send(StatusMsg::Evaluated { generation, target, eval })
            .is_err()
        {
            return;
        }
        complete(&shared, &tx, generation);
    }
}

fn claim(shared: &Shared) -> (u64, Target) {
    let mut queue = lock(&shared.queue);
    loop {
        if let Some(index) = queue.items.iter().position(|item| !item.claimed) {
            queue.items[index].claimed = true;
            queue.inflight += 1;
            return (queue.generation, queue.items[index].target);
        }
        queue = shared
            .ready
            .wait(queue)
            .unwrap_or_else(|err| err.into_inner());
    }
}

fn complete(shared: &Shared, tx: &Sender<StatusMsg>, generation: u64) {
    let mut queue = lock(&shared.queue);
    queue.inflight = queue.inflight.saturating_sub(1);
    let drained = queue.inflight == 0 && queue.items.iter().all(|item| item.claimed);
    if drained && queue.generation == generation && queue.idle_sent != Some(generation) {
        queue.idle_sent = Some(generation);
        let _ = tx.send(StatusMsg::Idle { generation });
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    return mutex.lock().unwrap_or_else(|err| err.into_inner());
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::schema::PackMeta;

    use super::*;

    fn target(pack: usize, tweak: usize) -> Target {
        return Target { pack, tweak };
    }

    fn pack(id: &str, tweaks: usize) -> Pack {
        let mut items = Vec::new();
        for index in 0..tweaks {
            items.push(crate::schema::Tweak {
                id: format!("{id}-{index}"),
                name: String::from("tweak"),
                group: String::from("g"),
                desc: String::from("desc"),
                needs: None,
                preset: crate::schema::Preset::Std,
                os: None,
                build: None,
                oneway: None,
                danger: None,
                conflicts: Vec::new(),
                action: Vec::new(),
            });
        }
        return Pack {
            meta: PackMeta {
                id: String::from(id),
                title: String::from(id),
                description: String::from("pack"),
            },
            tweak: items,
        };
    }

    struct Recorder {
        started: Mutex<Option<Sender<Target>>>,
        gate: Mutex<Option<Receiver<()>>>,
        seen: Mutex<Vec<Target>>,
    }

    impl Recorder {
        fn new() -> Arc<Recorder> {
            return Arc::new(Recorder {
                started: Mutex::new(None),
                gate: Mutex::new(None),
                seen: Mutex::new(Vec::new()),
            });
        }

        fn seen(&self) -> Vec<Target> {
            return lock(&self.seen).clone();
        }
    }

    impl Evaluator for Recorder {
        fn eval(&self, target: Target) -> TweakEval {
            if let Some(tx) = lock(&self.started).as_ref() {
                let _ = tx.send(target);
            }
            if let Some(rx) = lock(&self.gate).take() {
                let _ = rx.recv();
            }
            lock(&self.seen).push(target);
            return TweakEval {
                status: Status::Applied,
                actions: vec![ActionEval {
                    status: Status::Applied,
                    value: format!("{}:{}", target.pack, target.tweak),
                }],
            };
        }
    }

    fn collect(rx: &Receiver<StatusMsg>, expected: usize, generation: u64) -> Vec<(Target, TweakEval)> {
        let mut results = Vec::new();
        let mut idled = false;
        while !idled {
            match rx.recv_timeout(Duration::from_secs(10)) {
                Ok(StatusMsg::Evaluated {
                    generation: seen,
                    target,
                    eval,
                }) => {
                    assert_eq!(seen, generation);
                    results.push((target, eval));
                }
                Ok(StatusMsg::Idle { generation: seen }) => {
                    assert_eq!(seen, generation);
                    idled = true;
                }
                Err(err) => panic!("no message: {err}"),
            }
        }
        assert_eq!(results.len(), expected);
        return results;
    }

    #[test]
    fn serialises_in_submitted_order() {
        let recorder = Recorder::new();
        let (service, rx) = Service::start_with(recorder.clone(), 1);
        let order = vec![target(1, 0), target(0, 1), target(0, 0)];
        let generation = service.submit(order.clone());
        assert_eq!(generation, 1);
        let results = collect(&rx, 3, generation);
        let targets: Vec<Target> = results.iter().map(|(target, _)| *target).collect();
        assert_eq!(targets, order);
        assert_eq!(recorder.seen(), order);
        assert_eq!(results[0].1.actions[0].value, "1:0");
        assert_eq!(service.pending(), 0);
    }

    #[test]
    fn idle_is_sent_once_per_non_empty_scan() {
        let recorder = Recorder::new();
        let (service, rx) = Service::start_with(recorder.clone(), 1);
        let first = service.submit(vec![target(0, 0)]);
        collect(&rx, 1, first);
        let second = service.submit(vec![target(0, 1)]);
        assert_eq!(second, first + 1);
        collect(&rx, 1, second);
        assert_eq!(service.generation(), second);
    }

    #[test]
    fn empty_scan_reports_idle_immediately() {
        let recorder = Recorder::new();
        let (service, rx) = Service::start_with(recorder.clone(), 1);
        let generation = service.submit(Vec::new());
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(StatusMsg::Idle { generation: seen }) => assert_eq!(seen, generation),
            other => panic!("unexpected message: {other:?}"),
        }
        assert!(recorder.seen().is_empty());
    }

    #[test]
    fn duplicate_targets_are_submitted_once() {
        let recorder = Recorder::new();
        let (service, rx) = Service::start_with(recorder.clone(), 1);
        let generation = service.submit(vec![target(0, 0), target(0, 0), target(0, 1)]);
        collect(&rx, 2, generation);
        assert_eq!(recorder.seen().len(), 2);
    }

    #[test]
    fn reprioritisation_drops_pending_work() {
        let recorder = Recorder::new();
        let (started_tx, started_rx) = mpsc::channel();
        let (gate_tx, gate_rx) = mpsc::channel();
        *lock(&recorder.started) = Some(started_tx);
        *lock(&recorder.gate) = Some(gate_rx);
        let (service, rx) = Service::start_with(recorder.clone(), 1);
        let first = service.submit(vec![target(0, 0), target(0, 1), target(0, 2)]);
        assert_eq!(started_rx.recv_timeout(Duration::from_secs(10)), Ok(target(0, 0)));
        let second = service.submit(vec![target(0, 2), target(0, 1), target(0, 0)]);
        assert_eq!(second, first + 1);
        gate_tx.send(()).unwrap();
        let mut seen: Vec<Target> = Vec::new();
        let mut vehicles: Vec<u64> = Vec::new();
        loop {
            match rx.recv_timeout(Duration::from_secs(10)) {
                Ok(StatusMsg::Evaluated {
                    generation,
                    target,
                    eval,
                }) => {
                    assert_eq!(eval.actions[0].value, format!("{}:{}", target.pack, target.tweak));
                    seen.push(target);
                    vehicles.push(generation);
                }
                Ok(StatusMsg::Idle { generation }) => {
                    assert_eq!(generation, second);
                    break;
                }
                Err(err) => panic!("no message: {err}"),
            }
        }
        assert_eq!(
            seen,
            vec![target(0, 0), target(0, 2), target(0, 1), target(0, 0)]
        );
        assert_eq!(vehicles, vec![first, second, second, second]);
        assert_eq!(recorder.seen(), seen);
    }

    #[test]
    fn parallel_workers_share_the_queue() {
        let recorder = Recorder::new();
        let (service, rx) = Service::start(recorder.clone());
        let order: Vec<Target> = (0..8).map(|tweak| target(0, tweak)).collect();
        let generation = service.submit(order.clone());
        let results = collect(&rx, 8, generation);
        let mut seen: Vec<Target> = results.iter().map(|(target, _)| *target).collect();
        seen.sort_by_key(|target| target.tweak);
        assert_eq!(seen, order);
    }

    #[test]
    fn begin_runs_for_every_submit() {
        struct Counting {
            begins: Mutex<Vec<u64>>,
        }
        impl Evaluator for Counting {
            fn begin(&self, generation: u64) {
                lock(&self.begins).push(generation);
            }
            fn eval(&self, _target: Target) -> TweakEval {
                return TweakEval {
                    status: Status::Absent,
                    actions: Vec::new(),
                };
            }
        }
        let evaluator = Arc::new(Counting {
            begins: Mutex::new(Vec::new()),
        });
        let (service, rx) = Service::start_with(evaluator.clone(), 1);
        let first = service.submit(vec![target(0, 0)]);
        collect(&rx, 1, first);
        let second = service.submit(vec![target(0, 0)]);
        collect(&rx, 1, second);
        assert_eq!(*lock(&evaluator.begins), vec![first, second]);
    }

    fn eval(status: Status) -> ActionEval {
        return ActionEval {
            status,
            value: String::new(),
        };
    }

    #[test]
    fn roll_up_matches_engine_semantics() {
        assert_eq!(roll_up(&[]), Status::Absent);
        assert_eq!(roll_up(&[eval(Status::Absent)]), Status::Absent);
        assert_eq!(roll_up(&[eval(Status::Neutral)]), Status::Applied);
        assert_eq!(
            roll_up(&[eval(Status::Neutral), eval(Status::Absent)]),
            Status::Applied
        );
        assert_eq!(roll_up(&[eval(Status::Applied)]), Status::Applied);
        assert_eq!(roll_up(&[eval(Status::Default)]), Status::Default);
        assert_eq!(
            roll_up(&[eval(Status::Applied), eval(Status::Default)]),
            Status::Mixed
        );
        assert_eq!(
            roll_up(&[eval(Status::Mixed), eval(Status::Absent)]),
            Status::Mixed
        );
        assert_eq!(
            roll_up(&[eval(Status::Applied), eval(Status::Unknown)]),
            Status::Unknown
        );
        assert_eq!(
            roll_up(&[eval(Status::Absent), eval(Status::Unknown)]),
            Status::Unknown
        );
        assert_eq!(
            roll_up(&[
                eval(Status::Applied),
                eval(Status::Neutral),
                eval(Status::Absent)
            ]),
            Status::Applied
        );
        assert_eq!(
            roll_up(&[eval(Status::Default), eval(Status::Neutral)]),
            Status::Default
        );
        assert_eq!(
            roll_up(&[
                eval(Status::Applied),
                eval(Status::Neutral),
                eval(Status::Default)
            ]),
            Status::Mixed
        );
    }

    #[test]
    fn order_puts_touched_then_visible_then_rest() {
        let packs = vec![pack("a", 2), pack("b", 2), pack("c", 1)];
        let ordered = order(&packs, Some(2), &[target(1, 1)]);
        assert_eq!(
            ordered,
            vec![
                target(1, 1),
                target(2, 0),
                target(0, 0),
                target(0, 1),
                target(1, 0)
            ]
        );
    }

    #[test]
    fn order_filters_invalid_and_duplicate_targets() {
        let packs = vec![pack("a", 2)];
        let ordered = order(&packs, Some(9), &[target(0, 0), target(0, 0), target(5, 5)]);
        assert_eq!(ordered, vec![target(0, 0), target(0, 1)]);
    }

    #[test]
    fn evaluator_matches_engine_on_a_registry_action() {
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;

        use crate::engine;
        use crate::schema::{RegType, RegistryAction, RegistryValue, Value};

        let subkey = r"Software\winforge-test\status";
        let root = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = root.create_subkey(subkey).unwrap();
        key.set_value("Depth", &2u32).unwrap();

        let packs = Arc::new(vec![Pack {
            meta: PackMeta {
                id: String::from("t"),
                title: String::from("t"),
                description: String::from("d"),
            },
            tweak: vec![crate::schema::Tweak {
                id: String::from("t-0"),
                name: String::from("n"),
                group: String::from("g"),
                desc: String::from("d"),
                needs: None,
                preset: crate::schema::Preset::Std,
                os: None,
                build: None,
                oneway: None,
                danger: None,
                conflicts: Vec::new(),
                action: vec![Action::Registry(RegistryAction {
                    os: None,
                    build: None,
                    path: String::from(r"HKCU\Software\winforge-test\status"),
                    name: String::from("Depth"),
                    regtype: RegType::Dword,
                    apply: Value::Val(RegistryValue::U32(2)),
                    reset: Some(Value::Val(RegistryValue::U32(1))),
                    elevation: None,
                })],
            }],
        }]);
        let evaluator = RealEvaluator::new(Arc::clone(&packs));
        let eval = evaluator.eval(target(0, 0));
        assert_eq!(eval.status, engine::single_status(&packs[0], 0));
        assert_eq!(eval.status, Status::Applied);
        assert_eq!(eval.actions[0].value, "2 (0x2)");
        root.delete_subkey_all(subkey).unwrap();
    }

    #[test]
    fn all_and_pack_targets_cover_every_tweak() {
        let packs = vec![pack("a", 2), pack("b", 1)];
        assert_eq!(
            all_targets(&packs),
            vec![target(0, 0), target(0, 1), target(1, 0)]
        );
        assert_eq!(pack_targets(&packs, 1), vec![target(1, 0)]);
        assert!(pack_targets(&packs, 2).is_empty());
    }

    fn command_action(check: &str) -> Action {
        return Action::Command(crate::schema::CommandAction {
            os: None,
            build: None,
            apply: String::from("exit 0"),
            reset: None,
            check: check.to_owned(),
        });
    }

    fn command_pack(tweaks: Vec<Vec<&str>>) -> Pack {
        let items = tweaks
            .into_iter()
            .enumerate()
            .map(|(index, scripts)| crate::schema::Tweak {
                id: format!("t{index}"),
                name: String::from("tweak"),
                group: String::from("g"),
                desc: String::from("desc"),
                needs: None,
                preset: crate::schema::Preset::Std,
                os: None,
                build: None,
                oneway: None,
                danger: None,
                conflicts: Vec::new(),
                action: scripts.into_iter().map(command_action).collect(),
            })
            .collect();
        return Pack {
            meta: PackMeta {
                id: String::from("p"),
                title: String::from("p"),
                description: String::from("p"),
            },
            tweak: items,
        };
    }

    #[test]
    fn check_plan_dedupes_scripts_and_chunks_them() {
        let packs = vec![command_pack(vec![
            vec!["s0", "s1", "s0", "s2", "s3", "s4", "s5", "s6", "s7"],
            vec!["s1", "s8", "s9"],
        ])];
        let plan = build_check_plan(&packs, &[target(0, 0), target(0, 1)]);
        assert_eq!(plan.index.len(), 10);
        assert_eq!(plan.chunks.len(), 2);
        assert_eq!(plan.chunks[0].scripts.len(), CHECK_BATCH);
        assert_eq!(plan.chunks[1].scripts.len(), 10 - CHECK_BATCH);
        assert_eq!(plan.lookup("s0"), Some((0, 0)));
        assert_eq!(plan.lookup("s1"), Some((0, 1)));
        assert_eq!(plan.lookup("s8"), Some((1, 0)));
        assert_eq!(plan.lookup("missing"), None);
    }

    #[test]
    fn check_plan_only_uses_selected_targets() {
        let packs = vec![command_pack(vec![vec!["a"], vec!["b"]])];
        let plan = build_check_plan(&packs, &[target(0, 1)]);
        assert_eq!(plan.index.len(), 1);
        assert_eq!(plan.lookup("b"), Some((0, 0)));
        assert_eq!(plan.lookup("a"), None);
    }

    #[test]
    fn chunk_code_runs_a_shared_batch_once() {
        use std::sync::Barrier;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let chunk = Arc::new(CheckChunk {
            scripts: vec![String::from("a")],
            state: Mutex::new(ChunkState::Pending),
            ready: Condvar::new(),
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let chunk = Arc::clone(&chunk);
            let calls = Arc::clone(&calls);
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                let run = |scripts: &[String]| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(20));
                    vec![Some(7 + scripts.len() as i32)]
                };
                barrier.wait();
                chunk_code(&chunk, 0, &run)
            }));
        }
        for handle in handles {
            assert_eq!(handle.join().unwrap(), Some(8));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn chunk_code_maps_missing_results_to_none() {
        let chunk = CheckChunk {
            scripts: vec![String::from("a"), String::from("b")],
            state: Mutex::new(ChunkState::Pending),
            ready: Condvar::new(),
        };
        let run = |_scripts: &[String]| vec![None, Some(3)];
        assert_eq!(chunk_code(&chunk, 0, &run), None);
        assert_eq!(chunk_code(&chunk, 1, &run), Some(3));
        assert_eq!(chunk_code(&chunk, 5, &run), None);
    }

    #[test]
    fn prime_builds_and_replaces_the_plan() {
        let packs = Arc::new(vec![command_pack(vec![vec!["a"], vec!["b"]])]);
        let evaluator = RealEvaluator::new(Arc::clone(&packs));
        evaluator.prime(&[target(0, 0)]);
        assert!(lock(&evaluator.checks).lookup("a").is_some());
        assert!(lock(&evaluator.checks).lookup("b").is_none());
        evaluator.prime(&[target(0, 1)]);
        assert!(lock(&evaluator.checks).lookup("a").is_none());
        assert!(lock(&evaluator.checks).lookup("b").is_some());
    }

    #[test]
    fn service_primes_with_the_deduped_order() {
        struct Priming {
            primed: Mutex<Vec<Target>>,
        }
        impl Evaluator for Priming {
            fn prime(&self, targets: &[Target]) {
                lock(&self.primed).extend_from_slice(targets);
            }
            fn eval(&self, _target: Target) -> TweakEval {
                return TweakEval {
                    status: Status::Absent,
                    actions: Vec::new(),
                };
            }
        }
        let evaluator = Arc::new(Priming {
            primed: Mutex::new(Vec::new()),
        });
        let (service, rx) = Service::start_with(evaluator.clone(), 1);
        let generation = service.submit(vec![target(0, 0), target(0, 0), target(0, 1)]);
        collect(&rx, 2, generation);
        assert_eq!(*lock(&evaluator.primed), vec![target(0, 0), target(0, 1)]);
    }
}

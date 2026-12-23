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
            Status::Absent => {}
            Status::Neutral => any_neutral = true,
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct CheckResult {
    status: Status,
    value: String,
}

enum SlotState {
    Pending,
    Running,
    Ready(CheckResult),
}

struct CheckSlot {
    script: String,
    state: Mutex<SlotState>,
    ready: Condvar,
}

struct CheckPlan {
    slots: HashMap<String, Arc<CheckSlot>>,
}

impl CheckPlan {
    fn empty() -> CheckPlan {
        return CheckPlan {
            slots: HashMap::new(),
        };
    }

    fn lookup(&self, script: &str) -> Option<Arc<CheckSlot>> {
        return self.slots.get(script).cloned();
    }
}

fn build_check_plan(packs: &[Pack], targets: &[Target]) -> CheckPlan {
    let mut slots: HashMap<String, Arc<CheckSlot>> = HashMap::new();
    for target in targets {
        let Some(tweak) = packs
            .get(target.pack)
            .and_then(|pack| pack.tweak.get(target.tweak))
        else {
            continue;
        };
        for action in &tweak.action {
            if let Action::Command(act) = action
                && !slots.contains_key(&act.check)
            {
                slots.insert(
                    act.check.clone(),
                    Arc::new(CheckSlot {
                        script: act.check.clone(),
                        state: Mutex::new(SlotState::Pending),
                        ready: Condvar::new(),
                    }),
                );
            }
        }
    }
    return CheckPlan { slots };
}

fn slot_code(slot: &CheckSlot, run: &dyn Fn(&str) -> (Status, String)) -> CheckResult {
    let mut state = lock(&slot.state);
    loop {
        match &*state {
            SlotState::Pending => {
                *state = SlotState::Running;
                drop(state);
                let (status, value) = run(&slot.script);
                let result = CheckResult { status, value };
                let mut ready = lock(&slot.state);
                *ready = SlotState::Ready(result.clone());
                slot.ready.notify_all();
                return result;
            }
            SlotState::Ready(result) => return result.clone(),
            SlotState::Running => {
                state = slot
                    .ready
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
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
                log::debug!(target: "status", "bulk task query read {} tasks", map.len());
                let map = Arc::new(map);
                *cache = TaskCache::Ready(Arc::clone(&map));
                return Some(map);
            }
            Err(err) => {
                log::debug!(target: "status", "bulk task query failed ({err}); per-task fallback");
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
                        Some(slot) => {
                            let result = slot_code(&slot, &|script| match sys::run_script_scan(
                                script,
                                sys::TIMEOUT_SCRIPT,
                            ) {
                                Ok(out) => {
                                    let text = sys::output_text(&out);
                                    command::status_from_code(out.status.code(), &text)
                                }
                                Err(_) => command::status_for_code(None),
                            });
                            (result.status, result.value)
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
            .send(StatusMsg::Evaluated {
                generation,
                target,
                eval,
            })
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
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
    return mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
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
                stage: None,
                os: None,
                build: None,
                oneway: None,
                danger: None,
                conflicts: Vec::new(),
                action: Vec::new(),
                offline: Vec::new(),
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

    fn collect(
        rx: &Receiver<StatusMsg>,
        expected: usize,
        generation: u64,
    ) -> Vec<(Target, TweakEval)> {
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
        assert_eq!(
            started_rx.recv_timeout(Duration::from_secs(10)),
            Ok(target(0, 0))
        );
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
                    assert_eq!(
                        eval.actions[0].value,
                        format!("{}:{}", target.pack, target.tweak)
                    );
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
                stage: None,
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
                offline: Vec::new(),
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
            apps: Vec::new(),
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
                stage: None,
                os: None,
                build: None,
                oneway: None,
                danger: None,
                conflicts: Vec::new(),
                action: scripts.into_iter().map(command_action).collect(),
                offline: Vec::new(),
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
    fn check_plan_dedupes_scripts() {
        let packs = vec![command_pack(vec![
            vec!["s0", "s1", "s0", "s2"],
            vec!["s1", "s3"],
        ])];
        let plan = build_check_plan(&packs, &[target(0, 0), target(0, 1)]);
        assert_eq!(plan.slots.len(), 4);
        assert!(plan.lookup("s0").is_some());
        assert!(plan.lookup("s1").is_some());
        assert!(plan.lookup("s2").is_some());
        assert!(plan.lookup("s3").is_some());
        assert!(plan.lookup("missing").is_none());
    }

    #[test]
    fn check_plan_only_uses_selected_targets() {
        let packs = vec![command_pack(vec![vec!["a"], vec!["b"]])];
        let plan = build_check_plan(&packs, &[target(0, 1)]);
        assert_eq!(plan.slots.len(), 1);
        assert!(plan.lookup("b").is_some());
        assert!(plan.lookup("a").is_none());
    }

    #[test]
    fn slot_code_runs_a_shared_script_once() {
        use std::sync::Barrier;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let slot = Arc::new(CheckSlot {
            script: String::from("a"),
            state: Mutex::new(SlotState::Pending),
            ready: Condvar::new(),
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let slot = Arc::clone(&slot);
            let calls = Arc::clone(&calls);
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                let run = |script: &str| {
                    assert_eq!(script, "a");
                    calls.fetch_add(1, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(20));
                    (Status::Applied, String::from("rc 7"))
                };
                barrier.wait();
                slot_code(&slot, &run)
            }));
        }
        for handle in handles {
            let result = handle.join().unwrap();
            assert_eq!(
                result,
                CheckResult {
                    status: Status::Applied,
                    value: String::from("rc 7"),
                }
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn slot_code_caches_the_runner_result() {
        let slot = CheckSlot {
            script: String::from("a"),
            state: Mutex::new(SlotState::Pending),
            ready: Condvar::new(),
        };
        let calls = std::cell::Cell::new(0);
        let run = |_script: &str| {
            calls.set(calls.get() + 1);
            (Status::Applied, String::from("rc 3"))
        };
        let expected = CheckResult {
            status: Status::Applied,
            value: String::from("rc 3"),
        };
        assert_eq!(slot_code(&slot, &run), expected);
        assert_eq!(slot_code(&slot, &run), expected);
        assert_eq!(calls.get(), 1);
        let missing = CheckSlot {
            script: String::from("b"),
            state: Mutex::new(SlotState::Pending),
            ready: Condvar::new(),
        };
        let unknown = CheckResult {
            status: Status::Unknown,
            value: String::from("unknown"),
        };
        assert_eq!(
            slot_code(&missing, &|_| (Status::Unknown, String::from("unknown"))),
            unknown
        );
        assert_eq!(
            slot_code(&missing, &|_| (Status::Applied, String::from("rc 9"))),
            unknown
        );
    }

    struct HostGate {
        free: Mutex<usize>,
        released: Condvar,
    }

    impl HostGate {
        fn acquire(&self) {
            let mut free = lock(&self.free);
            while *free == 0 {
                free = self
                    .released
                    .wait(free)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            *free -= 1;
        }

        fn release(&self) {
            *lock(&self.free) += 1;
            self.released.notify_one();
        }
    }

    #[test]
    fn independent_slots_use_the_parallel_host_bound() {
        use std::sync::Barrier;
        use std::sync::atomic::{AtomicUsize, Ordering};
        const HOSTS: usize = 4;
        let scripts = vec!["s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7"];
        let packs = vec![command_pack(vec![scripts.clone()])];
        let plan = Arc::new(build_check_plan(&packs, &[target(0, 0)]));
        let gate = Arc::new(HostGate {
            free: Mutex::new(HOSTS),
            released: Condvar::new(),
        });
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let start = Arc::new(Barrier::new(scripts.len()));
        let mut handles = Vec::new();
        for (index, script) in scripts.iter().enumerate() {
            let plan = Arc::clone(&plan);
            let gate = Arc::clone(&gate);
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            let calls = Arc::clone(&calls);
            let start = Arc::clone(&start);
            let script = (*script).to_owned();
            handles.push(thread::spawn(move || {
                let slot = plan.lookup(&script).unwrap();
                let run = |seen: &str| {
                    assert_eq!(seen, script.as_str());
                    gate.acquire();
                    calls.fetch_add(1, Ordering::SeqCst);
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(60));
                    active.fetch_sub(1, Ordering::SeqCst);
                    gate.release();
                    (Status::Applied, format!("rc {index}"))
                };
                start.wait();
                (index, slot_code(&slot, &run))
            }));
        }
        for handle in handles {
            let (index, result) = handle.join().unwrap();
            assert_eq!(result.status, Status::Applied);
            assert_eq!(result.value, format!("rc {index}"));
        }
        assert_eq!(calls.load(Ordering::SeqCst), scripts.len());
        assert_eq!(peak.load(Ordering::SeqCst), HOSTS);
    }

    #[test]
    fn slow_slot_does_not_block_other_slots() {
        let slow_slot = Arc::new(CheckSlot {
            script: String::from("slow"),
            state: Mutex::new(SlotState::Pending),
            ready: Condvar::new(),
        });
        let fast_slot = CheckSlot {
            script: String::from("fast"),
            state: Mutex::new(SlotState::Pending),
            ready: Condvar::new(),
        };
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let slow = Arc::clone(&slow_slot);
        let handle = thread::spawn(move || {
            slot_code(&slow, &|script| {
                assert_eq!(script, "slow");
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                (Status::Applied, String::from("rc 1"))
            })
        });
        entered_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let fast = slot_code(&fast_slot, &|script| {
            assert_eq!(script, "fast");
            (Status::Applied, String::from("rc 0"))
        });
        assert_eq!(fast.value, "rc 0");
        release_tx.send(()).unwrap();
        assert_eq!(handle.join().unwrap().value, "rc 1");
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

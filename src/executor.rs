use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::action::{self, Outcome};
use crate::elevation::{Elevator, TrustedInstaller};
use crate::journal::{self, Entry, State};
use crate::schema::{Action, App, Needs, Pack, Tweak, Value};
use crate::sys;
use crate::winget::{self, AppTask, OpResult};

pub const DEFAULT_JOBS: usize = 4;

const SERVICING_MARKERS: [&str; 8] = [
    "dism",
    "enable-windowsoptionalfeature",
    "disable-windowsoptionalfeature",
    "add-windowscapability",
    "remove-windowscapability",
    "winget",
    "msiexec",
    "get-mpcomputerstatus",
];

const HIVES: [&[u8]; 4] = [b"hklm", b"hkcu", b"hku", b"hkcr"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Target {
    pub pack: usize,
    pub tweak: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Apply,
    Reset,
}

impl Mode {
    pub fn verb(self) -> &'static str {
        return match self {
            Mode::Apply => "apply",
            Mode::Reset => "reset",
        };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    Pool,
    Servicing,
}

pub type JobId = u64;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub done: usize,
    pub skipped: usize,
    pub failed: usize,
    pub failures: Vec<String>,
}

impl Report {
    pub fn ok(&self) -> bool {
        return self.failed == 0;
    }

    fn add(&mut self, result: &TweakResult) {
        self.done += result.done;
        self.skipped += result.skipped;
        self.failed += result.failed;
        self.failures.extend(result.failures.iter().cloned());
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TweakResult {
    pub target: Target,
    pub pack: String,
    pub tweak: String,
    pub outcome: Outcome,
    pub done: usize,
    pub skipped: usize,
    pub failed: usize,
    pub failures: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    results: BTreeMap<Target, TweakResult>,
}

impl Summary {
    pub fn new() -> Summary {
        return Summary::default();
    }

    pub fn push(&mut self, result: TweakResult) {
        self.results.insert(result.target, result);
    }

    pub fn report(&self) -> Report {
        let mut report = Report::default();
        for result in self.results.values() {
            report.add(result);
        }
        return report;
    }

    pub fn pack_report(&self, pack: usize) -> Report {
        let mut report = Report::default();
        for result in self.results.values().filter(|result| result.target.pack == pack) {
            report.add(result);
        }
        return report;
    }

    pub fn packs(&self) -> Vec<usize> {
        let packs: BTreeSet<usize> = self.results.keys().map(|target| target.pack).collect();
        return packs.into_iter().collect();
    }

}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostLine {
    pub text: String,
    pub warn: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    JobQueued {
        job: JobId,
        mode: Mode,
    },
    JobStarted {
        job: JobId,
    },
    JobFinished {
        job: JobId,
        post: Vec<PostLine>,
    },
    TweakQueued {
        job: JobId,
        target: Target,
    },
    TweakStarted {
        job: JobId,
        target: Target,
    },
    ActionDone {
        job: JobId,
        target: Target,
        index: usize,
        outcome: Outcome,
        line: String,
    },
    TweakFinished {
        job: JobId,
        result: TweakResult,
    },
    TweakCancelled {
        job: JobId,
        target: Target,
    },
    AppStarted {
        job: JobId,
        id: String,
        task: AppTask,
        fallback: bool,
    },
    AppFinished {
        job: JobId,
        id: String,
        task: AppTask,
        result: OpResult,
        fallback: bool,
    },
    AppCancelled {
        job: JobId,
        id: String,
        task: AppTask,
    },
}

#[derive(Clone, Debug)]
pub struct ResetItem {
    pub action: Action,
    pub state: Option<State>,
}

pub trait Backend: Send + Sync + 'static {
    fn capture(&self, action: &Action) -> Result<Option<State>, String>;

    fn ensure_target(&self, action: &Action) -> Result<Option<Vec<String>>, String>;

    fn apply(&self, action: &Action) -> Outcome;

    fn reset(&self, action: &Action) -> Outcome;

    fn restore(&self, action: &Action, state: &State) -> Option<Outcome>;

    fn sweep_created(&self, paths: &[String]) -> Vec<String>;

    fn cleanup_worker_leftovers(&self) -> Vec<String> {
        return Vec::new();
    }

    fn capture_batch(&self, actions: &[Action]) -> Vec<Result<Option<State>, String>> {
        return actions.iter().map(|action| self.capture(action)).collect();
    }

    fn apply_batch(&self, actions: &[Action]) -> Vec<Outcome> {
        return actions.iter().map(|action| self.apply(action)).collect();
    }

    fn reset_batch(&self, items: &[ResetItem]) -> Vec<(Outcome, bool)> {
        return items
            .iter()
            .map(|item| match &item.state {
                Some(state) => match self.restore(&item.action, state) {
                    Some(outcome) => (outcome, true),
                    None => (self.reset(&item.action), false),
                },
                None => (self.reset(&item.action), false),
            })
            .collect();
    }
}

pub struct Real;

impl Backend for Real {
    fn capture(&self, action: &Action) -> Result<Option<State>, String> {
        return journal::capture_action(action);
    }

    fn ensure_target(&self, action: &Action) -> Result<Option<Vec<String>>, String> {
        return journal::ensure_target(action);
    }

    fn apply(&self, action: &Action) -> Outcome {
        return action::apply(action);
    }

    fn reset(&self, action: &Action) -> Outcome {
        return action::reset(action);
    }

    fn restore(&self, action: &Action, state: &State) -> Option<Outcome> {
        return journal::restore_action(action, state);
    }

    fn sweep_created(&self, paths: &[String]) -> Vec<String> {
        return journal::sweep_created(paths);
    }

    fn cleanup_worker_leftovers(&self) -> Vec<String> {
        return sys::cleanup_appx_workers();
    }

    fn capture_batch(&self, actions: &[Action]) -> Vec<Result<Option<State>, String>> {
        if !actions.is_empty()
            && actions
                .iter()
                .all(|action| matches!(action, Action::Task(_)))
        {
            let refs: Vec<&crate::schema::TaskAction> = actions
                .iter()
                .filter_map(|action| match action {
                    Action::Task(act) => Some(act),
                    _ => None,
                })
                .collect();
            return action::task::capture_batch(&refs)
                .into_iter()
                .map(|result| result.map(|state| Some(State::Task(state))))
                .collect();
        }
        return actions.iter().map(|action| self.capture(action)).collect();
    }

    fn apply_batch(&self, actions: &[Action]) -> Vec<Outcome> {
        if actions.is_empty() {
            return Vec::new();
        }
        if actions
            .iter()
            .all(|action| matches!(action, Action::Appx(_)))
        {
            let refs: Vec<&crate::schema::AppxAction> = actions
                .iter()
                .filter_map(|action| match action {
                    Action::Appx(act) => Some(act),
                    _ => None,
                })
                .collect();
            return action::appx::apply_batch(&refs);
        }
        if actions
            .iter()
            .all(|action| matches!(action, Action::Task(_)))
        {
            let refs: Vec<&crate::schema::TaskAction> = actions
                .iter()
                .filter_map(|action| match action {
                    Action::Task(act) => Some(act),
                    _ => None,
                })
                .collect();
            return action::task::apply_batch(&refs);
        }
        return actions.iter().map(|action| self.apply(action)).collect();
    }

    fn reset_batch(&self, items: &[ResetItem]) -> Vec<(Outcome, bool)> {
        if !items.is_empty()
            && items
                .iter()
                .all(|item| matches!(item.action, Action::Task(_)))
        {
            let mut task_items = Vec::with_capacity(items.len());
            for item in items {
                let Action::Task(act) = &item.action else {
                    continue;
                };
                let recorded = match &item.state {
                    Some(State::Task(record)) => Some(record),
                    _ => None,
                };
                task_items.push(action::task::TaskReset {
                    action: act,
                    recorded,
                });
            }
            return action::task::reset_batch(&task_items);
        }
        return items
            .iter()
            .map(|item| match &item.state {
                Some(state) => match self.restore(&item.action, state) {
                    Some(outcome) => (outcome, true),
                    None => (self.reset(&item.action), false),
                },
                None => (self.reset(&item.action), false),
            })
            .collect();
    }
}

pub trait Post: Send + Sync + 'static {
    fn run(&self, mode: Mode, targets: &[Target]) -> Vec<PostLine>;
}

pub struct NoPost;

impl Post for NoPost {
    fn run(&self, _mode: Mode, _targets: &[Target]) -> Vec<PostLine> {
        return Vec::new();
    }
}

pub struct Refresh;

impl Post for Refresh {
    fn run(&self, _mode: Mode, _targets: &[Target]) -> Vec<PostLine> {
        let Some(script) = crate::catalog::script("refresh.ps1") else {
            return Vec::new();
        };
        let mut lines = vec![PostLine {
            text: String::from("running refresh..."),
            warn: false,
        }];
        match sys::run_script(script, sys::TIMEOUT_SCRIPT) {
            Ok(out) if out.status.success() => {
                sys::info("refresh", "refresh.ps1 done");
            }
            Ok(out) => {
                let code = out.status.code().unwrap_or(-1);
                sys::error("refresh", &format!("refresh.ps1 exit {code}"));
                lines.push(PostLine {
                    text: format!("winforge: refresh exited {code}"),
                    warn: true,
                });
            }
            Err(message) => {
                sys::error("refresh", &format!("refresh.ps1 failed: {message}"));
                lines.push(PostLine {
                    text: format!("winforge: refresh failed: {message}"),
                    warn: true,
                });
            }
        }
        return lines;
    }
}

#[derive(Clone, Debug)]
pub struct AppOp {
    pub app: App,
    pub task: AppTask,
}

pub struct Options {
    pub jobs: usize,
    pub journal: Option<PathBuf>,
    pub user_journal: Option<PathBuf>,
    pub elevated: Option<bool>,
    pub backend: Arc<dyn Backend>,
    pub post: Arc<dyn Post>,
    pub elevation: Arc<dyn Elevator>,
}

impl Default for Options {
    fn default() -> Options {
        return Options {
            jobs: DEFAULT_JOBS,
            journal: None,
            user_journal: None,
            elevated: None,
            backend: Arc::new(Real),
            post: Arc::new(NoPost),
            elevation: Arc::new(TrustedInstaller),
        };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Catalog,
    Captured,
}

struct JobMeta {
    mode: Mode,
    targets: Vec<Target>,
    pending: usize,
    started: bool,
    counts: BTreeMap<usize, (usize, usize, usize)>,
    created: Vec<String>,
}

struct Sched {
    units: VecDeque<Unit>,
    jobs: BTreeMap<JobId, JobMeta>,
    seq: JobId,
    shutdown: bool,
}

enum Unit {
    Tweak {
        job: JobId,
        target: Target,
        mode: Mode,
        lane: Lane,
        keys: Vec<String>,
        wait_for: Vec<Target>,
    },
    App {
        job: JobId,
        op: AppOp,
    },
}

impl Unit {
    fn lane(&self) -> Lane {
        return match self {
            Unit::Tweak { lane, .. } => *lane,
            Unit::App { .. } => Lane::Servicing,
        };
    }

    fn job(&self) -> JobId {
        return match self {
            Unit::Tweak { job, .. } => *job,
            Unit::App { job, .. } => *job,
        };
    }
}

struct Shared {
    state: Mutex<Sched>,
    ready: Condvar,
    packs: Arc<Vec<Pack>>,
    store: Arc<Store>,
    backend: Arc<dyn Backend>,
    post: Arc<dyn Post>,
    elevation: Arc<dyn Elevator>,
    tx: Sender<Event>,
    locks: Locks,
    finished: Mutex<BTreeSet<(JobId, Target)>>,
    finished_cv: Condvar,
}

pub struct Executor {
    shared: Arc<Shared>,
    events: Receiver<Event>,
    writer: journal::Writer,
    workers: Vec<JoinHandle<()>>,
}

impl Executor {
    pub fn start(packs: Arc<Vec<Pack>>, options: Options) -> Result<Executor, String> {
        let (store, writer) = match (&options.journal, &options.user_journal) {
            (Some(path), None) => Store::open_single(path.clone())?,
            (shared, user) => {
                let elevated = options.elevated.unwrap_or_else(sys::is_admin);
                let shared_path = shared.clone().unwrap_or_else(journal::default_path);
                let user_path = match user {
                    Some(path) => Some(path.clone()),
                    None if elevated => elevated_user_path(),
                    None => Some(journal::user_path()),
                };
                Store::open(shared_path, user_path, elevated)?
            }
        };
        let (tx, events) = mpsc::channel();
        let shared = Arc::new(Shared {
            state: Mutex::new(Sched {
                units: VecDeque::new(),
                jobs: BTreeMap::new(),
                seq: 0,
                shutdown: false,
            }),
            ready: Condvar::new(),
            packs,
            store,
            backend: options.backend,
            post: options.post,
            elevation: options.elevation,
            tx,
            locks: Locks::default(),
            finished: Mutex::new(BTreeSet::new()),
            finished_cv: Condvar::new(),
        });
        let mut workers = Vec::new();
        for _ in 0..options.jobs.max(1) {
            let shared = Arc::clone(&shared);
            workers.push(thread::spawn(move || worker(&shared, Lane::Pool)));
        }
        {
            let shared = Arc::clone(&shared);
            workers.push(thread::spawn(move || worker(&shared, Lane::Servicing)));
        }
        return Ok(Executor {
            shared,
            events,
            writer,
            workers,
        });
    }

    pub fn submit(&self, mode: Mode, targets: &[Target]) -> JobId {
        return submit_tweaks(&self.shared, mode, targets);
    }

    pub fn submit_apps(&self, ops: &[AppOp]) -> JobId {
        return submit_apps(&self.shared, ops);
    }

    pub fn cancel(&self, job: JobId) {
        cancel_job(&self.shared, job);
    }

    pub fn try_recv(&self) -> Option<Event> {
        return self.events.try_recv().ok();
    }

    pub fn recv(&self) -> Option<Event> {
        return self.events.recv().ok();
    }

    pub fn shutdown(self) -> Result<(), String> {
        let dropped: Vec<(JobId, Target)> = {
            let mut state = lock(&self.shared.state);
            state.shutdown = true;
            let units = std::mem::take(&mut state.units);
            units
                .into_iter()
                .filter_map(|unit| match unit {
                    Unit::Tweak { job, target, .. } => Some((job, target)),
                    Unit::App { .. } => None,
                })
                .collect()
        };
        for (job, target) in dropped {
            mark_finished(&self.shared, job, target);
        }
        self.shared.ready.notify_all();
        for worker in self.workers {
            let _ = worker.join();
        }
        self.shared.store.close();
        drop(self.shared);
        return self.writer.finish();
    }
}

#[derive(Debug)]
pub struct Run {
    pub summary: Summary,
    pub post: Vec<PostLine>,
}

pub fn run(
    packs: &[Pack],
    targets: &[Target],
    mode: Mode,
    options: Options,
) -> Result<Run, String> {
    let executor = Executor::start(Arc::new(packs.to_vec()), options)?;
    let job = executor.submit(mode, targets);
    let mut summary = Summary::new();
    let mut post = Vec::new();
    while let Some(event) = executor.recv() {
        match event {
            Event::TweakFinished { result, .. } => summary.push(result),
            Event::JobFinished { job: finished, post: lines } if finished == job => {
                post = lines;
                break;
            }
            _ => {}
        }
    }
    executor.shutdown()?;
    return Ok(Run { summary, post });
}

pub fn lane_of(tweak: &Tweak) -> Lane {
    for action in &tweak.action {
        let servicing = match action {
            Action::Appx(_) => true,
            Action::Command(act) => {
                has_marker(&act.apply) || act.reset.as_deref().is_some_and(has_marker)
            }
            _ => false,
        };
        if servicing {
            return Lane::Servicing;
        }
    }
    return Lane::Pool;
}

fn has_marker(script: &str) -> bool {
    let text = script.to_lowercase();
    return SERVICING_MARKERS
        .iter()
        .any(|marker| text.contains(marker));
}

fn sets_safeboot(tweak: &Tweak) -> bool {
    for action in &tweak.action {
        if let Action::Command(act) = action {
            let text = act.apply.to_lowercase();
            if text.contains("bcdedit") && text.contains("safeboot") {
                return true;
            }
        }
    }
    return false;
}

const REFRESH_SUBKEYS: [&str; 10] = [
    r"software\microsoft\windows\currentversion\explorer",
    r"software\microsoft\windows\currentversion\themes",
    r"software\microsoft\windows\currentversion\shell",
    r"software\classes",
    r"control panel\desktop",
    r"control panel\mouse",
    r"control panel\keyboard",
    r"control panel\cursors",
    r"control panel\colors",
    r"control panel\accessibility",
];

fn hkcu_subpath(path: &str) -> Option<String> {
    let cleaned = path.trim().to_ascii_lowercase().replace(':', "\\");
    let mut parts = cleaned.split('\\').filter(|part| !part.is_empty());
    let hive = parts.next()?;
    if hive != "hkcu" {
        return None;
    }
    return Some(parts.collect::<Vec<_>>().join("\\"));
}

fn hkcu_path_needs_refresh(path: &str) -> bool {
    let Some(sub) = hkcu_subpath(path) else {
        return false;
    };
    return REFRESH_SUBKEYS
        .iter()
        .any(|key| sub == *key || sub.starts_with(&format!("{key}\\")));
}

fn script_needs_refresh(script: &str) -> bool {
    let lowered = script.to_ascii_lowercase();
    let mut normalized = String::with_capacity(lowered.len());
    let mut previous_slash = false;
    for ch in lowered.chars() {
        let ch = if ch == ':' || ch == '/' { '\\' } else { ch };
        if ch == '\\' {
            if previous_slash {
                continue;
            }
            previous_slash = true;
        } else {
            previous_slash = false;
        }
        normalized.push(ch);
    }
    for key in REFRESH_SUBKEYS {
        let needle = format!("hkcu\\{key}");
        for (index, _) in normalized.match_indices(&needle) {
            let before = normalized[..index].chars().next_back();
            if before.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
                continue;
            }
            let after = normalized[index + needle.len()..].chars().next();
            if after.is_none_or(|ch| {
                !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
            }) {
                return true;
            }
        }
    }
    return false;
}

fn tweak_needs_refresh(tweak: &Tweak) -> bool {
    if tweak.needs == Some(Needs::Explorer) {
        return true;
    }
    return tweak.action.iter().any(|action| match action {
        Action::Registry(act) => hkcu_path_needs_refresh(&act.path),
        Action::Command(act) => {
            script_needs_refresh(&act.apply)
                || act.reset.as_deref().is_some_and(script_needs_refresh)
        }
        _ => false,
    });
}

pub fn needs_refresh(packs: &[Pack], targets: &[Target]) -> bool {
    for target in targets {
        if let Some(tweak) = find_tweak(packs, *target)
            && tweak_needs_refresh(tweak)
        {
            return true;
        }
    }
    return false;
}

pub fn guard_keys(packs: &[Pack], targets: &[Target]) -> Vec<(Target, Vec<String>)> {
    let mut guarded: BTreeSet<String> = BTreeSet::new();
    for target in targets {
        let Some(tweak) = find_tweak(packs, *target) else {
            continue;
        };
        if exclusive(tweak) {
            guarded.extend(prefixes(tweak));
        }
    }
    let mut keys = Vec::with_capacity(targets.len());
    for target in targets {
        let Some(tweak) = find_tweak(packs, *target) else {
            continue;
        };
        let held: Vec<String> = prefixes(tweak)
            .into_iter()
            .filter(|prefix| guarded.contains(prefix))
            .collect();
        keys.push((*target, held));
    }
    return keys;
}

pub fn plan_units(
    packs: &[Pack],
    targets: &[Target],
    mode: Mode,
) -> (Vec<Target>, BTreeMap<Target, Vec<Target>>) {
    let mut info: BTreeMap<Target, (bool, Vec<String>)> = BTreeMap::new();
    for target in targets {
        if let Some(tweak) = find_tweak(packs, *target) {
            info.insert(*target, (exclusive(tweak), prefixes(tweak)));
        }
    }
    let mut owners: Vec<Target> = Vec::new();
    let mut guarded: Vec<Target> = Vec::new();
    for target in targets {
        match info.get(target) {
            Some((true, _)) => owners.push(*target),
            Some((false, _)) => guarded.push(*target),
            None => {}
        }
    }
    let mut wait_for: BTreeMap<Target, Vec<Target>> = BTreeMap::new();
    return match mode {
        Mode::Apply => {
            for target in &guarded {
                let Some((_, guarded_prefixes)) = info.get(target) else {
                    continue;
                };
                let waits: Vec<Target> = owners
                    .iter()
                    .copied()
                    .filter(|owner| {
                        info.get(owner).is_some_and(|(_, owner_prefixes)| {
                            shares_prefix(owner_prefixes, guarded_prefixes)
                        })
                    })
                    .collect();
                wait_for.insert(*target, waits);
            }
            let safeboot: Vec<Target> = targets
                .iter()
                .copied()
                .filter(|target| find_tweak(packs, *target).is_some_and(sets_safeboot))
                .collect();
            let servicing: Vec<Target> = targets
                .iter()
                .copied()
                .filter(|target| {
                    find_tweak(packs, *target)
                        .is_some_and(|tweak| lane_of(tweak) == Lane::Servicing)
                })
                .collect();
            for target in &safeboot {
                let waits = wait_for.entry(*target).or_default();
                for service in &servicing {
                    if service != target && !waits.contains(service) {
                        waits.push(*service);
                    }
                }
            }
            for target in &servicing {
                if let Some(waits) = wait_for.get_mut(target) {
                    waits.retain(|item| !safeboot.contains(item));
                }
            }
            let mut ordered = owners;
            ordered.extend(guarded);
            let ordered = order_by_waits(ordered, &mut wait_for);
            (ordered, wait_for)
        }
        Mode::Reset => {
            for target in &owners {
                let Some((_, owner_prefixes)) = info.get(target) else {
                    continue;
                };
                let waits: Vec<Target> = guarded
                    .iter()
                    .copied()
                    .filter(|guarded_target| {
                        info.get(guarded_target).is_some_and(|(_, guarded_prefixes)| {
                            shares_prefix(owner_prefixes, guarded_prefixes)
                        })
                    })
                    .collect();
                wait_for.insert(*target, waits);
            }
            let mut ordered = guarded;
            ordered.extend(owners);
            let ordered = order_by_waits(ordered, &mut wait_for);
            (ordered, wait_for)
        }
    };
}

fn order_by_waits(
    pending: Vec<Target>,
    wait_for: &mut BTreeMap<Target, Vec<Target>>,
) -> Vec<Target> {
    let mut pending = pending;
    let mut ordered: Vec<Target> = Vec::with_capacity(pending.len());
    while !pending.is_empty() {
        let ready = pending.iter().position(|target| {
            wait_for
                .get(target)
                .is_none_or(|waits| waits.iter().all(|item| !pending.contains(item)))
        });
        let index = match ready {
            Some(index) => index,
            None => {
                if let Some(waits) = wait_for.get_mut(&pending[0]) {
                    waits.retain(|item| ordered.contains(item));
                }
                0
            }
        };
        ordered.push(pending.remove(index));
    }
    return ordered;
}

fn shares_prefix(left: &[String], right: &[String]) -> bool {
    return left.iter().any(|prefix| right.contains(prefix));
}

fn exclusive(tweak: &Tweak) -> bool {
    if tweak.oneway() {
        return true;
    }
    for action in &tweak.action {
        if let Action::Command(act) = action
            && (recursive_delete(&act.apply) || act.reset.as_deref().is_some_and(recursive_delete))
        {
            return true;
        }
    }
    return false;
}

fn recursive_delete(script: &str) -> bool {
    let text = script.to_lowercase();
    return text
        .lines()
        .any(|line| line.contains("remove-item") && line.contains("-recurse"));
}

fn prefixes(tweak: &Tweak) -> Vec<String> {
    let mut out: BTreeSet<String> = BTreeSet::new();
    for action in &tweak.action {
        match action {
            Action::Registry(act) => {
                if let Some(prefix) = prefix_of(&act.path) {
                    out.insert(prefix);
                }
            }
            Action::Command(act) => {
                out.extend(script_prefixes(&act.apply));
                if let Some(reset) = act.reset.as_deref() {
                    out.extend(script_prefixes(reset));
                }
            }
            _ => {}
        }
    }
    return out.into_iter().collect();
}

fn prefix_of(path: &str) -> Option<String> {
    let cleaned = path.replace(':', "\\");
    let mut parts = cleaned.split('\\').filter(|part| !part.is_empty());
    let hive = parts.next()?;
    let mut prefix = hive.to_lowercase();
    for _ in 0..2 {
        let Some(part) = parts.next() else {
            break;
        };
        prefix.push('\\');
        prefix.push_str(&part.to_lowercase());
    }
    return Some(prefix);
}

fn script_prefixes(script: &str) -> Vec<String> {
    let text = script.to_lowercase().into_bytes();
    let mut out = Vec::new();
    let mut index = 0usize;
    while index < text.len() {
        let Some(hive) = HIVES.iter().find(|hive| text[index..].starts_with(hive)) else {
            index += 1;
            continue;
        };
        let mut end = index + hive.len();
        if end < text.len() && (text[end] == b':' || text[end] == b'\\') {
            end += 1;
        }
        let mut separators = 0usize;
        while end < text.len() {
            let byte = text[end];
            if byte == b'\\' || byte == b':' {
                separators += 1;
            }
            if separators > 2 {
                break;
            }
            let plain = byte.is_ascii_alphanumeric()
                || matches!(byte, b' ' | b'_' | b'{' | b'}' | b'-' | b'.' | b'\\' | b':');
            if !plain {
                break;
            }
            end += 1;
        }
        let path = String::from_utf8_lossy(&text[index..end]).into_owned();
        if let Some(prefix) = prefix_of(&path) {
            out.push(prefix);
        }
        index = end.max(index + hive.len());
    }
    return out;
}

fn needs_key(action: &Action) -> bool {
    return match action {
        Action::Registry(act) => !matches!(act.apply, Value::Delete(_)),
        _ => false,
    };
}

fn action_line(
    mode: Mode,
    source: Source,
    pack: &str,
    tweak: &str,
    desc: &str,
    outcome: &Outcome,
) -> String {
    return match outcome {
        Outcome::Done => match (mode, source) {
            (Mode::Apply, _) => format!("applied {pack} {tweak} :: {desc}"),
            (Mode::Reset, Source::Captured) => {
                format!("restored (captured) {pack} {tweak} :: {desc}")
            }
            (Mode::Reset, Source::Catalog) => {
                format!("reset (catalog default) {pack} {tweak} :: {desc}")
            }
        },
        Outcome::Skipped => format!("skipped {pack} {tweak} :: {desc} (target absent)"),
        Outcome::Failed(message) => format!("failed {pack} {tweak} :: {desc}: {message}"),
    };
}

fn roll_up(result: &TweakResult) -> Outcome {
    if result.failed > 0 {
        return Outcome::Failed(result.failures.first().cloned().unwrap_or_default());
    }
    if result.done > 0 {
        return Outcome::Done;
    }
    return Outcome::Skipped;
}

fn uses_appx_worker(tweak: &Tweak) -> bool {
    return tweak.action.iter().any(|action| match action {
        Action::Command(act) => act.apply.contains("winforge-appx-"),
        _ => false,
    });
}

fn find_tweak(packs: &[Pack], target: Target) -> Option<&Tweak> {
    return packs.get(target.pack)?.tweak.get(target.tweak);
}

fn send(tx: &Sender<Event>, event: Event) {
    let _ = tx.send(event);
}

fn submit_tweaks(shared: &Shared, mode: Mode, targets: &[Target]) -> JobId {
    let valid: Vec<Target> = targets
        .iter()
        .copied()
        .filter(|target| find_tweak(&shared.packs, *target).is_some())
        .collect();
    let keys: BTreeMap<Target, Vec<String>> =
        guard_keys(&shared.packs, &valid).into_iter().collect();
    let (ordered, wait_for) = plan_units(&shared.packs, &valid, mode);
    let job = {
        let mut state = lock(&shared.state);
        state.seq += 1;
        let job = state.seq;
        let mut counts = BTreeMap::new();
        for target in &valid {
            counts.entry(target.pack).or_insert((0, 0, 0));
        }
        for target in &ordered {
            let Some(tweak) = find_tweak(&shared.packs, *target) else {
                continue;
            };
            state.units.push_back(Unit::Tweak {
                job,
                target: *target,
                mode,
                lane: lane_of(tweak),
                keys: keys.get(target).cloned().unwrap_or_default(),
                wait_for: wait_for.get(target).cloned().unwrap_or_default(),
            });
        }
        if !valid.is_empty() {
            state.jobs.insert(
                job,
                JobMeta {
                    mode,
                    targets: valid.clone(),
                    pending: valid.len(),
                    started: false,
                    counts,
                    created: Vec::new(),
                },
            );
        }
        job
    };
    send(&shared.tx, Event::JobQueued { job, mode });
    for pack in involved(&valid) {
        if let Some(entry) = shared.packs.get(pack) {
            sys::info("executor", &format!("== {} {} begin", mode.verb(), entry.meta.id));
        }
    }
    for target in &valid {
        send(
            &shared.tx,
            Event::TweakQueued {
                job,
                target: *target,
            },
        );
    }
    if valid.is_empty() {
        send(
            &shared.tx,
            Event::JobFinished {
                job,
                post: Vec::new(),
            },
        );
        return job;
    }
    shared.ready.notify_all();
    return job;
}

fn submit_apps(shared: &Shared, ops: &[AppOp]) -> JobId {
    let job = {
        let mut state = lock(&shared.state);
        state.seq += 1;
        let job = state.seq;
        for op in ops {
            state.units.push_back(Unit::App {
                job,
                op: op.clone(),
            });
        }
        if !ops.is_empty() {
            state.jobs.insert(
                job,
                JobMeta {
                    mode: Mode::Apply,
                    targets: Vec::new(),
                    pending: ops.len(),
                    started: false,
                    counts: BTreeMap::new(),
                    created: Vec::new(),
                },
            );
        }
        job
    };
    send(
        &shared.tx,
        Event::JobQueued {
            job,
            mode: Mode::Apply,
        },
    );
    if ops.is_empty() {
        send(
            &shared.tx,
            Event::JobFinished {
                job,
                post: Vec::new(),
            },
        );
        return job;
    }
    shared.ready.notify_all();
    return job;
}

fn involved(targets: &[Target]) -> Vec<usize> {
    let packs: BTreeSet<usize> = targets.iter().map(|target| target.pack).collect();
    return packs.into_iter().collect();
}

fn cancel_job(shared: &Shared, job: JobId) {
    let mut dropped = Vec::new();
    let mut finished = None;
    {
        let mut state = lock(&shared.state);
        if !state.jobs.contains_key(&job) {
            return;
        }
        let mut index = 0usize;
        while index < state.units.len() {
            if state.units[index].job() == job {
                if let Some(unit) = state.units.remove(index) {
                    dropped.push(unit);
                }
            } else {
                index += 1;
            }
        }
        let done = match state.jobs.get_mut(&job) {
            Some(meta) => {
                meta.pending = meta.pending.saturating_sub(dropped.len());
                meta.pending == 0
            }
            None => false,
        };
        if done {
            finished = state.jobs.remove(&job);
        }
    }
    for unit in dropped {
        match unit {
            Unit::Tweak { job, target, .. } => {
                mark_finished(shared, job, target);
                send(&shared.tx, Event::TweakCancelled { job, target });
            }
            Unit::App { job, op } => {
                send(
                    &shared.tx,
                    Event::AppCancelled {
                        job,
                        id: op.app.id,
                        task: op.task,
                    },
                );
            }
        }
    }
    if let Some(meta) = finished {
        finish_job(shared, job, &meta);
    }
}

fn did_work(meta: &JobMeta) -> bool {
    return meta
        .counts
        .values()
        .any(|counts| counts.0 > 0);
}

fn finish_job(shared: &Shared, job: JobId, meta: &JobMeta) {
    if meta.mode == Mode::Reset && !meta.created.is_empty() {
        for path in shared.backend.sweep_created(&meta.created) {
            sys::info("executor", &format!("removed empty registry key {path}"));
        }
    }
    for (pack, counts) in &meta.counts {
        let Some(entry) = shared.packs.get(*pack) else {
            continue;
        };
        sys::info("executor", &format!(
            "== {} {} done: {} done, {} skipped, {} failed",
            meta.mode.verb(),
            entry.meta.id,
            counts.0,
            counts.1,
            counts.2
        ));
    }
    let post = if meta.targets.is_empty()
        || !did_work(meta)
        || !needs_refresh(&shared.packs, &meta.targets)
    {
        Vec::new()
    } else {
        shared.post.run(meta.mode, &meta.targets)
    };
    send(&shared.tx, Event::JobFinished { job, post });
}

fn worker(shared: &Shared, lane: Lane) {
    loop {
        let Some(unit) = claim(shared, lane) else {
            return;
        };
        match unit {
            Unit::Tweak {
                job,
                target,
                mode,
                keys,
                wait_for,
                ..
            } => {
                run_tweak(shared, job, target, mode, &keys, &wait_for);
                mark_finished(shared, job, target);
                finish_unit(shared, job);
            }
            Unit::App { job, op } => run_app(shared, job, op),
        }
    }
}

fn claim(shared: &Shared, lane: Lane) -> Option<Unit> {
    let mut state = lock(&shared.state);
    loop {
        if state.shutdown {
            return None;
        }
        if let Some(index) = state.units.iter().position(|unit| unit.lane() == lane) {
            let unit = state.units.remove(index)?;
            let job = unit.job();
            let started = match state.jobs.get_mut(&job) {
                Some(meta) if !meta.started => {
                    meta.started = true;
                    true
                }
                _ => false,
            };
            drop(state);
            if started {
                send(&shared.tx, Event::JobStarted { job });
            }
            return Some(unit);
        }
        state = shared
            .ready
            .wait(state)
            .unwrap_or_else(|err| err.into_inner());
    }
}

fn finish_unit(shared: &Shared, job: JobId) {
    let finished = {
        let mut state = lock(&shared.state);
        match state.jobs.get_mut(&job) {
            Some(meta) => {
                meta.pending = meta.pending.saturating_sub(1);
                if meta.pending > 0 {
                    return;
                }
            }
            None => return,
        }
        state.jobs.remove(&job)
    };
    if let Some(meta) = finished {
        finish_job(shared, job, &meta);
    }
}

fn wait_for_owners(shared: &Shared, job: JobId, wait_for: &[Target]) {
    if wait_for.is_empty() {
        return;
    }
    let mut finished = lock(&shared.finished);
    loop {
        if wait_for
            .iter()
            .all(|owner| finished.contains(&(job, *owner)))
        {
            return;
        }
        finished = shared
            .finished_cv
            .wait(finished)
            .unwrap_or_else(|err| err.into_inner());
    }
}

fn mark_finished(shared: &Shared, job: JobId, target: Target) {
    let inserted = lock(&shared.finished).insert((job, target));
    if inserted {
        shared.finished_cv.notify_all();
    }
}

fn run_tweak(
    shared: &Shared,
    job: JobId,
    target: Target,
    mode: Mode,
    keys: &[String],
    wait_for: &[Target],
) {
    wait_for_owners(shared, job, wait_for);
    let _held = shared.locks.hold(keys);
    let Some(pack) = shared.packs.get(target.pack) else {
        return;
    };
    let Some(tweak) = pack.tweak.get(target.tweak) else {
        return;
    };
    let _tag = sys::tag(&tweak.id);
    send(
        &shared.tx,
        Event::TweakStarted {
            job,
            target,
        },
    );
    let mut result = TweakResult {
        target,
        pack: pack.meta.id.clone(),
        tweak: tweak.id.clone(),
        outcome: Outcome::Skipped,
        done: 0,
        skipped: 0,
        failed: 0,
        failures: Vec::new(),
    };
    let mut created_keys: Vec<String> = Vec::new();
    if mode == Mode::Reset && tweak.oneway() {
        if uses_appx_worker(tweak) {
            for line in shared.backend.cleanup_worker_leftovers() {
                sys::log(&line);
            }
        }
        for (index, action) in tweak.action.iter().enumerate() {
            let line = format!(
                "skipped {} {} :: {} (oneway)",
                pack.meta.id,
                tweak.id,
                action::describe(action)
            );
            sys::log(&line);
            result.skipped += 1;
            send(
                &shared.tx,
                Event::ActionDone {
                    job,
                    target,
                    index,
                    outcome: Outcome::Skipped,
                    line,
                },
            );
        }
    } else {
        let actions = &tweak.action;
        let mut index = 0usize;
        while index < actions.len() {
            let action = &actions[index];
            let kind = batch_kind(action, mode);
            let mut end = index + 1;
            if let Some(kind) = kind {
                while end < actions.len() && batch_kind(&actions[end], mode) == Some(kind) {
                    end += 1;
                }
            }
            let slice = &actions[index..end];
            if let Some(is_task) = kind {
                let started = Instant::now();
                if is_task && mode == Mode::Apply {
                    let results = shared.backend.capture_batch(slice);
                    for (action, result) in slice.iter().zip(results) {
                        let Some(key) = shared.store.key(action) else {
                            continue;
                        };
                        if shared.store.contains(&key) {
                            continue;
                        }
                        record_capture(shared, tweak, action, &key, result);
                    }
                }
                let outcomes: Vec<(Outcome, Source)> = if is_task && mode == Mode::Reset {
                    let items: Vec<ResetItem> = slice
                        .iter()
                        .map(|action| ResetItem {
                            action: (*action).clone(),
                            state: shared
                                .store
                                .key(action)
                                .and_then(|key| shared.store.state(&key)),
                        })
                        .collect();
                    let results = shared.backend.reset_batch(&items);
                    let mut mapped = Vec::with_capacity(results.len());
                    for (offset, (outcome, captured)) in results.into_iter().enumerate() {
                        let Some(action) = slice.get(offset) else {
                            continue;
                        };
                        let source = if captured {
                            Source::Captured
                        } else {
                            Source::Catalog
                        };
                        if captured
                            && matches!(outcome, Outcome::Done | Outcome::Skipped)
                            && let Some(key) = shared.store.key(action)
                        {
                            if let Some(state) = items[offset].state.as_ref() {
                                created_keys.extend(journal::created_key_paths(action, state));
                            }
                            shared.store.restored(&key);
                        }
                        mapped.push((outcome, source));
                    }
                    mapped
                } else {
                    shared
                        .backend
                        .apply_batch(slice)
                        .into_iter()
                        .map(|outcome| (outcome, Source::Catalog))
                        .collect()
                };
                let elapsed = started.elapsed();
                for (offset, (action, (outcome, source))) in slice.iter().zip(outcomes).enumerate() {
                    let action_index = index + offset;
                    let desc = action::describe(action);
                    let line = action_line(mode, source, &pack.meta.id, &tweak.id, &desc, &outcome);
                    let line = log_timed(&line, elapsed);
                    record_outcome(
                        &mut result,
                        &pack.meta.id,
                        &tweak.id,
                        &desc,
                        &outcome,
                    );
                    send(
                        &shared.tx,
                        Event::ActionDone {
                            job,
                            target,
                            index: action_index,
                            outcome,
                            line,
                        },
                    );
                }
                index = end;
                continue;
            }
            let desc = action::describe(action);
            let started = Instant::now();
            let (outcome, source, created) = run_action(shared, mode, tweak, action);
            let elapsed = started.elapsed();
            created_keys.extend(created);
            let line = action_line(mode, source, &pack.meta.id, &tweak.id, &desc, &outcome);
            let line = log_timed(&line, elapsed);
            record_outcome(
                &mut result,
                &pack.meta.id,
                &tweak.id,
                &desc,
                &outcome,
            );
            send(
                &shared.tx,
                Event::ActionDone {
                    job,
                    target,
                    index,
                    outcome,
                    line,
                },
            );
            index += 1;
        }
    }
    result.outcome = roll_up(&result);
    send(
        &shared.tx,
        Event::TweakFinished {
            job,
            result: result.clone(),
        },
    );
    {
        let mut state = lock(&shared.state);
        if let Some(meta) = state.jobs.get_mut(&job) {
            let counts = meta.counts.entry(target.pack).or_insert((0, 0, 0));
            counts.0 += result.done;
            counts.1 += result.skipped;
            counts.2 += result.failed;
            meta.created.extend(created_keys);
        }
    }
}

fn batch_kind(action: &Action, mode: Mode) -> Option<bool> {
    return match (action, mode) {
        (Action::Task(_), _) => Some(true),
        (Action::Appx(_), Mode::Apply) => Some(false),
        _ => None,
    };
}

fn log_timed(line: &str, elapsed: Duration) -> String {
    let timed = format!("{line} [{} ms]", elapsed.as_millis());
    sys::log(&timed);
    return timed;
}

fn record_outcome(
    result: &mut TweakResult,
    pack: &str,
    tweak: &str,
    desc: &str,
    outcome: &Outcome,
) {
    match outcome {
        Outcome::Done => result.done += 1,
        Outcome::Skipped => result.skipped += 1,
        Outcome::Failed(message) => {
            result.failed += 1;
            result.failures.push(format!("{pack} {tweak}: {desc}: {message}"));
        }
    }
}

fn run_action(
    shared: &Shared,
    mode: Mode,
    tweak: &Tweak,
    action: &Action,
) -> (Outcome, Source, Vec<String>) {
    let key = shared.store.key(action);
    let _guard = match action.elevation() {
        Some(kind) => match shared.elevation.acquire(kind) {
            Ok(guard) => Some(guard),
            Err(err) => return (Outcome::Failed(err), Source::Catalog, Vec::new()),
        },
        None => None,
    };
    return match mode {
        Mode::Apply => {
            if let Some(key) = key.as_deref() {
                capture(shared, tweak, action, key);
            }
            (shared.backend.apply(action), Source::Catalog, Vec::new())
        }
        Mode::Reset => match key {
            Some(key) => restore(shared, &key, action),
            None => (
                shared.backend.reset(action),
                Source::Catalog,
                Vec::new(),
            ),
        },
    };
}

fn restore(shared: &Shared, key: &str, action: &Action) -> (Outcome, Source, Vec<String>) {
    if let Some(state) = shared.store.state(key)
        && let Some(outcome) = shared.backend.restore(action, &state)
    {
        let created = if matches!(outcome, Outcome::Done | Outcome::Skipped) {
            let created = journal::created_key_paths(action, &state);
            shared.store.restored(key);
            created
        } else {
            Vec::new()
        };
        return (outcome, Source::Captured, created);
    }
    return (
        shared.backend.reset(action),
        Source::Catalog,
        Vec::new(),
    );
}

fn capture(shared: &Shared, tweak: &Tweak, action: &Action, key: &str) {
    if shared.store.contains(key) {
        return;
    }
    let result = shared.backend.capture(action);
    record_capture(shared, tweak, action, key, result);
}

fn record_capture(
    shared: &Shared,
    tweak: &Tweak,
    action: &Action,
    key: &str,
    result: Result<Option<State>, String>,
) {
    let mut state = match result {
        Ok(Some(state)) => state,
        Ok(None) => return,
        Err(err) => {
            sys::error("capture", &format!("capture {} failed: {err}", tweak.id));
            return;
        }
    };
    if needs_key(action) {
        match shared.backend.ensure_target(action) {
            Ok(Some(created)) => {
                if let State::Registry(record) = &mut state
                    && let Some(list) = record.created_mut()
                {
                    *list = created;
                }
            }
            Ok(None) => {}
            Err(err) => sys::error("capture", &format!("capture {} failed: {err}", tweak.id)),
        }
    }
    shared.store.capture(key.to_owned(), &tweak.id, state);
}

fn run_app(shared: &Shared, job: JobId, op: AppOp) {
    send(
        &shared.tx,
        Event::AppStarted {
            job,
            id: op.app.id.clone(),
            task: op.task,
            fallback: op.app.via_fallback,
        },
    );
    let result = winget::run(&op.app, op.task, &mut |_| {});
    send(
        &shared.tx,
        Event::AppFinished {
            job,
            id: op.app.id.clone(),
            task: op.task,
            result,
            fallback: op.app.via_fallback,
        },
    );
    finish_unit(shared, job);
}

struct Store {
    sid: Option<String>,
    entries: Mutex<BTreeMap<String, Entry>>,
    owned: Mutex<BTreeSet<String>>,
    tx: Mutex<Option<Sender<journal::Msg>>>,
}

fn elevated_user_path() -> Option<PathBuf> {
    let sid = sys::origin_sid().or_else(journal::current_user_sid)?;
    return journal::user_path_for_sid(&sid);
}

fn adopt_user_journal(
    shared: &mut journal::Journal,
    user_path: &std::path::Path,
) -> Result<(), String> {
    if !user_path.exists() {
        return Ok(());
    }
    let mut user = journal::Journal::open(user_path.to_path_buf())?;
    let moved: Vec<String> = user
        .entries()
        .keys()
        .filter(|key| !shared.contains(key))
        .cloned()
        .collect();
    let mut inserted: Vec<String> = Vec::new();
    for key in &moved {
        let Some(entry) = user.take(key) else {
            continue;
        };
        if shared.insert_entry(key.clone(), entry) {
            inserted.push(key.clone());
        }
    }
    if !moved.is_empty()
        && let Err(err) = shared.save()
    {
        for key in &inserted {
            let _ = shared.take(key);
        }
        return Err(err);
    }
    if user.is_empty() {
        match std::fs::remove_file(user_path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(format!(
                    "cannot remove journal {}: {err}",
                    user_path.display()
                ));
            }
        }
    } else if !moved.is_empty() {
        user.save()?;
    }
    return Ok(());
}

impl Store {
    fn open_single(path: PathBuf) -> Result<(Arc<Store>, journal::Writer), String> {
        let mut shared = journal::Journal::open(path.clone())?;
        let sid = journal::current_user_sid();
        if let Some(sid) = sid.as_deref()
            && shared.adopt_default_user(sid)
        {
            shared.save()?;
        }
        let owned = shared.entries().keys().cloned().collect();
        let writer = journal::Writer::spawn(path)?;
        let store = Store {
            sid,
            entries: Mutex::new(shared.entries().clone()),
            owned: Mutex::new(owned),
            tx: Mutex::new(Some(writer.sender())),
        };
        return Ok((Arc::new(store), writer));
    }

    fn open(
        shared_path: PathBuf,
        user_path: Option<PathBuf>,
        elevated: bool,
    ) -> Result<(Arc<Store>, journal::Writer), String> {
        let sid = journal::current_user_sid();
        if elevated {
            let mut shared = journal::Journal::open(shared_path.clone())?;
            if let Some(sid) = sid.as_deref()
                && shared.adopt_default_user(sid)
            {
                shared.save()?;
            }
            if let Some(user_path) = user_path.as_deref()
                && let Err(err) = adopt_user_journal(&mut shared, user_path)
            {
                sys::warn(
                    "journal",
                    &format!("per-user journal {}: {err}", user_path.display()),
                );
            }
            let owned = shared.entries().keys().cloned().collect();
            let writer = journal::Writer::spawn(shared_path)?;
            let store = Store {
                sid,
                entries: Mutex::new(shared.entries().clone()),
                owned: Mutex::new(owned),
                tx: Mutex::new(Some(writer.sender())),
            };
            return Ok((Arc::new(store), writer));
        }
        let shared_entries = journal::Journal::open(shared_path)
            .map(|journal| journal.entries().clone())
            .unwrap_or_default();
        let user_path = user_path.unwrap_or_else(journal::user_path);
        let user = journal::Journal::open(user_path.clone())?;
        let owned: BTreeSet<String> = user.entries().keys().cloned().collect();
        let mut entries = shared_entries;
        for (key, entry) in user.entries() {
            entries.entry(key.clone()).or_insert_with(|| entry.clone());
        }
        let writer = journal::Writer::spawn(user_path)?;
        let store = Store {
            sid,
            entries: Mutex::new(entries),
            owned: Mutex::new(owned),
            tx: Mutex::new(Some(writer.sender())),
        };
        return Ok((Arc::new(store), writer));
    }

    fn key(&self, action: &Action) -> Option<String> {
        return journal::key_for_sid(action, self.sid.as_deref());
    }

    fn contains(&self, key: &str) -> bool {
        return lock(&self.entries).contains_key(key);
    }

    fn state(&self, key: &str) -> Option<State> {
        return lock(&self.entries)
            .get(key)
            .map(|entry| entry.state.clone());
    }

    fn capture(&self, key: String, tweak: &str, state: State) {
        let inserted = {
            let mut entries = lock(&self.entries);
            if entries.contains_key(&key) {
                false
            } else {
                entries.insert(
                    key.clone(),
                    Entry {
                        tweak: tweak.to_owned(),
                        captured: journal::now_rfc3339(),
                        state: state.clone(),
                    },
                );
                true
            }
        };
        if inserted {
            lock(&self.owned).insert(key.clone());
            self.send(journal::Msg::Capture {
                key,
                tweak: tweak.to_owned(),
                state,
            });
        }
    }

    fn restored(&self, key: &str) {
        let removed = lock(&self.entries).remove(key).is_some();
        if removed && lock(&self.owned).remove(key) {
            self.send(journal::Msg::Restored {
                key: key.to_owned(),
            });
        }
    }

    fn send(&self, msg: journal::Msg) {
        if let Some(tx) = lock(&self.tx).as_ref() {
            let _ = tx.send(msg);
        }
    }

    fn close(&self) {
        *lock(&self.tx) = None;
    }
}

#[derive(Default)]
struct Locks {
    held: Mutex<BTreeSet<String>>,
    free: Condvar,
}

impl Locks {
    fn hold<'a>(&'a self, keys: &'a [String]) -> Held<'a> {
        if !keys.is_empty() {
            let mut held = lock(&self.held);
            loop {
                if !keys.iter().any(|key| held.contains(key)) {
                    break;
                }
                held = self.free.wait(held).unwrap_or_else(|err| err.into_inner());
            }
            for key in keys {
                held.insert(key.clone());
            }
        }
        return Held { locks: self, keys };
    }
}

struct Held<'a> {
    locks: &'a Locks,
    keys: &'a [String],
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if self.keys.is_empty() {
            return;
        }
        {
            let mut held = lock(&self.locks.held);
            for key in self.keys {
                held.remove(key);
            }
        }
        self.locks.free.notify_all();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    return mutex.lock().unwrap_or_else(|err| err.into_inner());
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use crate::journal::{RegistryState, State};
    use crate::elevation::{ElevationGuard, Elevator};
    use crate::schema::{
        AppxAction, AppxMode, CommandAction, Elevation, PackMeta, Preset, RegType,
        RegistryAction, RegistryValue, Value,
    };

    use super::*;

    #[derive(Default)]
    struct Fake {
        delay: Mutex<Duration>,
        active: AtomicUsize,
        peak: AtomicUsize,
        appx_active: AtomicUsize,
        appx_peak: AtomicUsize,
        log: Mutex<Vec<String>>,
        capture_calls: AtomicUsize,
        capture_absent: AtomicBool,
        captured: Mutex<BTreeMap<String, State>>,
        created: Mutex<Option<Vec<String>>>,
        resets: Mutex<Vec<String>>,
        restores: Mutex<Vec<String>>,
        restore_outcome: Mutex<Option<Outcome>>,
        swept: Mutex<Vec<Vec<String>>>,
        cleanups: AtomicUsize,
        gate: Mutex<bool>,
        gate_open: Condvar,
    }

    impl Fake {
        fn new(delay: Duration) -> Fake {
            let fake = Fake::default();
            *lock(&fake.delay) = delay;
            *lock(&fake.gate) = true;
            return fake;
        }

        fn gated(delay: Duration) -> Fake {
            let fake = Fake::new(delay);
            *lock(&fake.gate) = false;
            return fake;
        }

        fn open(&self) {
            *lock(&self.gate) = true;
            self.gate_open.notify_all();
        }

        fn enter(&self, action: &Action) -> bool {
            let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(now, Ordering::SeqCst);
            let appx = matches!(action, Action::Appx(_));
            if appx {
                let now = self.appx_active.fetch_add(1, Ordering::SeqCst) + 1;
                self.appx_peak.fetch_max(now, Ordering::SeqCst);
            }
            let mut gate = lock(&self.gate);
            while !*gate {
                gate = self
                    .gate_open
                    .wait(gate)
                    .unwrap_or_else(|err| err.into_inner());
            }
            return appx;
        }

        fn leave(&self, appx: bool) {
            if appx {
                self.appx_active.fetch_sub(1, Ordering::SeqCst);
            }
            self.active.fetch_sub(1, Ordering::SeqCst);
        }

        fn record(&self, line: String) {
            lock(&self.log).push(line);
        }

        fn peak(&self) -> usize {
            return self.peak.load(Ordering::SeqCst);
        }

        fn appx_peak(&self) -> usize {
            return self.appx_peak.load(Ordering::SeqCst);
        }
    }

    impl Backend for Fake {
        fn capture(&self, action: &Action) -> Result<Option<State>, String> {
            let count = self.capture_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some(state) = lock(&self.captured).get(&action::describe(action)) {
                return Ok(Some(state.clone()));
            }
            if self.capture_absent.load(Ordering::SeqCst) {
                return Ok(Some(State::Registry(RegistryState::Absent {
                    key_existed: false,
                    created: Vec::new(),
                })));
            }
            return Ok(Some(State::Registry(RegistryState::Dword {
                data: count as u32,
            })));
        }

        fn ensure_target(&self, _action: &Action) -> Result<Option<Vec<String>>, String> {
            return Ok(lock(&self.created).clone());
        }

        fn apply(&self, action: &Action) -> Outcome {
            let appx = self.enter(action);
            thread::sleep(*lock(&self.delay));
            self.record(format!("apply {}", action::describe(action)));
            self.leave(appx);
            return Outcome::Done;
        }

        fn reset(&self, action: &Action) -> Outcome {
            lock(&self.resets).push(action::describe(action));
            return Outcome::Done;
        }

        fn restore(&self, action: &Action, _state: &State) -> Option<Outcome> {
            lock(&self.restores).push(action::describe(action));
            let outcome = lock(&self.restore_outcome).clone();
            return Some(outcome.unwrap_or(Outcome::Done));
        }

        fn sweep_created(&self, paths: &[String]) -> Vec<String> {
            lock(&self.swept).push(paths.to_vec());
            return Vec::new();
        }

        fn cleanup_worker_leftovers(&self) -> Vec<String> {
            self.cleanups.fetch_add(1, Ordering::SeqCst);
            return Vec::new();
        }
    }

    struct Counting {
        calls: Mutex<Vec<Vec<Target>>>,
    }

    impl Counting {
        fn new() -> Counting {
            return Counting {
                calls: Mutex::new(Vec::new()),
            };
        }

        fn count(&self) -> usize {
            return lock(&self.calls).len();
        }
    }

    impl Post for Counting {
        fn run(&self, _mode: Mode, targets: &[Target]) -> Vec<PostLine> {
            lock(&self.calls).push(targets.to_vec());
            return vec![PostLine {
                text: String::from("refreshed"),
                warn: false,
            }];
        }
    }

    fn unique(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|diff| diff.as_nanos())
            .unwrap_or(0);
        return std::env::temp_dir().join(format!(
            "winforge-executor-{tag}-{}-{nanos}.json",
            std::process::id()
        ));
    }

    fn registry(path: &str, name: &str) -> Action {
        return Action::Registry(RegistryAction {
            os: None,
            build: None,
            path: path.to_owned(),
            name: name.to_owned(),
            regtype: RegType::Dword,
            apply: Value::Val(RegistryValue::U32(1)),
            reset: Some(Value::Val(RegistryValue::U32(0))),
            elevation: None,
        });
    }

    fn elevated_registry(path: &str, name: &str) -> Action {
        let mut action = registry(path, name);
        if let Action::Registry(act) = &mut action {
            act.elevation = Some(Elevation::TrustedInstaller);
        }
        return action;
    }

    fn command(script: &str) -> Action {
        return Action::Command(CommandAction {
            os: None,
            build: None,
            apply: script.to_owned(),
            reset: None,
            check: String::from("exit 0"),
        });
    }

    fn command_with_reset(apply: &str, reset: &str) -> Action {
        return Action::Command(CommandAction {
            os: None,
            build: None,
            apply: apply.to_owned(),
            reset: Some(reset.to_owned()),
            check: String::from("exit 0"),
        });
    }

    fn appx(pattern: &str) -> Action {
        return Action::Appx(AppxAction {
            os: None,
            build: None,
            pattern: pattern.to_owned(),
            apply: AppxMode::Both,
        });
    }

    fn tweak(id: &str, actions: Vec<Action>) -> Tweak {
        return Tweak {
            id: id.to_owned(),
            name: id.to_owned(),
            group: String::from("group"),
            desc: String::from("desc"),
            needs: None,
            preset: Preset::Std,
            stage: None,
            os: None,
            build: None,
            oneway: None,
            danger: None,
            conflicts: Vec::new(),
            action: actions,
            offline: Vec::new(),
        };
    }

    fn oneway(mut item: Tweak) -> Tweak {
        item.oneway = Some(true);
        return item;
    }

    fn pack(id: &str, tweaks: Vec<Tweak>) -> Pack {
        return Pack {
            meta: PackMeta {
                id: id.to_owned(),
                title: id.to_owned(),
                description: String::from("pack"),
            },
            tweak: tweaks,
        };
    }

    fn targets_of(packs: &[Pack]) -> Vec<Target> {
        let mut targets = Vec::new();
        for (pack_index, entry) in packs.iter().enumerate() {
            for tweak_index in 0..entry.tweak.len() {
                targets.push(Target {
                    pack: pack_index,
                    tweak: tweak_index,
                });
            }
        }
        return targets;
    }

    fn registry_tweaks(count: usize) -> Vec<Tweak> {
        return (0..count)
            .map(|index| {
                tweak(
                    &format!("t{index}"),
                    vec![registry(
                        r"HKCU\Software\winforge-test\executor",
                        &format!("V{index}"),
                    )],
                )
            })
            .collect();
    }

    fn run_job(
        tag: &str,
        packs: &[Pack],
        targets: &[Target],
        mode: Mode,
        jobs: usize,
        backend: Arc<dyn Backend>,
        post: Arc<dyn Post>,
    ) -> Run {
        let options = Options {
            jobs,
            journal: Some(unique(tag)),
            backend,
            post,
            ..Options::default()
        };
        return run(packs, targets, mode, options).unwrap();
    }

    fn start(
        tag: &str,
        packs: &[Pack],
        jobs: usize,
        backend: Arc<dyn Backend>,
        post: Arc<dyn Post>,
    ) -> Executor {
        let options = Options {
            jobs,
            journal: Some(unique(tag)),
            backend,
            post,
            ..Options::default()
        };
        return Executor::start(Arc::new(packs.to_vec()), options).unwrap();
    }

    fn read_journal(path: &std::path::Path) -> BTreeMap<String, Entry> {
        return journal::Journal::open(path.to_path_buf())
            .unwrap()
            .entries()
            .clone();
    }

    fn seed_journal(path: &std::path::Path, rows: &[(&str, &str, u32)]) {
        let mut journal = journal::Journal::open(path.to_path_buf()).unwrap();
        for (key, tweak, data) in rows {
            journal.capture_at(
                (*key).to_owned(),
                tweak,
                State::Registry(RegistryState::Dword { data: *data }),
                String::from("2026-12-18T00:00:00Z"),
            );
        }
        journal.save().unwrap();
        return;
    }

    #[test]
    fn non_elevated_journal_merges_shared_and_writes_only_user_file() {
        let shared_path = unique("nonadmin-shared");
        let user_path = unique("nonadmin-user");
        seed_journal(
            &shared_path,
            &[("reg:both", "tweak-shared", 1), ("reg:shared", "tweak-shared", 2)],
        );
        seed_journal(
            &user_path,
            &[("reg:both", "tweak-user", 3), ("reg:user", "tweak-user", 4)],
        );
        let (store, writer) = Store::open(shared_path.clone(), Some(user_path.clone()), false).unwrap();
        assert!(store.contains("reg:shared"));
        assert!(store.contains("reg:user"));
        assert_eq!(
            store.state("reg:both"),
            Some(State::Registry(RegistryState::Dword { data: 1 }))
        );
        store.capture(
            String::from("reg:new"),
            "tweak-new",
            State::Registry(RegistryState::Dword { data: 5 }),
        );
        store.restored("reg:shared");
        store.close();
        drop(store);
        writer.finish().unwrap();
        let shared = read_journal(&shared_path);
        assert_eq!(shared.len(), 2);
        assert!(!shared.contains_key("reg:new"));
        assert_eq!(
            shared["reg:shared"].state,
            State::Registry(RegistryState::Dword { data: 2 })
        );
        let user = read_journal(&user_path);
        assert_eq!(
            user["reg:new"].state,
            State::Registry(RegistryState::Dword { data: 5 })
        );
        assert!(user.contains_key("reg:user"));
        assert!(!user.contains_key("reg:shared"));
        let _ = std::fs::remove_file(&shared_path);
        let _ = std::fs::remove_file(&user_path);
        return;
    }

    #[test]
    fn elevated_journal_moves_user_entries_into_shared() {
        let shared_path = unique("admin-shared");
        let user_path = unique("admin-user");
        seed_journal(
            &shared_path,
            &[
                ("reg:conflict", "tweak-shared", 1),
                ("reg:shared", "tweak-shared", 2),
            ],
        );
        seed_journal(
            &user_path,
            &[
                ("reg:conflict", "tweak-user", 9),
                ("reg:user", "tweak-user", 3),
            ],
        );
        let (store, writer) = Store::open(shared_path.clone(), Some(user_path.clone()), true).unwrap();
        assert_eq!(
            store.state("reg:conflict"),
            Some(State::Registry(RegistryState::Dword { data: 1 }))
        );
        assert_eq!(
            store.state("reg:user"),
            Some(State::Registry(RegistryState::Dword { data: 3 }))
        );
        store.close();
        drop(store);
        writer.finish().unwrap();
        let shared = read_journal(&shared_path);
        assert_eq!(shared["reg:conflict"].tweak, "tweak-shared");
        assert_eq!(
            shared["reg:conflict"].state,
            State::Registry(RegistryState::Dword { data: 1 })
        );
        assert_eq!(shared["reg:user"].tweak, "tweak-user");
        assert_eq!(
            shared["reg:user"].state,
            State::Registry(RegistryState::Dword { data: 3 })
        );
        let user = read_journal(&user_path);
        assert!(!user.contains_key("reg:user"));
        assert_eq!(user["reg:conflict"].tweak, "tweak-user");
        let solo_path = unique("admin-solo");
        seed_journal(&solo_path, &[("reg:solo", "tweak-solo", 4)]);
        let (store, writer) = Store::open(shared_path.clone(), Some(solo_path.clone()), true).unwrap();
        store.close();
        drop(store);
        writer.finish().unwrap();
        assert!(read_journal(&shared_path).contains_key("reg:solo"));
        assert!(!solo_path.exists());
        let _ = std::fs::remove_file(&shared_path);
        let _ = std::fs::remove_file(&user_path);
        let _ = std::fs::remove_file(&solo_path);
        return;
    }

    #[test]
    fn parallelism_is_bounded() {
        let backend = Arc::new(Fake::new(Duration::from_millis(20)));
        let packs = vec![pack("p", registry_tweaks(8))];
        let targets = targets_of(&packs);
        let run = run_job(
            "bound",
            &packs,
            &targets,
            Mode::Apply,
            3,
            backend.clone(),
            Arc::new(NoPost),
        );
        assert_eq!(run.summary.report().done, 8);
        assert!(backend.peak() >= 2, "peak {}", backend.peak());
        assert!(backend.peak() <= 3, "peak {}", backend.peak());
    }

    #[test]
    fn serial_mode_runs_one_tweak_at_a_time() {
        let backend = Arc::new(Fake::new(Duration::from_millis(5)));
        let packs = vec![pack("p", registry_tweaks(4))];
        let targets = targets_of(&packs);
        let run = run_job(
            "serial",
            &packs,
            &targets,
            Mode::Apply,
            1,
            backend.clone(),
            Arc::new(NoPost),
        );
        assert_eq!(run.summary.report().done, 4);
        assert_eq!(backend.peak(), 1);
    }

    #[test]
    fn actions_stay_in_catalog_order_within_a_tweak() {
        let backend = Arc::new(Fake::new(Duration::from_millis(5)));
        let first = tweak(
            "a",
            vec![
                registry(r"HKCU\Software\winforge-test\a", "1"),
                registry(r"HKCU\Software\winforge-test\a", "2"),
                registry(r"HKCU\Software\winforge-test\a", "3"),
            ],
        );
        let second = tweak(
            "b",
            vec![
                registry(r"HKCU\Software\winforge-test\b", "1"),
                registry(r"HKCU\Software\winforge-test\b", "2"),
                registry(r"HKCU\Software\winforge-test\b", "3"),
            ],
        );
        let packs = vec![pack("p", vec![first, second])];
        let targets = targets_of(&packs);
        run_job(
            "order",
            &packs,
            &targets,
            Mode::Apply,
            2,
            backend.clone(),
            Arc::new(NoPost),
        );
        let log = lock(&backend.log).clone();
        assert_eq!(log.len(), 6);
        for tree in ["a", "b"] {
            let positions: Vec<usize> = log
                .iter()
                .enumerate()
                .filter(|(_, line)| line.contains(&format!("winforge-test\\{tree}\\")))
                .map(|(index, _)| index)
                .collect();
            assert_eq!(positions.len(), 3);
            for (offset, name) in ["1", "2", "3"].iter().enumerate() {
                assert!(log[positions[offset]].ends_with(&format!("\\{name}")));
            }
        }
    }

    #[test]
    fn servicing_actions_are_serial() {
        let backend = Arc::new(Fake::new(Duration::from_millis(20)));
        let tweaks = vec![
            tweak("x0", vec![appx("A")]),
            tweak("x1", vec![appx("B")]),
            tweak("x2", vec![appx("C")]),
            tweak("x3", vec![appx("D")]),
            tweak(
                "r0",
                vec![registry(r"HKCU\Software\winforge-test\r0", "V")],
            ),
            tweak(
                "r1",
                vec![registry(r"HKCU\Software\winforge-test\r1", "V")],
            ),
        ];
        let packs = vec![pack("p", tweaks)];
        let targets = targets_of(&packs);
        let run = run_job(
            "servicing",
            &packs,
            &targets,
            Mode::Apply,
            4,
            backend.clone(),
            Arc::new(NoPost),
        );
        assert_eq!(run.summary.report().done, 6);
        assert_eq!(backend.appx_peak(), 1);
        assert!(backend.peak() >= 2, "peak {}", backend.peak());
    }

    #[test]
    fn lane_of_marks_servicing_work() {
        let pool = tweak("pool", vec![registry(r"HKCU\Software\X", "Y")]);
        assert_eq!(lane_of(&pool), Lane::Pool);
        let appx = tweak("appx", vec![appx("Microsoft.Bing*")]);
        assert_eq!(lane_of(&appx), Lane::Servicing);
        let feature = tweak(
            "feature",
            vec![command(
                "dism.exe /Online /Enable-Feature /FeatureName:X /NoRestart",
            )],
        );
        assert_eq!(lane_of(&feature), Lane::Servicing);
        let capability = tweak(
            "capability",
            vec![command("Add-WindowsCapability -Online -Name X")],
        );
        assert_eq!(lane_of(&capability), Lane::Servicing);
        let winget = tweak("winget", vec![command("winget install --id X")]);
        assert_eq!(lane_of(&winget), Lane::Servicing);
        let shell = tweak(
            "shell",
            vec![command(
                "Remove-Item -LiteralPath 'HKCU:\\Software\\X' -Recurse -Force",
            )],
        );
        assert_eq!(lane_of(&shell), Lane::Pool);
        let defender = tweak(
            "defender",
            vec![command(
                "$tp = $null\ntry { $tp = (Get-MpComputerStatus -ErrorAction Stop).IsTamperProtected } catch {}\nexit 0",
            )],
        );
        assert_eq!(lane_of(&defender), Lane::Servicing);
    }

    #[test]
    fn defender_tweaks_are_serialized_on_the_servicing_lane() {
        let backend = Arc::new(Fake::new(Duration::from_millis(20)));
        let script = "$tp = (Get-MpComputerStatus -ErrorAction Stop).IsTamperProtected";
        let packs = vec![pack(
            "p",
            vec![
                tweak("d0", vec![command(script)]),
                tweak("d1", vec![command(script)]),
                tweak("d2", vec![command(script)]),
            ],
        )];
        let targets = targets_of(&packs);
        let run = run_job(
            "defender-serial",
            &packs,
            &targets,
            Mode::Apply,
            4,
            backend.clone(),
            Arc::new(NoPost),
        );
        assert_eq!(run.summary.report().done, 3);
        assert_eq!(backend.peak(), 1);
    }

    #[test]
    fn shared_tree_prefixes_are_guarded() {
        let bags = oneway(tweak(
            "bags",
            vec![command(
                "Remove-Item -LiteralPath 'HKCU:\\Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\Shell\\Bags' -Recurse -Force",
            )],
        ));
        let group = tweak(
            "group",
            vec![command(
                "New-ItemProperty -LiteralPath 'HKCU:\\Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\Shell\\Bags\\AllFolders\\Shell' -Name GroupView -Value 0",
            )],
        );
        let other = tweak("other", vec![registry(r"HKLM\SOFTWARE\Other\Key", "V")]);
        let packs = vec![pack("p", vec![bags, group, other])];
        let targets = targets_of(&packs);
        let keys: BTreeMap<Target, Vec<String>> = guard_keys(&packs, &targets).into_iter().collect();
        assert_eq!(
            keys[&Target { pack: 0, tweak: 0 }],
            vec![String::from("hkcu\\software\\classes")]
        );
        assert_eq!(
            keys[&Target { pack: 0, tweak: 1 }],
            vec![String::from("hkcu\\software\\classes")]
        );
        assert!(keys[&Target { pack: 0, tweak: 2 }].is_empty());
    }

    #[test]
    fn shared_tree_prefixes_serialise() {
        let backend = Arc::new(Fake::new(Duration::from_millis(20)));
        let bags = oneway(tweak(
            "bags",
            vec![command(
                "Remove-Item -LiteralPath 'HKCU:\\Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\Shell\\Bags' -Recurse -Force",
            )],
        ));
        let group = tweak(
            "group",
            vec![command(
                "New-ItemProperty -LiteralPath 'HKCU:\\Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\Shell\\Bags\\AllFolders\\Shell' -Name GroupView -Value 0",
            )],
        );
        let packs = vec![pack("p", vec![bags, group])];
        let targets = targets_of(&packs);
        let run = run_job(
            "guarded",
            &packs,
            &targets,
            Mode::Apply,
            2,
            backend.clone(),
            Arc::new(NoPost),
        );
        assert_eq!(run.summary.report().done, 2);
        assert_eq!(backend.peak(), 1);
    }

    #[test]
    fn unrelated_tweaks_keep_running_in_parallel() {
        let backend = Arc::new(Fake::new(Duration::from_millis(20)));
        let tree = oneway(tweak(
            "tree",
            vec![command(
                "Remove-Item -LiteralPath 'HKLM:\\SOFTWARE\\Winforge\\Tree' -Recurse -Force",
            )],
        ));
        let first = tweak("a", vec![registry(r"HKCU\Software\Alpha\Key", "V")]);
        let second = tweak("b", vec![registry(r"HKCU\Software\Beta\Key", "V")]);
        let packs = vec![pack("p", vec![tree, first, second])];
        let targets = targets_of(&packs);
        run_job(
            "unrelated",
            &packs,
            &targets,
            Mode::Apply,
            3,
            backend.clone(),
            Arc::new(NoPost),
        );
        assert!(backend.peak() >= 2, "peak {}", backend.peak());
    }

    #[test]
    fn cancel_drops_queued_tweaks() {
        let backend = Arc::new(Fake::gated(Duration::from_millis(1)));
        let packs = vec![pack("p", registry_tweaks(4))];
        let targets = targets_of(&packs);
        let executor = start("cancel", &packs, 1, backend.clone(), Arc::new(NoPost));
        let job = executor.submit(Mode::Apply, &targets);
        loop {
            let event = executor.recv().expect("event");
            if matches!(event, Event::TweakStarted { target, .. } if target == targets[0]) {
                break;
            }
        }
        executor.cancel(job);
        backend.open();
        let mut cancelled = Vec::new();
        let mut started = Vec::new();
        let mut finished = false;
        while let Some(event) = executor.recv() {
            match event {
                Event::TweakCancelled { target, .. } => cancelled.push(target),
                Event::TweakStarted { target, .. } => started.push(target),
                Event::JobFinished { job: done, .. } if done == job => {
                    finished = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(finished);
        assert_eq!(cancelled, targets[1..].to_vec());
        assert_eq!(started, Vec::<Target>::new());
        executor.shutdown().unwrap();
    }

    #[test]
    fn queued_jobs_wait_for_the_running_one() {
        let backend = Arc::new(Fake::gated(Duration::from_millis(1)));
        let packs = vec![pack("p", registry_tweaks(2))];
        let targets = targets_of(&packs);
        let executor = start("queue", &packs, 1, backend.clone(), Arc::new(NoPost));
        let first = executor.submit(Mode::Apply, &targets);
        loop {
            let event = executor.recv().expect("event");
            if matches!(event, Event::TweakStarted { .. }) {
                break;
            }
        }
        let second = executor.submit(Mode::Apply, &targets);
        thread::sleep(Duration::from_millis(50));
        loop {
            match executor.try_recv() {
                Some(Event::TweakStarted { job, .. }) => {
                    assert_eq!(job, first, "second job started early");
                }
                Some(_) => {}
                None => break,
            }
        }
        backend.open();
        let mut order = Vec::new();
        while let Some(event) = executor.recv() {
            match event {
                Event::JobStarted { job } => order.push(job),
                Event::JobFinished { job, .. } if job == second => break,
                _ => {}
            }
        }
        assert_eq!(order, vec![second]);
        executor.shutdown().unwrap();
    }

    #[test]
    fn summary_orders_out_of_order_results() {
        let mut summary = Summary::new();
        for (tweak, failed) in [(2usize, true), (0, false), (1, true)] {
            summary.push(TweakResult {
                target: Target { pack: 0, tweak },
                pack: String::from("p"),
                tweak: format!("t{tweak}"),
                outcome: Outcome::Done,
                done: 1,
                skipped: 0,
                failed: usize::from(failed),
                failures: if failed {
                    vec![format!("p t{tweak}: desc: boom")]
                } else {
                    Vec::new()
                },
            });
        }
        assert_eq!(summary.packs(), vec![0]);
        let report = summary.pack_report(0);
        assert_eq!(report.done, 3);
        assert_eq!(report.failed, 2);
        assert_eq!(
            report.failures,
            vec![
                String::from("p t1: desc: boom"),
                String::from("p t2: desc: boom")
            ]
        );
        assert_eq!(summary.report(), report);
    }

    #[test]
    fn summary_keeps_packs_in_catalog_order() {
        let mut summary = Summary::new();
        for (pack, tweak) in [(2usize, 0usize), (0, 1), (1, 0), (0, 0)] {
            summary.push(TweakResult {
                target: Target { pack, tweak },
                pack: format!("p{pack}"),
                tweak: format!("t{tweak}"),
                outcome: Outcome::Done,
                done: 1,
                skipped: 0,
                failed: 0,
                failures: Vec::new(),
            });
        }
        assert_eq!(summary.packs(), vec![0, 1, 2]);
        assert_eq!(summary.pack_report(0).done, 2);
        assert_eq!(summary.report().done, 4);
    }

    #[test]
    fn capture_happens_once_and_wins() {
        let backend = Arc::new(Fake::new(Duration::from_millis(1)));
        let packs = vec![pack(
            "p",
            vec![tweak(
                "t",
                vec![registry(r"HKCU\Software\winforge-test\capture", "V")],
            )],
        )];
        let targets = targets_of(&packs);
        let path = unique("capture");
        let options = || Options {
            jobs: 1,
            journal: Some(path.clone()),
            backend: backend.clone(),
            post: Arc::new(NoPost),
            ..Options::default()
        };
        run(&packs, &targets, Mode::Apply, options()).unwrap();
        run(&packs, &targets, Mode::Apply, options()).unwrap();
        let entries = read_journal(&path);
        assert_eq!(entries.len(), 1);
        assert_eq!(backend.capture_calls.load(Ordering::SeqCst), 1);
        let entry = entries.values().next().unwrap();
        assert_eq!(entry.tweak, "t");
        assert_eq!(entry.state, State::Registry(RegistryState::Dword { data: 1 }));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn created_key_segments_are_recorded() {
        let backend = Arc::new(Fake::new(Duration::from_millis(1)));
        backend.capture_absent.store(true, Ordering::SeqCst);
        *lock(&backend.created) = Some(vec![String::from("winforge-test"), String::from("deep")]);
        let packs = vec![pack(
            "p",
            vec![tweak(
                "t",
                vec![registry(r"HKCU\Software\winforge-test\deep", "V")],
            )],
        )];
        let targets = targets_of(&packs);
        let path = unique("created");
        let options = Options {
            jobs: 1,
            journal: Some(path.clone()),
            backend,
            post: Arc::new(NoPost),
            ..Options::default()
        };
        run(&packs, &targets, Mode::Apply, options).unwrap();
        let entries = read_journal(&path);
        assert_eq!(
            entries.values().next().unwrap().state,
            State::Registry(RegistryState::Absent {
                key_existed: false,
                created: vec![String::from("winforge-test"), String::from("deep")],
            })
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reset_prefers_the_captured_state() {
        let backend = Arc::new(Fake::new(Duration::from_millis(1)));
        let packs = vec![pack(
            "p",
            vec![tweak(
                "t",
                vec![registry(r"HKCU\Software\winforge-test\reset", "V")],
            )],
        )];
        let targets = targets_of(&packs);
        let path = unique("reset");
        let options = || Options {
            jobs: 1,
            journal: Some(path.clone()),
            backend: backend.clone(),
            post: Arc::new(NoPost),
            ..Options::default()
        };
        run(&packs, &targets, Mode::Apply, options()).unwrap();
        let mut lines = Vec::new();
        let mut executor_lines = |event: Event| {
            if let Event::ActionDone { line, .. } = event {
                lines.push(line);
            }
        };
        let executor = Executor::start(Arc::new(packs.clone()), options()).unwrap();
        let job = executor.submit(Mode::Reset, &targets);
        while let Some(event) = executor.recv() {
            let finished = matches!(event, Event::JobFinished { job: done, .. } if done == job);
            executor_lines(event);
            if finished {
                break;
            }
        }
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("restored (captured) p t :: registry"), "{}", lines[0]);
        assert_eq!(lock(&backend.restores).len(), 1);
        assert!(lock(&backend.resets).is_empty());
        let mut lines = Vec::new();
        let job = executor.submit(Mode::Reset, &targets);
        while let Some(event) = executor.recv() {
            let finished = matches!(event, Event::JobFinished { job: done, .. } if done == job);
            if let Event::ActionDone { line, .. } = event {
                lines.push(line);
            }
            if finished {
                break;
            }
        }
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].starts_with("reset (catalog default) p t :: registry"),
            "{}",
            lines[0]
        );
        assert_eq!(lock(&backend.resets).len(), 1);
        executor.shutdown().unwrap();
        assert!(read_journal(&path).is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reset_drops_captured_entries_whose_target_vanished() {
        let backend = Arc::new(Fake::new(Duration::from_millis(1)));
        *lock(&backend.restore_outcome) = Some(Outcome::Skipped);
        let packs = vec![pack(
            "p",
            vec![tweak(
                "t",
                vec![registry(r"HKCU\Software\winforge-test\gone", "V")],
            )],
        )];
        let targets = targets_of(&packs);
        let path = unique("vanished");
        let options = || Options {
            jobs: 1,
            journal: Some(path.clone()),
            backend: backend.clone(),
            post: Arc::new(NoPost),
            ..Options::default()
        };
        run(&packs, &targets, Mode::Apply, options()).unwrap();
        assert_eq!(read_journal(&path).len(), 1);
        let mut lines = Vec::new();
        let executor = Executor::start(Arc::new(packs.clone()), options()).unwrap();
        let job = executor.submit(Mode::Reset, &targets);
        while let Some(event) = executor.recv() {
            let finished = matches!(event, Event::JobFinished { job: done, .. } if done == job);
            if let Event::ActionDone { line, .. } = event {
                lines.push(line);
            }
            if finished {
                break;
            }
        }
        executor.shutdown().unwrap();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("skipped p t :: registry"), "{}", lines[0]);
        assert!(read_journal(&path).is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reset_sweeps_created_keys_across_restored_entries() {
        let backend = Arc::new(Fake::new(Duration::from_millis(1)));
        backend.capture_absent.store(true, Ordering::SeqCst);
        *lock(&backend.created) = Some(vec![String::from("winforge-test"), String::from("deep")]);
        let packs = vec![pack(
            "p",
            vec![tweak(
                "t",
                vec![
                    registry(r"HKCU\Software\winforge-test\deep", "A"),
                    registry(r"HKCU\Software\winforge-test\deep", "B"),
                ],
            )],
        )];
        let targets = targets_of(&packs);
        let path = unique("sweep");
        let options = || Options {
            jobs: 1,
            journal: Some(path.clone()),
            backend: backend.clone(),
            post: Arc::new(NoPost),
            ..Options::default()
        };
        run(&packs, &targets, Mode::Apply, options()).unwrap();
        assert_eq!(read_journal(&path).len(), 2);
        run(&packs, &targets, Mode::Reset, options()).unwrap();
        assert!(read_journal(&path).is_empty());
        let swept = lock(&backend.swept);
        assert_eq!(swept.len(), 1);
        assert!(
            swept[0].contains(&String::from(r"HKCU\Software\winforge-test")),
            "{:?}",
            swept[0]
        );
        assert!(
            swept[0].contains(&String::from(r"HKCU\Software\winforge-test\deep")),
            "{:?}",
            swept[0]
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn oneway_tweaks_are_never_reset() {
        let backend = Arc::new(Fake::new(Duration::from_millis(1)));
        let packs = vec![pack(
            "p",
            vec![oneway(tweak(
                "t",
                vec![command("Remove-Item -LiteralPath 'HKCU:\\Software\\X' -Recurse")],
            ))],
        )];
        let targets = targets_of(&packs);
        let path = unique("oneway");
        let options = Options {
            jobs: 1,
            journal: Some(path.clone()),
            backend: backend.clone(),
            post: Arc::new(NoPost),
            ..Options::default()
        };
        let executor = Executor::start(Arc::new(packs), options).unwrap();
        let job = executor.submit(Mode::Reset, &targets);
        let mut result = None;
        while let Some(event) = executor.recv() {
            match event {
                Event::TweakFinished { result: done, .. } => result = Some(done),
                Event::JobFinished { job: done, .. } if done == job => break,
                _ => {}
            }
        }
        let result = result.expect("result");
        assert_eq!(result.skipped, 1);
        assert_eq!(result.outcome, Outcome::Skipped);
        assert_eq!(backend.cleanups.load(Ordering::SeqCst), 0);
        assert!(read_journal(&path).is_empty());
        executor.shutdown().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reset_of_appx_worker_tweak_cleans_leftovers() {
        let backend = Arc::new(Fake::new(Duration::from_millis(1)));
        let packs = vec![pack(
            "p",
            vec![oneway(tweak(
                "t",
                vec![command(
                    "$task = \"winforge-appx-coreai\"\nUnregister-ScheduledTask -TaskName $task",
                )],
            ))],
        )];
        let targets = targets_of(&packs);
        let path = unique("worker-cleanup");
        let options = Options {
            jobs: 1,
            journal: Some(path.clone()),
            backend: backend.clone(),
            post: Arc::new(NoPost),
            ..Options::default()
        };
        let executor = Executor::start(Arc::new(packs), options).unwrap();
        let job = executor.submit(Mode::Reset, &targets);
        while let Some(event) = executor.recv() {
            if matches!(event, Event::JobFinished { job: done, .. } if done == job) {
                break;
            }
        }
        assert_eq!(backend.cleanups.load(Ordering::SeqCst), 1);
        executor.shutdown().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn refresh_rule_matches_needs_and_shell_keys() {
        let mut explorer = tweak("explorer", vec![registry(r"HKCU\Software\X", "V")]);
        explorer.needs = Some(Needs::Explorer);
        let hidden = tweak("hidden", vec![registry(r"HKLM\SOFTWARE\X", "V")]);
        let adv = tweak(
            "adv",
            vec![registry(
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced",
                "V",
            )],
        );
        let theme = tweak(
            "theme",
            vec![registry(
                r"HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
                "V",
            )],
        );
        let command = tweak(
            "cmd",
            vec![command(
                "New-ItemProperty -Path 'HKCU:\\Control Panel\\Desktop' -Name X -Value 1",
            )],
        );
        let packs = vec![pack("p", vec![explorer, hidden, adv, theme, command])];
        assert!(needs_refresh(&packs, &[Target { pack: 0, tweak: 0 }]));
        assert!(!needs_refresh(&packs, &[Target { pack: 0, tweak: 1 }]));
        assert!(needs_refresh(&packs, &[Target { pack: 0, tweak: 2 }]));
        assert!(needs_refresh(&packs, &[Target { pack: 0, tweak: 3 }]));
        assert!(needs_refresh(&packs, &[Target { pack: 0, tweak: 4 }]));
        assert!(!needs_refresh(&packs, &[]));
        assert!(!hkcu_path_needs_refresh(
            r"HKLM\Software\Microsoft\Windows\CurrentVersion\Explorer"
        ));
        assert!(!script_needs_refresh("Get-Process explorer"));
        assert!(script_needs_refresh(
            "Write-Output 'HKCU:\\Software\\Classes\\Foo'"
        ));
    }

    #[test]
    fn post_step_skips_jobs_without_refresh_targets() {
        let backend = Arc::new(Fake::new(Duration::from_millis(1)));
        let post = Arc::new(Counting::new());
        let packs = vec![pack("p", registry_tweaks(2))];
        let targets = targets_of(&packs);
        let run = run_job(
            "post-none",
            &packs,
            &targets,
            Mode::Apply,
            2,
            backend,
            post.clone(),
        );
        assert_eq!(run.summary.report().done, 2);
        assert!(run.post.is_empty());
        assert_eq!(post.count(), 0);
    }

    #[test]
    fn post_step_runs_once_per_job() {
        let backend = Arc::new(Fake::new(Duration::from_millis(1)));
        let post = Arc::new(Counting::new());
        let mut items = registry_tweaks(6);
        for item in &mut items {
            item.needs = Some(Needs::Explorer);
        }
        let packs = vec![pack("p", items)];
        let targets = targets_of(&packs);
        let path = unique("post");
        let options = || Options {
            jobs: 4,
            journal: Some(path.clone()),
            backend: backend.clone(),
            post: post.clone(),
            ..Options::default()
        };
        let executor = Executor::start(Arc::new(packs.clone()), options()).unwrap();
        for _ in 0..2 {
            let job = executor.submit(Mode::Apply, &targets);
            let mut post_lines = Vec::new();
            while let Some(event) = executor.recv() {
                match event {
                    Event::JobFinished { job: done, post: lines } if done == job => {
                        post_lines = lines;
                        break;
                    }
                    _ => {}
                }
            }
            assert_eq!(post_lines.len(), 1);
            assert_eq!(post_lines[0].text, "refreshed");
        }
        assert_eq!(post.count(), 2);
        assert_eq!(lock(&post.calls)[0].len(), 6);
        executor.shutdown().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn post_step_is_skipped_when_the_job_changed_nothing() {
        let backend = Arc::new(Fake::new(Duration::from_millis(1)));
        let post = Arc::new(Counting::new());
        let packs = vec![pack(
            "p",
            vec![oneway(tweak(
                "t",
                vec![registry(r"HKCU\Software\winforge-test\oneway", "V")],
            ))],
        )];
        let targets = targets_of(&packs);
        let path = unique("post-skip");
        let options = Options {
            jobs: 1,
            journal: Some(path.clone()),
            backend,
            post: post.clone(),
            ..Options::default()
        };
        let executor = Executor::start(Arc::new(packs), options).unwrap();
        let job = executor.submit(Mode::Reset, &targets);
        let mut lines = None;
        while let Some(event) = executor.recv() {
            if let Event::JobFinished { job: done, post } = event
                && done == job
            {
                lines = Some(post);
                break;
            }
        }
        assert_eq!(lines.expect("finished"), Vec::new());
        assert_eq!(post.count(), 0);
        executor.shutdown().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn corrupt_journal_blocks_the_job() {
        let backend = Arc::new(Fake::new(Duration::from_millis(1)));
        let packs = vec![pack("p", registry_tweaks(1))];
        let targets = targets_of(&packs);
        let path = unique("corrupt");
        std::fs::write(&path, b"not a journal").unwrap();
        let options = Options {
            jobs: 1,
            journal: Some(path.clone()),
            backend,
            post: Arc::new(NoPost),
            ..Options::default()
        };
        let error = run(&packs, &targets, Mode::Apply, options).unwrap_err();
        assert!(error.contains("corrupt"), "{error}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn action_lines_carry_the_source_word() {
        let desc = String::from("registry HKCU\\Software\\X\\V");
        assert_eq!(
            action_line(Mode::Apply, Source::Catalog, "p", "t", &desc, &Outcome::Done),
            "applied p t :: registry HKCU\\Software\\X\\V"
        );
        assert_eq!(
            action_line(Mode::Reset, Source::Captured, "p", "t", &desc, &Outcome::Done),
            "restored (captured) p t :: registry HKCU\\Software\\X\\V"
        );
        assert_eq!(
            action_line(Mode::Reset, Source::Catalog, "p", "t", &desc, &Outcome::Done),
            "reset (catalog default) p t :: registry HKCU\\Software\\X\\V"
        );
        assert_eq!(
            action_line(Mode::Apply, Source::Catalog, "p", "t", &desc, &Outcome::Skipped),
            "skipped p t :: registry HKCU\\Software\\X\\V (target absent)"
        );
        assert_eq!(
            action_line(
                Mode::Apply,
                Source::Catalog,
                "p",
                "t",
                &desc,
                &Outcome::Failed(String::from("boom"))
            ),
            "failed p t :: registry HKCU\\Software\\X\\V: boom"
        );
    }

    #[test]
    fn delete_payloads_skip_key_creation() {
        let mut action = registry(r"HKCU\Software\X", "V");
        assert!(needs_key(&action));
        if let Action::Registry(record) = &mut action {
            record.apply = Value::Delete(crate::schema::DeleteWord { delete: true });
        }
        assert!(!needs_key(&action));
    }

    #[test]
    fn prefix_of_normalises_paths() {
        assert_eq!(
            prefix_of(r"HKCU\Software\Classes\Local Settings\X"),
            Some(String::from("hkcu\\software\\classes"))
        );
        assert_eq!(
            prefix_of(r"HKLM:\SOFTWARE\Winforge"),
            Some(String::from("hklm\\software\\winforge"))
        );
        assert_eq!(prefix_of(r"HKLM"), Some(String::from("hklm")));
        assert_eq!(prefix_of(""), None);
    }

    #[test]
    fn script_paths_are_extracted() {
        assert_eq!(
            script_prefixes("New-Item -Path 'HKCU:\\Software\\Classes\\Foo' -Force"),
            vec![String::from("hkcu\\software\\classes")]
        );
        assert_eq!(
            script_prefixes("foreach ($p in @('HKCU:\\Software\\A\\B', 'HKLM:\\SOFTWARE\\C')) {}"),
            vec![
                String::from("hkcu\\software\\a"),
                String::from("hklm\\software\\c")
            ]
        );
        assert!(script_prefixes("Get-Process explorer").is_empty());
    }

    #[derive(Default)]
    struct ElevationCounts {
        acquired: AtomicUsize,
        released: AtomicUsize,
        active: AtomicUsize,
        fail: AtomicBool,
    }

    struct FakeElevator {
        counts: Arc<ElevationCounts>,
    }

    struct FakeElevationGuard {
        counts: Arc<ElevationCounts>,
    }

    impl ElevationGuard for FakeElevationGuard {}

    impl Drop for FakeElevationGuard {
        fn drop(&mut self) {
            self.counts.released.fetch_add(1, Ordering::SeqCst);
            self.counts.active.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl Elevator for FakeElevator {
        fn acquire(&self, _kind: Elevation) -> Result<Box<dyn ElevationGuard>, String> {
            self.counts.acquired.fetch_add(1, Ordering::SeqCst);
            if self.counts.fail.load(Ordering::SeqCst) {
                return Err(String::from("no TrustedInstaller"));
            }
            self.counts.active.fetch_add(1, Ordering::SeqCst);
            return Ok(Box::new(FakeElevationGuard {
                counts: Arc::clone(&self.counts),
            }));
        }
    }

    struct ProbeBackend {
        counts: Arc<ElevationCounts>,
        capture_active: Mutex<usize>,
        apply_active: Mutex<usize>,
        reset_active: Mutex<usize>,
        captures: AtomicUsize,
        applies: AtomicUsize,
        resets: AtomicUsize,
        fail_capture: bool,
        fail_apply: bool,
        fail_reset: bool,
    }

    impl ProbeBackend {
        fn new(
            counts: Arc<ElevationCounts>,
            fail_capture: bool,
            fail_apply: bool,
            fail_reset: bool,
        ) -> ProbeBackend {
            return ProbeBackend {
                counts,
                capture_active: Mutex::new(0),
                apply_active: Mutex::new(0),
                reset_active: Mutex::new(0),
                captures: AtomicUsize::new(0),
                applies: AtomicUsize::new(0),
                resets: AtomicUsize::new(0),
                fail_capture,
                fail_apply,
                fail_reset,
            };
        }

        fn active(&self) -> usize {
            return self.counts.active.load(Ordering::SeqCst);
        }
    }

    impl Backend for ProbeBackend {
        fn capture(&self, _action: &Action) -> Result<Option<State>, String> {
            self.captures.fetch_add(1, Ordering::SeqCst);
            *lock(&self.capture_active) = self.active();
            if self.fail_capture {
                return Err(String::from("capture denied"));
            }
            return Ok(Some(State::Registry(RegistryState::Absent {
                key_existed: true,
                created: Vec::new(),
            })));
        }

        fn ensure_target(&self, _action: &Action) -> Result<Option<Vec<String>>, String> {
            return Ok(None);
        }

        fn apply(&self, _action: &Action) -> Outcome {
            self.applies.fetch_add(1, Ordering::SeqCst);
            *lock(&self.apply_active) = self.active();
            if self.fail_apply {
                return Outcome::Failed(String::from("boom"));
            }
            return Outcome::Done;
        }

        fn reset(&self, _action: &Action) -> Outcome {
            self.resets.fetch_add(1, Ordering::SeqCst);
            *lock(&self.reset_active) = self.active();
            if self.fail_reset {
                return Outcome::Failed(String::from("reset boom"));
            }
            return Outcome::Done;
        }

        fn restore(&self, _action: &Action, _state: &State) -> Option<Outcome> {
            return Some(Outcome::Done);
        }

        fn sweep_created(&self, _paths: &[String]) -> Vec<String> {
            return Vec::new();
        }
    }

    fn probe_options(
        tag: &str,
        counts: Arc<ElevationCounts>,
        backend: Arc<dyn Backend>,
    ) -> (Options, PathBuf) {
        let path = unique(tag);
        let options = Options {
            jobs: 1,
            journal: Some(path.clone()),
            user_journal: None,
            elevated: None,
            backend,
            post: Arc::new(NoPost),
            elevation: Arc::new(FakeElevator {
                counts: Arc::clone(&counts),
            }),
        };
        return (options, path);
    }

    #[test]
    fn elevation_guard_wraps_capture_and_reverts_after_failure() {
        let counts = Arc::new(ElevationCounts::default());
        let backend = Arc::new(ProbeBackend::new(Arc::clone(&counts), false, true, false));
        let packs = vec![pack(
            "p",
            vec![tweak(
                "t",
                vec![elevated_registry(r"HKCU\Software\winforge-test\elevated", "V")],
            )],
        )];
        let targets = targets_of(&packs);
        let (options, path) = probe_options(
            "elev-guard",
            Arc::clone(&counts),
            backend.clone() as Arc<dyn Backend>,
        );
        let run = run(&packs, &targets, Mode::Apply, options).unwrap();
        let report = run.summary.report();
        assert_eq!(report.failed, 1);
        assert!(report.failures[0].contains("boom"), "{:?}", report.failures);
        assert_eq!(counts.acquired.load(Ordering::SeqCst), 1);
        assert_eq!(counts.released.load(Ordering::SeqCst), 1);
        assert_eq!(counts.active.load(Ordering::SeqCst), 0);
        assert_eq!(backend.captures.load(Ordering::SeqCst), 1);
        assert_eq!(backend.applies.load(Ordering::SeqCst), 1);
        assert_eq!(*lock(&backend.capture_active), 1);
        assert_eq!(*lock(&backend.apply_active), 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn elevation_guard_reverts_after_capture_error_and_apply_failure() {
        let counts = Arc::new(ElevationCounts::default());
        let backend = Arc::new(ProbeBackend::new(Arc::clone(&counts), true, true, false));
        let packs = vec![pack(
            "p",
            vec![tweak(
                "t",
                vec![elevated_registry(r"HKCU\Software\winforge-test\elevated", "V")],
            )],
        )];
        let targets = targets_of(&packs);
        let (options, path) = probe_options(
            "elev-capture-err",
            Arc::clone(&counts),
            backend.clone() as Arc<dyn Backend>,
        );
        let run = run(&packs, &targets, Mode::Apply, options).unwrap();
        assert_eq!(run.summary.report().failed, 1);
        assert_eq!(counts.acquired.load(Ordering::SeqCst), 1);
        assert_eq!(counts.released.load(Ordering::SeqCst), 1);
        assert_eq!(counts.active.load(Ordering::SeqCst), 0);
        assert_eq!(backend.captures.load(Ordering::SeqCst), 1);
        assert_eq!(backend.applies.load(Ordering::SeqCst), 1);
        assert_eq!(*lock(&backend.capture_active), 1);
        assert_eq!(*lock(&backend.apply_active), 1);
        assert!(read_journal(&path).is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn elevation_failure_fails_the_action_without_running_it() {
        let counts = Arc::new(ElevationCounts {
            fail: AtomicBool::new(true),
            ..ElevationCounts::default()
        });
        let backend = Arc::new(ProbeBackend::new(Arc::clone(&counts), false, false, false));
        let packs = vec![pack(
            "p",
            vec![tweak(
                "t",
                vec![elevated_registry(r"HKCU\Software\winforge-test\elevated", "V")],
            )],
        )];
        let targets = targets_of(&packs);
        let (options, path) = probe_options(
            "elev-fail",
            Arc::clone(&counts),
            backend.clone() as Arc<dyn Backend>,
        );
        let run = run(&packs, &targets, Mode::Apply, options).unwrap();
        let report = run.summary.report();
        assert_eq!(report.failed, 1);
        assert!(
            report.failures[0].contains("no TrustedInstaller"),
            "{:?}",
            report.failures
        );
        assert_eq!(counts.acquired.load(Ordering::SeqCst), 1);
        assert_eq!(counts.released.load(Ordering::SeqCst), 0);
        assert_eq!(counts.active.load(Ordering::SeqCst), 0);
        assert_eq!(backend.captures.load(Ordering::SeqCst), 0);
        assert_eq!(backend.applies.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn elevation_guard_reverts_after_reset_failure() {
        let counts = Arc::new(ElevationCounts::default());
        let backend = Arc::new(ProbeBackend::new(Arc::clone(&counts), false, false, true));
        let packs = vec![pack(
            "p",
            vec![tweak(
                "t",
                vec![elevated_registry(r"HKCU\Software\winforge-test\elevated", "V")],
            )],
        )];
        let targets = targets_of(&packs);
        let (options, path) = probe_options(
            "elev-reset",
            Arc::clone(&counts),
            backend.clone() as Arc<dyn Backend>,
        );
        let run = run(&packs, &targets, Mode::Reset, options).unwrap();
        let report = run.summary.report();
        assert_eq!(report.failed, 1);
        assert!(
            report.failures[0].contains("reset boom"),
            "{:?}",
            report.failures
        );
        assert_eq!(counts.acquired.load(Ordering::SeqCst), 1);
        assert_eq!(counts.released.load(Ordering::SeqCst), 1);
        assert_eq!(counts.active.load(Ordering::SeqCst), 0);
        assert_eq!(backend.resets.load(Ordering::SeqCst), 1);
        assert_eq!(*lock(&backend.reset_active), 1);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn plain_actions_do_not_acquire_elevation() {
        let counts = Arc::new(ElevationCounts::default());
        let backend = Arc::new(ProbeBackend::new(Arc::clone(&counts), false, false, false));
        let packs = vec![pack(
            "p",
            vec![tweak(
                "t",
                vec![registry(r"HKCU\Software\winforge-test\plain", "V")],
            )],
        )];
        let targets = targets_of(&packs);
        let (options, path) = probe_options(
            "elev-none",
            Arc::clone(&counts),
            backend.clone() as Arc<dyn Backend>,
        );
        let run = run(&packs, &targets, Mode::Apply, options).unwrap();
        assert_eq!(run.summary.report().done, 1);
        assert_eq!(counts.acquired.load(Ordering::SeqCst), 0);
        assert_eq!(counts.released.load(Ordering::SeqCst), 0);
        assert_eq!(backend.applies.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_file(&path);
    }

    struct BlockingBackend {
        log: Mutex<Vec<String>>,
        release: Mutex<bool>,
        cv: Condvar,
        block: String,
    }

    impl BlockingBackend {
        fn new(block: &str) -> BlockingBackend {
            return BlockingBackend {
                log: Mutex::new(Vec::new()),
                release: Mutex::new(false),
                cv: Condvar::new(),
                block: block.to_owned(),
            };
        }

        fn release(&self) {
            *lock(&self.release) = true;
            self.cv.notify_all();
        }

        fn lines(&self) -> Vec<String> {
            return lock(&self.log).clone();
        }

        fn label(action: &Action) -> &'static str {
            return match action {
                Action::Command(_) => "owner",
                _ => "guarded",
            };
        }

        fn run(&self, verb: &str, action: &Action) -> Outcome {
            let label = Self::label(action);
            lock(&self.log).push(format!("{verb} start {label}"));
            if label == self.block {
                let mut release = lock(&self.release);
                while !*release {
                    release = self.cv.wait(release).unwrap_or_else(|err| err.into_inner());
                }
            }
            lock(&self.log).push(format!("{verb} end {label}"));
            return Outcome::Done;
        }
    }

    impl Backend for BlockingBackend {
        fn capture(&self, _action: &Action) -> Result<Option<State>, String> {
            return Ok(None);
        }

        fn ensure_target(&self, _action: &Action) -> Result<Option<Vec<String>>, String> {
            return Ok(None);
        }

        fn apply(&self, action: &Action) -> Outcome {
            return self.run("apply", action);
        }

        fn reset(&self, action: &Action) -> Outcome {
            return self.run("reset", action);
        }

        fn restore(&self, _action: &Action, _state: &State) -> Option<Outcome> {
            return Some(Outcome::Done);
        }

        fn sweep_created(&self, _paths: &[String]) -> Vec<String> {
            return Vec::new();
        }
    }

    fn bags_tweaks(reset: bool) -> Vec<Tweak> {
        let wipe = r"Remove-Item -LiteralPath 'HKCU:\Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\Bags' -Recurse -Force";
        let group = tweak(
            "group",
            vec![registry(
                r"HKCU\Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\Bags\AllFolders\Shell",
                "GroupView",
            )],
        );
        let owner = tweak(
            "bags",
            vec![if reset {
                command_with_reset(wipe, wipe)
            } else {
                command(wipe)
            }],
        );
        return vec![group, owner];
    }

    #[test]
    fn plan_units_orders_exclusive_owners_first_and_reverses_on_reset() {
        let packs = vec![pack(
            "p",
            vec![
                bags_tweaks(false)[0].clone(),
                oneway(bags_tweaks(false)[1].clone()),
                tweak("other", vec![registry(r"HKLM\SOFTWARE\Other\Key", "V")]),
            ],
        )];
        let targets = targets_of(&packs);
        let (ordered, wait_for) = plan_units(&packs, &targets, Mode::Apply);
        assert_eq!(
            ordered,
            vec![targets[1], targets[0], targets[2]],
            "{ordered:?}"
        );
        assert_eq!(wait_for.get(&targets[0]), Some(&vec![targets[1]]));
        assert!(wait_for.get(&targets[1]).is_none_or(|list| list.is_empty()));
        assert!(wait_for.get(&targets[2]).is_none_or(|list| list.is_empty()));
        let (ordered, wait_for) = plan_units(&packs, &targets, Mode::Reset);
        assert_eq!(
            ordered,
            vec![targets[0], targets[2], targets[1]],
            "{ordered:?}"
        );
        assert_eq!(wait_for.get(&targets[1]), Some(&vec![targets[0]]));
        assert!(wait_for.get(&targets[0]).is_none_or(|list| list.is_empty()));
        assert!(wait_for.get(&targets[2]).is_none_or(|list| list.is_empty()));
    }

    #[test]
    fn plan_units_makes_safeboot_wait_for_servicing_targets() {
        let packs = vec![pack(
            "p",
            vec![
                tweak(
                    "safeboot",
                    vec![command("bcdedit.exe /set {current} safeboot minimal")],
                ),
                tweak(
                    "feature",
                    vec![command("Remove-WindowsCapability -Online -Name X")],
                ),
                tweak("other", vec![registry(r"HKCU\Software\Other\Key", "V")]),
            ],
        )];
        let targets = targets_of(&packs);
        let (_, wait_for) = plan_units(&packs, &targets, Mode::Apply);
        assert_eq!(wait_for.get(&targets[0]), Some(&vec![targets[1]]));
        assert!(wait_for.get(&targets[1]).is_none_or(|list| list.is_empty()));
        assert!(wait_for.get(&targets[2]).is_none_or(|list| list.is_empty()));
        let (_, wait_for) = plan_units(&packs, &targets, Mode::Reset);
        assert!(wait_for.get(&targets[0]).is_none_or(|list| list.is_empty()));
    }

    #[test]
    fn plan_units_breaks_safeboot_servicing_wait_cycles() {
        let safeboot = tweak(
            "safeboot",
            vec![command(
                "Remove-Item -LiteralPath 'HKLM:\\SOFTWARE\\Microsoft\\X' -Recurse -Force\nbcdedit.exe /set {current} safeboot minimal",
            )],
        );
        let servicing = tweak(
            "servicing",
            vec![
                command("Remove-WindowsCapability -Online -Name X"),
                registry(r"HKLM\SOFTWARE\Microsoft\Windows\X", "V"),
            ],
        );
        let packs = vec![pack("p", vec![safeboot, servicing])];
        let targets = targets_of(&packs);
        let (_, wait_for) = plan_units(&packs, &targets, Mode::Apply);
        assert_eq!(wait_for.get(&targets[0]), Some(&vec![targets[1]]));
        assert!(wait_for.get(&targets[1]).is_none_or(|list| list.is_empty()));
    }

    #[test]
    fn safeboot_tweak_waits_for_servicing_tweak_in_same_job() {
        let backend = Arc::new(Fake::new(Duration::from_millis(20)));
        let packs = vec![pack(
            "p",
            vec![
                tweak(
                    "safeboot",
                    vec![command("bcdedit.exe /set {current} safeboot minimal")],
                ),
                tweak(
                    "feature",
                    vec![command("Remove-WindowsCapability -Online -Name X")],
                ),
            ],
        )];
        let targets = targets_of(&packs);
        let path = unique("safeboot-order");
        let options = Options {
            jobs: 4,
            journal: Some(path.clone()),
            backend: backend.clone() as Arc<dyn Backend>,
            post: Arc::new(NoPost),
            ..Options::default()
        };
        let run = run(&packs, &targets, Mode::Apply, options).unwrap();
        assert_eq!(run.summary.report().done, 2);
        let log = lock(&backend.log).clone();
        let servicing_at = log
            .iter()
            .position(|line| line.contains("Remove-WindowsCapability"))
            .unwrap();
        let safeboot_at = log
            .iter()
            .position(|line| line.contains("bcdedit.exe"))
            .unwrap();
        assert!(servicing_at < safeboot_at, "{log:?}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn exclusive_owner_finishes_before_guarded_tweak_starts() {
        let backend = Arc::new(BlockingBackend::new("owner"));
        let packs = vec![pack("p", bags_tweaks(false))];
        let targets = targets_of(&packs);
        let path = unique("owner-first");
        let options = Options {
            jobs: 2,
            journal: Some(path.clone()),
            backend: backend.clone() as Arc<dyn Backend>,
            post: Arc::new(NoPost),
            ..Options::default()
        };
        let executor = Executor::start(Arc::new(packs), options).unwrap();
        let job = executor.submit(Mode::Apply, &targets);
        loop {
            if backend.lines().iter().any(|line| line == "apply start owner") {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(50));
        assert_eq!(backend.lines(), vec![String::from("apply start owner")]);
        backend.release();
        while let Some(event) = executor.recv() {
            if matches!(event, Event::JobFinished { job: done, .. } if done == job) {
                break;
            }
        }
        assert_eq!(
            backend.lines(),
            vec![
                String::from("apply start owner"),
                String::from("apply end owner"),
                String::from("apply start guarded"),
                String::from("apply end guarded"),
            ]
        );
        executor.shutdown().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn guarded_tweak_finishes_before_exclusive_owner_reset() {
        let backend = Arc::new(BlockingBackend::new("guarded"));
        let packs = vec![pack("p", bags_tweaks(true))];
        let targets = targets_of(&packs);
        let path = unique("guard-first-reset");
        let options = Options {
            jobs: 2,
            journal: Some(path.clone()),
            backend: backend.clone() as Arc<dyn Backend>,
            post: Arc::new(NoPost),
            ..Options::default()
        };
        let executor = Executor::start(Arc::new(packs), options).unwrap();
        let job = executor.submit(Mode::Reset, &targets);
        loop {
            if backend
                .lines()
                .iter()
                .any(|line| line == "reset start guarded")
            {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(50));
        assert_eq!(backend.lines(), vec![String::from("reset start guarded")]);
        backend.release();
        while let Some(event) = executor.recv() {
            if matches!(event, Event::JobFinished { job: done, .. } if done == job) {
                break;
            }
        }
        assert_eq!(
            backend.lines(),
            vec![
                String::from("reset start guarded"),
                String::from("reset end guarded"),
                String::from("reset start owner"),
                String::from("reset end owner"),
            ]
        );
        executor.shutdown().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn app_jobs_run_on_the_servicing_lane() {
        let backend = Arc::new(Fake::new(Duration::from_millis(1)));
        let packs = vec![pack("p", registry_tweaks(1))];
        let path = unique("apps");
        let options = Options {
            jobs: 1,
            journal: Some(path.clone()),
            backend,
            post: Arc::new(NoPost),
            ..Options::default()
        };
        let executor = Executor::start(Arc::new(packs), options).unwrap();
        let job = executor.submit_apps(&[]);
        let mut finished = false;
        while let Some(event) = executor.recv() {
            if let Event::JobFinished { job: done, .. } = event
                && done == job
            {
                finished = true;
                break;
            }
        }
        assert!(finished);
        executor.shutdown().unwrap();
        let _ = std::fs::remove_file(&path);
    }
}

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use log::Level;

use crate::action::{self, Outcome};
use crate::elevation::Elevator;
use crate::executor::backend::{Backend, Post, ResetItem};
use crate::executor::plan::{
    find_tweak, guard_keys, lane_of, needs_key, needs_refresh, plan_units, uses_appx_worker,
};
use crate::executor::store::{Held, Locks, Store};
use crate::executor::{AppOp, Event, JobId, Lane, Mode, Target, TweakResult, lock};
use crate::journal::{self, State};
use crate::schema::{Action, AppSource, Pack, Tweak};
use crate::sys;
use crate::winget::{self, OpResult};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Source {
    Catalog,
    Captured,
}

pub(super) struct JobMeta {
    mode: Mode,
    targets: Vec<Target>,
    pending: usize,
    started: bool,
    counts: BTreeMap<usize, (usize, usize, usize)>,
    created: Vec<String>,
    restored: BTreeSet<String>,
}

pub(super) struct Sched {
    pub(super) units: VecDeque<Unit>,
    pub(super) jobs: BTreeMap<JobId, JobMeta>,
    pub(super) seq: JobId,
    pub(super) shutdown: bool,
    pub(super) cancelled: BTreeSet<JobId>,
}

pub(super) enum Unit {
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
            Unit::Tweak { job, .. } | Unit::App { job, .. } => *job,
        };
    }
}

pub(super) struct Shared {
    pub(super) state: Mutex<Sched>,
    pub(super) ready: Condvar,
    pub(super) packs: Arc<Vec<Pack>>,
    pub(super) store: Arc<Store>,
    pub(super) backend: Arc<dyn Backend>,
    pub(super) post: Arc<dyn Post>,
    pub(super) elevation: Arc<dyn Elevator>,
    pub(super) tx: Sender<Event>,
    pub(super) locks: Locks,
    pub(super) finished: Mutex<BTreeSet<(JobId, Target)>>,
    pub(super) finished_cv: Condvar,
}

pub(super) fn action_line(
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
            (Mode::Reset | Mode::Rollback, Source::Captured) => {
                format!("restored (captured) {pack} {tweak} :: {desc}")
            }
            (Mode::Reset | Mode::Rollback, Source::Catalog) => {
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

pub(super) fn send(tx: &Sender<Event>, event: Event) {
    let _ = tx.send(event);
}

pub(super) fn submit_tweaks(shared: &Shared, mode: Mode, targets: &[Target]) -> JobId {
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
                    restored: BTreeSet::new(),
                },
            );
        }
        job
    };
    send(&shared.tx, Event::JobQueued { job, mode });
    for pack in involved(&valid) {
        if let Some(entry) = shared.packs.get(pack) {
            log::info!(target: "executor", "== {} {} begin", mode.verb(), entry.meta.id);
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

pub(super) fn submit_apps(shared: &Shared, ops: &[AppOp]) -> JobId {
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
                    restored: BTreeSet::new(),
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

pub(super) fn cancel_job(shared: &Shared, job: JobId) {
    let mut dropped = Vec::new();
    let mut finished = None;
    {
        let mut state = lock(&shared.state);
        if !state.jobs.contains_key(&job) {
            return;
        }
        state.cancelled.insert(job);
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
        log_cancelled(shared, &unit);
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

pub(super) fn log_cancelled(shared: &Shared, unit: &Unit) {
    match unit {
        Unit::Tweak { target, mode, .. } => log_cancelled_tweak(shared, *target, *mode),
        Unit::App { op, .. } => {
            log::info!(target: "apps", "cancelled {} {}", op.task.verb(), op.app.id);
        }
    }
}

fn log_cancelled_tweak(shared: &Shared, target: Target, mode: Mode) {
    if let Some(tweak) = find_tweak(&shared.packs, target) {
        log::info!(target: "executor", "cancelled {} {}", mode.verb(), tweak.id);
    }
}

fn did_work(meta: &JobMeta) -> bool {
    return meta.counts.values().any(|counts| counts.0 > 0);
}

fn finish_job(shared: &Shared, job: JobId, meta: &JobMeta) {
    if meta.mode != Mode::Apply && !meta.created.is_empty() {
        for path in shared.backend.sweep_created(&meta.created) {
            log::info!(target: "executor", "removed empty registry key {path}");
        }
    }
    for (pack, counts) in &meta.counts {
        let Some(entry) = shared.packs.get(*pack) else {
            continue;
        };
        let level = if counts.2 > 0 {
            Level::Error
        } else {
            Level::Info
        };
        log::log!(
            target: "executor",
            level,
            "== {} {} done: {} done, {} skipped, {} failed",
            meta.mode.verb(),
            entry.meta.id,
            counts.0,
            counts.1,
            counts.2
        );
    }
    let mut post = if meta.targets.is_empty()
        || !did_work(meta)
        || !needs_refresh(&shared.packs, &meta.targets)
    {
        Vec::new()
    } else {
        shared.post.run(meta.mode, &meta.targets)
    };
    let tweaks: Vec<&str> = meta
        .targets
        .iter()
        .filter_map(|target| find_tweak(&shared.packs, *target))
        .map(|tweak| tweak.id.as_str())
        .collect();
    post.extend(shared.backend.restart_notes(meta.mode, &tweaks));
    send(&shared.tx, Event::JobFinished { job, post });
}

pub(super) fn worker(shared: &Shared, lane: Lane) {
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
                let _held = hold_turn(shared, job, &keys, &wait_for);
                if stopped(shared, job) {
                    log_cancelled_tweak(shared, target, mode);
                    send(&shared.tx, Event::TweakCancelled { job, target });
                } else {
                    run_tweak(shared, job, target, mode);
                }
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
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
}

fn hold_turn<'a>(
    shared: &'a Shared,
    job: JobId,
    keys: &'a [String],
    wait_for: &[Target],
) -> Held<'a> {
    wait_for_owners(shared, job, wait_for);
    return shared.locks.hold(keys);
}

fn stopped(shared: &Shared, job: JobId) -> bool {
    let state = lock(&shared.state);
    return state.shutdown || state.cancelled.contains(&job);
}

pub(super) fn mark_finished(shared: &Shared, job: JobId, target: Target) {
    let inserted = lock(&shared.finished).insert((job, target));
    if inserted {
        shared.finished_cv.notify_all();
    }
}

struct TweakRun<'a> {
    shared: &'a Shared,
    job: JobId,
    target: Target,
    mode: Mode,
    pack: &'a Pack,
    tweak: &'a Tweak,
    result: TweakResult,
    created: Vec<String>,
}

impl TweakRun<'_> {
    fn send_action(&self, index: usize, outcome: Outcome, line: String) {
        send(
            &self.shared.tx,
            Event::ActionDone {
                job: self.job,
                target: self.target,
                index,
                outcome,
                line,
            },
        );
    }

    fn record(&mut self, index: usize, outcome: Outcome, source: Source, elapsed: Duration) {
        let desc = action::describe(&self.tweak.action[index]);
        let pack = &self.pack.meta.id;
        let line = action_line(self.mode, source, pack, &self.tweak.id, &desc, &outcome);
        let line = log_timed(&outcome, &line, elapsed);
        record_outcome(&mut self.result, pack, &self.tweak.id, &desc, &outcome);
        self.send_action(index, outcome, line);
    }

    fn skip_oneway(&mut self) {
        if uses_appx_worker(self.tweak) {
            for line in self.shared.backend.cleanup_worker_leftovers() {
                log::info!("{line}");
            }
        }
        for (index, action) in self.tweak.action.iter().enumerate() {
            let line = format!(
                "skipped {} {} :: {} (oneway)",
                self.pack.meta.id,
                self.tweak.id,
                action::describe(action)
            );
            log::info!("{line}");
            self.result.skipped += 1;
            self.send_action(index, Outcome::Skipped, line);
        }
    }

    fn keep_reason(&self, index: usize) -> Option<&'static str> {
        if self.mode != Mode::Rollback || matches!(self.tweak.action[index], Action::File(_)) {
            return None;
        }
        let store = &self.shared.store;
        let state = store
            .action_key(self.tweak, index)
            .and_then(|key| store.state(&key));
        return match state {
            None => Some("nothing saved"),
            Some(State::Command(state)) if state.applied => Some("already on before winforge"),
            Some(_) => None,
        };
    }

    fn keep(&mut self, index: usize, reason: &str) {
        let line = format!(
            "skipped {} {} :: {} ({reason})",
            self.pack.meta.id,
            self.tweak.id,
            action::describe(&self.tweak.action[index])
        );
        log::info!("{line}");
        if let Some(key) = self.shared.store.action_key(self.tweak, index) {
            self.shared.store.restored(&key);
        }
        self.result.skipped += 1;
        self.send_action(index, Outcome::Skipped, line);
    }

    fn run_actions(&mut self) {
        let actions = &self.tweak.action;
        let mut index = 0usize;
        while index < actions.len() {
            if let Some(reason) = self.keep_reason(index) {
                self.keep(index, reason);
                index += 1;
                continue;
            }
            let Some(is_task) = batch_kind(&actions[index], self.mode) else {
                self.run_single(index);
                index += 1;
                continue;
            };
            let end = (index + 1..actions.len())
                .find(|at| {
                    batch_kind(&actions[*at], self.mode) != Some(is_task)
                        || self.keep_reason(*at).is_some()
                })
                .unwrap_or(actions.len());
            self.run_batch(index, &actions[index..end], is_task);
            index = end;
        }
    }

    fn run_single(&mut self, index: usize) {
        let started = Instant::now();
        let (outcome, source, created) =
            run_action(self.shared, self.job, self.mode, self.tweak, index);
        let elapsed = started.elapsed();
        self.created.extend(created);
        self.record(index, outcome, source, elapsed);
    }

    fn run_batch(&mut self, first: usize, actions: &[Action], is_task: bool) {
        let started = Instant::now();
        if is_task && self.mode == Mode::Apply {
            self.capture_batch(actions);
        }
        let outcomes = if is_task && self.mode != Mode::Apply {
            self.reset_batch(actions)
        } else {
            self.shared
                .backend
                .apply_batch(actions)
                .into_iter()
                .map(|outcome| (outcome, Source::Catalog))
                .collect()
        };
        let elapsed = started.elapsed();
        for (offset, (_, (outcome, source))) in actions.iter().zip(outcomes).enumerate() {
            self.record(first + offset, outcome, source, elapsed);
        }
    }

    fn capture_batch(&self, actions: &[Action]) {
        let results = self.shared.backend.capture_batch(actions);
        for (action, result) in actions.iter().zip(results) {
            if let Some(key) = self.shared.store.key(action)
                && !self.shared.store.contains(&key)
            {
                record_capture(self.shared, self.tweak, action, &key, result);
            }
        }
    }

    fn reset_batch(&mut self, actions: &[Action]) -> Vec<(Outcome, Source)> {
        let store = &self.shared.store;
        let items = actions
            .iter()
            .map(|action| ResetItem {
                action: action.clone(),
                state: store.key(action).and_then(|key| store.state(&key)),
            })
            .collect::<Vec<ResetItem>>();
        let results = self.shared.backend.reset_batch(&items);
        let mut outcomes = Vec::with_capacity(results.len());
        for (item, (outcome, captured)) in items.iter().zip(results) {
            if captured
                && matches!(outcome, Outcome::Done | Outcome::Skipped)
                && let Some(key) = store.key(&item.action)
            {
                if let Some(state) = &item.state {
                    self.created
                        .extend(journal::created_key_paths(&item.action, state));
                }
                store.restored(&key);
            }
            let source = if captured {
                Source::Captured
            } else {
                Source::Catalog
            };
            outcomes.push((outcome, source));
        }
        return outcomes;
    }

    fn finish(mut self) {
        if self.mode == Mode::Apply
            && self.result.done > 0
            && let Err(err) = self.shared.store.sync()
        {
            let line = format!(
                "{} {}: applied, but undo information couldn't be saved: {err}",
                self.pack.meta.id, self.tweak.id
            );
            log::error!("{line}");
            self.result.failed += 1;
            self.result.failures.push(line);
        }
        self.result.outcome = roll_up(&self.result);
        let (done, skipped, failed) = (self.result.done, self.result.skipped, self.result.failed);
        send(
            &self.shared.tx,
            Event::TweakFinished {
                job: self.job,
                result: self.result,
            },
        );
        let mut state = lock(&self.shared.state);
        if let Some(meta) = state.jobs.get_mut(&self.job) {
            let counts = meta.counts.entry(self.target.pack).or_insert((0, 0, 0));
            counts.0 += done;
            counts.1 += skipped;
            counts.2 += failed;
            meta.created.extend(self.created);
        }
    }
}

fn run_tweak(shared: &Shared, job: JobId, target: Target, mode: Mode) {
    let Some(pack) = shared.packs.get(target.pack) else {
        return;
    };
    let Some(tweak) = pack.tweak.get(target.tweak) else {
        return;
    };
    let _tag = sys::tag(&tweak.id);
    send(&shared.tx, Event::TweakStarted { job, target });
    let mut run = TweakRun {
        shared,
        job,
        target,
        mode,
        pack,
        tweak,
        result: TweakResult {
            target,
            pack: pack.meta.id.clone(),
            tweak: tweak.id.clone(),
            outcome: Outcome::Skipped,
            done: 0,
            skipped: 0,
            failed: 0,
            failures: Vec::new(),
        },
        created: Vec::new(),
    };
    if mode != Mode::Apply && tweak.oneway() {
        run.skip_oneway();
    } else {
        run.run_actions();
    }
    run.finish();
}

fn batch_kind(action: &Action, mode: Mode) -> Option<bool> {
    return match (action, mode) {
        (Action::Task(_), _) => Some(true),
        (Action::Appx(_), Mode::Apply) => Some(false),
        _ => None,
    };
}

fn log_timed(outcome: &Outcome, line: &str, elapsed: Duration) -> String {
    let timed = format!("{line} [{} ms]", elapsed.as_millis());
    let level = match outcome {
        Outcome::Failed(_) => Level::Error,
        Outcome::Done | Outcome::Skipped => Level::Info,
    };
    log::log!(level, "{timed}");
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
            result
                .failures
                .push(format!("{pack} {tweak}: {desc}: {message}"));
        }
    }
}

fn run_action(
    shared: &Shared,
    job: JobId,
    mode: Mode,
    tweak: &Tweak,
    index: usize,
) -> (Outcome, Source, Vec<String>) {
    let action = &tweak.action[index];
    let key = shared.store.action_key(tweak, index);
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
        Mode::Reset | Mode::Rollback => match key {
            Some(key) if matches!(action, Action::Command(_)) => {
                let outcome = shared.backend.reset(action);
                if matches!(outcome, Outcome::Done | Outcome::Skipped) {
                    shared.store.restored(&key);
                }
                (outcome, Source::Catalog, Vec::new())
            }
            Some(key) => restore(shared, job, &key, action),
            None => (shared.backend.reset(action), Source::Catalog, Vec::new()),
        },
    };
}

pub(super) fn restore(
    shared: &Shared,
    job: JobId,
    key: &str,
    action: &Action,
) -> (Outcome, Source, Vec<String>) {
    if let Some(state) = shared.store.state(key)
        && let Some(outcome) = shared.backend.restore(action, &state)
    {
        let created = if matches!(outcome, Outcome::Done | Outcome::Skipped) {
            let created = journal::created_key_paths(action, &state);
            shared.store.restored(key);
            if let Some(meta) = lock(&shared.state).jobs.get_mut(&job) {
                meta.restored.insert(key.to_owned());
            }
            created
        } else {
            Vec::new()
        };
        return (outcome, Source::Captured, created);
    }
    if lock(&shared.state)
        .jobs
        .get(&job)
        .is_some_and(|meta| meta.restored.contains(key))
    {
        return (Outcome::Skipped, Source::Captured, Vec::new());
    }
    return (shared.backend.reset(action), Source::Catalog, Vec::new());
}

pub(super) fn capture(shared: &Shared, tweak: &Tweak, action: &Action, key: &str) {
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
        Ok(Some(state)) if state.restorable() => state,
        Ok(_) => return,
        Err(err) => {
            log::error!(target: "capture", "capture {} failed: {err}", tweak.id);
            return;
        }
    };
    if needs_key(action) {
        match shared.backend.ensure_target(action) {
            Ok(Some(created)) => {
                if let State::Registry(record) = &mut state
                    && let Some(list) = record.created_mut()
                    && let Action::Registry(act) = action
                {
                    let owned = shared.store.owned_segments(key, &act.name);
                    *list = if owned.len() > created.len() {
                        owned
                    } else {
                        created
                    };
                }
            }
            Ok(None) => {}
            Err(err) => log::error!(target: "capture", "capture {} failed: {err}", tweak.id),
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
    let source = op.app.source.map_or("winget", AppSource::label);
    let name = format!("{} {} from {source}", op.task.verb(), op.app.id);
    log::info!(target: "apps", "{name} started");
    let started = Instant::now();
    let result = winget::run(&op.app, op.task, &mut |_| {});
    let level = match &result {
        OpResult::Failed(_) => Level::Error,
        OpResult::Partial(_) => Level::Warn,
        _ => Level::Info,
    };
    log::log!(
        target: "apps",
        level,
        "{name}: {} [{} ms]",
        result.label(),
        started.elapsed().as_millis()
    );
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

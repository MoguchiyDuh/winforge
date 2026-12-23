mod backend;
mod plan;
mod store;
#[cfg(test)]
mod tests;
mod worker;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use crate::action::Outcome;
use crate::elevation::{Elevator, TrustedInstaller};
use crate::executor::backend::{Post, Real};
use crate::executor::store::{Locks, Store, elevated_user_path};
use crate::executor::worker::{
    Sched, Shared, Unit, cancel_job, log_cancelled, mark_finished, submit_apps, submit_tweaks,
    worker,
};
use crate::journal::{self};
use crate::schema::{App, Pack};
use crate::sys;
use crate::winget::{AppTask, OpResult};

pub use crate::executor::backend::{Backend, NoPost, Refresh};

pub const DEFAULT_JOBS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Target {
    pub pack: usize,
    pub tweak: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Apply,
    Reset,
    Rollback,
}

impl Mode {
    pub fn verb(self) -> &'static str {
        return match self {
            Mode::Apply => "apply",
            Mode::Reset => "reset",
            Mode::Rollback => "rollback",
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
        for result in self
            .results
            .values()
            .filter(|result| result.target.pack == pack)
        {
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
                cancelled: BTreeSet::new(),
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

    pub fn captured(&self) -> Vec<Target> {
        return self.shared.store.targets(&self.shared.packs);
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
                .inspect(|unit| log_cancelled(&self.shared, unit))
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
            Event::JobFinished {
                job: finished,
                post: lines,
            } if finished == job => {
                post = lines;
                break;
            }
            _ => {}
        }
    }
    executor.shutdown()?;
    return Ok(Run { summary, post });
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    return mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
}

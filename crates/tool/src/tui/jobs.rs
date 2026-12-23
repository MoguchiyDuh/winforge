use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;

use crate::action::Outcome;
use crate::executor::{self, AppOp, JobId, Target};
use crate::schema::{App, Pack};
use crate::tui::model::TweakRef;
use crate::winget::{self, AppTask, OpResult, ScanReport, WingetStatus};

#[derive(Debug, Clone)]
pub enum Request {
    Tweaks {
        mode: executor::Mode,
        items: Vec<TweakRef>,
    },
    App {
        app: Box<App>,
        task: AppTask,
    },
    Repair,
    InstallWinget,
    Scan,
    Probe,
    Mas,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Tweaks,
    App,
    Repair,
    Mas,
}

#[derive(Debug, Clone)]
pub struct RunSummary {
    pub kind: Kind,
    pub label: String,
    pub touched: Vec<String>,
    pub done: usize,
    pub skipped: usize,
    pub failed: usize,
}

#[derive(Debug, Clone)]
pub enum Event {
    Queued {
        ids: Vec<String>,
    },
    Cancelled {
        ids: Vec<String>,
    },
    ServicesCancelled {
        winget: bool,
        scan: bool,
    },
    TweakStarted {
        id: String,
    },
    TweakFinished {
        id: String,
        outcome: Outcome,
    },
    AppStarted {
        id: String,
        task: AppTask,
        fallback: bool,
    },
    AppFinished {
        id: String,
        task: AppTask,
        result: String,
        fallback: bool,
    },
    ScanFinished(ScanReport),
    WingetReady(WingetStatus),
    WingetDone {
        message: String,
    },
    Note(String),
    Finished(RunSummary),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Service {
    Repair,
    InstallWinget,
    Scan,
    Probe,
    Mas,
}

fn service_of(request: &Request) -> Option<Service> {
    return match request {
        Request::Repair => Some(Service::Repair),
        Request::InstallWinget => Some(Service::InstallWinget),
        Request::Scan => Some(Service::Scan),
        Request::Probe => Some(Service::Probe),
        Request::Mas => Some(Service::Mas),
        Request::Tweaks { .. } | Request::App { .. } => None,
    };
}

struct Lane {
    queue: Mutex<VecDeque<Service>>,
    signal: Condvar,
}

impl Lane {
    fn new() -> Arc<Lane> {
        return Arc::new(Lane {
            queue: Mutex::new(VecDeque::new()),
            signal: Condvar::new(),
        });
    }

    fn push(&self, service: Service) {
        let mut queue = lock(&self.queue);
        queue.push_back(service);
        drop(queue);
        self.signal.notify_one();
    }

    fn pop(&self) -> Service {
        let mut queue = lock(&self.queue);
        loop {
            if let Some(service) = queue.pop_front() {
                return service;
            }
            queue = self
                .signal
                .wait(queue)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn drain(&self) -> Vec<Service> {
        let mut queue = lock(&self.queue);
        return queue.drain(..).collect();
    }

    fn pending(&self) -> usize {
        return lock(&self.queue).len();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    return mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
}

struct Tracked {
    kind: Kind,
    label: String,
    ids: Vec<String>,
    done: usize,
    skipped: usize,
    failed: usize,
}

pub struct Jobs {
    executor: Option<executor::Executor>,
    packs: Arc<Vec<Pack>>,
    services: Arc<Lane>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    jobs: HashMap<JobId, Tracked>,
    journal_error: Option<String>,
}

pub(super) fn task_title(task: AppTask) -> &'static str {
    return match task {
        AppTask::Install => "Install",
        AppTask::Update => "Update",
        AppTask::Uninstall => "Uninstall",
    };
}

pub(super) fn task_progress(task: AppTask) -> &'static str {
    return match task {
        AppTask::Install => "Installing",
        AppTask::Update => "Updating",
        AppTask::Uninstall => "Uninstalling",
    };
}

impl Jobs {
    pub fn start(packs: Arc<Vec<Pack>>) -> Jobs {
        return Jobs::assemble(
            packs,
            executor::Options {
                post: Arc::new(executor::Refresh),
                ..executor::Options::default()
            },
        );
    }

    fn assemble(packs: Arc<Vec<Pack>>, options: executor::Options) -> Jobs {
        let services = Lane::new();
        let (tx, rx) = mpsc::channel();
        {
            let lane = Arc::clone(&services);
            let tx = tx.clone();
            thread::spawn(move || run_lane(lane, tx));
        }
        let mut journal_error = None;
        let executor = match executor::Executor::start(Arc::clone(&packs), options) {
            Ok(executor) => Some(executor),
            Err(message) => {
                log::error!(target: "executor", "Background work unavailable: {message}");
                let _ = tx.send(Event::Note(format!(
                    "Background work unavailable: {message}"
                )));
                journal_error = Some(message);
                None
            }
        };
        return Jobs {
            executor,
            packs,
            services,
            tx,
            rx,
            jobs: HashMap::new(),
            journal_error,
        };
    }

    #[cfg(test)]
    pub fn headless() -> Jobs {
        let (tx, rx) = mpsc::channel();
        return Jobs {
            executor: None,
            packs: Arc::new(Vec::new()),
            services: Lane::new(),
            tx,
            rx,
            jobs: HashMap::new(),
            journal_error: None,
        };
    }

    #[cfg(test)]
    pub fn broken(packs: Arc<Vec<Pack>>, path: std::path::PathBuf) -> Jobs {
        return Jobs::assemble(
            packs,
            executor::Options {
                journal: Some(path),
                ..executor::Options::default()
            },
        );
    }

    pub fn submit(&mut self, request: Request) {
        match request {
            Request::Tweaks { mode, items } => self.submit_tweaks(mode, &items),
            Request::App { app, task } => self.submit_app(*app, task),
            other => {
                if let Some(service) = service_of(&other) {
                    self.services.push(service);
                }
            }
        }
    }

    pub fn journal_error(&self) -> Option<&str> {
        return self.journal_error.as_deref();
    }

    pub fn captured(&self) -> Vec<TweakRef> {
        let Some(executor) = self.executor.as_ref() else {
            return Vec::new();
        };
        return executor
            .captured()
            .into_iter()
            .map(|target| TweakRef {
                pack: target.pack,
                tweak: target.tweak,
                id: self.packs[target.pack].tweak[target.tweak].id.clone(),
            })
            .collect();
    }

    fn submit_tweaks(&mut self, mode: executor::Mode, items: &[TweakRef]) {
        let targets = targets_of(&self.packs, items);
        let ids: Vec<String> = targets
            .iter()
            .map(|target| self.packs[target.pack].tweak[target.tweak].id.clone())
            .collect();
        let label = String::from(match mode {
            executor::Mode::Apply => "apply",
            executor::Mode::Reset => "undo",
            executor::Mode::Rollback => "rollback",
        });
        let _ = self.tx.send(Event::Queued { ids: ids.clone() });
        match self.executor.as_ref() {
            Some(executor) if !targets.is_empty() => {
                let job = executor.submit(mode, &targets);
                self.jobs.insert(
                    job,
                    Tracked {
                        kind: Kind::Tweaks,
                        label,
                        ids,
                        done: 0,
                        skipped: 0,
                        failed: 0,
                    },
                );
            }
            _ => {
                let _ = self.tx.send(Event::Finished(RunSummary {
                    kind: Kind::Tweaks,
                    label,
                    touched: ids,
                    done: 0,
                    skipped: 0,
                    failed: 0,
                }));
            }
        }
    }

    fn submit_app(&mut self, app: App, task: AppTask) {
        let id = app.id.clone();
        let label = format!("{} {}", task_title(task), app.name);
        let _ = self.tx.send(Event::Queued {
            ids: vec![id.clone()],
        });
        match self.executor.as_ref() {
            Some(executor) => {
                let job = executor.submit_apps(&[AppOp { app, task }]);
                self.jobs.insert(
                    job,
                    Tracked {
                        kind: Kind::App,
                        label,
                        ids: vec![id],
                        done: 0,
                        skipped: 0,
                        failed: 0,
                    },
                );
            }
            None => {
                let _ = self.tx.send(Event::Finished(RunSummary {
                    kind: Kind::App,
                    label,
                    touched: vec![id],
                    done: 0,
                    skipped: 0,
                    failed: 1,
                }));
            }
        }
    }

    pub fn cancel_pending(&mut self) {
        let drained = self.services.drain();
        for service in &drained {
            log::info!(target: "executor", "cancelled {service:?}");
        }
        if !drained.is_empty() {
            let _ = self.tx.send(Event::Cancelled { ids: Vec::new() });
            let _ = self.tx.send(Event::ServicesCancelled {
                winget: drained
                    .iter()
                    .any(|service| matches!(service, Service::Repair | Service::InstallWinget)),
                scan: drained.contains(&Service::Scan),
            });
        }
        if let Some(executor) = self.executor.as_ref() {
            for job in self.jobs.keys() {
                executor.cancel(*job);
            }
        }
    }

    pub fn pending(&self) -> usize {
        return self.jobs.len() + self.services.pending();
    }

    pub fn poll(&mut self) -> Vec<Event> {
        self.drain_executor();
        return self.rx.try_iter().collect();
    }

    pub fn shutdown(&mut self) {
        if let Some(executor) = self.executor.take()
            && let Err(message) = executor.shutdown()
        {
            log::error!(target: "executor", "Background worker shutdown failed: {message}");
        }
    }

    fn drain_executor(&mut self) {
        let mut raw = Vec::new();
        if let Some(executor) = self.executor.as_ref() {
            while let Some(event) = executor.try_recv() {
                raw.push(event);
            }
        }
        for event in raw {
            self.translate(event);
        }
    }

    fn translate(&mut self, event: executor::Event) {
        match event {
            executor::Event::TweakStarted { target, .. } => {
                if let Some(id) = self.id_of(target) {
                    let _ = self.tx.send(Event::TweakStarted { id });
                }
            }
            executor::Event::TweakFinished { job, result } => {
                if let Some(tracked) = self.jobs.get_mut(&job) {
                    tracked.done += result.done;
                    tracked.skipped += result.skipped;
                    tracked.failed += result.failed;
                }
                let _ = self.tx.send(Event::TweakFinished {
                    id: result.tweak,
                    outcome: result.outcome,
                });
            }
            executor::Event::TweakCancelled { job, target } => {
                if let Some(id) = self.id_of(target) {
                    if let Some(tracked) = self.jobs.get_mut(&job) {
                        tracked.ids.retain(|tracked| tracked != &id);
                    }
                    let _ = self.tx.send(Event::Cancelled { ids: vec![id] });
                }
            }
            executor::Event::AppStarted {
                id, task, fallback, ..
            } => {
                let _ = self.tx.send(Event::AppStarted { id, task, fallback });
            }
            executor::Event::AppFinished {
                job,
                id,
                task,
                result,
                fallback,
            } => {
                if let Some(tracked) = self.jobs.get_mut(&job) {
                    if matches!(result, OpResult::Failed(_)) {
                        tracked.failed += 1;
                    } else {
                        tracked.done += 1;
                    }
                }
                let _ = self.tx.send(Event::AppFinished {
                    id,
                    task,
                    result: result.label(),
                    fallback,
                });
            }
            executor::Event::AppCancelled { id, .. } => {
                let _ = self.tx.send(Event::Cancelled { ids: vec![id] });
            }
            executor::Event::JobFinished { job, post } => {
                let Some(tracked) = self.jobs.remove(&job) else {
                    return;
                };
                for line in post {
                    if line.warn {
                        let _ = self.tx.send(Event::Note(line.text));
                    }
                }
                let _ = self.tx.send(Event::Finished(RunSummary {
                    kind: tracked.kind,
                    label: tracked.label,
                    touched: tracked.ids,
                    done: tracked.done,
                    skipped: tracked.skipped,
                    failed: tracked.failed,
                }));
            }
            executor::Event::JobQueued { .. }
            | executor::Event::JobStarted { .. }
            | executor::Event::TweakQueued { .. }
            | executor::Event::ActionDone { .. } => {}
        }
    }

    fn id_of(&self, target: Target) -> Option<String> {
        return Some(
            self.packs
                .get(target.pack)?
                .tweak
                .get(target.tweak)?
                .id
                .clone(),
        );
    }
}

fn targets_of(packs: &[Pack], items: &[TweakRef]) -> Vec<Target> {
    let mut targets: Vec<Target> = Vec::new();
    for item in items {
        let Some(pack) = packs.get(item.pack) else {
            continue;
        };
        let Some(index) = pack.tweak.iter().position(|tweak| tweak.id == item.id) else {
            continue;
        };
        let target = Target {
            pack: item.pack,
            tweak: index,
        };
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    return targets;
}

fn run_lane(lane: Arc<Lane>, tx: Sender<Event>) {
    loop {
        let service = lane.pop();
        match service {
            Service::Probe => {
                let _ = tx.send(Event::WingetReady(winget::winget_status()));
            }
            Service::Scan => scan(&tx),
            Service::Repair => repair(&tx),
            Service::InstallWinget => install_winget(&tx),
            Service::Mas => mas(&tx),
        }
    }
}

fn scan(tx: &Sender<Event>) {
    let _ = tx.send(Event::Note(String::from("Scanning installed apps…")));
    let apps = crate::catalog::app_groups()
        .into_iter()
        .flat_map(|group| group.app)
        .collect::<Vec<_>>();
    let report = winget::scan(&apps);
    for error in &report.errors {
        log::warn!(target: "apps", "App scan: {error}");
    }
    for (id, scan) in &report.github {
        if let Some(error) = &scan.error {
            log::warn!(target: "apps", "App scan for {id}: {error}");
        }
    }
    let _ = tx.send(Event::ScanFinished(report));
}

fn repair(tx: &Sender<Event>) {
    log::info!(target: "winget", "WinGet repair started.");
    if !winget::available() {
        let _ = tx.send(Event::Note(String::from(
            "WinGet is missing. Installing it now (needs internet)…",
        )));
        if let Err(message) = winget::ensure() {
            log::error!(target: "winget", "WinGet install failed: {message}");
        }
    }
    let mut done = 0;
    let mut failed = 0;
    match winget::repair() {
        Ok(text) => {
            log::info!(target: "winget", "{text}");
            let _ = tx.send(Event::Note(text.clone()));
            let _ = tx.send(Event::WingetDone { message: text });
            done += 1;
        }
        Err(message) => {
            log::error!(target: "winget", "WinGet repair failed: {message}");
            let text = format!("WinGet repair failed: {message}.");
            let _ = tx.send(Event::Note(text.clone()));
            let _ = tx.send(Event::WingetDone { message: text });
            failed += 1;
        }
    }
    let _ = tx.send(Event::Finished(RunSummary {
        kind: Kind::Repair,
        label: String::from("Repair WinGet"),
        touched: Vec::new(),
        done,
        skipped: 0,
        failed,
    }));
}

fn install_winget(tx: &Sender<Event>) {
    log::info!(target: "winget", "WinGet install started (needs internet).");
    let _ = tx.send(Event::Note(String::from(
        "Installing WinGet (needs internet)…",
    )));
    let mut done = 0;
    let mut failed = 0;
    match winget::ensure() {
        Ok(()) => {
            let text = String::from("WinGet installed.");
            log::info!(target: "winget", "{text}");
            let _ = tx.send(Event::WingetDone { message: text });
            done += 1;
        }
        Err(message) => {
            let text = format!("WinGet install failed: {message}.");
            log::error!(target: "winget", "{text}");
            let _ = tx.send(Event::WingetDone { message: text });
            failed += 1;
        }
    }
    let _ = tx.send(Event::Finished(RunSummary {
        kind: Kind::Repair,
        label: String::from("Install WinGet"),
        touched: Vec::new(),
        done,
        skipped: 0,
        failed,
    }));
}

fn mas(tx: &Sender<Event>) {
    let mut done = 0;
    let mut failed = 0;
    match crate::mas::run() {
        Ok(()) => {
            done += 1;
            let _ = tx.send(Event::Note(String::from(
                "The activation window opened. Nothing is changed here.",
            )));
        }
        Err(message) => {
            failed += 1;
            log::error!(target: "mas", "{message}");
            let _ = tx.send(Event::Note(format!("Activation failed: {message}.")));
        }
    }
    let _ = tx.send(Event::Finished(RunSummary {
        kind: Kind::Mas,
        label: String::from("Open activation"),
        touched: Vec::new(),
        done,
        skipped: 0,
        failed,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(pack: usize, id: &str) -> TweakRef {
        return TweakRef {
            pack,
            tweak: 0,
            id: id.to_string(),
        };
    }

    struct Fake;

    impl executor::Backend for Fake {
        fn capture(
            &self,
            _action: &crate::schema::Action,
        ) -> Result<Option<crate::journal::State>, String> {
            return Ok(None);
        }

        fn ensure_target(
            &self,
            _action: &crate::schema::Action,
        ) -> Result<Option<Vec<String>>, String> {
            return Ok(None);
        }

        fn apply(&self, _action: &crate::schema::Action) -> Outcome {
            return Outcome::Skipped;
        }

        fn reset(&self, _action: &crate::schema::Action) -> Outcome {
            return Outcome::Skipped;
        }

        fn restore(
            &self,
            _action: &crate::schema::Action,
            _state: &crate::journal::State,
        ) -> Option<Outcome> {
            return None;
        }

        fn sweep_created(&self, _paths: &[String]) -> Vec<String> {
            return Vec::new();
        }
    }

    fn temp_journal(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |diff| diff.as_nanos());
        return std::env::temp_dir().join(format!(
            "winforge-jobs-{tag}-{}-{nanos}.json",
            std::process::id()
        ));
    }

    fn offline(packs: Arc<Vec<Pack>>, tag: &str) -> Jobs {
        return Jobs::assemble(
            packs,
            executor::Options {
                jobs: 2,
                journal: Some(temp_journal(tag)),
                backend: Arc::new(Fake),
                post: Arc::new(executor::NoPost),
                ..executor::Options::default()
            },
        );
    }

    fn packs() -> Arc<Vec<Pack>> {
        let text = r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

[[tweak]]
id = "a"
name = "A"
group = "g"
desc = "d"
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "A"
regtype = "dword"
apply = 1
reset = 0

[[tweak]]
id = "b"
name = "B"
group = "g"
desc = "d"
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "B"
regtype = "dword"
apply = 1
reset = 0
"#;
        return Arc::new(vec![toml::from_str::<Pack>(text).unwrap()]);
    }

    #[test]
    fn services_are_mapped_from_requests() {
        assert_eq!(service_of(&Request::Scan), Some(Service::Scan));
        assert_eq!(service_of(&Request::Probe), Some(Service::Probe));
        assert_eq!(service_of(&Request::Repair), Some(Service::Repair));
        assert_eq!(
            service_of(&Request::InstallWinget),
            Some(Service::InstallWinget)
        );
        assert_eq!(service_of(&Request::Mas), Some(Service::Mas));
        assert_eq!(
            service_of(&Request::Tweaks {
                mode: executor::Mode::Apply,
                items: vec![item(0, "a")],
            }),
            None
        );
    }

    #[test]
    fn lane_runs_fifo_and_drains_on_cancel() {
        let lane = Lane::new();
        lane.push(Service::Repair);
        lane.push(Service::Probe);
        assert_eq!(lane.pending(), 2);
        let drained = lane.drain();
        assert_eq!(drained.len(), 2);
        assert_eq!(lane.pending(), 0);
        assert_eq!(drained[0], Service::Repair);
        assert_eq!(drained[1], Service::Probe);
    }

    #[test]
    fn lane_pop_waits_for_a_push() {
        let lane = Lane::new();
        let handle = {
            let lane = Arc::clone(&lane);
            thread::spawn(move || lane.pop())
        };
        lane.push(Service::Probe);
        assert_eq!(handle.join().unwrap(), Service::Probe);
    }

    #[test]
    fn targets_follow_the_catalog_and_drop_duplicates() {
        let packs = packs();
        let targets = targets_of(
            &packs,
            &[
                item(0, "b"),
                item(0, "a"),
                item(0, "b"),
                item(9, "a"),
                item(0, "nope"),
            ],
        );
        assert_eq!(
            targets,
            vec![Target { pack: 0, tweak: 1 }, Target { pack: 0, tweak: 0 },]
        );
    }

    #[test]
    fn corrupt_journal_is_reported_to_the_caller() {
        let path = temp_journal("corrupt");
        std::fs::write(&path, b"not a journal").unwrap();
        let jobs = Jobs::broken(packs(), path.clone());
        let message = jobs.journal_error().expect("journal error");
        assert!(message.contains("corrupt"), "{message}");
        assert!(message.contains(&path.display().to_string()), "{message}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_tweak_job_with_no_valid_targets_finishes_without_work() {
        let mut jobs = offline(Arc::new(Vec::new()), "empty");
        jobs.submit(Request::Tweaks {
            mode: executor::Mode::Apply,
            items: vec![item(0, "missing")],
        });
        let mut finished = false;
        for _ in 0..50 {
            for event in jobs.poll() {
                if let Event::Finished(summary) = event {
                    assert_eq!(summary.kind, Kind::Tweaks);
                    assert!(summary.touched.is_empty());
                    assert_eq!(summary.done, 0);
                    finished = true;
                }
            }
            if finished {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(finished);
        jobs.shutdown();
    }

    fn wait_for_finished(jobs: &mut Jobs) -> (Vec<Event>, RunSummary) {
        let mut seen = Vec::new();
        for _ in 0..200 {
            for event in jobs.poll() {
                if let Event::Finished(summary) = event.clone() {
                    seen.push(event);
                    return (seen, summary);
                }
                seen.push(event);
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("job never finished: {seen:?}");
    }

    #[test]
    fn a_tweak_job_reports_every_tweak_and_its_counts() {
        let mut jobs = offline(packs(), "tweaks");
        jobs.submit(Request::Tweaks {
            mode: executor::Mode::Apply,
            items: vec![item(0, "a"), item(0, "b")],
        });
        let (events, summary) = wait_for_finished(&mut jobs);
        assert_eq!(summary.kind, Kind::Tweaks);
        assert_eq!(summary.label, "apply");
        assert_eq!(summary.touched, vec!["a", "b"]);
        assert_eq!(summary.done, 0);
        assert_eq!(summary.skipped, 2);
        assert_eq!(summary.failed, 0);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::Queued { ids } if ids == &vec![String::from("a"), String::from("b")]))
        );
        let started: Vec<&Event> = events
            .iter()
            .filter(|event| matches!(event, Event::TweakStarted { .. }))
            .collect();
        assert_eq!(started.len(), 2);
        let finished: Vec<&Event> = events
            .iter()
            .filter(|event| matches!(event, Event::TweakFinished { .. }))
            .collect();
        assert_eq!(finished.len(), 2);
        assert!(events.iter().any(|event| matches!(
            event,
            Event::TweakFinished { id, outcome } if id == "a" && *outcome == Outcome::Skipped
        )));
        assert_eq!(jobs.pending(), 0);
        jobs.shutdown();
    }

    #[test]
    fn undo_reports_the_undo_label() {
        let mut jobs = offline(packs(), "undo");
        jobs.submit(Request::Tweaks {
            mode: executor::Mode::Reset,
            items: vec![item(0, "a")],
        });
        let (_, summary) = wait_for_finished(&mut jobs);
        assert_eq!(summary.label, "undo");
        assert_eq!(summary.touched, vec!["a"]);
        jobs.shutdown();
    }
}

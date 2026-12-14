use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;

use crate::action::Outcome;
use crate::engine;
use crate::schema::{App, Pack};
use crate::sys;
use crate::tui::model::TweakRef;
use crate::winget::{self, AppEvent, AppTask, OpResult, ScanReport, WingetStatus};

#[derive(Debug, Clone)]
pub enum Request {
    Tweaks { apply: bool, items: Vec<TweakRef> },
    App { app: App, task: AppTask },
    Repair,
    Scan,
    Probe,
    Mas,
}

impl Request {
    pub fn ids(&self) -> Vec<String> {
        return match self {
            Request::Tweaks { items, .. } => items.iter().map(|item| item.id.clone()).collect(),
            Request::App { app, .. } => vec![app.id.clone()],
            Request::Repair | Request::Scan | Request::Probe | Request::Mas => Vec::new(),
        };
    }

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
    Queued { ids: Vec<String> },
    Cancelled { ids: Vec<String> },
    TweakStarted { id: String },
    TweakFinished { id: String, outcome: Outcome },
    AppStarted { id: String, task: AppTask },
    AppFinished { id: String, task: AppTask, result: String },
    ScanFinished { report: Option<ScanReport>, failed: bool },
    WingetReady(WingetStatus),
    Note(String),
    Finished(RunSummary),
}

struct Lane {
    queue: Mutex<VecDeque<Request>>,
    signal: Condvar,
}

impl Lane {
    fn new() -> Arc<Lane> {
        return Arc::new(Lane {
            queue: Mutex::new(VecDeque::new()),
            signal: Condvar::new(),
        });
    }

    fn push(&self, request: Request) {
        let mut queue = lock(&self.queue);
        queue.push_back(request);
        drop(queue);
        self.signal.notify_one();
    }

    fn pop(&self) -> Request {
        let mut queue = lock(&self.queue);
        loop {
            if let Some(request) = queue.pop_front() {
                return request;
            }
            queue = self
                .signal
                .wait(queue)
                .unwrap_or_else(|err| err.into_inner());
        }
    }

    fn drain(&self) -> Vec<Request> {
        let mut queue = lock(&self.queue);
        return queue.drain(..).collect();
    }

    fn pending(&self) -> usize {
        return lock(&self.queue).len();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    return mutex.lock().unwrap_or_else(|err| err.into_inner());
}

pub struct Jobs {
    jobs: Arc<Lane>,
    scans: Arc<Lane>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
}

impl Jobs {
    pub fn start(packs: Arc<Vec<Pack>>) -> Jobs {
        let jobs = Lane::new();
        let scans = Lane::new();
        let (tx, rx) = mpsc::channel();
        {
            let lane = Arc::clone(&jobs);
            let tx = tx.clone();
            let packs = Arc::clone(&packs);
            thread::spawn(move || run_lane(lane, tx, move |request, tx| {
                execute_tweak_or_app(request, tx, &packs);
            }));
        }
        {
            let lane = Arc::clone(&scans);
            let tx = tx.clone();
            thread::spawn(move || run_lane(lane, tx, execute_scan));
        }
        return Jobs {
            jobs,
            scans,
            tx,
            rx,
        };
    }

    pub fn submit(&self, request: Request) {
        let lane = match request {
            Request::Scan | Request::Probe => &self.scans,
            _ => &self.jobs,
        };
        let ids = request.ids();
        lane.push(request);
        if !ids.is_empty() {
            let _ = self.tx.send(Event::Queued { ids });
        }
    }

    pub fn cancel_pending(&self) {
        for lane in [&self.jobs, &self.scans] {
            let drained = lane.drain();
            let ids: Vec<String> = drained.iter().flat_map(Request::ids).collect();
            if !ids.is_empty() {
                let _ = self.tx.send(Event::Cancelled { ids });
            }
        }
    }

    pub fn pending(&self) -> usize {
        return self.jobs.pending() + self.scans.pending();
    }

    pub fn poll(&self) -> Vec<Event> {
        let mut events = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(event) => events.push(event),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        return events;
    }
}

fn run_lane<F>(lane: Arc<Lane>, tx: Sender<Event>, mut execute: F)
where
    F: FnMut(Request, &Sender<Event>),
{
    loop {
        let request = lane.pop();
        execute(request, &tx);
    }
}

fn execute_tweak_or_app(request: Request, tx: &Sender<Event>, packs: &Arc<Vec<Pack>>) {
    match request {
        Request::Tweaks { apply, items } => {
            let label = if apply { "apply" } else { "undo" }.to_string();
            let mut summary = RunSummary {
                kind: Kind::Tweaks,
                label,
                touched: items.iter().map(|item| item.id.clone()).collect(),
                done: 0,
                skipped: 0,
                failed: 0,
            };
            for item in &items {
                let Some(pack) = packs.get(item.pack) else {
                    continue;
                };
                let _ = tx.send(Event::TweakStarted {
                    id: item.id.clone(),
                });
                let ids = [item.id.clone()];
                let report = if apply {
                    engine::apply_tweaks(pack, &ids)
                } else {
                    engine::reset_tweaks(pack, &ids)
                };
                summary.done += report.done;
                summary.skipped += report.skipped;
                summary.failed += report.failed;
                let outcome = if report.failed > 0 {
                    Outcome::Failed(report.failures.join("; "))
                } else if report.done == 0 && report.skipped > 0 {
                    Outcome::Skipped
                } else {
                    Outcome::Done
                };
                let _ = tx.send(Event::TweakFinished {
                    id: item.id.clone(),
                    outcome,
                });
            }
            if summary.done > 0 {
                refresh();
            }
            let _ = tx.send(Event::Finished(summary));
        }
        Request::App { app, task } => {
            let id = app.id.clone();
            let result = winget::run(&app, task, &mut |event| {
                let mapped = match event {
                    AppEvent::Started { id, task } => Event::AppStarted { id, task },
                    AppEvent::Finished { id, task, result } => Event::AppFinished {
                        id,
                        task,
                        result: result.label(),
                    },
                };
                let _ = tx.send(mapped);
            });
            let label = format!("{} {}", task.verb(), app.name);
            let log_label = label.clone();
            let mut summary = RunSummary {
                kind: Kind::App,
                label,
                touched: vec![id.clone()],
                done: 0,
                skipped: 0,
                failed: 0,
            };
            match &result {
                OpResult::Ok | OpResult::AlreadyPresent | OpResult::NoUpdate | OpResult::RebootRequired => {
                    summary.done += 1;
                }
                OpResult::Failed(message) => {
                    summary.failed += 1;
                    sys::log(&format!("apps: {} {log_label} failed: {message}", app.id));
                }
            }
            let _ = tx.send(Event::Finished(summary));
        }
        Request::Repair => {
            if !winget::available() {
                let _ = tx.send(Event::Note(String::from(
                    "winget missing; installing it (needs internet)",
                )));
                if let Err(message) = winget::ensure() {
                    sys::log(&format!("winget: bootstrap failed: {message}"));
                }
            }
            let mut summary = RunSummary {
                kind: Kind::Repair,
                label: String::from("repair winget"),
                touched: Vec::new(),
                done: 0,
                skipped: 0,
                failed: 0,
            };
            match winget::repair() {
                Ok(text) => {
                    sys::log(&format!("winget: {text}"));
                    let _ = tx.send(Event::Note(text));
                    summary.done += 1;
                }
                Err(message) => {
                    sys::log(&format!("winget: repair failed: {message}"));
                    let _ = tx.send(Event::Note(format!("repair failed: {message}")));
                    summary.failed += 1;
                }
            }
            let _ = tx.send(Event::Finished(summary));
        }
        Request::Mas => {
            let mut summary = RunSummary {
                kind: Kind::Mas,
                label: String::from("open activation"),
                touched: Vec::new(),
                done: 0,
                skipped: 0,
                failed: 0,
            };
            match crate::mas::run() {
                Ok(()) => {
                    summary.done += 1;
                    let _ = tx.send(Event::Note(String::from(
                        "activation window opened; nothing is changed here",
                    )));
                }
                Err(message) => {
                    summary.failed += 1;
                    sys::log(&format!("mas: {message}"));
                    let _ = tx.send(Event::Note(format!("activation failed: {message}")));
                }
            }
            let _ = tx.send(Event::Finished(summary));
        }
        Request::Scan | Request::Probe => {}
    }
}

fn execute_scan(request: Request, tx: &Sender<Event>) {
    match request {
        Request::Probe => {
            let _ = tx.send(Event::WingetReady(winget::winget_status()));
        }
        Request::Scan => {
            let _ = tx.send(Event::Note(String::from("scanning installed apps")));
            let apps = crate::catalog::app_groups()
                .into_iter()
                .flat_map(|group| group.app)
                .collect::<Vec<_>>();
            match winget::scan(&apps) {
                Ok(report) => {
                    for error in &report.errors {
                        sys::log(&format!("apps: scan: {error}"));
                    }
                    let _ = tx.send(Event::ScanFinished {
                        report: Some(report),
                        failed: false,
                    });
                }
                Err(message) => {
                    sys::log(&format!("apps: scan failed: {message}"));
                    let _ = tx.send(Event::ScanFinished {
                        report: None,
                        failed: true,
                    });
                }
            }
        }
        _ => {}
    }
}

fn refresh() {
    let Some(script) = crate::catalog::script("refresh.ps1") else {
        return;
    };
    sys::log("running refresh.ps1");
    match sys::run_script(script, sys::TIMEOUT_SCRIPT) {
        Ok(out) if out.status.success() => sys::log("refresh.ps1 done"),
        Ok(out) => sys::log(&format!(
            "refresh.ps1 exit {}",
            out.status.code().unwrap_or(-1)
        )),
        Err(message) => sys::log(&format!("refresh.ps1 failed: {message}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> TweakRef {
        return TweakRef {
            pack: 0,
            tweak: 0,
            id: id.to_string(),
        };
    }

    #[test]
    fn request_ids_and_labels() {
        let apply = Request::Tweaks {
            apply: true,
            items: vec![item("a"), item("b")],
        };
        assert_eq!(apply.ids(), vec!["a", "b"]);
        assert!(Request::Scan.ids().is_empty());
        assert_eq!(Request::Mas.ids(), Vec::<String>::new());
    }

    #[test]
    fn lane_runs_fifo_and_drains_on_cancel() {
        let lane = Lane::new();
        lane.push(Request::Repair);
        lane.push(Request::Probe);
        assert_eq!(lane.pending(), 2);
        let drained = lane.drain();
        assert_eq!(drained.len(), 2);
        assert_eq!(lane.pending(), 0);
        assert!(matches!(drained[0], Request::Repair));
    }

    #[test]
    fn lane_pop_waits_for_a_push() {
        let lane = Lane::new();
        let handle = {
            let lane = Arc::clone(&lane);
            thread::spawn(move || lane.pop())
        };
        lane.push(Request::Probe);
        assert!(matches!(handle.join().unwrap(), Request::Probe));
    }

    #[test]
    fn queued_ids_are_reported_before_cancelling() {
        let packs = Arc::new(Vec::new());
        let jobs = Jobs::start(packs);
        jobs.submit(Request::Tweaks {
            apply: true,
            items: vec![item("queued-row")],
        });
        thread::sleep(std::time::Duration::from_millis(200));
        jobs.cancel_pending();
        thread::sleep(std::time::Duration::from_millis(50));
        let events = jobs.poll();
        let queued = events
            .iter()
            .any(|event| matches!(event, Event::Queued { ids } if ids == &vec![String::from("queued-row")]));
        assert!(queued, "{events:?}");
    }

    #[test]
    fn unknown_pack_items_finish_without_work() {
        let jobs = Jobs::start(Arc::new(Vec::new()));
        jobs.submit(Request::Tweaks {
            apply: true,
            items: vec![item("missing")],
        });
        let mut finished = false;
        for _ in 0..50 {
            thread::sleep(std::time::Duration::from_millis(20));
            for event in jobs.poll() {
                if let Event::Finished(summary) = event {
                    assert_eq!(summary.touched, vec![String::from("missing")]);
                    assert_eq!(summary.done, 0);
                    finished = true;
                }
            }
            if finished {
                break;
            }
        }
        assert!(finished);
    }
}

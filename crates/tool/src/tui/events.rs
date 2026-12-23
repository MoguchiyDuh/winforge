use crate::action::Outcome;
use crate::status::{self, StatusMsg};
use crate::tui::jobs;
use crate::tui::jobs::{Event as JobEvent, Request, RunSummary, task_progress, task_title};
use crate::tui::model;
use crate::tui::{App, Mark, Screen};
use crate::winget::AppTask;

impl App {
    pub(super) fn submit_status(&mut self, touched: &[status::Target]) {
        let visible = self.category();
        let order = status::order(&self.tweaks.packs, visible, touched);
        self.status_generation = self.service.submit(order);
        self.status_idle = false;
        self.evals.clear();
    }

    fn touched_targets(&self, ids: &[String]) -> Vec<status::Target> {
        let mut targets = Vec::new();
        for (pack_index, pack) in self.tweaks.packs.iter().enumerate() {
            for (tweak_index, tweak) in pack.tweak.iter().enumerate() {
                if ids.iter().any(|id| id == &tweak.id) {
                    targets.push(status::Target {
                        pack: pack_index,
                        tweak: tweak_index,
                    });
                }
            }
        }
        return targets;
    }

    pub(super) fn ensure_app_scan(&mut self) {
        if self.screen == Screen::Apps
            && self.apps.scan.is_none()
            && !self.apps.scanning
            && !self.apps.scanned
        {
            self.apps.scanning = true;
            self.jobs.submit(Request::Scan);
            self.jobs.submit(Request::Probe);
        }
    }

    pub(super) fn poll(&mut self) -> bool {
        let mut changed = false;
        let mut statuses = 0usize;
        loop {
            match self.status_rx.try_recv() {
                Ok(StatusMsg::Evaluated { target, eval, .. }) => {
                    if let Some(tweak) = self
                        .tweaks
                        .packs
                        .get(target.pack)
                        .and_then(|pack| pack.tweak.get(target.tweak))
                    {
                        self.evals.insert(tweak.id.clone(), eval);
                    }
                    changed = true;
                    statuses += 1;
                    if statuses > 64 {
                        break;
                    }
                }
                Ok(StatusMsg::Idle { .. }) => {
                    self.status_idle = true;
                    changed = true;
                }
                Err(_) => break,
            }
        }
        if self.poll_usb() {
            changed = true;
        }
        let job_events = self.jobs.poll();
        if !job_events.is_empty() {
            changed = true;
        }
        for event in job_events {
            self.handle_job_event(event);
        }
        return changed;
    }

    pub(super) fn handle_job_event(&mut self, event: JobEvent) {
        match event {
            JobEvent::Queued { ids } => {
                for id in ids {
                    self.marks.insert(id, Mark::Queued);
                }
            }
            JobEvent::Cancelled { ids } => {
                for id in ids {
                    self.marks.remove(&id);
                }
                self.notice = Some(String::from("Queued jobs cancelled."));
            }
            JobEvent::ServicesCancelled { winget, scan } => {
                if winget {
                    self.apps.winget_busy = false;
                }
                if scan {
                    self.apps.scanning = false;
                }
            }
            JobEvent::TweakStarted { id } => {
                self.marks.insert(id, Mark::Running);
            }
            JobEvent::TweakFinished { id, outcome } => {
                let mark = match outcome {
                    Outcome::Done => Mark::Done,
                    Outcome::Skipped => Mark::Skipped,
                    Outcome::Failed(message) => {
                        self.notice = Some(format!("{id}: {message}"));
                        Mark::Failed
                    }
                };
                self.marks.insert(id, mark);
            }
            JobEvent::AppStarted { id, task, fallback } => {
                let via = if fallback { " (fallback)" } else { "" };
                self.notice = Some(format!("{} {id}{via}…", task_progress(task)));
                self.marks.insert(id, Mark::Running);
            }
            JobEvent::AppFinished {
                id,
                task,
                result,
                fallback,
            } => {
                let failed = result.starts_with("FAILED");
                let via = if fallback { " (fallback)" } else { "" };
                self.notice = Some(format!("{} {id}{via}: {result}", task_title(task)));
                self.apps.results.insert(id.clone(), result.clone());
                let prompt =
                    if failed && task == AppTask::Install && !fallback && self.modal.is_none() {
                        self.fallback_prompt(&id, &result)
                    } else {
                        None
                    };
                self.marks
                    .insert(id, if failed { Mark::Failed } else { Mark::Done });
                if let Some(prompt) = prompt {
                    self.modal = Some(prompt);
                }
            }
            JobEvent::ScanFinished(report) => {
                self.apps.scanning = false;
                self.apps.scanned = true;
                self.notice = scan_error_summary(&report.errors);
                self.apps.scan = Some(report);
            }
            JobEvent::WingetReady(status) => {
                self.apps.winget = Some(status);
            }
            JobEvent::WingetDone { message } => {
                self.apps.winget_busy = false;
                self.apps.winget_result = Some(message.clone());
                self.notice = Some(message);
            }
            JobEvent::Note(text) => {
                self.notice = Some(text);
            }
            JobEvent::Finished(summary) => {
                self.job_finished(&summary);
            }
        }
    }

    fn job_finished(&mut self, summary: &RunSummary) {
        let level = if summary.failed > 0 {
            log::Level::Error
        } else {
            log::Level::Info
        };
        log::log!(target: "executor", level, "{}", banner_text(summary, self.needs_of(&summary.touched)));
        match summary.kind {
            jobs::Kind::Tweaks => {
                let touched = self.touched_targets(&summary.touched);
                self.submit_status(&touched);
            }
            jobs::Kind::App => {
                self.apps.scan = None;
                self.apps.scanned = false;
                self.apps.scanning = true;
                self.jobs.submit(Request::Scan);
            }
            jobs::Kind::Repair => {
                self.jobs.submit(Request::Probe);
                self.apps.scan = None;
                self.apps.scanned = false;
                self.apps.scanning = true;
                self.jobs.submit(Request::Scan);
            }
            jobs::Kind::Mas => {}
        }
    }

    fn needs_of(&self, ids: &[String]) -> [usize; 3] {
        return model::needs_counts(&self.tweaks.packs, ids);
    }
}

fn scan_error_summary(errors: &[String]) -> Option<String> {
    let first = errors.first()?;
    if errors.len() == 1 {
        return Some(format!("App scan failed: {first}"));
    }
    return Some(format!("App scan found {} errors: {first}", errors.len()));
}

fn banner_text(summary: &RunSummary, needs: [usize; 3]) -> String {
    let mut text = format!(
        "{} done: {} ok, {} skipped, {} failed",
        summary.label, summary.done, summary.skipped, summary.failed
    );
    if needs.iter().any(|count| *count > 0) {
        text.push_str(&format!(" · after the run: {}", model::needs_text(needs)));
    }
    return text;
}

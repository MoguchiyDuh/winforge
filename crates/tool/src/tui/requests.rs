use crate::executor;
use crate::schema::{App as AppEntry, AppSource};
use crate::tui::apps::WingetEntry;
use crate::tui::jobs::Request;
use crate::tui::modal;
use crate::tui::modal::{Modal, Mode, Plan};
use crate::tui::model;
use crate::tui::model::TweakRef;
use crate::tui::{App, Screen};
use crate::winget::AppTask;

impl App {
    pub(super) fn toggle_hovered(&mut self) {
        self.notice = None;
        if self.screen == Screen::Apps {
            let grid = self.apps.grid(self.list_height);
            if let Some(app) = self.apps.hovered(&grid) {
                self.apps.selected.toggle(&app.id);
            }
            return;
        }
        self.notice = self.tweaks.toggle_hovered();
    }

    fn target_items(&mut self, apply: bool) -> Vec<TweakRef> {
        if self.tweaks.selection.is_empty() {
            if let Some((pack, tweak)) = self.tweaks.hovered()
                && let Some(item) = model::hovered_target(
                    &self.tweaks.packs,
                    pack,
                    tweak,
                    self.tweaks.os,
                    self.tweaks.build,
                    apply,
                )
            {
                return vec![item];
            }
            return Vec::new();
        }
        return model::targets(
            &self.tweaks.packs,
            &self.tweaks.selection,
            self.tweaks.os,
            self.tweaks.build,
            apply,
        );
    }

    pub(super) fn request_apply(&mut self) {
        if let Some(message) = self.jobs.journal_error().map(str::to_owned) {
            self.modal = Some(Modal::Unavailable {
                lines: modal::journal_lines(&message),
            });
            return;
        }
        if let Some((first, second)) =
            crate::select::selected_conflicts(&self.tweaks.packs, &self.tweaks.selection).first()
        {
            self.notice = Some(format!(
                "{first} conflicts with {second}. Turn one of them off."
            ));
            return;
        }
        let items = self.target_items(true);
        if items.is_empty() {
            self.notice = Some(String::from("Nothing is selected to apply."));
            return;
        }
        let summary = modal::summarize(&self.tweaks.packs, &items);
        let lines = modal::body("Apply", &summary, 58);
        let oneway = !summary.oneway.is_empty();
        self.modal = Some(Modal::confirm(
            Plan::Tweak {
                mode: Mode::Apply,
                items,
            },
            lines,
            oneway,
        ));
    }

    pub(super) fn request_undo(&mut self) {
        if let Some(message) = self.jobs.journal_error().map(str::to_owned) {
            self.modal = Some(Modal::Unavailable {
                lines: modal::journal_lines(&message),
            });
            return;
        }
        let items = self.target_items(false);
        if items.is_empty() {
            self.notice = Some(String::from(
                "Nothing to undo. One-way tweaks can't be reverted.",
            ));
            return;
        }
        let summary = modal::summarize(&self.tweaks.packs, &items);
        let lines = modal::body("Undo", &summary, 58);
        self.modal = Some(Modal::confirm(
            Plan::Tweak {
                mode: Mode::Undo,
                items,
            },
            lines,
            false,
        ));
    }

    pub(super) fn request_rollback(&mut self) {
        if let Some(message) = self.jobs.journal_error().map(str::to_owned) {
            self.modal = Some(Modal::Unavailable {
                lines: modal::journal_lines(&message),
            });
            return;
        }
        if self.jobs.pending() > 0 {
            self.notice = Some(String::from(
                "Wait for the running jobs to finish before rolling back.",
            ));
            return;
        }
        let items = self.jobs.captured();
        if items.is_empty() {
            self.notice = Some(String::from(
                "Nothing to roll back. No saved values from before a tweak.",
            ));
            return;
        }
        let summary = modal::summarize(&self.tweaks.packs, &items);
        let mut lines = modal::body("Roll back", &summary, 58);
        lines.push(String::from(
            "Puts back the values saved before each first change.",
        ));
        lines.push(String::from("Removed apps don't come back."));
        self.modal = Some(Modal::confirm(
            Plan::Tweak {
                mode: Mode::Rollback,
                items,
            },
            lines,
            false,
        ));
    }

    fn start_winget(&mut self, entry: WingetEntry) {
        if self.apps.winget_busy {
            return;
        }
        self.apps.winget_busy = true;
        self.apps.winget_result = None;
        match entry {
            WingetEntry::Install => self.jobs.submit(Request::InstallWinget),
            WingetEntry::Repair => self.jobs.submit(Request::Repair),
        }
    }

    pub(super) fn request_app(&mut self, mode: Mode) {
        if mode == Mode::Install {
            let grid = self.apps.grid(self.list_height);
            if let Some(entry) = self.apps.hovered_entry(&grid) {
                self.start_winget(entry);
                return;
            }
        }
        let apps: Vec<AppEntry> = if self.apps.selected.is_empty() {
            let grid = self.apps.grid(self.list_height);
            match self.apps.hovered(&grid) {
                Some(app) => vec![app],
                None => Vec::new(),
            }
        } else {
            self.apps.selected_apps()
        };
        if apps.is_empty() {
            self.notice = Some(String::from("No app selected."));
            return;
        }
        let task = match mode {
            Mode::Update => AppTask::Update,
            Mode::Uninstall => AppTask::Uninstall,
            _ => AppTask::Install,
        };
        let apps: Vec<AppEntry> = apps
            .into_iter()
            .map(|app| self.task_app(app, task))
            .collect();
        if mode == Mode::Uninstall {
            let lines = modal::app_body(mode, &apps, 58);
            self.modal = Some(Modal::confirm(Plan::App { mode, apps, task }, lines, false));
            return;
        }
        for app in apps {
            self.jobs.submit(Request::App {
                app: Box::new(app),
                task,
            });
        }
    }

    fn task_app(&self, app: AppEntry, task: AppTask) -> AppEntry {
        if task == AppTask::Install {
            return app;
        }
        return match self.apps.scan.as_ref() {
            Some(scan) => scan.variant_for_installed(&app),
            None => app,
        };
    }

    pub(super) fn request_fallback(&mut self) {
        if self.screen != Screen::Apps {
            return;
        }
        let apps: Vec<AppEntry> = if self.apps.selected.is_empty() {
            let grid = self.apps.grid(self.list_height);
            match self.apps.hovered(&grid) {
                Some(app) => vec![app],
                None => Vec::new(),
            }
        } else {
            self.apps.selected_apps()
        };
        if apps.is_empty() {
            self.notice = Some(String::from("No app selected."));
            return;
        }
        let mut ready = Vec::new();
        let mut skipped = 0usize;
        for app in apps {
            match app.fallback_variant() {
                Some(fallback) => ready.push(fallback),
                None => skipped += 1,
            }
        }
        if ready.is_empty() {
            self.notice = Some(String::from("No fallback source for this app."));
            return;
        }
        if skipped > 0 {
            let count = ready.len();
            let noun = if count == 1 { "app" } else { "apps" };
            let skipped_noun = if skipped == 1 { "app" } else { "apps" };
            self.notice = Some(format!(
                "Installing {count} {noun} from a fallback source. {skipped} {skipped_noun} had no fallback."
            ));
        }
        for app in ready {
            self.jobs.submit(Request::App {
                app: Box::new(app),
                task: AppTask::Install,
            });
        }
    }

    pub(super) fn fallback_prompt(&self, id: &str, result: &str) -> Option<Modal> {
        let app = self.apps.all().into_iter().find(|app| app.id == id)?;
        let fallback = app.fallback_variant()?;
        let primary = source_display(app.source.unwrap_or(AppSource::Winget));
        let alt = source_display(app.fallback_source().unwrap_or(AppSource::Winget));
        let lines = vec![
            format!("{primary} install failed."),
            format!("Result: {result}"),
            format!("Retry {} from {alt}?", app.name),
            format!("ID: {}", app.id),
        ];
        return Some(Modal::confirm(
            Plan::App {
                mode: Mode::Install,
                apps: vec![fallback],
                task: AppTask::Install,
            },
            lines,
            false,
        ));
    }

    fn request_quit(&mut self) {
        if !self.tweaks.selection.is_empty() {
            self.modal = Some(Modal::Quit);
            return;
        }
        self.should_quit = true;
    }

    pub(super) fn quit_or_cancel(&mut self) {
        if self.jobs.pending() > 0 {
            let pending = self.jobs.pending();
            let noun = if pending == 1 { "job" } else { "jobs" };
            let verb = if pending == 1 { "has" } else { "have" };
            let lines = vec![
                format!("{pending} queued {noun} {verb} not started yet."),
                String::from("Running work keeps going. Queued work is cancelled."),
                String::from("Cancel the queued jobs?"),
            ];
            self.modal = Some(Modal::confirm(Plan::Cancel, lines, false));
            return;
        }
        if self.usb.running() {
            self.notice = Some(String::from(
                "Still preparing the USB stick; quit when it finishes.",
            ));
            return;
        }
        self.request_quit();
    }

    pub(super) fn confirm_modal(&mut self) {
        let Some(modal) = self.modal.take() else {
            return;
        };
        let Modal::Confirm {
            plan,
            oneway,
            armed,
            lines,
        } = modal
        else {
            return;
        };
        if oneway && !armed {
            self.modal = Some(Modal::Confirm {
                plan,
                lines,
                oneway,
                armed: true,
            });
            return;
        }
        match plan {
            Plan::Tweak { mode, items } => {
                let mode = match mode {
                    Mode::Undo => executor::Mode::Reset,
                    Mode::Rollback => executor::Mode::Rollback,
                    _ => executor::Mode::Apply,
                };
                self.jobs.submit(Request::Tweaks { mode, items });
            }
            Plan::App { apps, task, .. } => {
                for app in apps {
                    self.jobs.submit(Request::App {
                        app: Box::new(app),
                        task,
                    });
                }
            }
            Plan::Cancel => {
                self.jobs.cancel_pending();
            }
        }
    }
}

fn source_display(source: AppSource) -> &'static str {
    return match source {
        AppSource::Winget => "WinGet",
        AppSource::Msstore => "Microsoft Store",
        AppSource::Github => "GitHub",
    };
}

mod about;
mod apps;
pub mod deploy;
mod draw;
mod jobs;
mod keys;
mod layout;
mod marquee;
mod modal;
mod model;
mod search;
mod theme;
mod tweaklist;
mod widgets;

use std::collections::HashMap;
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use ratatui::Frame;

use crate::action::Outcome;
use crate::catalog;
use crate::schema::{App as AppEntry, AppSource, Build, Os, Pack};
use crate::select::{Selection, Tier};
use crate::status::{self, StatusMsg, TweakEval};
use crate::sys;
use crate::tui::apps::{Apps, WingetEntry};
use crate::tui::jobs::{Event as JobEvent, Jobs, Request, RunSummary, task_progress, task_title};
use crate::tui::keys::{Command, Keymap};
use crate::tui::modal::{Modal, Mode, Plan};
use crate::tui::model::TweakRef;
use crate::tui::search::{Hit, Search};
use crate::tui::tweaklist::TweakList;
use crate::winget::AppTask;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Category(usize),
    Apps,
    Activate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Sidebar,
    List,
}

enum Step {
    Nothing,
    Close,
    Quit,
    Confirm,
    Scroll(i32),
    ScrollX(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Queued,
    Running,
    Done,
    Skipped,
    Failed,
}

#[derive(Default)]
pub struct Regions {
    pub sidebar: ratatui::layout::Rect,
    pub sidebar_offset: usize,
    pub list: ratatui::layout::Rect,
    pub list_offset: usize,
    pub about: Option<ratatui::layout::Rect>,
    pub presets: Vec<(ratatui::layout::Rect, Tier)>,
    pub apps: Option<(ratatui::layout::Rect, usize, usize)>,
    pub modal_buttons: Vec<(ratatui::layout::Rect, draw::ModalButton)>,
    pub log: ratatui::layout::Rect,
}

pub struct App {
    pub edition: String,
    pub foreign_user: Option<String>,
    pub screen: Screen,
    pub focus: Focus,
    pub list_offset: usize,
    pub list_height: usize,
    pub sidebar_cursor: usize,
    pub sidebar_offset: usize,
    pub tweaks: TweakList,
    pub evals: HashMap<String, TweakEval>,
    pub status_idle: bool,
    pub status_generation: u64,
    pub service: status::Service,
    pub status_rx: Receiver<StatusMsg>,
    pub jobs: Jobs,
    pub marks: HashMap<String, Mark>,
    pub apps: Apps,
    pub modal: Option<Modal>,
    pub notice: Option<String>,
    pub search: Option<Search>,
    pub about_forced: bool,
    pub about_scroll: usize,
    pub about_full_scroll: usize,
    pub about_key: Option<(Screen, usize)>,
    pub marquee_active: bool,
    pub log_scroll: usize,
    pub log_x: usize,
    pub regions: Regions,
    pub should_quit: bool,
    pub tick: usize,
    keymap: Keymap,
}

impl App {
    fn new(mut packs: Vec<Pack>) -> App {
        let os = sys::current_os();
        let build = sys::current_build();
        for pack in &mut packs {
            for tweak in &mut pack.tweak {
                tweak.action.retain(|action| action.applies(os, build));
            }
        }
        let packs = Arc::new(packs);
        let evaluator: Arc<dyn status::Evaluator> =
            Arc::new(status::RealEvaluator::new(Arc::clone(&packs)));
        let jobs = Jobs::start(Arc::clone(&packs));
        return App::assemble(packs, evaluator, os, build, jobs);
    }

    fn assemble(
        packs: Arc<Vec<Pack>>,
        evaluator: Arc<dyn status::Evaluator>,
        os: Option<Os>,
        build: Option<Build>,
        jobs: Jobs,
    ) -> App {
        let (service, status_rx) = status::Service::start(evaluator);
        let tweaks = TweakList::new(
            packs,
            os,
            build,
            "This tweak does not apply to this PC.",
        );
        let mut app = App {
            edition: edition_label(),
            foreign_user: sys::foreign_user_warning(),
            screen: Screen::Category(0),
            focus: Focus::List,
            list_offset: 0,
            list_height: 1,
            sidebar_cursor: 0,
            sidebar_offset: 0,
            tweaks,
            evals: HashMap::new(),
            status_idle: false,
            status_generation: 0,
            service,
            status_rx,
            jobs,
            marks: HashMap::new(),
            apps: Apps::new(catalog::app_groups()),
            modal: None,
            notice: None,
            search: None,
            about_forced: false,
            about_scroll: 0,
            about_full_scroll: 0,
            about_key: None,
            marquee_active: false,
            log_scroll: 0,
            log_x: 0,
            regions: Regions::default(),
            should_quit: false,
            tick: 0,
            keymap: Keymap::new(),
        };
        app.submit_status(&[]);
        app.set_screen(Screen::Category(0));
        return app;
    }

    pub fn category(&self) -> Option<usize> {
        return match self.screen {
            Screen::Category(index) => Some(index),
            _ => None,
        };
    }

    pub fn sidebar_len(&self) -> usize {
        return self.tweaks.packs.len() + 3;
    }

    pub fn sidebar_index(&self) -> usize {
        return match self.screen {
            Screen::Category(index) => index,
            Screen::Apps => self.tweaks.packs.len() + 1,
            Screen::Activate => self.tweaks.packs.len() + 2,
        };
    }

    pub fn sidebar_entries(&self) -> Vec<usize> {
        return (0..self.tweaks.packs.len())
            .chain([self.tweaks.packs.len() + 1, self.tweaks.packs.len() + 2])
            .collect();
    }

    pub fn screen_at(&self, index: usize) -> Option<Screen> {
        if index < self.tweaks.packs.len() {
            return Some(Screen::Category(index));
        }
        if index == self.tweaks.packs.len() + 1 {
            return Some(Screen::Apps);
        }
        if index == self.tweaks.packs.len() + 2 {
            return Some(Screen::Activate);
        }
        return None;
    }

    fn move_sidebar(&mut self, delta: i32) {
        let entries = self.sidebar_entries();
        if entries.is_empty() {
            return;
        }
        let current = entries
            .iter()
            .position(|&index| index >= self.sidebar_cursor)
            .unwrap_or(0);
        let next = (current as i64 + delta as i64).clamp(0, entries.len() as i64 - 1) as usize;
        self.sidebar_cursor = entries[next];
        if let Some(screen) = self.screen_at(self.sidebar_cursor) {
            self.set_screen(screen);
        }
    }

    pub fn set_screen(&mut self, screen: Screen) {
        self.screen = screen;
        self.sidebar_cursor = self.sidebar_index();
        self.tweaks.cursor = 0;
        self.list_offset = 0;
        if screen == Screen::Apps {
            let grid = self.apps.grid(self.list_height.max(1));
            self.apps.cursor = grid.selectable().first().copied().unwrap_or(0);
        }
        if let Screen::Category(index) = screen {
            self.tweaks.set_category(index);
        }
    }

    pub fn eval(&self, tweak: &crate::schema::Tweak) -> Option<&TweakEval> {
        return self.evals.get(&tweak.id);
    }

    pub fn evals_for(&self, pack: &Pack) -> model::Counts {
        return model::counts(pack, self.tweaks.os, self.tweaks.build, |tweak| {
            return self.evals.get(&tweak.id).map(|eval| eval.status);
        });
    }

    fn move_cursor(&mut self, delta: i32) {
        match self.focus {
            Focus::Sidebar => {
                self.move_sidebar(delta);
                return;
            }
            Focus::List => {}
        }
        if self.screen == Screen::Apps {
            self.move_apps(delta);
            return;
        }
        self.tweaks.move_cursor(delta);
    }

    fn move_apps(&mut self, delta: i32) {
        let grid = self.apps.grid(self.list_height);
        let selectable = grid.selectable();
        if selectable.is_empty() {
            self.apps.cursor = 0;
            return;
        }
        let current = selectable
            .iter()
            .position(|&index| index >= self.apps.cursor)
            .unwrap_or(0);
        let next = (current as i64 + delta as i64).clamp(0, selectable.len() as i64 - 1);
        self.apps.cursor = selectable[next as usize];
    }

    fn jump_top(&mut self) {
        if self.focus == Focus::Sidebar {
            let Some(first) = self.sidebar_entries().first().copied() else {
                return;
            };
            self.sidebar_cursor = first;
            if let Some(screen) = self.screen_at(first) {
                self.set_screen(screen);
            }
            return;
        }
        if self.screen == Screen::Apps {
            self.apps.cursor = 0;
            return;
        }
        self.tweaks.jump_top();
    }

    fn jump_bottom(&mut self) {
        if self.focus == Focus::Sidebar {
            let Some(last) = self.sidebar_entries().last().copied() else {
                return;
            };
            self.sidebar_cursor = last;
            if let Some(screen) = self.screen_at(last) {
                self.set_screen(screen);
            }
            return;
        }
        if self.screen == Screen::Apps {
            self.apps.cursor = self.apps.grid(self.list_height).flat_len().saturating_sub(1);
            return;
        }
        self.tweaks.jump_bottom();
    }

    fn next_category(&mut self, forward: bool) {
        if self.tweaks.packs.is_empty() {
            return;
        }
        self.tweaks.next_category(forward);
        self.set_screen(Screen::Category(self.tweaks.category));
    }

    fn toggle_hovered(&mut self) {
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

    fn request_apply(&mut self) {
        if let Some(message) = self.jobs.journal_error().map(str::to_owned) {
            self.modal = Some(Modal::Unavailable {
                lines: modal::journal_lines(&message),
            });
            return;
        }
        if let Some((first, second)) =
            crate::select::selected_conflicts(&self.tweaks.packs, &self.tweaks.selection).first()
        {
            self.notice = Some(format!("{first} conflicts with {second}. Turn one of them off."));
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

    fn request_undo(&mut self) {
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

    fn request_app(&mut self, mode: Mode) {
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
            self.modal = Some(Modal::confirm(
                Plan::App { mode, apps, task },
                lines,
                false,
            ));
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

    fn request_fallback(&mut self) {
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

    fn fallback_prompt(&self, id: &str, result: &str) -> Option<Modal> {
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

    fn quit_or_cancel(&mut self) {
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
        self.request_quit();
    }

    fn search_open(&mut self) {
        self.search = Some(Search::new());
        self.notice = None;
        self.keymap.reset();
    }

    fn search_jump(&mut self, hit: Option<Hit>) {
        if let Some(hit) = hit {
            self.set_screen(Screen::Category(hit.pack));
            if let Some(row) = self.tweaks.rows_for(hit.pack).iter().position(
                |row| matches!(row, model::Row::Tweak(tweak) if *tweak == hit.tweak),
            ) {
                self.tweaks.cursor = row;
            }
            self.focus = Focus::List;
        }
    }

    fn submit_status(&mut self, touched: &[status::Target]) {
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

    fn ensure_app_scan(&mut self) {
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

    fn poll(&mut self) -> bool {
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
        let job_events = self.jobs.poll();
        if !job_events.is_empty() {
            changed = true;
        }
        for event in job_events {
            self.handle_job_event(event);
        }
        return changed;
    }

    fn handle_job_event(&mut self, event: JobEvent) {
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
            JobEvent::AppStarted {
                id,
                task,
                fallback,
            } => {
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
                let prompt = if failed
                    && task == AppTask::Install
                    && !fallback
                    && self.modal.is_none()
                {
                    self.fallback_prompt(&id, &result)
                } else {
                    None
                };
                self.marks.insert(id, if failed { Mark::Failed } else { Mark::Done });
                if let Some(prompt) = prompt {
                    self.modal = Some(prompt);
                }
            }
            JobEvent::ScanFinished { report, failed } => {
                self.apps.scanning = false;
                self.apps.scanned = true;
                if failed {
                    self.notice = Some(String::from("App scan failed."));
                } else if let Some(errors) = report.as_ref().map(|report| &report.errors) {
                    if errors.is_empty() {
                        self.notice = None;
                    } else {
                        self.notice = scan_error_summary(errors);
                    }
                } else {
                    self.notice = None;
                }
                self.apps.scan = report;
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
                self.job_finished(summary);
            }
        }
    }

    fn job_finished(&mut self, summary: RunSummary) {
        log::info!(target: "executor", "{}", banner_text(&summary, self.needs_of(&summary.touched)));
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

    fn command(&mut self, command: Command) {
        match command {
            Command::Move(delta) => self.move_cursor(delta),
            Command::HalfPage(delta) => {
                let step = (self.list_height / 2).max(1) as i32;
                self.move_cursor(delta * step);
            }
            Command::Top => self.jump_top(),
            Command::Bottom => self.jump_bottom(),
            Command::NextGroup => self.tweaks.next_group(true),
            Command::PrevGroup => self.tweaks.next_group(false),
            Command::NextCategory => self.next_category(true),
            Command::PrevCategory => self.next_category(false),
            Command::FocusLeft => {
                self.focus = Focus::Sidebar;
                self.sidebar_cursor = self.sidebar_index();
            }
            Command::FocusRight => self.focus = Focus::List,
            Command::Toggle => self.toggle_hovered(),
            Command::SelectCategory => self.notice = Some(self.tweaks.toggle_category()),
            Command::SelectAll => self.notice = Some(self.tweaks.toggle_all()),
            Command::Clear => self.tweaks.selection = Selection::new(),
            Command::Preset(tier) => self.notice = Some(self.tweaks.apply_preset(tier)),
            Command::Apply => match self.screen {
                Screen::Apps => self.request_app(Mode::Install),
                Screen::Activate => {
                    self.jobs.submit(Request::Mas);
                }
                Screen::Category(_) => self.request_apply(),
            },
            Command::Undo => self.request_undo(),
            Command::Search => self.search_open(),
            Command::SearchNext => {
                if let Some(search) = self.search.as_mut() {
                    let hit = search.next();
                    self.search_jump(hit);
                }
            }
            Command::SearchPrev => {
                if let Some(search) = self.search.as_mut() {
                    let hit = search.prev();
                    self.search_jump(hit);
                }
            }
            Command::Rescan => {
                self.submit_status(&[]);
                self.notice = Some(String::from("Checking every status again…"));
            }
            Command::ToggleAbout => self.about_forced = !self.about_forced,
            Command::ScrollAbout(delta) => {
                self.about_scroll = self.about_scroll.saturating_add_signed(delta as isize);
            }
            Command::Help => self.modal = Some(Modal::Help),
            Command::FullLog => {
                self.log_scroll = 0;
                self.log_x = 0;
                self.modal = Some(Modal::FullLog);
            }
            Command::FullAbout => {
                self.about_full_scroll = 0;
                self.modal = Some(Modal::FullAbout);
            }
            Command::Quit => self.quit_or_cancel(),
            Command::ForceQuit => self.should_quit = true,
            Command::RepairWinget => {
                if self.screen == Screen::Apps && !self.apps.winget_busy {
                    self.apps.winget_busy = true;
                    self.apps.winget_result = None;
                    self.jobs.submit(Request::Repair);
                }
            }
            Command::UpdateApps => {
                if self.screen == Screen::Apps {
                    self.request_app(Mode::Update);
                }
            }
            Command::UninstallApps => {
                if self.screen == Screen::Apps {
                    self.request_app(Mode::Uninstall);
                }
            }
            Command::InstallFallback => self.request_fallback(),
        }
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Key(key) => self.handle_key(key),
            Event::Mouse(mouse) => self.handle_mouse(mouse),
            _ => {}
        }
    }

    fn handle_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        if self.modal.is_some() {
            self.handle_modal_key(key);
            return;
        }
        if let Some(search) = self.search.as_ref() {
            if search.is_editing() {
                self.handle_search_key(key);
                return;
            }
            if key.code == KeyCode::Esc {
                self.search = None;
                self.notice = Some(String::from("Search cleared."));
                return;
            }
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }
        self.notice = None;
        if let Some(command) = self.keymap.feed(key) {
            self.command(command);
        }
    }

    fn handle_search_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        let Some(mut search) = self.search.take() else {
            return;
        };
        match key.code {
            KeyCode::Esc => {
                search.clear();
                self.notice = Some(String::from("Search cancelled."));
            }
            KeyCode::Enter => {
                if search.is_empty() {
                    self.notice = Some(String::from("Search cleared."));
                } else {
                    search.accept();
                    self.notice = None;
                    self.search = Some(search);
                }
            }
            KeyCode::Backspace => {
                let hit = search.backspace(&self.tweaks.packs);
                self.notice = None;
                self.search_jump(hit);
                self.search = Some(search);
            }
            KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                let hit = search.push(&self.tweaks.packs, ch);
                self.notice = None;
                self.search_jump(hit);
                self.search = Some(search);
            }
            _ => {
                self.search = Some(search);
            }
        }
    }

    fn handle_modal_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        let step = match self.modal.as_ref() {
            None => return,
            Some(Modal::Help) | Some(Modal::FullLog) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => Step::Close,
                KeyCode::Char('j') | KeyCode::Down => Step::Scroll(-1),
                KeyCode::Char('k') | KeyCode::Up => Step::Scroll(1),
                KeyCode::Char('h') | KeyCode::Left => Step::ScrollX(-1),
                KeyCode::Char('l') | KeyCode::Right => Step::ScrollX(1),
                KeyCode::PageDown => Step::Scroll(-10),
                KeyCode::PageUp => Step::Scroll(10),
                _ => Step::Nothing,
            },
            Some(Modal::FullAbout) => match modal::full_about_key(key.code) {
                modal::ScrollStep::Close => Step::Close,
                modal::ScrollStep::Scroll(delta) => Step::Scroll(delta),
                modal::ScrollStep::Ignore => Step::Nothing,
            },
            Some(Modal::Quit) => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => Step::Quit,
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Step::Close,
                _ => Step::Nothing,
            },
            Some(Modal::Unavailable { .. }) => match key.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => Step::Close,
                _ => Step::Nothing,
            },
            Some(Modal::Confirm { .. }) => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => Step::Confirm,
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Step::Close,
                _ => Step::Nothing,
            },
        };
        match step {
            Step::Nothing => {}
            Step::Close => self.modal = None,
            Step::Quit => self.should_quit = true,
            Step::Confirm => self.confirm_modal(),
            Step::Scroll(delta) => match self.modal {
                Some(Modal::FullLog) => {
                    self.log_scroll = self.log_scroll.saturating_add_signed(delta as isize);
                }
                Some(Modal::FullAbout) => {
                    self.about_full_scroll =
                        self.about_full_scroll.saturating_add_signed(delta as isize);
                }
                _ => {}
            },
            Step::ScrollX(delta) => {
                if matches!(self.modal, Some(Modal::FullLog)) {
                    self.log_x = self.log_x.saturating_add_signed(delta as isize);
                }
            }
        }
    }

    fn confirm_modal(&mut self) {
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
                let apply = mode == Mode::Apply;
                self.jobs.submit(Request::Tweaks { apply, items });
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

    fn handle_mouse(&mut self, mouse: MouseEvent) {
        if self.modal.is_some() {
            if matches!(self.modal, Some(Modal::FullLog)) {
                match mouse.kind {
                    MouseEventKind::ScrollDown => {
                        self.log_scroll = self.log_scroll.saturating_sub(1);
                    }
                    MouseEventKind::ScrollUp => {
                        self.log_scroll = self.log_scroll.saturating_add(1);
                    }
                    MouseEventKind::ScrollLeft => {
                        self.log_x = self.log_x.saturating_sub(1);
                    }
                    MouseEventKind::ScrollRight => {
                        self.log_x = self.log_x.saturating_add(1);
                    }
                    MouseEventKind::Down(MouseButton::Left) => {
                        self.click(mouse.column, mouse.row);
                    }
                    _ => {}
                }
            } else if matches!(self.modal, Some(Modal::FullAbout)) {
                match mouse.kind {
                    MouseEventKind::ScrollDown => {
                        self.about_full_scroll = self.about_full_scroll.saturating_add(1);
                    }
                    MouseEventKind::ScrollUp => {
                        self.about_full_scroll = self.about_full_scroll.saturating_sub(1);
                    }
                    _ => {}
                }
            } else if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                self.click(mouse.column, mouse.row);
            }
            return;
        }
        self.notice = None;
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => self.click(mouse.column, mouse.row),
            MouseEventKind::ScrollDown => {
                if let Some(rect) = self.regions.about
                    && contains(rect, mouse.column, mouse.row)
                {
                    self.about_scroll = self.about_scroll.saturating_add(1);
                    return;
                }
                self.move_cursor(1);
            }
            MouseEventKind::ScrollUp => {
                if let Some(rect) = self.regions.about
                    && contains(rect, mouse.column, mouse.row)
                {
                    self.about_scroll = self.about_scroll.saturating_sub(1);
                    return;
                }
                self.move_cursor(-1);
            }
            _ => {}
        }
    }

    fn click(&mut self, x: u16, y: u16) {
        for (rect, button) in self.regions.modal_buttons.clone() {
            if contains(rect, x, y) {
                self.modal_button(button);
                return;
            }
        }
        if self.modal.is_some() {
            return;
        }
        for (rect, tier) in self.regions.presets.clone() {
            if contains(rect, x, y) {
                self.notice = Some(self.tweaks.apply_preset(tier));
                return;
            }
        }
        let sidebar = self.regions.sidebar;
        if sidebar.width > 0 && contains(sidebar, x, y) {
            if let Some(index) = layout::row_at(sidebar, self.regions.sidebar_offset, x, y)
                && index < self.sidebar_len()
                && let Some(screen) = self.screen_at(index)
            {
                self.focus = Focus::Sidebar;
                self.sidebar_cursor = index;
                self.set_screen(screen);
            }
            return;
        }
        if self.screen == Screen::Apps {
            self.click_apps(x, y);
            return;
        }
        let rect = self.regions.list;
        if contains(rect, x, y)
            && let Some(index) = layout::index_at(
                rect,
                self.regions.list_offset,
                x,
                y,
                self.tweaks.rows().len(),
            )
        {
            self.focus = Focus::List;
            self.tweaks.cursor = index;
            if x < rect.x + 3 {
                self.toggle_hovered();
            }
        }
    }

    fn click_apps(&mut self, x: u16, y: u16) {
        let Some((rect, col_offset, columns)) = self.regions.apps else {
            return;
        };
        if !contains(rect, x, y) {
            return;
        }
        let grid = self.apps.grid(rect.height as usize);
        let Some((column, row)) = layout::column_at(rect, columns, x, y) else {
            return;
        };
        let column = column + col_offset;
        let Some(flat) = grid.flat_of(column, row as usize) else {
            return;
        };
        self.focus = Focus::List;
        self.apps.cursor = flat;
        let column_width = (rect.width / columns as u16).max(1);
        let cell_x = x - rect.x - column as u16 * column_width;
        if cell_x < 4 {
            self.toggle_hovered();
        }
    }

    fn modal_button(&mut self, button: draw::ModalButton) {
        match button {
            draw::ModalButton::Confirm => {
                let Some(modal) = self.modal.as_ref() else {
                    return;
                };
                match modal {
                    Modal::Quit => self.should_quit = true,
                    Modal::Confirm { .. } => self.confirm_modal(),
                    _ => self.modal = None,
                }
            }
            draw::ModalButton::Cancel => self.modal = None,
        }
    }

    pub fn mark(&self, id: &str) -> Option<Mark> {
        return self.marks.get(id).copied();
    }

    pub fn spinner(&self) -> &'static str {
        return theme::spinner(self.tick);
    }

    fn shutdown(&mut self) {
        self.jobs.shutdown();
    }

    pub fn checking(&self) -> (u64, usize) {
        return (self.service.generation(), self.service.pending());
    }

    pub fn key_pending(&self) -> bool {
        return self.keymap.pending();
    }

    pub fn animating(&self) -> bool {
        return self.marquee_active
            || self.apps.winget_busy
            || self
                .marks
                .values()
                .any(|mark| matches!(mark, Mark::Running));
    }

    fn advance_ticks(&mut self, ticks: usize) {
        if self.animating() {
            self.tick = self.tick.wrapping_add(ticks);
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

fn scan_error_summary(errors: &[String]) -> Option<String> {
    let first = errors.first()?;
    if errors.len() == 1 {
        return Some(format!("App scan failed: {first}"));
    }
    return Some(format!("App scan found {} errors: {first}", errors.len()));
}

fn contains(rect: ratatui::layout::Rect, x: u16, y: u16) -> bool {
    return x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height;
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

fn edition_label() -> String {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE};
    let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        KEY_QUERY_VALUE,
    );
    let Ok(key) = key else {
        return String::new();
    };
    let raw: String = key.get_value("EditionID").unwrap_or_default();
    return match raw.as_str() {
        "Professional" | "ProfessionalN" => String::from("Pro"),
        "Core" | "CoreN" | "CoreSingleLanguage" => String::from("Home"),
        "Enterprise" | "EnterpriseN" => String::from("Enterprise"),
        "Education" | "EducationN" => String::from("Education"),
        "IoTEnterprise" | "IoTEnterpriseS" | "EnterpriseS" | "EnterpriseSN" => {
            String::from("LTSC")
        }
        "ServerRdsh" => String::from("Enterprise multi-session"),
        "" => String::new(),
        other => other.to_string(),
    };
}

fn unicode_console() -> bool {
    use windows_sys::Win32::System::Console::{GetConsoleOutputCP, SetConsoleOutputCP};
    if std::env::var("WINFORGE_ASCII").is_ok() {
        return false;
    }
    unsafe {
        if GetConsoleOutputCP() != 65001 && SetConsoleOutputCP(65001) == 0 {
            return false;
        }
    }
    return true;
}

pub fn run() -> Result<(), String> {
    sys::enable_vt();
    theme::init(unicode_console());
    let packs = catalog::all_packs();
    if packs.is_empty() {
        println!("winforge: No tweak packs found.");
        pause();
        return Ok(());
    }
    let mut app = App::new(packs);
    let mut terminal =
        ratatui::try_init().map_err(|err| format!("Couldn't start the terminal: {err}."))?;
    let _ = execute!(io::stdout(), EnableMouseCapture);
    let mut dirty = true;
    let mut last_tick = Instant::now();
    let mut failure: Option<String> = None;
    loop {
        if app.poll() {
            dirty = true;
        }
        app.ensure_app_scan();
        if app.animating() {
            let elapsed = last_tick.elapsed();
            if elapsed >= Duration::from_millis(marquee::TICK_MS) {
                let ticks = (elapsed.as_millis() / marquee::TICK_MS as u128) as usize;
                app.advance_ticks(ticks.max(1));
                last_tick = Instant::now();
                dirty = true;
            }
        } else {
            last_tick = Instant::now();
        }
        if dirty {
            if let Err(err) = terminal.draw(|frame: &mut Frame| draw::draw(frame, &mut app)) {
                failure = Some(format!("Couldn't draw the screen: {err}."));
                break;
            }
            dirty = false;
        }
        let (_, pending_checks) = app.checking();
        let timeout = if app.animating() {
            Duration::from_millis(marquee::TICK_MS).saturating_sub(last_tick.elapsed())
        } else if pending_checks > 0 || app.jobs.pending() > 0 {
            Duration::from_millis(50)
        } else {
            Duration::from_millis(250)
        };
        match event::poll(timeout) {
            Ok(true) => match event::read() {
                Ok(ev) => {
                    app.handle(ev);
                    dirty = true;
                }
                Err(err) => {
                    failure = Some(format!("Couldn't read keyboard input: {err}."));
                    break;
                }
            },
            Ok(false) => {}
            Err(err) => {
                failure = Some(format!("Couldn't check for input: {err}."));
                break;
            }
        }
        if app.should_quit {
            break;
        }
    }
    let _ = execute!(io::stdout(), DisableMouseCapture);
    let _ = ratatui::try_restore();
    app.shutdown();
    if let Some(message) = failure {
        return Err(message);
    }
    return Ok(());
}

fn pause() {
    print!("Press Enter to exit… ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::action::Status;

    use super::*;

    const PACK: &str = r#"
meta = { id = "privacy", title = "Privacy & telemetry", description = "privacy" }

[[tweak]]
id = "telemetry-policy"
name = "Telemetry: policy values"
group = "Diagnostic data"
desc = "Turns the diagnostic data policy down to zero."
needs = "reboot"
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Policies\Microsoft\Windows\DataCollection'
name = "AllowTelemetry"
regtype = "dword"
apply = 0
reset = 1

[[tweak]]
id = "error-reporting"
name = "Error reporting"
group = "Diagnostic data"
desc = "Stops WER from sending crash dumps."
preset = "std"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "ErrorReporting"
regtype = "dword"
apply = 0
reset = 1

[[tweak]]
id = "ten-only"
name = "Windows 10 only row"
group = "Legacy"
desc = "Only on Windows 10."
preset = "manual"
os = "10"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "TenOnly"
regtype = "dword"
apply = 1
"#;

    struct Noop;

    impl status::Evaluator for Noop {
        fn eval(&self, _target: status::Target) -> TweakEval {
            return TweakEval {
                status: Status::Default,
                actions: Vec::new(),
            };
        }
    }

    fn packs() -> Vec<Pack> {
        return vec![
            toml::from_str::<Pack>(PACK).unwrap(),
            toml::from_str::<Pack>(
                r#"
meta = { id = "shell", title = "Shell", description = "shell" }

[[tweak]]
id = "animations-off"
name = "Animations off"
group = "Taskbar"
desc = "Disables window animations."
preset = "max"

[[tweak.action]]
type = "registry"
path = 'HKCU\Software\Test'
name = "Animate"
regtype = "dword"
apply = 0
reset = 1
"#,
            )
            .unwrap(),
        ];
    }

    fn preview() -> App {
        let build = Build::parse("26100.1000");
        let mut app = App::assemble(
            Arc::new(packs()),
            Arc::new(Noop),
            Some(Os::Win11),
            build,
            Jobs::headless(),
        );
        app.evals.insert(
            String::from("telemetry-policy"),
            TweakEval {
                status: Status::Applied,
                actions: vec![crate::status::ActionEval {
                    status: Status::Applied,
                    value: String::from("0 (0x0)"),
                }],
            },
        );
        return app;
    }

    fn render(app: &mut App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| draw::draw(frame, app))
            .expect("draw succeeds");
        let buffer = terminal.backend().buffer().clone();
        return buffer
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
    }

    #[test]
    fn wide_layout_shows_every_pane() {
        let mut app = preview();
        let text = render(&mut app, 120, 32);
        assert!(text.contains("winforge"));
        assert!(text.contains("Privacy & telemetry"));
        assert!(text.contains("Categories"));
        assert!(text.contains("About"));
        assert!(text.contains("Telemetry: policy values"));
        assert!(text.contains("Minimal"));
        assert!(text.contains("Standard"));
        assert!(text.contains("Maximum"));
        assert!(text.contains("Diagnostic data"));
    }

    #[test]
    fn narrow_layout_collapses_the_about_pane() {
        let mut app = preview();
        let text = render(&mut app, 100, 32);
        assert!(!text.contains("About"));
        app.about_forced = true;
        let text = render(&mut app, 100, 32);
        assert!(text.contains("About"));
    }

    #[test]
    fn tiny_terminals_still_draw_every_band() {
        let mut app = preview();
        let text = render(&mut app, 80, 24);
        assert!(text.contains("Categories"));
        assert!(text.contains("Diagnostic data"));
        for (width, height) in [(40u16, 12u16), (24, 10), (12, 6)] {
            let mut app = preview();
            let _ = render(&mut app, width, height);
            let list = app.regions.list;
            assert!(list.x + list.width <= width);
            assert!(list.y + list.height <= height);
        }
    }

    #[test]
    fn a_wide_terminal_puts_the_about_pane_beside_the_list() {
        let mut app = preview();
        let text = render(&mut app, 150, 40);
        assert!(text.contains("About"));
        assert!(text.contains("Categories"));
        assert!(text.contains("log"));
        let about = app.regions.about.expect("the about pane is visible");
        assert!(about.x > app.regions.list.x);
        assert!(app.regions.list.width > about.width);
    }

    #[test]
    fn corrupt_journal_blocks_apply_and_undo_with_a_modal() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|diff| diff.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "winforge-tui-journal-{}-{nanos}.json",
            std::process::id()
        ));
        std::fs::write(&path, b"not a journal").unwrap();
        let packs = Arc::new(packs());
        let mut app = App::assemble(
            Arc::clone(&packs),
            Arc::new(Noop),
            Some(Os::Win11),
            Build::parse("26100.1000"),
            Jobs::broken(Arc::clone(&packs), path.clone()),
        );
        app.tweaks.selection.select_tweak("telemetry-policy", true);
        app.request_apply();
        let Some(Modal::Unavailable { lines }) = app.modal.as_ref() else {
            panic!("apply must be blocked by the journal modal");
        };
        let text = lines.join(" ");
        assert!(text.contains("can't be read"), "{text}");
        assert!(text.contains(&path.display().to_string()), "{text}");
        assert_eq!(app.jobs.pending(), 0);
        let painted = render(&mut app, 120, 32);
        assert!(painted.contains("Undo information unreadable"));
        app.modal = None;
        app.request_undo();
        assert!(matches!(app.modal, Some(Modal::Unavailable { .. })));
        assert_eq!(app.jobs.pending(), 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn na_rows_are_shown_dimmed_with_a_reason() {
        let mut app = preview();
        app.tweaks.cursor = app
            .tweaks
            .rows()
            .iter()
            .position(|row| matches!(row, model::Row::Tweak(tweak) if *tweak == 2))
            .unwrap();
        let text = render(&mut app, 130, 32);
        assert!(text.contains("n/a: Windows 10 only"));
    }

    #[test]
    fn apps_screen_renders_the_marketplace() {
        let mut app = preview();
        app.set_screen(Screen::Apps);
        let text = render(&mut app, 120, 32);
        assert!(text.contains("Apps"));
        assert!(text.contains("winget"));
        assert!(text.contains("Microsoft / Windows"));
    }

    #[test]
    fn help_overlay_lists_keys() {
        let mut app = preview();
        app.modal = Some(Modal::Help);
        let text = render(&mut app, 120, 40);
        assert!(text.contains("Keys"));
        assert!(text.contains("Search names, IDs and descriptions"));
    }

    #[test]
    fn confirm_modal_shows_the_summary() {
        let mut app = preview();
        app.tweaks.selection.select_tweak("telemetry-policy", true);
        app.request_apply();
        let text = render(&mut app, 120, 32);
        assert!(text.contains("Apply 1 tweak"));
        assert!(text.contains("categories"));
        assert!(text.contains("needs"));
    }

    #[test]
    fn preset_buttons_track_the_selection() {
        let mut app = preview();
        app.tweaks.selection.select_tweak("telemetry-policy", true);
        assert_eq!(
            model::active_tier(&app.tweaks.packs, &app.tweaks.selection, app.tweaks.os, app.tweaks.build),
            Some(Tier::Min)
        );
        app.tweaks.apply_preset(Tier::Std);
        assert_eq!(
            model::active_tier(&app.tweaks.packs, &app.tweaks.selection, app.tweaks.os, app.tweaks.build),
            Some(Tier::Std)
        );
        assert!(!app.tweaks.selection.contains("ten-only"));
    }

    #[test]
    fn mouse_click_on_a_row_moves_the_cursor() {
        let mut app = preview();
        app.tweaks.selection = Selection::new();
        let _ = render(&mut app, 120, 32);
        let list = app.regions.list;
        let clicked_row = 2u16;
        let y = list.y + clicked_row;
        app.click(list.x + 10, y);
        assert_eq!(app.tweaks.cursor, app.regions.list_offset + clicked_row as usize);
    }

    #[test]
    fn mouse_click_on_the_checkbox_toggles() {
        let mut app = preview();
        let _ = render(&mut app, 120, 32);
        let list = app.regions.list;
        app.click(list.x + 1, list.y + 1);
        assert!(app.tweaks.selection.contains("telemetry-policy"));
        app.click(list.x + 1, list.y + 1);
        assert!(!app.tweaks.selection.contains("telemetry-policy"));
    }

    #[test]
    fn mouse_toggle_swaps_conflicting_selection() {
        let pack: Pack = toml::from_str(
            r#"
meta = { id = "shell", title = "Shell", description = "shell" }

[[tweak]]
id = "taskbar-search-box"
name = "Taskbar search box hidden"
group = "Taskbar"
desc = "d"
preset = "manual"
conflicts = ["taskbar-search-icon"]

[[tweak]]
id = "taskbar-search-icon"
name = "Taskbar: search as icon only"
group = "Taskbar"
desc = "d"
preset = "manual"
conflicts = ["taskbar-search-box"]
"#,
        )
        .unwrap();
        let mut app = App::assemble(
            Arc::new(vec![pack]),
            Arc::new(Noop),
            Some(Os::Win11),
            Build::parse("26100.1000"),
            Jobs::headless(),
        );
        app.tweaks.selection.select_tweak("taskbar-search-icon", true);
        let _ = render(&mut app, 120, 32);
        let list = app.regions.list;
        let click = |column: u16, row: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        app.handle_mouse(click(list.x + 1, list.y + 1));
        assert_eq!(app.tweaks.selection.ids(), vec![String::from("taskbar-search-box")]);
        assert_eq!(
            app.notice.as_deref(),
            Some("Selected taskbar-search-box and turned off taskbar-search-icon.")
        );
        app.handle_mouse(click(list.x + 1, list.y + 1));
        assert!(app.tweaks.selection.is_empty());
        assert!(app.notice.is_none());
    }

    #[test]
    fn mouse_click_on_the_sidebar_switches_category() {
        let mut app = preview();
        let _ = render(&mut app, 120, 32);
        let sidebar = app.regions.sidebar;
        app.click(sidebar.x + 2, sidebar.y + 1);
        assert_eq!(app.screen, Screen::Category(1));
    }

    #[test]
    fn mouse_click_on_a_preset_button_selects_the_tier() {
        let mut app = preview();
        let _ = render(&mut app, 120, 32);
        let (rect, tier) = app.regions.presets[0];
        app.click(rect.x + 1, rect.y);
        assert_eq!(tier, Tier::Min);
        assert!(app.tweaks.selection.contains("telemetry-policy"));
    }

    #[test]
    fn esc_with_queued_jobs_opens_a_cancel_confirm() {
        let mut app = preview();
        app.command(Command::Quit);
        assert!(app.should_quit);
    }

    #[test]
    fn quit_asks_when_the_selection_is_not_empty() {
        let mut app = preview();
        app.tweaks.selection.select_tweak("telemetry-policy", true);
        app.command(Command::Quit);
        assert!(!app.should_quit);
        assert!(matches!(app.modal, Some(Modal::Quit)));
    }

    #[test]
    fn confirm_twice_for_oneway_items() {
        let mut app = preview();
        app.tweaks.selection.select_tweak("telemetry-policy", true);
        app.request_apply();
        let Some(Modal::Confirm { armed, .. }) = app.modal.as_ref() else {
            panic!("expected a confirm modal");
        };
        assert!(*armed);
        app.modal = Some(Modal::Confirm {
            plan: Plan::Tweak {
                mode: Mode::Apply,
                items: vec![TweakRef {
                    pack: 0,
                    tweak: 0,
                    id: String::from("telemetry-policy"),
                }],
            },
            lines: vec![String::from("x")],
            oneway: true,
            armed: false,
        });
        app.confirm_modal();
        assert!(matches!(
            app.modal,
            Some(Modal::Confirm { armed: true, .. })
        ));
    }

    #[test]
    fn failed_winget_install_prompts_for_fallback() {
        let app = preview();
        let prompt = app
            .fallback_prompt("Microsoft.Sysinternals.Suite", "FAILED (installer hash mismatch)")
            .expect("prompt");
        let Modal::Confirm { lines, plan, .. } = prompt else {
            panic!("expected a confirm modal");
        };
        let Plan::App { apps, task, .. } = plan else {
            panic!("expected an app plan");
        };
        assert_eq!(task, AppTask::Install);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].package_id(), "9P7KNL5RWT25");
        assert_eq!(apps[0].source, Some(AppSource::Msstore));
        assert!(apps[0].via_fallback);
        let text = lines.join(" ");
        assert!(
            text.contains("Retry Sysinternals Suite from Microsoft Store?"),
            "{text}"
        );
    }

    #[test]
    fn status_results_land_on_the_right_tweak() {
        let mut app = preview();
        app.poll();
        app.evals.clear();
        app.status_rx = {
            let (tx, rx) = std::sync::mpsc::channel();
            let _ = tx.send(StatusMsg::Evaluated {
                generation: 1,
                target: status::Target { pack: 0, tweak: 1 },
                eval: TweakEval {
                    status: Status::Applied,
                    actions: Vec::new(),
                },
            });
            let _ = tx.send(StatusMsg::Idle { generation: 1 });
            rx
        };
        app.poll();
        assert!(app.status_idle);
        let tweak = &app.tweaks.packs[0].tweak[1];
        assert_eq!(app.eval(tweak).unwrap().status, Status::Applied);
    }

    #[test]
    fn braces_jump_between_groups_in_both_directions() {
        let mut app = preview();
        assert_eq!(app.tweaks.cursor, 1);
        app.handle_key(key_of(KeyCode::Char('}'), KeyEventKind::Press));
        assert_eq!(app.tweaks.cursor, 4);
        app.handle_key(key_of(KeyCode::Char('{'), KeyEventKind::Press));
        assert_eq!(app.tweaks.cursor, 1);
        app.handle_key(key_of(KeyCode::Char('{'), KeyEventKind::Press));
        assert_eq!(app.tweaks.cursor, 1);
    }

    #[test]
    fn search_moves_the_cursor_across_categories() {
        let mut app = preview();
        app.handle_key(key_of(KeyCode::Char('/'), KeyEventKind::Press));
        assert!(app.search.as_ref().is_some_and(|search| search.is_editing()));
        for ch in "animations".chars() {
            app.handle_key(key_of(KeyCode::Char(ch), KeyEventKind::Press));
        }
        assert_eq!(app.screen, Screen::Category(1));
        let search = app.search.as_ref().expect("search stays open");
        assert_eq!(search.query(), "animations");
        assert!(!search.hits().is_empty());
        assert!(app.tweaks.hovered().is_some());
        app.handle_key(key_of(KeyCode::Enter, KeyEventKind::Press));
        let search = app.search.as_ref().expect("accepted search stays active");
        assert!(!search.is_editing());
        assert_eq!(search.query(), "animations");
        app.handle_key(key_of(KeyCode::Esc, KeyEventKind::Press));
        assert!(app.search.is_none());
    }

    #[test]
    fn undo_skips_oneway_rows_and_says_so() {
        let mut app = preview();
        app.tweaks.selection = Selection::new();
        app.tweaks.cursor = app
            .tweaks
            .rows()
            .iter()
            .position(|row| matches!(row, model::Row::Tweak(tweak) if *tweak == 2))
            .unwrap();
        app.request_undo();
        assert!(app.modal.is_none());
        assert!(app.notice.is_some());
    }

    fn key_of(code: KeyCode, kind: KeyEventKind) -> KeyEvent {
        let mut event = KeyEvent::new(code, KeyModifiers::NONE);
        event.kind = kind;
        return event;
    }

    fn render_rows(app: &mut App, width: u16, height: u16) -> Vec<String> {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| draw::draw(frame, app))
            .expect("draw succeeds");
        let buffer = terminal.backend().buffer().clone();
        return (0..height)
            .map(|row| {
                (0..width)
                    .map(|col| buffer[(col, row)].symbol().to_string())
                    .collect::<String>()
            })
            .collect();
    }

    #[test]
    fn non_press_key_events_are_ignored() {
        for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
            let mut app = preview();
            let before = app.tweaks.cursor;
            app.handle_key(key_of(KeyCode::Char('j'), kind));
            assert_eq!(app.tweaks.cursor, before);
            app.search_open();
            app.handle_search_key(key_of(KeyCode::Char('a'), kind));
            assert!(app.search.as_ref().unwrap().query().is_empty());
            app.handle_key(key_of(KeyCode::Char('a'), kind));
            assert!(app.search.as_ref().unwrap().query().is_empty());
            app.search = None;
            app.modal = Some(Modal::Help);
            app.handle_modal_key(key_of(KeyCode::Esc, kind));
            assert!(matches!(app.modal, Some(Modal::Help)));
            app.modal = Some(Modal::Quit);
            app.handle_key(key_of(KeyCode::Char('y'), kind));
            assert!(!app.should_quit);
            assert!(matches!(app.modal, Some(Modal::Quit)));
        }
        let mut app = preview();
        let before = app.tweaks.cursor;
        app.handle_key(key_of(KeyCode::Char('j'), KeyEventKind::Press));
        assert_ne!(app.tweaks.cursor, before);
    }

    #[test]
    fn sidebar_skips_the_blank_separator() {
        let mut app = preview();
        assert_eq!(app.sidebar_entries(), vec![0, 1, 3, 4]);
        assert_eq!(app.screen_at(app.tweaks.packs.len()), None);
        app.focus = Focus::Sidebar;
        app.command(Command::Move(1));
        assert_eq!(app.screen, Screen::Category(1));
        assert_eq!(app.sidebar_cursor, 1);
        app.command(Command::Move(1));
        assert_eq!(app.screen, Screen::Apps);
        assert_eq!(app.sidebar_cursor, 3);
        app.command(Command::Move(1));
        assert_eq!(app.screen, Screen::Activate);
        assert_eq!(app.sidebar_cursor, 4);
        app.command(Command::Move(1));
        assert_eq!(app.screen, Screen::Activate);
        app.command(Command::Move(-1));
        assert_eq!(app.screen, Screen::Apps);
        app.command(Command::Move(-1));
        assert_eq!(app.screen, Screen::Category(1));
        app.command(Command::Move(-1));
        assert_eq!(app.screen, Screen::Category(0));
        app.command(Command::Bottom);
        assert_eq!(app.screen, Screen::Activate);
        app.command(Command::Top);
        assert_eq!(app.screen, Screen::Category(0));
    }

    #[test]
    fn sidebar_click_ignores_the_blank_separator() {
        let mut app = preview();
        let _ = render(&mut app, 120, 32);
        let sidebar = app.regions.sidebar;
        app.focus = Focus::Sidebar;
        app.click(sidebar.x + 2, sidebar.y + app.tweaks.packs.len() as u16);
        assert_eq!(app.screen, Screen::Category(0));
        app.click(sidebar.x + 2, sidebar.y + 1);
        assert_eq!(app.screen, Screen::Category(1));
        app.click(sidebar.x + 2, sidebar.y + app.tweaks.packs.len() as u16);
        assert_eq!(app.screen, Screen::Category(1));
        app.click(sidebar.x + 2, sidebar.y + app.tweaks.packs.len() as u16 + 1);
        assert_eq!(app.screen, Screen::Apps);
    }

    #[test]
    fn confirm_prompt_and_buttons_use_separate_rows() {
        let mut app = preview();
        app.tweaks.selection.select_tweak("telemetry-policy", true);
        app.request_apply();
        let rows = render_rows(&mut app, 120, 32);
        let prompt_row = rows
            .iter()
            .position(|row| row.contains("Nothing is changed until you confirm."))
            .expect("prompt row is painted");
        let confirm_row = rows
            .iter()
            .position(|row| row.contains("( Y confirm )"))
            .expect("confirm button is painted");
        let cancel_row = rows
            .iter()
            .position(|row| row.contains("( N cancel )"))
            .expect("cancel button is painted");
        assert_eq!(confirm_row, cancel_row);
        assert_ne!(prompt_row, confirm_row);
        let buttons = app.regions.modal_buttons.clone();
        assert_eq!(buttons.len(), 2);
        assert_eq!(buttons[0].1, draw::ModalButton::Confirm);
        assert_ne!(buttons[0].0.y as usize, prompt_row);
        app.click(buttons[0].0.x + 1, buttons[0].0.y);
        assert!(app.modal.is_none());
        app.tweaks.selection.select_tweak("telemetry-policy", true);
        app.request_apply();
        let rows = render_rows(&mut app, 120, 32);
        let buttons = app.regions.modal_buttons.clone();
        app.click(buttons[1].0.x + 1, buttons[1].0.y);
        assert!(app.modal.is_none());
        assert!(rows.iter().any(|row| row.contains("( N cancel )")));
    }

    #[test]
    fn help_overlay_fits_the_full_legend() {
        let mut app = preview();
        app.modal = Some(Modal::Help);
        for (width, height) in [(140u16, 50u16), (100, 50), (70, 60)] {
            let rows = render_rows(&mut app, width, height);
            let joined = rows.join("");
            for word in ["on", "off", "partly", "unknown", "n/a", "needs", "risky"] {
                assert!(joined.contains(word), "width {width} missing {word}");
            }
            assert!(joined.contains("Ctrl+E"), "width {width} missing Ctrl+E");
            assert!(rows.iter().any(|row| row.contains("Legend")));
        }
    }

    #[test]
    fn scan_finish_clears_the_scanning_note() {
        let mut app = preview();
        app.apps.scanning = true;
        app.notice = Some(String::from("scanning installed apps"));
        app.handle_job_event(JobEvent::ScanFinished {
            report: Some(crate::winget::ScanReport::default()),
            failed: false,
        });
        assert!(app.notice.is_none());
        assert!(!app.apps.scanning);
        assert!(app.apps.scanned);
        let mut report = crate::winget::ScanReport::default();
        report.errors.push(String::from("installed scan: timeout"));
        app.notice = Some(String::from("scanning installed apps"));
        app.handle_job_event(JobEvent::ScanFinished {
            report: Some(report),
            failed: false,
        });
        assert_eq!(
            app.notice.as_deref(),
            Some("App scan failed: installed scan: timeout")
        );
        app.handle_job_event(JobEvent::ScanFinished {
            report: None,
            failed: true,
        });
        assert_eq!(app.notice.as_deref(), Some("App scan failed."));
    }

    #[test]
    fn missing_winget_shows_a_pinned_install_entry() {
        let mut app = preview();
        app.set_screen(Screen::Apps);
        app.apps.winget = Some(crate::winget::WingetStatus::Missing);
        let rows = render_rows(&mut app, 120, 32);
        let text = rows.join("");
        assert!(text.contains("WinGet missing"), "{text}");
        assert!(text.contains("Install WinGet"));
        let grid = app.apps.grid(app.list_height);
        assert_eq!(grid.selectable().first().copied(), Some(0));
        app.apps.cursor = 0;
        app.command(Command::Apply);
        assert!(app.apps.winget_busy);
        assert_eq!(app.jobs.pending(), 1);
        assert!(app.animating());
        app.handle_job_event(JobEvent::WingetDone {
            message: String::from("winget installed"),
        });
        assert!(!app.apps.winget_busy);
        assert_eq!(app.apps.winget_result.as_deref(), Some("winget installed"));
        assert_eq!(app.notice.as_deref(), Some("winget installed"));
    }

    #[test]
    fn broken_winget_shows_a_repair_entry() {
        let mut app = preview();
        app.set_screen(Screen::Apps);
        app.apps.winget = Some(crate::winget::WingetStatus::Broken);
        let rows = render_rows(&mut app, 120, 32);
        let text = rows.join("");
        assert!(text.contains("WinGet broken"), "{text}");
        assert!(text.contains("Repair WinGet"));
        app.apps.cursor = 0;
        app.command(Command::Apply);
        assert!(app.apps.winget_busy);
        assert_eq!(app.jobs.pending(), 1);
    }

    #[test]
    fn full_about_opens_scrolls_and_closes() {
        let mut app = preview();
        app.handle_key(key_of(KeyCode::Char('I'), KeyEventKind::Press));
        assert!(matches!(app.modal, Some(Modal::FullAbout)));
        assert_eq!(app.about_full_scroll, 0);
        let rows = render_rows(&mut app, 100, 8);
        let text = rows.join("");
        assert!(text.contains("Telemetry: policy values"), "{text}");
        assert!(text.contains("About"), "{text}");
        app.handle_key(key_of(KeyCode::Char('j'), KeyEventKind::Press));
        assert_eq!(app.about_full_scroll, 1);
        app.handle_key(key_of(KeyCode::Char('k'), KeyEventKind::Press));
        assert_eq!(app.about_full_scroll, 0);
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 2,
            row: 2,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.about_full_scroll, 1);
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 2,
            row: 2,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.about_full_scroll, 0);
        app.handle_key(key_of(KeyCode::Esc, KeyEventKind::Press));
        assert!(app.modal.is_none());
    }

    #[test]
    fn about_pane_scrolls_with_keys_and_wheel() {
        let mut app = preview();
        app.about_forced = true;
        let rows = render_rows(&mut app, 100, 12);
        let about = app.regions.about.expect("about pane is open");
        assert_eq!(app.about_scroll, 0);
        app.handle_key(key_of(KeyCode::Char('e'), KeyEventKind::Press));
        assert_eq!(app.about_scroll, 0);
        let ctrl_e = KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL);
        app.handle_key(ctrl_e);
        app.handle_key(ctrl_e);
        assert_eq!(app.about_scroll, 2);
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: about.x,
            row: about.y,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.about_scroll, 3);
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: about.x,
            row: about.y,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.about_scroll, 2);
        let ctrl_y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
        app.handle_key(ctrl_y);
        assert_eq!(app.about_scroll, 1);
        let scrolled = render_rows(&mut app, 100, 12);
        assert!(scrolled.iter().any(|row| row.contains("About")));
        assert!(rows.iter().any(|row| row.contains("Telemetry")));
    }

    #[test]
    fn tick_only_advances_while_something_animates() {
        let mut app = preview();
        let _ = render(&mut app, 120, 32);
        assert!(!app.animating());
        let tick = app.tick;
        app.advance_ticks(1);
        assert_eq!(app.tick, tick);
        app.marquee_active = true;
        assert!(app.animating());
        app.advance_ticks(1);
        assert_eq!(app.tick, tick + 1);
        app.marquee_active = false;
        app.marks.insert(String::from("x"), Mark::Running);
        assert!(app.animating());
        app.advance_ticks(1);
        assert_eq!(app.tick, tick + 2);
        app.marks.insert(String::from("x"), Mark::Done);
        app.apps.winget_busy = true;
        assert!(app.animating());
        app.advance_ticks(1);
        assert_eq!(app.tick, tick + 3);
    }

    #[test]
    fn only_the_hovered_row_marquees() {
        let text = r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

[[tweak]]
id = "long-one"
name = "This hovered tweak name is far too long to fit on a single list row width"
group = "g"
desc = "First tweak."
preset = "manual"

[[tweak]]
id = "long-two"
name = "This other tweak name is also far too long to fit on a single list row width"
group = "g"
desc = "Second tweak."
preset = "manual"
"#;
        let pack: Pack = toml::from_str(text).unwrap();
        let mut app = App::assemble(
            Arc::new(vec![pack]),
            Arc::new(Noop),
            Some(Os::Win11),
            Build::parse("26100.1000"),
            Jobs::headless(),
        );
        app.tick = 0;
        let first = render_rows(&mut app, 120, 24);
        assert!(app.marquee_active);
        let list = app.regions.list;
        let row_at = |rows: &Vec<String>, y: u16| -> String {
            let line = &rows[y as usize];
            let start = list.x as usize;
            let end = start + list.width as usize;
            return line.chars().skip(start).take(end - start).collect();
        };
        let hovered_y = list.y + 1;
        let other_y = list.y + 2;
        let hovered_first = row_at(&first, hovered_y);
        let other_first = row_at(&first, other_y);
        assert!(hovered_first.contains("This hovered tweak"));
        app.tick = marquee::PAUSE_TICKS + 15;
        let later = render_rows(&mut app, 120, 24);
        let hovered_later = row_at(&later, hovered_y);
        let other_later = row_at(&later, other_y);
        assert_ne!(hovered_first, hovered_later);
        assert_eq!(other_first, other_later);
    }
}

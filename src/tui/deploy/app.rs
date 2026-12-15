use std::path::PathBuf;
use std::sync::Arc;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::schema::{Build, Os, Pack};
use crate::select::{self, Selection, Tier};
use crate::tui::deploy::detect::FirmwareMode;
use crate::tui::deploy::disks::{Disk, obvious_disk};
use crate::tui::deploy::editions::{Edition, default_edition_index, picker_needed};
use crate::tui::deploy::layout::{
    self, GIB, Layout, LayoutKind, PartitionPlan, default_c_bytes, parse_size,
};
use crate::tui::deploy::plan::{
    self, DeployPlan, InteractionTier, WipeChoice, choose_tier, validate_credentials,
};
use crate::tui::{model, theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Disk,
    Layout,
    Edition,
    Tweaks,
    Account,
    Wipe,
    Confirm,
    Shell,
    FirmwareBlocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountField {
    Username,
    Password,
    Confirm,
}

impl AccountField {
    pub fn next(self) -> AccountField {
        return match self {
            AccountField::Username => AccountField::Password,
            AccountField::Password => AccountField::Confirm,
            AccountField::Confirm => AccountField::Username,
        };
    }

    pub fn previous(self) -> AccountField {
        return match self {
            AccountField::Username => AccountField::Confirm,
            AccountField::Password => AccountField::Username,
            AccountField::Confirm => AccountField::Password,
        };
    }

    pub fn label(self) -> &'static str {
        return match self {
            AccountField::Username => "username",
            AccountField::Password => "password",
            AccountField::Confirm => "confirm password",
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TweaksFocus {
    Categories,
    List,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WipeOption {
    Wipe,
    Preserve,
    Cancel,
}

impl WipeOption {
    pub fn label(self) -> &'static str {
        return match self {
            WipeOption::Wipe => "Wipe clean",
            WipeOption::Preserve => "Preserve personal files to C:\\Windows.old",
            WipeOption::Cancel => "Cancel deploy",
        };
    }

    pub fn detail(self) -> &'static str {
        return match self {
            WipeOption::Wipe => "Erase every partition on the target disk and install clean",
            WipeOption::Preserve => "Keep filtered personal files and Roaming in C:\\Windows.old",
            WipeOption::Cancel => "Stop and change nothing",
        };
    }
}

pub struct DeployApp {
    pub packs: Arc<Vec<Pack>>,
    pub os: Option<Os>,
    pub build: Option<Build>,
    pub firmware: FirmwareMode,
    pub image_path: Option<PathBuf>,
    pub tier: InteractionTier,
    pub screen: Screen,
    pub disks: Vec<Disk>,
    pub disk_cursor: usize,
    pub disk_index: usize,
    pub layout_cursor: usize,
    pub layout_kind: LayoutKind,
    pub c_size_text: String,
    pub c_bytes: u64,
    pub advanced_data: bool,
    pub editing_size: bool,
    pub layout_error: Option<String>,
    pub editions: Vec<Edition>,
    pub edition_cursor: usize,
    pub edition_index: usize,
    pub selection: Selection,
    pub category_cursor: usize,
    pub tweak_cursor: usize,
    pub tweaks_focus: TweaksFocus,
    pub username: String,
    pub password: String,
    pub password_confirm: String,
    pub field: AccountField,
    pub wipe_choice: Option<WipeChoice>,
    pub wipe_cursor: usize,
    pub predeclared_wipe: Option<WipeChoice>,
    pub notice: Option<String>,
    pub outcome: Option<super::Outcome>,
    pub should_quit: bool,
}

impl DeployApp {
    pub fn new(
        packs: Vec<Pack>,
        disks: Vec<Disk>,
        editions: Vec<Edition>,
        tier_override: Option<InteractionTier>,
        predeclared_wipe: Option<WipeChoice>,
        firmware: FirmwareMode,
        notice: Option<String>,
    ) -> DeployApp {
        let tier = tier_override.unwrap_or_else(|| choose_tier(&disks, predeclared_wipe));
        let disk_index = obvious_disk(&disks).unwrap_or(0);
        let edition_index = default_edition_index(&editions);
        let default_c = disks
            .get(disk_index)
            .map(|disk| default_c_bytes(disk.size_bytes))
            .unwrap_or(layout::MIN_WINDOWS_BYTES);
        let mut app = DeployApp {
            packs: Arc::new(packs),
            os: None,
            build: None,
            firmware,
            image_path: None,
            tier,
            screen: Screen::Disk,
            disks,
            disk_cursor: disk_index,
            disk_index,
            layout_cursor: 0,
            layout_kind: LayoutKind::WholeDisk,
            c_size_text: gb_text(default_c),
            c_bytes: default_c,
            advanced_data: false,
            editing_size: false,
            layout_error: None,
            editions,
            edition_cursor: edition_index,
            edition_index,
            selection: Selection::new(),
            category_cursor: 0,
            tweak_cursor: 0,
            tweaks_focus: TweaksFocus::List,
            username: String::new(),
            password: String::new(),
            password_confirm: String::new(),
            field: AccountField::Username,
            wipe_choice: None,
            wipe_cursor: 0,
            predeclared_wipe,
            notice,
            outcome: None,
            should_quit: false,
        };
        app.reset_tweak_cursor();
        app.screen = app.initial_screen();
        return app;
    }

    fn initial_screen(&self) -> Screen {
        if self.firmware == FirmwareMode::Bios {
            return Screen::FirmwareBlocked;
        }
        if self.tier == InteractionTier::Shell {
            return Screen::Shell;
        }
        if self.tier == InteractionTier::Guided {
            return Screen::Disk;
        }
        return self.auto_entry();
    }

    fn auto_entry(&self) -> Screen {
        if self.selected_disk().is_none() {
            return Screen::Disk;
        }
        if self.layout_plan().is_err() && self.layout_kind == LayoutKind::WholeDisk {
            return Screen::Layout;
        }
        if picker_needed(&self.editions) {
            return Screen::Edition;
        }
        return Screen::Tweaks;
    }

    pub fn selected_disk(&self) -> Option<&Disk> {
        return self.disks.get(self.disk_index);
    }

    pub fn current_layout(&self) -> Layout {
        return match self.layout_kind {
            LayoutKind::WholeDisk => Layout::WholeDisk,
            LayoutKind::WithData => Layout::WithData {
                c_bytes: self.c_bytes,
            },
            LayoutKind::KeepOtherDisks => Layout::KeepOtherDisks,
            LayoutKind::Advanced => Layout::Advanced {
                c_bytes: self.c_bytes,
                data: self.advanced_data,
            },
        };
    }

    pub fn layout_plan(&self) -> Result<PartitionPlan, String> {
        let Some(disk) = self.selected_disk() else {
            return Err(String::from("no target disk selected"));
        };
        return layout::plan(disk.size_bytes, &self.current_layout());
    }

    pub fn wipe_options(&self) -> Vec<WipeOption> {
        let Some(disk) = self.selected_disk() else {
            return Vec::new();
        };
        if disk.has_windows() {
            return vec![WipeOption::Wipe, WipeOption::Preserve, WipeOption::Cancel];
        }
        if !disk.is_empty() {
            return vec![WipeOption::Wipe, WipeOption::Cancel];
        }
        return Vec::new();
    }

    pub fn needs_wipe_step(&self) -> bool {
        if let Some(disk) = self.selected_disk() {
            return plan::has_existing_content(disk);
        }
        return false;
    }

    pub fn rows_for(&self, category: usize) -> Vec<model::Row> {
        return match self.packs.get(category) {
            Some(pack) => model::rows(pack),
            None => Vec::new(),
        };
    }

    pub fn hovered_tweak(&self) -> Option<(usize, usize)> {
        let rows = self.rows_for(self.category_cursor);
        return match rows.get(self.tweak_cursor) {
            Some(model::Row::Tweak(index)) => Some((self.category_cursor, *index)),
            _ => None,
        };
    }

    pub fn category_selected(&self, category: usize) -> (usize, usize) {
        let Some(pack) = self.packs.get(category) else {
            return (0, 0);
        };
        let selected = pack
            .tweak
            .iter()
            .filter(|tweak| self.selection.contains(&tweak.id))
            .count();
        return (selected, pack.tweak.len());
    }

    fn reset_tweak_cursor(&mut self) {
        let rows = self.rows_for(self.category_cursor);
        self.tweak_cursor = rows
            .iter()
            .position(|row| matches!(row, model::Row::Tweak(_)))
            .unwrap_or(0);
    }

    fn selectable_tweak_indices(&self, category: usize) -> Vec<usize> {
        let rows = self.rows_for(category);
        return rows
            .iter()
            .enumerate()
            .filter_map(|(position, row)| match row {
                model::Row::Tweak(_) => Some(position),
                model::Row::Group(_) => None,
            })
            .collect();
    }

    fn move_category(&mut self, delta: i32) {
        if self.packs.is_empty() {
            return;
        }
        let next = (self.category_cursor as i64 + delta as i64)
            .clamp(0, self.packs.len() as i64 - 1) as usize;
        self.category_cursor = next;
        self.reset_tweak_cursor();
    }

    fn move_tweak(&mut self, delta: i32) {
        let positions = self.selectable_tweak_indices(self.category_cursor);
        if positions.is_empty() {
            self.tweak_cursor = 0;
            return;
        }
        let current = positions
            .iter()
            .position(|position| *position >= self.tweak_cursor)
            .unwrap_or(0);
        let next = (current as i64 + delta as i64).clamp(0, positions.len() as i64 - 1);
        self.tweak_cursor = positions[next as usize];
    }

    pub fn toggle_tweak(&mut self) {
        let Some((category, tweak_index)) = self.hovered_tweak() else {
            return;
        };
        let Some(pack) = self.packs.get(category) else {
            return;
        };
        let Some(tweak) = pack.tweak.get(tweak_index) else {
            return;
        };
        let id = tweak.id.clone();
        if !self.selection.contains(&id)
            && let Some(other) = select::first_conflict(&self.packs, &self.selection, &id)
        {
            self.notice = Some(format!("{id} conflicts with {other}; clear {other} first"));
            return;
        }
        self.selection.toggle(&id);
    }

    pub fn toggle_category(&mut self) {
        let Some(pack) = self.packs.get(self.category_cursor) else {
            return;
        };
        let ids: Vec<String> = pack.tweak.iter().map(|tweak| tweak.id.clone()).collect();
        let selected = ids.iter().filter(|id| self.selection.contains(id)).count();
        let on = model::select_all_mode(selected, ids.len());
        for id in &ids {
            self.selection.select_tweak(id, on);
        }
        self.notice = Some(format!(
            "{} {}",
            if on { "selected" } else { "cleared" },
            pack.meta.title
        ));
    }

    pub fn toggle_all(&mut self) {
        let mut ids: Vec<String> = Vec::new();
        for pack in self.packs.iter() {
            for tweak in &pack.tweak {
                ids.push(tweak.id.clone());
            }
        }
        let selected = ids.iter().filter(|id| self.selection.contains(id)).count();
        let on = model::select_all_mode(selected, ids.len());
        for id in &ids {
            self.selection.select_tweak(id, on);
        }
        self.notice = Some(String::from(if on {
            "selected every tweak"
        } else {
            "cleared every tweak"
        }));
    }

    pub fn apply_preset(&mut self, tier: Tier) {
        self.selection.apply_preset(&self.packs, tier, true);
        let hint = model::preset_hint(&self.packs, self.os, self.build, tier);
        self.notice = Some(format!("{hint} selected"));
    }

    pub fn confirm_disk(&mut self) {
        let Some(disk) = self.disks.get(self.disk_cursor) else {
            self.notice = Some(String::from("no disk to select"));
            return;
        };
        if !disk.is_candidate() {
            self.notice = Some(format!(
                "disk {} is USB or removable and cannot be the deploy target",
                disk.number
            ));
            return;
        }
        self.disk_index = self.disk_cursor;
        self.layout_kind = LayoutKind::WholeDisk;
        self.layout_cursor = 0;
        self.editing_size = false;
        self.advanced_data = false;
        self.layout_error = None;
        let default_c = self
            .selected_disk()
            .map(|disk| default_c_bytes(disk.size_bytes))
            .unwrap_or(layout::MIN_WINDOWS_BYTES);
        self.c_bytes = default_c;
        self.c_size_text = gb_text(default_c);
        self.notice = None;
        self.screen = Screen::Layout;
    }

    pub fn set_layout_kind(&mut self, kind: LayoutKind) {
        self.layout_kind = kind;
        self.layout_error = None;
        self.editing_size = matches!(kind, LayoutKind::WithData | LayoutKind::Advanced);
        if kind == LayoutKind::Advanced {
            self.advanced_data = false;
        }
        if let Some(disk) = self.selected_disk() {
            let suggested = default_c_bytes(disk.size_bytes);
            self.c_bytes = suggested;
            self.c_size_text = gb_text(suggested);
        }
    }

    pub fn advance_layout(&mut self) {
        self.layout_error = None;
        if self.editing_size {
            match parse_size(&self.c_size_text) {
                Ok(bytes) => {
                    self.c_bytes = bytes;
                }
                Err(message) => {
                    self.layout_error = Some(message);
                    return;
                }
            }
        }
        match self.layout_plan() {
            Ok(_) => {
                self.editing_size = false;
                if picker_needed(&self.editions) {
                    self.edition_cursor = self.edition_index;
                    self.screen = Screen::Edition;
                } else {
                    self.tweaks_focus = TweaksFocus::List;
                    self.screen = Screen::Tweaks;
                }
                self.notice = None;
            }
            Err(message) => {
                self.layout_error = Some(message);
            }
        }
    }

    pub fn confirm_edition(&mut self) {
        if self.editions.is_empty() {
            self.screen = Screen::Tweaks;
            return;
        }
        self.edition_index = self.edition_cursor.min(self.editions.len() - 1);
        self.screen = Screen::Tweaks;
        self.tweaks_focus = TweaksFocus::List;
        self.notice = None;
    }

    pub fn confirm_tweaks(&mut self) {
        self.notice = None;
        self.field = AccountField::Username;
        self.screen = Screen::Account;
    }

    pub fn confirm_account(&mut self) {
        match validate_credentials(&self.username, &self.password, &self.password_confirm) {
            Ok(()) => self.notice = None,
            Err(message) => {
                self.notice = Some(message);
                return;
            }
        }
        if self.editions.is_empty() {
            self.notice = Some(String::from(
                "no install.wim/install.esd editions loaded; restart with --image <path>",
            ));
            return;
        }
        if !self.needs_wipe_step() {
            self.wipe_choice = None;
            self.finish_plan();
            return;
        }
        if self.tier == InteractionTier::Auto
            && let Some(choice) = self.predeclared_wipe
        {
            self.wipe_choice = Some(choice);
            if choice == WipeChoice::Wipe {
                self.screen = Screen::Confirm;
            } else {
                self.finish_plan();
            }
            return;
        }
        self.wipe_cursor = 0;
        self.screen = Screen::Wipe;
    }

    pub fn confirm_wipe(&mut self) {
        let options = self.wipe_options();
        let Some(option) = options.get(self.wipe_cursor).copied() else {
            return;
        };
        match option {
            WipeOption::Wipe => {
                self.wipe_choice = Some(WipeChoice::Wipe);
                self.screen = Screen::Confirm;
            }
            WipeOption::Preserve => {
                self.wipe_choice = Some(WipeChoice::Preserve);
                self.finish_plan();
            }
            WipeOption::Cancel => {
                self.outcome = Some(super::Outcome::Cancelled);
                self.should_quit = true;
            }
        }
    }

    pub fn confirm_erase(&mut self) {
        self.wipe_choice = Some(WipeChoice::Wipe);
        self.finish_plan();
    }

    pub fn reject_erase(&mut self) {
        self.screen = Screen::Wipe;
    }

    pub fn cycle_tier(&mut self) {
        self.tier = self.tier.next();
        self.notice = Some(format!("tier: {}", self.tier.label()));
        match self.tier {
            InteractionTier::Shell => self.screen = Screen::Shell,
            InteractionTier::Guided => {
                if self.firmware == FirmwareMode::Bios {
                    self.screen = Screen::FirmwareBlocked;
                } else {
                    self.disk_cursor = self.disk_index;
                    self.screen = Screen::Disk;
                }
            }
            InteractionTier::Auto => {
                if self.firmware == FirmwareMode::Bios {
                    self.screen = Screen::FirmwareBlocked;
                } else {
                    self.screen = self.auto_entry();
                }
            }
        }
    }

    pub fn confirm_shell(&mut self) {
        self.outcome = Some(super::Outcome::Shell);
        self.should_quit = true;
    }

    fn finish_plan(&mut self) {
        if self.editions.is_empty() {
            self.notice = Some(String::from(
                "no install.wim/install.esd editions loaded; restart with --image <path>",
            ));
            return;
        }
        let Some(disk) = self.selected_disk().cloned() else {
            self.notice = Some(String::from("no target disk selected"));
            return;
        };
        let plan = match self.layout_plan() {
            Ok(plan) => plan,
            Err(message) => {
                self.notice = Some(message);
                self.screen = Screen::Layout;
                return;
            }
        };
        let edition = self.editions.get(self.edition_index);
        let edition_index = edition
            .map(|edition| edition.index)
            .unwrap_or((self.edition_index + 1) as u32);
        let edition_name = edition
            .map(|edition| edition.label())
            .unwrap_or_else(|| String::from("default"));
        let mut tweak_ids = self.selection.ids();
        tweak_ids.sort();
        let plan = DeployPlan {
            tier: self.tier,
            disk_number: disk.number,
            disk_model: disk.model.clone(),
            disk_bytes: disk.size_bytes,
            layout: self.current_layout(),
            partition_plan: plan,
            image_path: self.image_path.clone(),
            edition_index,
            edition_name,
            tweak_ids,
            username: self.username.clone(),
            password: self.password.clone(),
            wipe_choice: self.wipe_choice,
        };
        self.outcome = Some(super::Outcome::Plan(Box::new(plan)));
        self.should_quit = true;
    }

    pub fn handle_event(&mut self, event: Event) {
        if let Event::Key(key) = event {
            self.handle_key(key);
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }
        if self.screen != Screen::Account
            && !(self.screen == Screen::Layout && self.editing_size)
            && key.code == KeyCode::Char('t')
            && !matches!(self.screen, Screen::Confirm | Screen::FirmwareBlocked)
        {
            self.cycle_tier();
            return;
        }
        self.notice = None;
        match self.screen {
            Screen::FirmwareBlocked => self.key_firmware_blocked(key),
            Screen::Disk => self.key_disk(key),
            Screen::Layout => self.key_layout(key),
            Screen::Edition => self.key_edition(key),
            Screen::Tweaks => self.key_tweaks(key),
            Screen::Account => self.key_account(key),
            Screen::Wipe => self.key_wipe(key),
            Screen::Confirm => self.key_confirm(key),
            Screen::Shell => self.key_shell(key),
        }
    }

    fn key_firmware_blocked(&mut self, key: KeyEvent) {
        if matches!(key.code, KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter) {
            self.outcome = Some(super::Outcome::Cancelled);
            self.should_quit = true;
        }
    }

    fn key_disk(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                if self.disk_cursor + 1 < self.disks.len() {
                    self.disk_cursor += 1;
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.disk_cursor = self.disk_cursor.saturating_sub(1);
            }
            KeyCode::Enter => self.confirm_disk(),
            KeyCode::Esc | KeyCode::Char('q') => {
                self.outcome = Some(super::Outcome::Cancelled);
                self.should_quit = true;
            }
            _ => {}
        }
    }

    fn key_layout(&mut self, key: KeyEvent) {
        if self.editing_size {
            match key.code {
                KeyCode::Esc => {
                    self.editing_size = false;
                    self.layout_error = None;
                }
                KeyCode::Backspace => {
                    self.c_size_text.pop();
                    self.layout_error = None;
                }
                KeyCode::Enter => self.advance_layout(),
                KeyCode::Char('d') | KeyCode::Char('D')
                    if self.layout_kind == LayoutKind::Advanced =>
                {
                    self.advanced_data = !self.advanced_data;
                }
                KeyCode::Char(ch)
                    if ch.is_ascii_digit() || ch == '.' || ch.is_ascii_alphabetic() =>
                {
                    if self.c_size_text.len() < 16 {
                        self.c_size_text.push(ch);
                    }
                    self.layout_error = None;
                }
                _ => {}
            }
            return;
        }
        let kinds = LayoutKind::ALL;
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                if self.layout_cursor + 1 < kinds.len() {
                    self.layout_cursor += 1;
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.layout_cursor = self.layout_cursor.saturating_sub(1);
            }
            KeyCode::Enter => {
                let kind = kinds[self.layout_cursor.min(kinds.len() - 1)];
                self.set_layout_kind(kind);
                if !self.editing_size {
                    self.advance_layout();
                }
            }
            KeyCode::Esc => self.screen = Screen::Disk,
            KeyCode::Char('q') => {
                self.outcome = Some(super::Outcome::Cancelled);
                self.should_quit = true;
            }
            _ => {}
        }
    }

    fn key_edition(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                if self.edition_cursor + 1 < self.editions.len() {
                    self.edition_cursor += 1;
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.edition_cursor = self.edition_cursor.saturating_sub(1);
            }
            KeyCode::Enter => self.confirm_edition(),
            KeyCode::Esc => self.screen = Screen::Layout,
            KeyCode::Char('q') => {
                self.outcome = Some(super::Outcome::Cancelled);
                self.should_quit = true;
            }
            _ => {}
        }
    }

    fn key_tweaks(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('h') | KeyCode::Char('l') => {
                self.tweaks_focus = match self.tweaks_focus {
                    TweaksFocus::Categories => TweaksFocus::List,
                    TweaksFocus::List => TweaksFocus::Categories,
                };
            }
            KeyCode::Char('j') | KeyCode::Down => match self.tweaks_focus {
                TweaksFocus::Categories => self.move_category(1),
                TweaksFocus::List => self.move_tweak(1),
            },
            KeyCode::Char('k') | KeyCode::Up => match self.tweaks_focus {
                TweaksFocus::Categories => self.move_category(-1),
                TweaksFocus::List => self.move_tweak(-1),
            },
            KeyCode::Char('[') => self.move_category(-1),
            KeyCode::Char(']') => self.move_category(1),
            KeyCode::Char(' ') => match self.tweaks_focus {
                TweaksFocus::Categories => self.toggle_category(),
                TweaksFocus::List => self.toggle_tweak(),
            },
            KeyCode::Char('a') => self.toggle_category(),
            KeyCode::Char('A') => self.toggle_all(),
            KeyCode::Char('c') => {
                self.selection = Selection::new();
                self.notice = Some(String::from("cleared the selection"));
            }
            KeyCode::Char('1') => self.apply_preset(Tier::Min),
            KeyCode::Char('2') => self.apply_preset(Tier::Std),
            KeyCode::Char('3') => self.apply_preset(Tier::Max),
            KeyCode::Enter => self.confirm_tweaks(),
            KeyCode::Char('q') => {
                self.outcome = Some(super::Outcome::Cancelled);
                self.should_quit = true;
            }
            _ => {}
        }
    }

    fn key_account(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Tab | KeyCode::Down => self.field = self.field.next(),
            KeyCode::BackTab | KeyCode::Up => self.field = self.field.previous(),
            KeyCode::Backspace => match self.field {
                AccountField::Username => {
                    self.username.pop();
                }
                AccountField::Password => {
                    self.password.pop();
                }
                AccountField::Confirm => {
                    self.password_confirm.pop();
                }
            },
            KeyCode::Enter => self.confirm_account(),
            KeyCode::Esc => {
                self.field = AccountField::Username;
                self.screen = Screen::Tweaks;
            }
            KeyCode::Char(ch) if !ch.is_control() => match self.field {
                AccountField::Username => self.username.push(ch),
                AccountField::Password => self.password.push(ch),
                AccountField::Confirm => self.password_confirm.push(ch),
            },
            _ => {}
        }
    }

    fn key_wipe(&mut self, key: KeyEvent) {
        let options = self.wipe_options();
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                if self.wipe_cursor + 1 < options.len() {
                    self.wipe_cursor += 1;
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.wipe_cursor = self.wipe_cursor.saturating_sub(1);
            }
            KeyCode::Enter => self.confirm_wipe(),
            KeyCode::Esc => self.screen = Screen::Account,
            KeyCode::Char('q') => {
                self.outcome = Some(super::Outcome::Cancelled);
                self.should_quit = true;
            }
            _ => {}
        }
    }

    fn key_confirm(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => self.confirm_erase(),
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => self.reject_erase(),
            _ => {}
        }
    }

    fn key_shell(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Enter => self.confirm_shell(),
            KeyCode::Esc | KeyCode::Char('q') => {
                self.outcome = Some(super::Outcome::Cancelled);
                self.should_quit = true;
            }
            _ => {}
        }
    }

    pub fn wipe_lines(&self) -> Vec<String> {
        let Some(disk) = self.selected_disk() else {
            return Vec::new();
        };
        let layout = self.current_layout();
        let Ok(plan) = self.layout_plan() else {
            return Vec::new();
        };
        return plan::wipe_confirm_lines(disk, &layout, &plan);
    }

    pub fn tier_label(&self) -> &'static str {
        return self.tier.label();
    }

    pub fn preset_buttons(&self) -> [(&'static str, Tier); 3] {
        return [
            (model::tier_button(Tier::Min), Tier::Min),
            (model::tier_button(Tier::Std), Tier::Std),
            (model::tier_button(Tier::Max), Tier::Max),
        ];
    }

    pub fn active_tier(&self) -> Option<Tier> {
        return model::active_tier(&self.packs, &self.selection, self.os, self.build);
    }

    pub fn legend_parts(&self) -> Vec<(String, ratatui::style::Color)> {
        let glyphs = theme::g();
        return vec![
            (format!("{}{} on ", glyphs.applied, ""), theme::GREEN),
            (format!("{} off ", glyphs.default), theme::MUTED),
            (format!("{} partly ", glyphs.mixed), theme::YELLOW),
            (format!("{} n/a ", glyphs.na), theme::DIMMED),
            (format!("{} reboot ", glyphs.reboot), theme::YELLOW),
            (format!("{} risky ", glyphs.danger), theme::ORANGE),
        ];
    }
}

pub fn gb_text(bytes: u64) -> String {
    if bytes.is_multiple_of(GIB) {
        return format!("{}", bytes / GIB);
    }
    return format!("{:.1}", bytes as f64 / GIB as f64);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::deploy::disks::{Bus, Volume};

    fn pack() -> Pack {
        let text = r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

[[tweak]]
id = "telemetry"
name = "Telemetry off"
group = "Data"
desc = "d"
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Telemetry"
regtype = "dword"
apply = 0
reset = 1

[[tweak]]
id = "error-reporting"
name = "Error reporting off"
group = "Data"
desc = "d"
preset = "max"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "ErrorReporting"
regtype = "dword"
apply = 0
reset = 1
"#;
        return toml::from_str::<Pack>(text).unwrap();
    }

    fn empty_disk() -> Disk {
        return Disk {
            number: 0,
            model: String::from("Test NVMe"),
            size_bytes: 500 * GIB,
            bus: Bus::Nvme,
            removable: false,
            volumes: Vec::new(),
        };
    }

    fn filled_disk() -> Disk {
        let mut disk = empty_disk();
        disk.volumes.push(Volume {
            drive: String::from("C:"),
            label: String::from("Windows"),
            filesystem: String::from("NTFS"),
            windows: true,
        });
        return disk;
    }

    fn editions() -> Vec<Edition> {
        return vec![
            Edition {
                index: 1,
                name: String::from("Windows 11 Home"),
                edition_id: String::from("Core"),
                display_name: String::from("Windows 11 Home"),
                description: String::new(),
            },
            Edition {
                index: 2,
                name: String::from("Windows 11 Pro"),
                edition_id: String::from("Professional"),
                display_name: String::from("Windows 11 Pro"),
                description: String::new(),
            },
        ];
    }

    fn app_with(disks: Vec<Disk>, tier: Option<InteractionTier>) -> DeployApp {
        return DeployApp::new(
            vec![pack()],
            disks,
            editions(),
            tier,
            None,
            FirmwareMode::Uefi,
            None,
        );
    }

    fn key(code: KeyCode) -> KeyEvent {
        return KeyEvent::new(code, KeyModifiers::NONE);
    }

    #[test]
    fn auto_skips_disk_layout_when_single_empty_disk() {
        let app = app_with(vec![empty_disk()], None);
        assert_eq!(app.tier, InteractionTier::Auto);
        assert_eq!(app.screen, Screen::Edition);
        assert_eq!(app.disk_index, 0);
        assert_eq!(app.edition_index, 1);
    }

    #[test]
    fn auto_skips_edition_picker_with_one_edition() {
        let mut one = editions();
        one.truncate(1);
        let app = DeployApp::new(
            vec![pack()],
            vec![empty_disk()],
            one,
            None,
            None,
            FirmwareMode::Uefi,
            None,
        );
        assert_eq!(app.screen, Screen::Tweaks);
    }

    #[test]
    fn guided_has_full_picker_and_existing_install_choice() {
        let mut app = app_with(vec![filled_disk()], None);
        assert_eq!(app.tier, InteractionTier::Guided);
        assert_eq!(app.screen, Screen::Disk);
        app.confirm_disk();
        assert_eq!(app.screen, Screen::Layout);
        app.set_layout_kind(LayoutKind::WholeDisk);
        app.advance_layout();
        assert_eq!(app.screen, Screen::Edition);
        app.confirm_edition();
        assert_eq!(app.screen, Screen::Tweaks);
        app.apply_preset(Tier::Min);
        assert!(app.selection.contains("telemetry"));
        assert!(!app.selection.contains("error-reporting"));
        app.confirm_tweaks();
        app.username = String::from("alice");
        app.password = String::from("secret");
        app.password_confirm = String::from("secret");
        app.confirm_account();
        assert_eq!(app.screen, Screen::Wipe);
        assert_eq!(app.wipe_options().len(), 3);
        app.wipe_cursor = 0;
        app.confirm_wipe();
        assert_eq!(app.screen, Screen::Confirm);
        assert!(app.wipe_lines().join(" ").contains("Test NVMe"));
        app.confirm_erase();
        let Some(super::super::Outcome::Plan(plan)) = app.outcome else {
            panic!("expected a deploy plan");
        };
        assert_eq!(plan.image_path, None);
        assert_eq!(plan.disk_number, 0);
        assert_eq!(plan.tweak_ids, vec![String::from("telemetry")]);
        assert_eq!(plan.username, "alice");
        assert_eq!(plan.wipe_choice, Some(WipeChoice::Wipe));
        assert_eq!(plan.edition_index, 2);
    }

    #[test]
    fn auto_existing_install_escalates_without_predeclared_intent() {
        let app = app_with(vec![filled_disk()], None);
        assert_eq!(app.tier, InteractionTier::Guided);
    }

    #[test]
    fn predeclared_wipe_keeps_auto_and_still_confirms() {
        let mut app = DeployApp::new(
            vec![pack()],
            vec![filled_disk()],
            editions(),
            None,
            Some(WipeChoice::Wipe),
            FirmwareMode::Uefi,
            None,
        );
        assert_eq!(app.tier, InteractionTier::Auto);
        assert_eq!(app.screen, Screen::Edition);
        app.confirm_edition();
        app.confirm_tweaks();
        app.username = String::from("alice");
        app.password = String::from("secret");
        app.password_confirm = String::from("secret");
        app.confirm_account();
        assert_eq!(app.screen, Screen::Confirm);
    }

    #[test]
    fn predeclared_preserve_finishes_without_confirm_screen() {
        let mut app = DeployApp::new(
            vec![pack()],
            vec![filled_disk()],
            editions(),
            None,
            Some(WipeChoice::Preserve),
            FirmwareMode::Uefi,
            None,
        );
        app.confirm_edition();
        app.confirm_tweaks();
        app.username = String::from("alice");
        app.password = String::from("secret");
        app.password_confirm = String::from("secret");
        app.confirm_account();
        assert_eq!(app.screen, Screen::Account);
        let Some(super::super::Outcome::Plan(plan)) = app.outcome else {
            panic!("expected a deploy plan");
        };
        assert_eq!(plan.wipe_choice, Some(WipeChoice::Preserve));
    }

    #[test]
    fn image_path_is_carried_into_plan() {
        let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
        app.image_path = Some(PathBuf::from(r"D:\sources\install.wim"));
        app.confirm_disk();
        app.set_layout_kind(LayoutKind::WholeDisk);
        app.advance_layout();
        app.confirm_edition();
        app.confirm_tweaks();
        app.username = String::from("alice");
        app.password = String::from("secret");
        app.password_confirm = String::from("secret");
        app.confirm_account();
        let Some(super::super::Outcome::Plan(plan)) = app.outcome else {
            panic!("expected a deploy plan");
        };
        assert_eq!(
            plan.image_path,
            Some(PathBuf::from(r"D:\sources\install.wim"))
        );
    }

    #[test]
    fn layout_size_input_validates_and_rejects_bad_sizes() {
        let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
        app.confirm_disk();
        app.set_layout_kind(LayoutKind::WithData);
        app.c_size_text = String::from("10");
        app.advance_layout();
        assert!(app.layout_error.is_some());
        assert_eq!(app.screen, Screen::Layout);
        app.c_size_text = String::from("200");
        app.advance_layout();
        assert!(app.layout_error.is_none());
        assert_eq!(app.screen, Screen::Edition);
        assert_eq!(app.c_bytes, 200 * GIB);
    }

    #[test]
    fn tweaks_screen_presets_and_validation_flow() {
        let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
        app.confirm_disk();
        app.set_layout_kind(LayoutKind::WholeDisk);
        app.advance_layout();
        app.confirm_edition();
        app.handle_key(key(KeyCode::Char('1')));
        assert!(app.selection.contains("telemetry"));
        app.handle_key(key(KeyCode::Char('3')));
        assert!(app.selection.contains("error-reporting"));
        app.handle_key(key(KeyCode::Char('c')));
        assert!(app.selection.is_empty());
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.screen, Screen::Account);
        app.handle_key(key(KeyCode::Char('a')));
        app.handle_key(key(KeyCode::Tab));
        app.handle_key(key(KeyCode::Char('p')));
        app.handle_key(key(KeyCode::Tab));
        app.handle_key(key(KeyCode::Char('q')));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.screen, Screen::Account);
        assert!(app.notice.is_some());
        assert!(app.outcome.is_none());
        app.field = AccountField::Confirm;
        app.handle_key(key(KeyCode::Backspace));
        app.handle_key(key(KeyCode::Char('p')));
        app.handle_key(key(KeyCode::Enter));
        assert!(matches!(app.outcome, Some(super::super::Outcome::Plan(_))));
    }

    #[test]
    fn bios_firmware_blocks_and_shell_tier_is_stubbed() {
        let blocked = DeployApp::new(
            vec![pack()],
            vec![empty_disk()],
            editions(),
            None,
            None,
            FirmwareMode::Bios,
            None,
        );
        assert_eq!(blocked.screen, Screen::FirmwareBlocked);
        let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Shell));
        assert_eq!(app.screen, Screen::Shell);
        app.confirm_shell();
        assert!(matches!(app.outcome, Some(super::super::Outcome::Shell)));
        let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Auto));
        app.cycle_tier();
        assert_eq!(app.tier, InteractionTier::Guided);
        assert_eq!(app.screen, Screen::Disk);
        app.cycle_tier();
        assert_eq!(app.tier, InteractionTier::Shell);
        assert_eq!(app.screen, Screen::Shell);
        app.cycle_tier();
        assert_eq!(app.tier, InteractionTier::Auto);
        assert_eq!(app.screen, Screen::Edition);
    }

    #[test]
    fn wipe_cancel_outcome_and_data_only_options() {
        let mut data_only = empty_disk();
        data_only.volumes.push(Volume {
            drive: String::from("D:"),
            label: String::from("Data"),
            filesystem: String::from("NTFS"),
            windows: false,
        });
        let app = DeployApp::new(
            vec![pack()],
            vec![data_only],
            editions(),
            Some(InteractionTier::Guided),
            None,
            FirmwareMode::Uefi,
            None,
        );
        assert_eq!(app.wipe_options().len(), 2);
        let mut app = app_with(vec![filled_disk()], Some(InteractionTier::Guided));
        app.screen = Screen::Wipe;
        app.wipe_cursor = 2;
        app.confirm_wipe();
        assert!(matches!(
            app.outcome,
            Some(super::super::Outcome::Cancelled)
        ));
        assert!(app.should_quit);
    }

    #[test]
    fn guided_disk_picker_defaults_to_obvious_disk_and_refuses_usb() {
        let usb = Disk {
            number: 0,
            model: String::from("Ventoy USB"),
            size_bytes: 64 * GIB,
            bus: Bus::Usb,
            removable: true,
            volumes: Vec::new(),
        };
        let internal = Disk {
            number: 1,
            model: String::from("Internal NVMe"),
            size_bytes: 500 * GIB,
            bus: Bus::Nvme,
            removable: false,
            volumes: Vec::new(),
        };
        let mut app = app_with(vec![usb, internal], Some(InteractionTier::Guided));
        assert_eq!(app.disk_cursor, 1);
        app.disk_cursor = 0;
        app.confirm_disk();
        assert_eq!(app.screen, Screen::Disk);
        assert!(app.notice.is_some());
        app.disk_cursor = 1;
        app.confirm_disk();
        assert_eq!(app.screen, Screen::Layout);
    }

    #[test]
    fn missing_image_editions_block_plan() {
        let mut app = DeployApp::new(
            vec![pack()],
            vec![empty_disk()],
            Vec::new(),
            Some(InteractionTier::Guided),
            None,
            FirmwareMode::Uefi,
            None,
        );
        app.confirm_disk();
        app.set_layout_kind(LayoutKind::WholeDisk);
        app.advance_layout();
        assert_eq!(app.screen, Screen::Tweaks);
        app.confirm_tweaks();
        app.username = String::from("alice");
        app.password = String::from("secret");
        app.password_confirm = String::from("secret");
        app.confirm_account();
        assert_eq!(app.screen, Screen::Account);
        assert!(app.outcome.is_none());
        assert!(app.notice.is_some());
    }

    #[test]
    fn history_tiers_step_down_and_auto_skips() {
        let mut app = app_with(vec![empty_disk()], None);
        assert_eq!(app.screen, Screen::Edition);
        app.cycle_tier();
        assert_eq!(app.screen, Screen::Disk);
        app.cycle_tier();
        assert_eq!(app.screen, Screen::Shell);
        app.cycle_tier();
        assert_eq!(app.screen, Screen::Edition);
    }
}

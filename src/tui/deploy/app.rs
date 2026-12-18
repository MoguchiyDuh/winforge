use std::path::PathBuf;
use std::sync::Arc;

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;

use crate::deploy::config::WipeMode;
use crate::deploy::extras::{classify_media, default_wipe_mode};
use crate::deploy::intl::{self, KeyboardChoice, LocaleChoice};
use crate::schema::{Os, Pack};
use crate::select::{self, Selection, Tier};
use crate::deploy::detect::FirmwareMode;
use crate::deploy::disks::{Disk, obvious_disk};
use crate::deploy::editions::{Edition, default_edition_index, picker_needed};
use crate::deploy::layout::{
    self, GIB, Layout, LayoutKind, PartitionPlan, default_c_bytes, parse_size,
};
use crate::deploy::plan::{
    DeployPlan, InteractionTier, WipeChoice, choose_tier, has_existing_content,
    validate_credentials,
};
use crate::tui::deploy::plan;
use crate::tui::tweaklist::TweakList;
use crate::tui::modal;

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
    Locale,
    Keyboard,
}

impl AccountField {
    pub fn next(self) -> AccountField {
        return match self {
            AccountField::Username => AccountField::Password,
            AccountField::Password => AccountField::Confirm,
            AccountField::Confirm => AccountField::Locale,
            AccountField::Locale => AccountField::Keyboard,
            AccountField::Keyboard => AccountField::Username,
        };
    }

    pub fn previous(self) -> AccountField {
        return match self {
            AccountField::Username => AccountField::Keyboard,
            AccountField::Password => AccountField::Username,
            AccountField::Confirm => AccountField::Password,
            AccountField::Locale => AccountField::Confirm,
            AccountField::Keyboard => AccountField::Locale,
        };
    }

    pub fn label(self) -> &'static str {
        return match self {
            AccountField::Username => "Username",
            AccountField::Password => "Password",
            AccountField::Confirm => "Confirm password",
            AccountField::Locale => "Locale/region",
            AccountField::Keyboard => "Keyboard layout",
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    Locale,
    Keyboard,
}

impl PickerKind {
    pub fn title(self) -> &'static str {
        return match self {
            PickerKind::Locale => "Locale/region",
            PickerKind::Keyboard => "Keyboard layout",
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerState {
    pub kind: PickerKind,
    pub query: String,
    pub matches: Vec<usize>,
    pub cursor: usize,
    pub offset: usize,
    pub selected: Vec<usize>,
}

impl PickerState {
    pub fn new(
        kind: PickerKind,
        query: String,
        selected_locale: Option<usize>,
        selected_keyboards: &[usize],
    ) -> PickerState {
        let matches = filter_picker(kind, &query);
        let initial = match kind {
            PickerKind::Locale => selected_locale,
            PickerKind::Keyboard => selected_keyboards.first().copied(),
        };
        let cursor = if query.trim().is_empty() {
            initial
                .and_then(|index| matches.iter().position(|entry| *entry == index))
                .unwrap_or(0)
        } else {
            0
        };
        let selected = match kind {
            PickerKind::Locale => Vec::new(),
            PickerKind::Keyboard => selected_keyboards.to_vec(),
        };
        return PickerState {
            kind,
            query,
            matches,
            cursor,
            offset: 0,
            selected,
        };
    }
}

fn filter_picker(kind: PickerKind, query: &str) -> Vec<usize> {
    return match kind {
        PickerKind::Locale => intl::filter_locales(query),
        PickerKind::Keyboard => intl::filter_keyboards(query),
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TweaksFocus {
    Categories,
    List,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeployModal {
    Help,
    FullLog,
    FullAbout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WipeOption {
    Quick,
    Overwrite,
    SecureErase,
    Preserve,
    Cancel,
}

impl WipeOption {
    pub fn mode(self) -> Option<WipeMode> {
        return match self {
            WipeOption::Quick => Some(WipeMode::Quick),
            WipeOption::Overwrite => Some(WipeMode::Overwrite),
            WipeOption::SecureErase => Some(WipeMode::SecureErase),
            WipeOption::Preserve | WipeOption::Cancel => None,
        };
    }

    pub fn is_destructive(self) -> bool {
        return self.mode().is_some();
    }

    pub fn label(self) -> &'static str {
        return match self {
            WipeOption::Quick => "Quick — remove partitions",
            WipeOption::Overwrite => "Overwrite — zero every sector (one pass)",
            WipeOption::SecureErase => "Secure erase — drive firmware erase",
            WipeOption::Preserve => "Preserve — keep your selected old files",
            WipeOption::Cancel => "Cancel deploy",
        };
    }

    pub fn detail(self) -> &'static str {
        return match self {
            WipeOption::Quick => plan::wipe_mode_detail(WipeMode::Quick),
            WipeOption::Overwrite => plan::wipe_mode_detail(WipeMode::Overwrite),
            WipeOption::SecureErase => plan::wipe_mode_detail(WipeMode::SecureErase),
            WipeOption::Preserve => {
                "No wipe. Keeps your selected old files and AppData\\Roaming in C:\\Windows.old."
            }
            WipeOption::Cancel => "Stop and change nothing.",
        };
    }
}

pub struct LayoutForm {
    pub cursor: usize,
    pub kind: LayoutKind,
    pub c_size_text: String,
    pub c_bytes: u64,
    pub advanced_data: bool,
    pub editing_size: bool,
    pub error: Option<String>,
}

pub struct DeployApp {
    pub firmware: FirmwareMode,
    pub image_path: Option<PathBuf>,
    pub tier: InteractionTier,
    pub screen: Screen,
    pub disks: Vec<Disk>,
    pub disk_cursor: usize,
    pub disk_index: usize,
    pub layout: LayoutForm,
    pub editions: Vec<Edition>,
    pub edition_cursor: usize,
    pub edition_index: usize,
    pub tweaks: TweakList,
    pub tweaks_focus: TweaksFocus,
    pub username: String,
    pub password: String,
    pub password_confirm: String,
    pub field: AccountField,
    pub locale: Option<usize>,
    pub keyboard: Vec<usize>,
    pub picker: Option<PickerState>,
    pub wipe: Option<(WipeChoice, Option<WipeMode>)>,
    pub wipe_predeclared: bool,
    pub wipe_cursor: usize,
    pub confirm_scroll: usize,
    pub notice: Option<String>,
    pub modal: Option<DeployModal>,
    pub about_forced: bool,
    pub about_scroll: usize,
    pub about_full_scroll: usize,
    pub about_key: Option<(Screen, usize, usize)>,
    pub about_rect: Option<Rect>,
    pub log_scroll: usize,
    pub log_x: usize,
    pub marquee_active: bool,
    pub tick: usize,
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
        predeclared_wipe_mode: Option<WipeMode>,
        firmware: FirmwareMode,
        notice: Option<String>,
    ) -> DeployApp {
        let tier = tier_override.unwrap_or_else(|| choose_tier(&disks, predeclared_wipe));
        let disk_index = obvious_disk(&disks).unwrap_or(0);
        let edition_index = default_edition_index(&editions);
        let target_build = editions
            .get(edition_index)
            .and_then(|edition| edition.build);
        let target_os = target_build.map(|build| Os::from_build(build.number));
        let default_c = disks
            .get(disk_index)
            .map(|disk| default_c_bytes(disk.size_bytes))
            .unwrap_or(layout::MIN_WINDOWS_BYTES);
        let wipe_predeclared = predeclared_wipe.is_some();
        let wipe = predeclared_wipe.map(|choice| {
            let mode = if choice == WipeChoice::Wipe {
                predeclared_wipe_mode
            } else {
                None
            };
            return (choice, mode);
        });
        let tweaks = TweakList::new(
            Arc::new(packs),
            target_os,
            target_build,
            "This tweak does not apply to the chosen Windows edition.",
        );
        let layout = LayoutForm {
            cursor: 0,
            kind: LayoutKind::WholeDisk,
            c_size_text: gb_text(default_c),
            c_bytes: default_c,
            advanced_data: false,
            editing_size: false,
            error: None,
        };
        let mut app = DeployApp {
            firmware,
            image_path: None,
            tier,
            screen: Screen::Disk,
            disks,
            disk_cursor: disk_index,
            disk_index,
            layout,
            editions,
            edition_cursor: edition_index,
            edition_index,
            tweaks,
            tweaks_focus: TweaksFocus::List,
            username: String::new(),
            password: String::new(),
            password_confirm: String::new(),
            field: AccountField::Username,
            locale: None,
            keyboard: Vec::new(),
            picker: None,
            wipe,
            wipe_predeclared,
            wipe_cursor: 0,
            confirm_scroll: 0,
            notice,
            modal: None,
            about_forced: false,
            about_scroll: 0,
            about_full_scroll: 0,
            about_key: None,
            about_rect: None,
            log_scroll: 0,
            log_x: 0,
            marquee_active: false,
            tick: 0,
            outcome: None,
            should_quit: false,
        };
        app.tweaks.set_category(0);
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
        if self.layout_plan().is_err() && self.layout.kind == LayoutKind::WholeDisk {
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
        return match self.layout.kind {
            LayoutKind::WholeDisk => Layout::WholeDisk,
            LayoutKind::WithData => Layout::WithData {
                c_bytes: self.layout.c_bytes,
            },
            LayoutKind::KeepOtherDisks => Layout::KeepOtherDisks,
            LayoutKind::Advanced => Layout::Advanced {
                c_bytes: self.layout.c_bytes,
                data: self.layout.advanced_data,
            },
        };
    }

    pub fn layout_plan(&self) -> Result<PartitionPlan, String> {
        let Some(disk) = self.selected_disk() else {
            return Err(String::from("Select a target disk first."));
        };
        return layout::plan(disk.size_bytes, &self.current_layout());
    }

    pub fn wipe_options(&self) -> Vec<WipeOption> {
        let Some(disk) = self.selected_disk() else {
            return Vec::new();
        };
        let mut options = vec![
            WipeOption::Quick,
            WipeOption::Overwrite,
            WipeOption::SecureErase,
        ];
        if disk.has_windows() {
            options.push(WipeOption::Preserve);
        }
        options.push(WipeOption::Cancel);
        return options;
    }

    pub fn media_default_wipe_mode(&self) -> WipeMode {
        let Some(disk) = self.selected_disk() else {
            return WipeMode::Quick;
        };
        return default_wipe_mode(classify_media(disk.bus, &disk.model));
    }

    pub fn default_wipe_cursor(&self) -> usize {
        let mode = self.media_default_wipe_mode();
        return self
            .wipe_options()
            .iter()
            .position(|option| option.mode() == Some(mode))
            .unwrap_or(0);
    }

    pub fn needs_wipe_step(&self) -> bool {
        if let Some(disk) = self.selected_disk() {
            return has_existing_content(disk);
        }
        return false;
    }

    pub fn confirm_disk(&mut self) {
        let Some(disk) = self.disks.get(self.disk_cursor) else {
            self.notice = Some(String::from("No disk is available to select."));
            return;
        };
        if !disk.is_candidate() {
            self.notice = Some(format!(
                "Disk {} is USB or removable, so it can\'t be the install target.",
                disk.number
            ));
            return;
        }
        self.disk_index = self.disk_cursor;
        self.layout.kind = LayoutKind::WholeDisk;
        self.layout.cursor = 0;
        self.layout.editing_size = false;
        self.layout.advanced_data = false;
        self.layout.error = None;
        let default_c = self
            .selected_disk()
            .map(|disk| default_c_bytes(disk.size_bytes))
            .unwrap_or(layout::MIN_WINDOWS_BYTES);
        self.layout.c_bytes = default_c;
        self.layout.c_size_text = gb_text(default_c);
        self.notice = None;
        self.screen = Screen::Layout;
    }

    pub fn set_layout_kind(&mut self, kind: LayoutKind) {
        self.layout.kind = kind;
        self.layout.error = None;
        self.layout.editing_size = matches!(kind, LayoutKind::WithData | LayoutKind::Advanced);
        if kind == LayoutKind::Advanced {
            self.layout.advanced_data = false;
        }
        if let Some(disk) = self.selected_disk() {
            let suggested = default_c_bytes(disk.size_bytes);
            self.layout.c_bytes = suggested;
            self.layout.c_size_text = gb_text(suggested);
        }
    }

    pub fn advance_layout(&mut self) {
        self.layout.error = None;
        if self.layout.editing_size {
            match parse_size(&self.layout.c_size_text) {
                Ok(bytes) => {
                    self.layout.c_bytes = bytes;
                }
                Err(message) => {
                    self.layout.error = Some(message);
                    return;
                }
            }
        }
        match self.layout_plan() {
            Ok(_) => {
                self.layout.editing_size = false;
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
                self.layout.error = Some(message);
            }
        }
    }

    pub fn confirm_edition(&mut self) {
        if self.editions.is_empty() {
            self.screen = Screen::Tweaks;
            return;
        }
        self.edition_index = self.edition_cursor.min(self.editions.len() - 1);
        let target_build = self
            .editions
            .get(self.edition_index)
            .and_then(|edition| edition.build);
        let target_os = target_build.map(|build| Os::from_build(build.number));
        self.tweaks.set_target(target_os, target_build);
        self.screen = Screen::Tweaks;
        self.tweaks_focus = TweaksFocus::List;
        self.notice = None;
    }

    pub fn confirm_tweaks(&mut self) {
        self.notice = None;
        if let Some((first, second)) =
            select::selected_conflicts(&self.tweaks.packs, &self.tweaks.selection).first()
        {
            self.notice = Some(format!("{first} conflicts with {second}. Turn one of them off."));
            return;
        }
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
            self.notice = Some(String::from(plan::NO_EDITIONS_MESSAGE));
            return;
        }
        if !self.needs_wipe_step() {
            self.wipe = None;
            self.finish_plan();
            return;
        }
        if self.wipe_predeclared
            && let Some((choice, mode)) = self.wipe
        {
            if choice == WipeChoice::Wipe {
                self.wipe = Some((WipeChoice::Wipe, mode));
                self.wipe_cursor = mode
                    .and_then(|mode| {
                        self.wipe_options()
                            .iter()
                            .position(|option| option.mode() == Some(mode))
                    })
                    .unwrap_or_else(|| self.default_wipe_cursor());
                self.confirm_scroll = 0;
                self.screen = Screen::Confirm;
            } else {
                self.wipe = Some((choice, None));
                self.finish_plan();
            }
            return;
        }
        self.wipe = None;
        self.wipe_cursor = self.default_wipe_cursor();
        self.screen = Screen::Wipe;
    }

    pub fn confirm_wipe(&mut self) {
        let options = self.wipe_options();
        let Some(option) = options.get(self.wipe_cursor).copied() else {
            return;
        };
        match option.mode() {
            Some(mode) => {
                self.wipe = Some((WipeChoice::Wipe, Some(mode)));
                self.confirm_scroll = 0;
                self.screen = Screen::Confirm;
            }
            None => match option {
                WipeOption::Preserve => {
                    self.wipe = Some((WipeChoice::Preserve, None));
                    self.finish_plan();
                }
                WipeOption::Cancel => {
                    self.outcome = Some(super::Outcome::Cancelled);
                    self.should_quit = true;
                }
                WipeOption::Quick | WipeOption::Overwrite | WipeOption::SecureErase => {}
            },
        }
    }

    pub fn confirm_erase(&mut self) {
        let mode = self.wipe.and_then(|(_, mode)| mode);
        self.wipe = Some((WipeChoice::Wipe, mode));
        self.finish_plan();
    }

    pub fn reject_erase(&mut self) {
        let len = self.wipe_options().len();
        if self.wipe_cursor >= len {
            self.wipe_cursor = self.default_wipe_cursor();
        }
        self.screen = Screen::Wipe;
    }

    pub fn cycle_tier(&mut self) {
        self.tier = self.tier.next();
        self.notice = Some(format!("Mode: {}", self.tier.label()));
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
            self.notice = Some(String::from(plan::NO_EDITIONS_MESSAGE));
            return;
        }
        let Some(disk) = self.selected_disk().cloned() else {
            self.notice = Some(String::from("Select a target disk first."));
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
        let target_build = edition.and_then(|edition| edition.build);
        let target_os = target_build.map(|build| Os::from_build(build.number));
        let mut tweak_ids = self.tweaks.selection.ids();
        tweak_ids.sort();
        let (wipe_choice, wipe_mode) = match self.wipe {
            Some((WipeChoice::Wipe, mode)) => (Some(WipeChoice::Wipe), mode),
            Some((WipeChoice::Preserve, _)) => (Some(WipeChoice::Preserve), None),
            None => (None, None),
        };
        let keyboards = self.keyboard_choices();
        let (locale, keyboard) = intl::plan_ids(self.locale_choice(), &keyboards);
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
            target_os,
            target_build,
            tweak_ids,
            username: self.username.clone(),
            password: self.password.clone(),
            wipe_choice,
            wipe_mode,
            locale,
            keyboard,
        };
        self.outcome = Some(super::Outcome::Plan(Box::new(plan)));
        self.should_quit = true;
    }

    pub fn handle_event(&mut self, event: Event) {
        match event {
            Event::Key(key) => self.handle_key(key),
            Event::Mouse(mouse) => self.handle_mouse(mouse),
            _ => {}
        }
    }

    pub fn locale_choice(&self) -> Option<&'static LocaleChoice> {
        return self.locale.and_then(|index| intl::LOCALES.get(index));
    }

    pub fn keyboard_choices(&self) -> Vec<KeyboardChoice> {
        return self
            .keyboard
            .iter()
            .filter_map(|index| intl::KEYBOARDS.get(*index).copied())
            .collect();
    }

    pub fn locale_label(&self) -> String {
        return self
            .locale_choice()
            .map(|entry| entry.name.to_owned())
            .unwrap_or_else(|| String::from("Windows default"));
    }

    pub fn keyboard_label(&self) -> String {
        let names: Vec<&str> = self
            .keyboard
            .iter()
            .filter_map(|index| intl::KEYBOARDS.get(*index))
            .map(|entry| entry.name)
            .collect();
        if names.is_empty() {
            return String::from("Windows default");
        }
        return names.join(", ");
    }

    fn typing(&self) -> bool {
        return self.picker.is_some()
            || self.screen == Screen::Account
            || (self.screen == Screen::Layout && self.layout.editing_size);
    }

    pub fn animating(&self) -> bool {
        return self.marquee_active;
    }

    pub fn advance_ticks(&mut self, ticks: usize) {
        if self.animating() {
            self.tick = self.tick.wrapping_add(ticks);
        }
    }

    pub fn about_cursor_key(&self) -> (Screen, usize, usize) {
        return match self.screen {
            Screen::Disk => (Screen::Disk, self.disk_cursor, 0),
            Screen::Layout => (Screen::Layout, self.layout.cursor, 0),
            Screen::Edition => (Screen::Edition, self.edition_cursor, 0),
            Screen::Tweaks => (Screen::Tweaks, self.tweaks.category, self.tweaks.cursor),
            Screen::Account => (Screen::Account, self.field as usize, 0),
            Screen::Wipe => (Screen::Wipe, self.wipe_cursor, 0),
            Screen::Confirm | Screen::Shell | Screen::FirmwareBlocked => (self.screen, 0, 0),
        };
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }
        if self.picker.is_some() {
            self.handle_picker_key(key);
            return;
        }
        if self.modal.is_some() {
            self.handle_modal_key(key);
            return;
        }
        if !self.typing() {
            if key.modifiers.contains(KeyModifiers::CONTROL) {
                match key.code {
                    KeyCode::Char('e') => {
                        self.about_scroll = self.about_scroll.saturating_add(1);
                    }
                    KeyCode::Char('y') => {
                        self.about_scroll = self.about_scroll.saturating_sub(1);
                    }
                    _ => {}
                }
                return;
            }
            match key.code {
                KeyCode::Char('i') => {
                    self.about_forced = !self.about_forced;
                    return;
                }
                KeyCode::Char('I') => {
                    self.about_full_scroll = 0;
                    self.modal = Some(DeployModal::FullAbout);
                    return;
                }
                KeyCode::Char('L') => {
                    self.log_scroll = 0;
                    self.log_x = 0;
                    self.modal = Some(DeployModal::FullLog);
                    return;
                }
                KeyCode::Char('?') => {
                    self.modal = Some(DeployModal::Help);
                    return;
                }
                _ => {}
            }
        }
        if !self.typing()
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

    fn handle_modal_key(&mut self, key: KeyEvent) {
        let Some(active) = self.modal else {
            return;
        };
        match active {
            DeployModal::Help => {
                if modal::close_key(key.code) {
                    self.modal = None;
                }
            }
            DeployModal::FullLog => match modal::full_log_key(key.code) {
                modal::LogScroll::Close => self.modal = None,
                modal::LogScroll::Scroll(delta) => {
                    self.log_scroll = self.log_scroll.saturating_add_signed(delta as isize);
                }
                modal::LogScroll::ScrollX(delta) => {
                    self.log_x = self.log_x.saturating_add_signed(delta as isize);
                }
                modal::LogScroll::Ignore => {}
            },
            DeployModal::FullAbout => match modal::full_about_key(key.code) {
                modal::ScrollStep::Close => self.modal = None,
                modal::ScrollStep::Scroll(delta) => {
                    self.about_full_scroll = self
                        .about_full_scroll
                        .saturating_add_signed(delta as isize);
                }
                modal::ScrollStep::Ignore => {}
            },
        }
    }

    fn handle_mouse(&mut self, mouse: MouseEvent) {
        if self.picker.is_some() {
            return;
        }
        if let Some(modal) = self.modal {
            match modal {
                DeployModal::FullLog => match mouse.kind {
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
                    _ => {}
                },
                DeployModal::FullAbout => match mouse.kind {
                    MouseEventKind::ScrollDown => {
                        self.about_full_scroll = self.about_full_scroll.saturating_add(1);
                    }
                    MouseEventKind::ScrollUp => {
                        self.about_full_scroll = self.about_full_scroll.saturating_sub(1);
                    }
                    _ => {}
                },
                DeployModal::Help => {}
            }
            return;
        }
        if let Some(rect) = self.about_rect
            && contains(rect, mouse.column, mouse.row)
        {
            match mouse.kind {
                MouseEventKind::ScrollDown => {
                    self.about_scroll = self.about_scroll.saturating_add(1);
                }
                MouseEventKind::ScrollUp => {
                    self.about_scroll = self.about_scroll.saturating_sub(1);
                }
                _ => {}
            }
            return;
        }
        match mouse.kind {
            MouseEventKind::ScrollDown => self.scroll_wheel(1),
            MouseEventKind::ScrollUp => self.scroll_wheel(-1),
            _ => {}
        }
    }

    fn scroll_wheel(&mut self, delta: i32) {
        if self.typing() {
            return;
        }
        self.notice = None;
        match self.screen {
            Screen::Disk => {
                if self.disks.is_empty() {
                    return;
                }
                let last = self.disks.len() - 1;
                self.disk_cursor = (self.disk_cursor as i64 + delta as i64).clamp(0, last as i64)
                    as usize;
            }
            Screen::Layout => {
                let last = LayoutKind::ALL.len() - 1;
                self.layout.cursor =
                    (self.layout.cursor as i64 + delta as i64).clamp(0, last as i64) as usize;
            }
            Screen::Edition => {
                if self.editions.is_empty() {
                    return;
                }
                let last = self.editions.len() - 1;
                self.edition_cursor =
                    (self.edition_cursor as i64 + delta as i64).clamp(0, last as i64) as usize;
            }
            Screen::Tweaks => match self.tweaks_focus {
                TweaksFocus::Categories => self.tweaks.move_category(delta),
                TweaksFocus::List => self.tweaks.move_cursor(delta),
            },
            Screen::Wipe => {
                let last = self.wipe_options().len().saturating_sub(1);
                self.wipe_cursor =
                    (self.wipe_cursor as i64 + delta as i64).clamp(0, last as i64) as usize;
            }
            Screen::Confirm => {
                self.confirm_scroll = self
                    .confirm_scroll
                    .saturating_add_signed(delta as isize);
            }
            Screen::Account | Screen::Shell | Screen::FirmwareBlocked => {}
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
        if self.layout.editing_size {
            match key.code {
                KeyCode::Esc => {
                    self.layout.editing_size = false;
                    self.layout.error = None;
                }
                KeyCode::Backspace => {
                    self.layout.c_size_text.pop();
                    self.layout.error = None;
                }
                KeyCode::Enter => self.advance_layout(),
                KeyCode::Char('d') | KeyCode::Char('D')
                    if self.layout.kind == LayoutKind::Advanced =>
                {
                    self.layout.advanced_data = !self.layout.advanced_data;
                }
                KeyCode::Char(ch)
                    if ch.is_ascii_digit() || ch == '.' || ch.is_ascii_alphabetic() =>
                {
                    if self.layout.c_size_text.len() < 16 {
                        self.layout.c_size_text.push(ch);
                    }
                    self.layout.error = None;
                }
                _ => {}
            }
            return;
        }
        let kinds = LayoutKind::ALL;
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                if self.layout.cursor + 1 < kinds.len() {
                    self.layout.cursor += 1;
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.layout.cursor = self.layout.cursor.saturating_sub(1);
            }
            KeyCode::Enter => {
                let kind = kinds[self.layout.cursor.min(kinds.len() - 1)];
                self.set_layout_kind(kind);
                if !self.layout.editing_size {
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
                TweaksFocus::Categories => self.tweaks.move_category(1),
                TweaksFocus::List => self.tweaks.move_cursor(1),
            },
            KeyCode::Char('k') | KeyCode::Up => match self.tweaks_focus {
                TweaksFocus::Categories => self.tweaks.move_category(-1),
                TweaksFocus::List => self.tweaks.move_cursor(-1),
            },
            KeyCode::Char('[') => self.tweaks.move_category(-1),
            KeyCode::Char(']') => self.tweaks.move_category(1),
            KeyCode::Char(' ') => match self.tweaks_focus {
                TweaksFocus::Categories => self.notice = Some(self.tweaks.toggle_category()),
                TweaksFocus::List => self.notice = self.tweaks.toggle_hovered(),
            },
            KeyCode::Char('a') => self.notice = Some(self.tweaks.toggle_category()),
            KeyCode::Char('A') => self.notice = Some(self.tweaks.toggle_all()),
            KeyCode::Char('c') | KeyCode::Char('0') => {
                self.tweaks.selection = Selection::new();
                self.notice = Some(String::from("Selection cleared."));
            }
            KeyCode::Char('1') | KeyCode::Char('m') => {
                self.notice = Some(self.tweaks.apply_preset(Tier::Min));
            }
            KeyCode::Char('2') | KeyCode::Char('s') => {
                self.notice = Some(self.tweaks.apply_preset(Tier::Std));
            }
            KeyCode::Char('3') | KeyCode::Char('M') => {
                self.notice = Some(self.tweaks.apply_preset(Tier::Max));
            }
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
                AccountField::Locale => self.locale = None,
                AccountField::Keyboard => self.keyboard.clear(),
            },
            KeyCode::Enter => match self.field {
                AccountField::Locale => self.open_picker(PickerKind::Locale, None),
                AccountField::Keyboard => self.open_picker(PickerKind::Keyboard, None),
                _ => self.confirm_account(),
            },
            KeyCode::Char(' ')
                if matches!(self.field, AccountField::Locale | AccountField::Keyboard) =>
            {
                match self.field {
                    AccountField::Locale => self.open_picker(PickerKind::Locale, None),
                    AccountField::Keyboard => self.open_picker(PickerKind::Keyboard, None),
                    _ => {}
                }
            }
            KeyCode::Esc => {
                self.field = AccountField::Username;
                self.screen = Screen::Tweaks;
            }
            KeyCode::Char(ch) if !ch.is_control() => match self.field {
                AccountField::Username => self.username.push(ch),
                AccountField::Password => self.password.push(ch),
                AccountField::Confirm => self.password_confirm.push(ch),
                AccountField::Locale => self.open_picker(PickerKind::Locale, Some(ch)),
                AccountField::Keyboard => self.open_picker(PickerKind::Keyboard, Some(ch)),
            },
            _ => {}
        }
    }

    fn open_picker(&mut self, kind: PickerKind, initial: Option<char>) {
        let mut query = String::new();
        if let Some(ch) = initial {
            query.push(ch);
        }
        let picker = PickerState::new(kind, query, self.locale, &self.keyboard);
        self.picker = Some(picker);
    }

    fn refresh_picker(&mut self) {
        let kind = self.picker.as_ref().map(|picker| picker.kind);
        let initial = match kind {
            Some(PickerKind::Locale) => self.locale,
            Some(PickerKind::Keyboard) => self.keyboard.first().copied(),
            None => None,
        };
        let Some(picker) = &mut self.picker else {
            return;
        };
        picker.matches = filter_picker(picker.kind, &picker.query);
        picker.cursor = if picker.query.trim().is_empty() {
            initial
                .and_then(|index| picker.matches.iter().position(|entry| *entry == index))
                .unwrap_or(0)
        } else {
            0
        };
        picker.offset = 0;
    }

    fn toggle_picker_selection(&mut self) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        if picker.kind != PickerKind::Keyboard {
            return;
        }
        let Some(index) = picker.matches.get(picker.cursor).copied() else {
            return;
        };
        if let Some(position) = picker.selected.iter().position(|entry| *entry == index) {
            picker.selected.remove(position);
        } else {
            picker.selected.push(index);
        }
    }

    fn move_picker(&mut self, delta: i32) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        if picker.matches.is_empty() {
            picker.cursor = 0;
            return;
        }
        let last = picker.matches.len() - 1;
        picker.cursor = (picker.cursor as i64 + delta as i64).clamp(0, last as i64) as usize;
    }

    fn handle_picker_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => self.picker = None,
            KeyCode::Enter => self.confirm_picker(),
            KeyCode::Tab => self.toggle_picker_selection(),
            KeyCode::Up => self.move_picker(-1),
            KeyCode::Down => self.move_picker(1),
            KeyCode::PageUp => self.move_picker(-10),
            KeyCode::PageDown => self.move_picker(10),
            KeyCode::Home => {
                if let Some(picker) = &mut self.picker {
                    picker.cursor = 0;
                }
            }
            KeyCode::End => {
                if let Some(picker) = &mut self.picker {
                    picker.cursor = picker.matches.len().saturating_sub(1);
                }
            }
            KeyCode::Backspace => {
                if let Some(picker) = &mut self.picker {
                    picker.query.pop();
                }
                self.refresh_picker();
            }
            KeyCode::Delete => {
                if let Some(picker) = &mut self.picker
                    && picker.kind == PickerKind::Keyboard
                {
                    picker.selected.clear();
                }
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(picker) = &mut self.picker {
                    picker.query.clear();
                }
                self.refresh_picker();
            }
            KeyCode::Char(ch)
                if !ch.is_control() && !key.modifiers.contains(KeyModifiers::CONTROL) =>
            {
                if let Some(picker) = &mut self.picker {
                    picker.query.push(ch);
                }
                self.refresh_picker();
            }
            _ => {}
        }
    }

    fn confirm_picker(&mut self) {
        let Some(picker) = self.picker.take() else {
            return;
        };
        match picker.kind {
            PickerKind::Locale => {
                let Some(index) = picker.matches.get(picker.cursor).copied() else {
                    self.picker = Some(picker);
                    return;
                };
                self.locale = Some(index);
            }
            PickerKind::Keyboard => {
                if !picker.selected.is_empty() {
                    self.keyboard = picker.selected;
                } else {
                    let Some(index) = picker.matches.get(picker.cursor).copied() else {
                        self.picker = Some(picker);
                        return;
                    };
                    self.keyboard = vec![index];
                }
            }
        }
        self.field = self.field.next();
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
            KeyCode::Char('j') | KeyCode::Down => {
                self.confirm_scroll = self.confirm_scroll.saturating_add(1);
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.confirm_scroll = self.confirm_scroll.saturating_sub(1);
            }
            KeyCode::PageDown => {
                self.confirm_scroll = self.confirm_scroll.saturating_add(5);
            }
            KeyCode::PageUp => {
                self.confirm_scroll = self.confirm_scroll.saturating_sub(5);
            }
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
        let edition_name = self
            .editions
            .get(self.edition_index)
            .map(|edition| edition.label())
            .unwrap_or_default();
        let (wipe_choice, wipe_mode) = match self.wipe {
            Some((choice, mode)) => (Some(choice), mode),
            None => (None, None),
        };
        return plan::wipe_confirm_lines(
            disk,
            &layout,
            &plan,
            wipe_choice,
            wipe_mode,
            &edition_name,
        );
    }

    pub fn tier_label(&self) -> &'static str {
        return self.tier.label();
    }
}

pub fn gb_text(bytes: u64) -> String {
    if bytes.is_multiple_of(GIB) {
        return format!("{}", bytes / GIB);
    }
    return format!("{:.1}", bytes as f64 / GIB as f64);
}

fn contains(rect: Rect, x: u16, y: u16) -> bool {
    return x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height;
}

pub fn help_lines() -> Vec<(String, String)> {
    let mut lines = modal::common_help_lines();
    lines.extend([
        (
            String::from("Enter"),
            String::from("Select the highlighted option or continue"),
        ),
        (
            String::from("Esc"),
            String::from("Go back or close an overlay"),
        ),
        (
            String::from("T"),
            String::from("Switch mode: Auto / Guided / Shell"),
        ),
        (
            String::from("Q"),
            String::from("Quit or cancel deploy"),
        ),
        (
            String::from("D"),
            String::from("In Layout editing: turn the extra data D: partition on or off"),
        ),
        (
            String::from("Y / N"),
            String::from("On the erase screen: erase the disk / go back"),
        ),
        (
            String::from("Tab / Shift+Tab"),
            String::from("Move between account fields"),
        ),
        (
            String::from("Enter / Space"),
            String::from("Open the locale/region or keyboard layout picker, or continue"),
        ),
        (
            String::from("Typing"),
            String::from("Search for a locale or keyboard layout"),
        ),
        (
            String::from("↑↓"),
            String::from("Move through lists, search results and long confirmation details"),
        ),
        (
            String::from("Tab"),
            String::from("In the keyboard picker: toggle the highlighted layout"),
        ),
        (
            String::from("Delete"),
            String::from("In the keyboard picker: clear marked layouts"),
        ),
        (
            String::from("Esc"),
            String::from("In a picker: cancel it"),
        ),
        (
            String::from("Quick / Overwrite / Secure erase / Preserve"),
            String::from("Wipe methods; Preserve only appears when the disk has a Windows install"),
        ),
    ]);
    return lines;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deploy::disks::{Bus, Volume};
    use crate::schema::Build;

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
            partitioned: false,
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
                build: None,
            },
            Edition {
                index: 2,
                name: String::from("Windows 11 Pro"),
                edition_id: String::from("Professional"),
                display_name: String::from("Windows 11 Pro"),
                description: String::new(),
                build: None,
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
        app.tweaks.apply_preset(Tier::Min);
        assert!(app.tweaks.selection.contains("telemetry"));
        assert!(!app.tweaks.selection.contains("error-reporting"));
        app.confirm_tweaks();
        app.username = String::from("alice");
        app.password = String::from("secret");
        app.password_confirm = String::from("secret");
        app.confirm_account();
        assert_eq!(app.screen, Screen::Wipe);
        assert_eq!(app.wipe_options().len(), 5);
        assert_eq!(app.wipe_cursor, 2);
        app.wipe_cursor = 0;
        app.confirm_wipe();
        assert_eq!(app.screen, Screen::Confirm);
        assert_eq!(app.wipe, Some((WipeChoice::Wipe, Some(WipeMode::Quick))));
        let lines = app.wipe_lines().join(" ");
        assert!(lines.contains("Test NVMe"));
        assert!(lines.contains("Wipe method: Quick"));
        app.confirm_erase();
        let Some(super::super::Outcome::Plan(plan)) = app.outcome else {
            panic!("expected a deploy plan");
        };
        assert_eq!(plan.image_path, None);
        assert_eq!(plan.disk_number, 0);
        assert_eq!(plan.tweak_ids, vec![String::from("telemetry")]);
        assert_eq!(plan.username, "alice");
        assert_eq!(plan.wipe_choice, Some(WipeChoice::Wipe));
        assert_eq!(plan.wipe_mode, Some(WipeMode::Quick));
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
            None,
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
        assert_eq!(app.wipe, Some((WipeChoice::Wipe, None)));
    }

    #[test]
    fn predeclared_wipe_method_carries_mode() {
        let mut app = DeployApp::new(
            vec![pack()],
            vec![filled_disk()],
            editions(),
            Some(InteractionTier::Guided),
            Some(WipeChoice::Wipe),
            Some(WipeMode::Overwrite),
            FirmwareMode::Uefi,
            None,
        );
        app.confirm_edition();
        app.confirm_tweaks();
        app.username = String::from("alice");
        app.password = String::from("secret");
        app.password_confirm = String::from("secret");
        app.confirm_account();
        assert_eq!(app.screen, Screen::Confirm);
        assert_eq!(app.wipe, Some((WipeChoice::Wipe, Some(WipeMode::Overwrite))));
        assert!(app.wipe_lines().join(" ").contains("Wipe method: Overwrite"));
        app.confirm_erase();
        let Some(super::super::Outcome::Plan(plan)) = app.outcome else {
            panic!("expected a deploy plan");
        };
        assert_eq!(plan.wipe_mode, Some(WipeMode::Overwrite));
    }

    #[test]
    fn rejecting_predeclared_wipe_keeps_media_default_cursor() {
        let mut app = DeployApp::new(
            vec![pack()],
            vec![filled_disk()],
            editions(),
            Some(InteractionTier::Guided),
            Some(WipeChoice::Wipe),
            None,
            FirmwareMode::Uefi,
            None,
        );
        app.confirm_disk();
        app.advance_layout();
        app.confirm_edition();
        app.confirm_tweaks();
        app.username = String::from("alice");
        app.password = String::from("secret");
        app.password_confirm = String::from("secret");
        app.confirm_account();
        assert_eq!(app.screen, Screen::Confirm);
        app.reject_erase();
        assert_eq!(app.screen, Screen::Wipe);
        assert_eq!(app.wipe_cursor, app.default_wipe_cursor());
        let mut explicit = DeployApp::new(
            vec![pack()],
            vec![filled_disk()],
            editions(),
            Some(InteractionTier::Guided),
            Some(WipeChoice::Wipe),
            Some(WipeMode::Overwrite),
            FirmwareMode::Uefi,
            None,
        );
        explicit.confirm_disk();
        explicit.advance_layout();
        explicit.confirm_edition();
        explicit.confirm_tweaks();
        explicit.username = String::from("alice");
        explicit.password = String::from("secret");
        explicit.password_confirm = String::from("secret");
        explicit.confirm_account();
        assert_eq!(explicit.screen, Screen::Confirm);
        explicit.reject_erase();
        assert_eq!(explicit.wipe_cursor, 1);
        return;
    }

    #[test]
    fn predeclared_preserve_finishes_without_confirm_screen() {
        let mut app = DeployApp::new(
            vec![pack()],
            vec![filled_disk()],
            editions(),
            None,
            Some(WipeChoice::Preserve),
            None,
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
        assert_eq!(plan.wipe_mode, None);
    }

    #[test]
    fn predeclared_preserve_skips_wipe_screen_in_guided() {
        let mut app = DeployApp::new(
            vec![pack()],
            vec![filled_disk()],
            editions(),
            Some(InteractionTier::Guided),
            Some(WipeChoice::Preserve),
            None,
            FirmwareMode::Uefi,
            None,
        );
        assert_eq!(app.screen, Screen::Disk);
        app.confirm_disk();
        app.advance_layout();
        app.confirm_edition();
        app.confirm_tweaks();
        app.username = String::from("alice");
        app.password = String::from("secret");
        app.password_confirm = String::from("secret");
        app.confirm_account();
        assert_eq!(app.screen, Screen::Account);
        assert!(app.outcome.is_some());
    }

    #[test]
    fn partitioned_unmounted_disk_forces_wipe_without_preserve() {
        let mut disk = empty_disk();
        disk.partitioned = true;
        let mut app = app_with(vec![disk], Some(InteractionTier::Guided));
        assert!(app.needs_wipe_step());
        let options = app.wipe_options();
        assert_eq!(
            options,
            vec![
                WipeOption::Quick,
                WipeOption::Overwrite,
                WipeOption::SecureErase,
                WipeOption::Cancel
            ]
        );
        app.confirm_disk();
        app.advance_layout();
        app.confirm_edition();
        app.confirm_tweaks();
        app.username = String::from("alice");
        app.password = String::from("secret");
        app.password_confirm = String::from("secret");
        app.confirm_account();
        assert_eq!(app.screen, Screen::Wipe);
    }

    #[test]
    fn wipe_default_cursor_follows_media_type() {
        let mut ssd = filled_disk();
        ssd.model = String::from("Samsung SSD 990 PRO");
        ssd.bus = Bus::Nvme;
        let app = app_with(vec![ssd], Some(InteractionTier::Guided));
        assert_eq!(app.default_wipe_cursor(), 2);
        let mut hdd = filled_disk();
        hdd.model = String::from("ST2000DM008 Hard Disk");
        hdd.bus = Bus::Sata;
        let app = app_with(vec![hdd], Some(InteractionTier::Guided));
        assert_eq!(app.default_wipe_cursor(), 1);
        let mut unknown = filled_disk();
        unknown.model = String::from("USB bridge");
        unknown.bus = Bus::Usb;
        let app = app_with(vec![unknown], Some(InteractionTier::Guided));
        assert_eq!(app.default_wipe_cursor(), 0);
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
        app.layout.c_size_text = String::from("10");
        app.advance_layout();
        assert!(app.layout.error.is_some());
        assert_eq!(app.screen, Screen::Layout);
        app.layout.c_size_text = String::from("200");
        app.advance_layout();
        assert!(app.layout.error.is_none());
        assert_eq!(app.screen, Screen::Edition);
        assert_eq!(app.layout.c_bytes, 200 * GIB);
    }

    #[test]
    fn tweaks_screen_presets_and_validation_flow() {
        let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
        app.confirm_disk();
        app.set_layout_kind(LayoutKind::WholeDisk);
        app.advance_layout();
        app.confirm_edition();
        app.handle_key(key(KeyCode::Char('1')));
        assert!(app.tweaks.selection.contains("telemetry"));
        app.handle_key(key(KeyCode::Char('3')));
        assert!(app.tweaks.selection.contains("error-reporting"));
        app.handle_key(key(KeyCode::Char('c')));
        assert!(app.tweaks.selection.is_empty());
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
    fn account_fields_cycle_and_submit_with_windows_defaults() {
        let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
        app.screen = Screen::Account;
        assert_eq!(app.field, AccountField::Username);
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.field, AccountField::Password);
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.field, AccountField::Confirm);
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.field, AccountField::Locale);
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.field, AccountField::Keyboard);
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.field, AccountField::Username);
        app.handle_key(key(KeyCode::BackTab));
        assert_eq!(app.field, AccountField::Keyboard);
        app.handle_key(key(KeyCode::BackTab));
        assert_eq!(app.field, AccountField::Locale);
        app.handle_key(key(KeyCode::BackTab));
        assert_eq!(app.field, AccountField::Confirm);
        app.handle_key(key(KeyCode::BackTab));
        assert_eq!(app.field, AccountField::Password);
        app.handle_key(key(KeyCode::BackTab));
        assert_eq!(app.field, AccountField::Username);
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.field, AccountField::Password);
        app.handle_key(key(KeyCode::Up));
        assert_eq!(app.field, AccountField::Username);
        for ch in "alice".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        assert_eq!(app.username, "alice");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.screen, Screen::Account);
        assert!(app.notice.is_some());
        assert!(app.outcome.is_none());
        app.handle_key(key(KeyCode::Tab));
        for ch in "secret".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        app.handle_key(key(KeyCode::Tab));
        for ch in "secret".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        app.handle_key(key(KeyCode::Enter));
        let Some(super::super::Outcome::Plan(plan)) = app.outcome else {
            panic!("expected a deploy plan");
        };
        assert_eq!(plan.username, "alice");
        assert_eq!(plan.locale, None);
        assert_eq!(plan.keyboard, None);
        assert_eq!(plan.wipe_choice, None);
        assert_eq!(plan.wipe_mode, None);
    }

    #[test]
    fn account_escape_returns_to_tweaks_and_text_fields_consume_keys() {
        let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
        app.screen = Screen::Account;
        app.field = AccountField::Confirm;
        app.handle_key(key(KeyCode::Char('l')));
        app.handle_key(key(KeyCode::Char('k')));
        assert_eq!(app.password_confirm, "lk");
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.screen, Screen::Tweaks);
        assert_eq!(app.field, AccountField::Username);
    }

    fn account_app() -> DeployApp {
        let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
        app.screen = Screen::Account;
        app.username = String::from("alice");
        app.password = String::from("secret");
        app.password_confirm = String::from("secret");
        return app;
    }

    #[test]
    fn account_locale_and_keyboard_pickers_select_human_names_and_pair_ids() {
        let mut app = account_app();
        app.field = AccountField::Locale;
        app.handle_key(key(KeyCode::Enter));
        let picker = app.picker.as_ref().expect("locale picker opens");
        assert_eq!(picker.kind, PickerKind::Locale);
        assert_eq!(picker.query, "");
        assert_eq!(picker.matches.len(), intl::LOCALES.len());
        for ch in "german".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        let picker = app.picker.as_ref().expect("picker stays open");
        assert_eq!(picker.query, "german");
        assert_eq!(intl::LOCALES[picker.matches[0]].name, "German (Germany)");
        app.handle_key(key(KeyCode::Enter));
        assert!(app.picker.is_none());
        assert_eq!(app.field, AccountField::Keyboard);
        assert_eq!(app.locale_label(), "German (Germany)");
        assert_eq!(app.locale_choice().unwrap().tag, "de-DE");

        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.picker.as_ref().unwrap().kind, PickerKind::Keyboard);
        for ch in "us".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        let picker = app.picker.as_ref().expect("keyboard picker stays open");
        assert_eq!(intl::KEYBOARDS[picker.matches[0]].name, "US");
        app.handle_key(key(KeyCode::Enter));
        assert!(app.picker.is_none());
        assert_eq!(app.field, AccountField::Username);
        assert_eq!(app.keyboard_label(), "US");

        app.confirm_account();
        let Some(super::super::Outcome::Plan(plan)) = app.outcome else {
            panic!("expected a deploy plan");
        };
        assert_eq!(plan.locale.as_deref(), Some("de-DE"));
        assert_eq!(plan.keyboard.as_deref(), Some("0407:00000409"));
    }

    #[test]
    fn account_picker_opens_from_typing_and_space_and_cancels_cleanly() {
        let mut app = account_app();
        app.field = AccountField::Locale;
        app.handle_key(key(KeyCode::Char('j')));
        assert_eq!(app.picker.as_ref().unwrap().kind, PickerKind::Locale);
        assert_eq!(app.picker.as_ref().unwrap().query, "j");
        for ch in "apanese".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        assert_eq!(
            intl::LOCALES[app.picker.as_ref().unwrap().matches[0]].name,
            "Japanese (Japan)"
        );
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.field, AccountField::Keyboard);
        assert_eq!(app.locale_choice().unwrap().tag, "ja-JP");

        app.handle_key(key(KeyCode::Char(' ')));
        assert_eq!(app.picker.as_ref().unwrap().kind, PickerKind::Keyboard);
        assert_eq!(app.picker.as_ref().unwrap().query, "");
        app.handle_key(key(KeyCode::Esc));
        assert!(app.picker.is_none());
        assert_eq!(app.field, AccountField::Keyboard);
        assert!(app.keyboard.is_empty());

        app.handle_key(key(KeyCode::Enter));
        for ch in "zzzz".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        assert!(app.picker.as_ref().unwrap().matches.is_empty());
        app.handle_key(key(KeyCode::Enter));
        assert!(app.picker.is_some());
        assert_eq!(app.field, AccountField::Keyboard);
        app.handle_key(key(KeyCode::Esc));
        assert!(app.picker.is_none());

        app.locale = Some(0);
        app.keyboard = vec![0];
        app.field = AccountField::Locale;
        app.handle_key(key(KeyCode::Backspace));
        assert_eq!(app.locale, None);
        app.field = AccountField::Keyboard;
        app.handle_key(key(KeyCode::Backspace));
        assert!(app.keyboard.is_empty());
    }

    #[test]
    fn account_picker_supports_locale_only_and_keyboard_only_plans() {
        let mut app = account_app();
        app.field = AccountField::Locale;
        app.handle_key(key(KeyCode::Char('g')));
        for ch in "erman".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        app.handle_key(key(KeyCode::Enter));
        app.confirm_account();
        let Some(super::super::Outcome::Plan(plan)) = app.outcome else {
            panic!("expected a deploy plan");
        };
        assert_eq!(plan.locale.as_deref(), Some("de-DE"));
        assert_eq!(plan.keyboard, None);

        let mut app = account_app();
        app.field = AccountField::Keyboard;
        app.handle_key(key(KeyCode::Enter));
        for ch in "us".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.field, AccountField::Username);
        app.confirm_account();
        let Some(super::super::Outcome::Plan(plan)) = app.outcome else {
            panic!("expected a deploy plan");
        };
        assert_eq!(plan.locale, None);
        assert_eq!(plan.keyboard.as_deref(), Some("0409:00000409"));
    }

    #[test]
    fn keyboard_picker_supports_multiple_layouts_in_selection_order() {
        let mut app = account_app();
        app.field = AccountField::Keyboard;
        app.handle_key(key(KeyCode::Enter));
        for ch in "us".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.field, AccountField::Username);
        assert_eq!(app.keyboard_label(), "US");

        app.field = AccountField::Keyboard;
        app.handle_key(key(KeyCode::Enter));
        for ch in "german".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.picker.as_ref().unwrap().selected.len(), 2);
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.keyboard_label(), "US, German");
        assert_eq!(app.keyboard.len(), 2);

        app.locale = Some(
            intl::LOCALES
                .iter()
                .position(|entry| entry.tag == "de-DE")
                .unwrap(),
        );
        app.confirm_account();
        let Some(super::super::Outcome::Plan(plan)) = app.outcome else {
            panic!("expected a deploy plan");
        };
        assert_eq!(plan.locale.as_deref(), Some("de-DE"));
        assert_eq!(
            plan.keyboard.as_deref(),
            Some("0407:00000409;0407:00000407")
        );

        let mut app = account_app();
        app.keyboard = vec![
            intl::KEYBOARDS
                .iter()
                .position(|entry| entry.name == "US")
                .unwrap(),
            intl::KEYBOARDS
                .iter()
                .position(|entry| entry.name == "German")
                .unwrap(),
        ];
        app.field = AccountField::Keyboard;
        app.handle_key(key(KeyCode::Enter));
        for ch in "german".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        app.handle_key(key(KeyCode::Tab));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.keyboard_label(), "US");
        app.confirm_account();
        let Some(super::super::Outcome::Plan(plan)) = app.outcome else {
            panic!("expected a deploy plan");
        };
        assert_eq!(plan.keyboard.as_deref(), Some("0409:00000409"));
    }

    #[test]
    fn picker_query_does_not_trigger_global_shortcuts() {
        let mut app = account_app();
        app.field = AccountField::Locale;
        app.handle_key(key(KeyCode::Char('i')));
        for ch in "IL?t".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        let picker = app.picker.as_ref().expect("picker stays open");
        assert_eq!(picker.query, "iIL?t");
        app.handle_key(key(KeyCode::Char(' ')));
        assert_eq!(app.picker.as_ref().unwrap().query, "iIL?t ");
        assert!(!app.about_forced);
        assert!(app.modal.is_none());
        app.handle_key(key(KeyCode::Esc));
        assert!(app.picker.is_none());
        assert_eq!(app.field, AccountField::Locale);
    }

    #[test]
    fn bios_firmware_blocks_and_shell_tier_is_stubbed() {
        let blocked = DeployApp::new(
            vec![pack()],
            vec![empty_disk()],
            editions(),
            None,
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
            None,
            FirmwareMode::Uefi,
            None,
        );
        assert_eq!(app.wipe_options().len(), 4);
        let mut app = app_with(vec![filled_disk()], Some(InteractionTier::Guided));
        app.screen = Screen::Wipe;
        app.wipe_cursor = app.wipe_options().len() - 1;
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
            partitioned: false,
            volumes: Vec::new(),
        };
        let internal = Disk {
            number: 1,
            model: String::from("Internal NVMe"),
            size_bytes: 500 * GIB,
            bus: Bus::Nvme,
            removable: false,
            partitioned: false,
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
    fn edition_build_gates_deploy_tweak_selection() {
        let pack: Pack = toml::from_str(
            r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

[[tweak]]
id = "win10-only"
name = "Win10 only"
group = "Data"
desc = "d"
preset = "min"
os = "10"

[[tweak]]
id = "win11-only"
name = "Win11 only"
group = "Data"
desc = "d"
preset = "min"
os = "11"
"#,
        )
        .unwrap();
        let editions = vec![Edition {
            index: 1,
            name: String::from("Windows 11 Pro"),
            edition_id: String::from("Professional"),
            display_name: String::from("Windows 11 Pro"),
            description: String::new(),
            build: Some(Build { number: 26300, ubr: 9457 }),
        }];
        let mut app = DeployApp::new(
            vec![pack],
            vec![empty_disk()],
            editions,
            Some(InteractionTier::Auto),
            None,
            None,
            FirmwareMode::Uefi,
            None,
        );
        assert_eq!(app.screen, Screen::Tweaks);
        assert_eq!(app.tweaks.os, Some(Os::Win11));
        assert_eq!(app.tweaks.build, Some(Build { number: 26300, ubr: 9457 }));
        app.tweaks.apply_preset(Tier::Min);
        assert!(app.tweaks.selection.contains("win11-only"));
        assert!(!app.tweaks.selection.contains("win10-only"));
        app.tweaks.selection = Selection::new();
        app.tweaks.toggle_all();
        assert_eq!(app.tweaks.selection.ids(), vec![String::from("win11-only")]);
        app.tweaks.selection = Selection::new();
        app.tweaks.cursor = 1;
        app.handle_key(key(KeyCode::Char(' ')));
        assert!(app.tweaks.selection.is_empty());
        assert!(app.notice.is_some());
    }

    #[test]
    fn toggle_tweak_swaps_conflicting_selection() {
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
        let mut app = DeployApp::new(
            vec![pack],
            vec![empty_disk()],
            editions(),
            Some(InteractionTier::Guided),
            None,
            None,
            FirmwareMode::Uefi,
            None,
        );
        app.screen = Screen::Tweaks;
        app.tweaks.selection.select_tweak("taskbar-search-icon", true);
        app.tweaks.cursor = 1;
        app.handle_key(key(KeyCode::Char(' ')));
        assert_eq!(app.tweaks.selection.ids(), vec![String::from("taskbar-search-box")]);
        assert_eq!(
            app.notice.as_deref(),
            Some("Selected taskbar-search-box and turned off taskbar-search-icon.")
        );
        app.handle_key(key(KeyCode::Char(' ')));
        assert!(app.tweaks.selection.is_empty());
        assert!(app.notice.is_none());
    }

    #[test]
    fn confirm_tweaks_rejects_conflicting_selection() {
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
        let mut app = DeployApp::new(
            vec![pack],
            vec![empty_disk()],
            editions(),
            Some(InteractionTier::Guided),
            None,
            None,
            FirmwareMode::Uefi,
            None,
        );
        app.screen = Screen::Tweaks;
        app.tweaks.selection.select_tweak("taskbar-search-box", true);
        app.tweaks.selection.select_tweak("taskbar-search-icon", true);
        app.confirm_tweaks();
        assert_eq!(app.screen, Screen::Tweaks);
        assert_eq!(
            app.notice.as_deref(),
            Some("taskbar-search-box conflicts with taskbar-search-icon. Turn one of them off.")
        );
        app.tweaks.selection.select_tweak("taskbar-search-icon", false);
        app.confirm_tweaks();
        assert_eq!(app.screen, Screen::Account);
        assert!(app.notice.is_none());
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

    #[test]
    fn about_and_help_keys_toggle_and_scroll() {
        let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
        assert!(!app.about_forced);
        app.handle_key(key(KeyCode::Char('i')));
        assert!(app.about_forced);
        app.handle_key(key(KeyCode::Char('i')));
        assert!(!app.about_forced);
        let ctrl_e = KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL);
        let ctrl_y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
        app.handle_key(ctrl_e);
        app.handle_key(ctrl_e);
        assert_eq!(app.about_scroll, 2);
        app.handle_key(ctrl_y);
        assert_eq!(app.about_scroll, 1);
        app.handle_key(key(KeyCode::Char('I')));
        assert_eq!(app.modal, Some(DeployModal::FullAbout));
        app.handle_key(key(KeyCode::Char('j')));
        assert_eq!(app.about_full_scroll, 1);
        app.handle_key(key(KeyCode::PageDown));
        assert_eq!(app.about_full_scroll, 11);
        app.handle_key(key(KeyCode::PageUp));
        assert_eq!(app.about_full_scroll, 1);
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.modal, None);
        app.handle_key(key(KeyCode::Char('?')));
        assert_eq!(app.modal, Some(DeployModal::Help));
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.modal, None);
        app.handle_key(key(KeyCode::Char('L')));
        assert_eq!(app.modal, Some(DeployModal::FullLog));
        app.handle_key(key(KeyCode::Char('k')));
        assert_eq!(app.log_scroll, 1);
        app.handle_key(key(KeyCode::Char('j')));
        assert_eq!(app.log_scroll, 0);
        app.handle_key(key(KeyCode::Char('l')));
        assert_eq!(app.log_x, 1);
        app.handle_key(key(KeyCode::Char('h')));
        assert_eq!(app.log_x, 0);
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.modal, None);
    }

    #[test]
    fn about_and_help_keys_do_not_steal_text_entry() {
        let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
        app.screen = Screen::Account;
        for ch in ['i', 'I', 'L', '?', 't'] {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        assert_eq!(app.username, "iIL?t");
        assert!(!app.about_forced);
        assert_eq!(app.modal, None);
        let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
        app.screen = Screen::Layout;
        app.set_layout_kind(LayoutKind::WithData);
        app.layout.c_size_text.clear();
        app.handle_key(key(KeyCode::Char('i')));
        app.handle_key(key(KeyCode::Char('?')));
        assert_eq!(app.layout.c_size_text, "i");
        assert!(!app.about_forced);
        assert_eq!(app.modal, None);
    }

    #[test]
    fn ticks_only_advance_while_something_animates() {
        let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
        let tick = app.tick;
        app.advance_ticks(1);
        assert_eq!(app.tick, tick);
        app.marquee_active = true;
        app.advance_ticks(2);
        assert_eq!(app.tick, tick + 2);
    }

    #[test]
    fn help_covers_deploy_keys() {
        let text = help_lines()
            .into_iter()
            .map(|(keys, _)| keys)
            .collect::<Vec<_>>()
            .join(" ");
        for key in [
            "↑↓", "←→ / Tab", "[ / ]", "Space", "A / Shift+A", "C / 0", "1 / 2 / 3",
            "I", "Shift+I", "L", "Ctrl+E / Ctrl+Y", "?", "Ctrl+C", "Enter", "Esc", "T",
            "Q", "D", "Y / N", "Tab / Shift+Tab", "Enter / Space", "Typing", "Tab",
            "Delete", "Quick / Overwrite / Secure erase / Preserve",
        ] {
            assert!(text.contains(key), "missing {key}");
        }
    }
}

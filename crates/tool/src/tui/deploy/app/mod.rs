mod input;
mod picker;
mod steps;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use ratatui::layout::Rect;

use crate::deploy::config::{EncryptionMode, WipeMode};
use crate::deploy::detect::FirmwareMode;
use crate::deploy::disks::{Disk, obvious_disk};
use crate::deploy::editions::{Edition, default_edition_index, picker_needed};
use crate::deploy::intl::{self, KeyboardChoice, LocaleChoice};
use crate::deploy::layout::{self, GIB, Layout, LayoutKind, PartitionPlan, default_c_bytes};
use crate::deploy::plan::{
    InteractionTier, WipeChoice, choose_tier, has_existing_content, is_home_edition,
};
use crate::schema::{Os, Pack};
use crate::tui::deploy::app::picker::PickerState;
use crate::tui::deploy::choices::Choices;
use crate::tui::deploy::plan;
use crate::tui::keys::Keymap;
use crate::tui::modal;
use crate::tui::model;
use crate::tui::search::Search;
use crate::tui::theme;
use crate::tui::tweaklist::TweakList;

pub use crate::tui::deploy::app::picker::PickerKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Disk,
    Layout,
    Edition,
    Tweaks,
    Account,
    Wipe,
    Unlock,
    Review,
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
    Encryption,
}

impl AccountField {
    pub fn next(self) -> AccountField {
        return match self {
            AccountField::Username => AccountField::Password,
            AccountField::Password => AccountField::Confirm,
            AccountField::Confirm => AccountField::Locale,
            AccountField::Locale => AccountField::Keyboard,
            AccountField::Keyboard => AccountField::Encryption,
            AccountField::Encryption => AccountField::Username,
        };
    }

    pub fn previous(self) -> AccountField {
        return match self {
            AccountField::Username => AccountField::Encryption,
            AccountField::Password => AccountField::Username,
            AccountField::Confirm => AccountField::Password,
            AccountField::Locale => AccountField::Confirm,
            AccountField::Keyboard => AccountField::Locale,
            AccountField::Encryption => AccountField::Keyboard,
        };
    }

    pub fn label(self) -> &'static str {
        return match self {
            AccountField::Username => "Username",
            AccountField::Password => "Password",
            AccountField::Confirm => "Confirm password",
            AccountField::Locale => "Locale/region",
            AccountField::Keyboard => "Keyboard layout",
            AccountField::Encryption => "Disk encryption",
        };
    }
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
    Fast,
    Secure,
    Preserve,
    Cancel,
}

impl WipeOption {
    pub fn mode(self) -> Option<WipeMode> {
        return match self {
            WipeOption::Fast => Some(WipeMode::Fast),
            WipeOption::Secure => Some(WipeMode::Secure),
            WipeOption::Preserve | WipeOption::Cancel => None,
        };
    }

    pub fn is_destructive(self) -> bool {
        return self.mode().is_some();
    }

    pub fn label(self) -> &'static str {
        return match self {
            WipeOption::Fast => "Fast wipe",
            WipeOption::Secure => "Secure wipe",
            WipeOption::Preserve => "Preserve",
            WipeOption::Cancel => "Cancel deploy",
        };
    }

    pub fn detail(self) -> &'static str {
        return match self {
            WipeOption::Fast => {
                "Erases the disk in seconds. Files may be recoverable with special tools"
            }
            WipeOption::Secure => "Erases everything for good. Can take hours on a big hard drive",
            WipeOption::Preserve => r"Keeps your files, moves them to C:\Windows.old",
            WipeOption::Cancel => "Stop and change nothing.",
        };
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OldInstall {
    pub username: Option<String>,
    pub locked_drive: Option<String>,
    pub key_ids: Vec<String>,
    pub leftover: bool,
    pub locked: Vec<String>,
    pub encrypted: Option<bool>,
}

impl OldInstall {
    fn can_be_kept(&self) -> bool {
        return self.leftover || self.locked_drive.is_some();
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
    pub old_installs: BTreeMap<u32, OldInstall>,
    pub recovery_key: String,
    pub disk_cursor: usize,
    pub disk_index: usize,
    pub layout: LayoutForm,
    pub editions: Vec<Edition>,
    pub edition_cursor: usize,
    pub edition_index: usize,
    pub tweaks: TweakList,
    pub tweaks_focus: TweaksFocus,
    pub username: String,
    pub username_edited: bool,
    pub password: String,
    pub password_confirm: String,
    pub field: AccountField,
    pub locale: Option<usize>,
    pub keyboard: Vec<usize>,
    pub encryption: EncryptionMode,
    pub picker: Option<PickerState>,
    pub wipe: Option<(WipeChoice, Option<WipeMode>)>,
    pub predeclared: Option<(WipeChoice, Option<WipeMode>)>,
    pub wipe_cursor: usize,
    pub confirm_scroll: usize,
    pub history: Vec<Screen>,
    pub tpm: bool,
    pub choices_path: Option<PathBuf>,
    pub saved: Option<Choices>,
    pub keymap: Keymap,
    pub search: Option<Search>,
    pub page: usize,
    pub shell_requested: bool,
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
        predeclared_wipe: Option<(WipeChoice, Option<WipeMode>)>,
        firmware: FirmwareMode,
        notice: Option<String>,
    ) -> DeployApp {
        let tier = tier_override
            .unwrap_or_else(|| choose_tier(&disks, predeclared_wipe.map(|(choice, _)| choice)));
        let disk_index = obvious_disk(&disks).unwrap_or(0);
        let edition_index = default_edition_index(&editions);
        let target_build = editions
            .get(edition_index)
            .and_then(|edition| edition.build);
        let target_os = target_build.map(|build| Os::from_build(build.number));
        let default_c = disks
            .get(disk_index)
            .map_or(layout::MIN_WINDOWS_BYTES, |disk| {
                default_c_bytes(disk.size_bytes)
            });
        let predeclared = predeclared_wipe.map(|(choice, mode)| {
            return (choice, mode.filter(|_| choice == WipeChoice::Wipe));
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
            old_installs: BTreeMap::new(),
            recovery_key: String::new(),
            disk_cursor: disk_index,
            disk_index,
            layout,
            editions,
            edition_cursor: edition_index,
            edition_index,
            tweaks,
            tweaks_focus: TweaksFocus::List,
            username: String::new(),
            username_edited: false,
            password: String::new(),
            password_confirm: String::new(),
            field: AccountField::Username,
            locale: None,
            keyboard: Vec::new(),
            encryption: EncryptionMode::Auto,
            picker: None,
            wipe: predeclared,
            predeclared,
            wipe_cursor: 0,
            confirm_scroll: 0,
            history: Vec::new(),
            tpm: true,
            choices_path: None,
            saved: None,
            keymap: Keymap::new(),
            search: None,
            page: 10,
            shell_requested: false,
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
        app.enter_first_screen();
        return app;
    }

    pub fn set_old_installs(&mut self, old_installs: BTreeMap<u32, OldInstall>) {
        self.old_installs = old_installs;
        self.enter_first_screen();
    }

    fn enter_first_screen(&mut self) {
        self.history.clear();
        self.screen = self.initial_screen();
        if self.screen == Screen::Wipe {
            self.wipe_cursor = self.default_wipe_cursor();
        }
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
        if obvious_disk(&self.disks) != Some(self.disk_index) {
            return Screen::Disk;
        }
        return self.screen_after_disk(false);
    }

    fn screen_after_disk(&self, disk_shown: bool) -> Screen {
        if self.needs_wipe_step() {
            if self.predeclared.is_none() {
                return Screen::Wipe;
            }
            if self.preserves() && self.locked_drive().is_some() {
                return Screen::Unlock;
            }
        }
        return self.screen_after_old_data(disk_shown);
    }

    fn screen_after_old_data(&self, disk_shown: bool) -> Screen {
        let auto = self.tier == InteractionTier::Auto && !disk_shown;
        if !self.preserves() && (!auto || self.layout_plan().is_err()) {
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

    pub fn old_install(&self) -> Option<&OldInstall> {
        return self.old_installs.get(&self.selected_disk()?.number);
    }

    pub fn locked_drive(&self) -> Option<&str> {
        let disk = self.selected_disk()?;
        if disk.has_windows() {
            return None;
        }
        return self.old_install()?.locked_drive.as_deref();
    }

    pub fn recovery_key_text(&self) -> String {
        let digits: Vec<char> = self.recovery_key.chars().collect();
        return digits
            .chunks(6)
            .map(|group| group.iter().collect::<String>())
            .collect::<Vec<String>>()
            .join("-");
    }

    pub fn is_locked_volume(&self, disk: &Disk, drive: &str) -> bool {
        return self.old_installs.get(&disk.number).is_some_and(|old| {
            old.locked_drive.as_deref() == Some(drive)
                || old.locked.iter().any(|locked| locked == drive)
        });
    }

    pub fn contents(&self, disk: &Disk) -> String {
        if disk.volumes.is_empty() {
            return disk.content_label();
        }
        let parts: Vec<String> = disk
            .volumes
            .iter()
            .map(|volume| {
                if self.is_locked_volume(disk, &volume.drive) {
                    return format!("locked by BitLocker {}", volume.drive);
                }
                let single = Disk {
                    volumes: vec![volume.clone()],
                    ..disk.clone()
                };
                return single.content_label();
            })
            .collect();
        return parts.join(", ");
    }

    pub fn current_layout(&self) -> Layout {
        if self.preserves() {
            return Layout::WholeDisk;
        }
        return match self.layout.kind {
            LayoutKind::WholeDisk => Layout::WholeDisk,
            LayoutKind::WithData => Layout::WithData {
                c_bytes: self.layout.c_bytes,
            },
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
        let mut options = vec![WipeOption::Fast, WipeOption::Secure];
        if disk.has_windows() || self.old_install().is_some_and(OldInstall::can_be_kept) {
            options.push(WipeOption::Preserve);
        }
        options.push(WipeOption::Cancel);
        return options;
    }

    pub fn default_wipe_cursor(&self) -> usize {
        let options = self.wipe_options();
        let position = |wanted: WipeOption| options.iter().position(|option| *option == wanted);
        return self
            .saved
            .as_ref()
            .and_then(Choices::wipe_option)
            .and_then(position)
            .or_else(|| position(WipeOption::Preserve))
            .unwrap_or(0);
    }

    fn chosen_wipe_cursor(&self) -> usize {
        let wanted = match self.wipe {
            Some((WipeChoice::Preserve, _)) => Some(WipeOption::Preserve),
            Some((WipeChoice::Wipe, Some(WipeMode::Fast))) => Some(WipeOption::Fast),
            Some((WipeChoice::Wipe, Some(WipeMode::Secure))) => Some(WipeOption::Secure),
            Some((WipeChoice::Wipe, None)) | None => None,
        };
        return self
            .wipe_options()
            .iter()
            .position(|option| Some(*option) == wanted)
            .unwrap_or_else(|| self.default_wipe_cursor());
    }

    pub fn old_data(&self) -> Option<(WipeChoice, Option<WipeMode>)> {
        return self.wipe.filter(|_| self.needs_wipe_step());
    }

    pub fn needs_wipe_step(&self) -> bool {
        if let Some(disk) = self.selected_disk() {
            return has_existing_content(disk);
        }
        return false;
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

    fn unset_label(&self) -> &'static str {
        if self.preserves() {
            return "Same as before";
        }
        return "Windows default";
    }

    pub fn locale_label(&self) -> String {
        return self.locale_choice().map_or_else(
            || String::from(self.unset_label()),
            |entry| entry.name.to_owned(),
        );
    }

    pub fn keyboard_label(&self) -> String {
        let names: Vec<&str> = self
            .keyboard
            .iter()
            .filter_map(|index| intl::KEYBOARDS.get(*index))
            .map(|entry| entry.name)
            .collect();
        if names.is_empty() {
            return String::from(self.unset_label());
        }
        return names.join(", ");
    }

    pub fn encryption_outcome(&self) -> Option<&'static str> {
        if self.encryption != EncryptionMode::Auto {
            return None;
        }
        if !self.preserves() {
            return Some("(off)");
        }
        let encrypted = self.old_install()?.encrypted?;
        return Some(if encrypted {
            "(stays on)"
        } else {
            "(stays off)"
        });
    }

    pub fn encryption_label(&self) -> &'static str {
        return match self.encryption {
            EncryptionMode::Auto => "Automatic",
            EncryptionMode::BitLocker => "On (BitLocker)",
            EncryptionMode::None => "Off",
        };
    }

    pub fn bitlocker_blocker(&self) -> Option<&'static str> {
        if !self.tpm {
            return Some(plan::NO_TPM_NOTICE);
        }
        if self
            .editions
            .get(self.edition_index)
            .is_some_and(|edition| is_home_edition(&edition.label()))
        {
            return Some(plan::HOME_NO_BITLOCKER_NOTICE);
        }
        return None;
    }

    pub(super) fn cycle_encryption(&mut self) {
        self.encryption = match self.encryption {
            EncryptionMode::Auto => match self.bitlocker_blocker() {
                Some(notice) => {
                    self.notice = Some(String::from(notice));
                    EncryptionMode::None
                }
                None => EncryptionMode::BitLocker,
            },
            EncryptionMode::BitLocker => EncryptionMode::None,
            EncryptionMode::None => EncryptionMode::Auto,
        };
        return;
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
            Screen::Unlock | Screen::Review | Screen::Shell | Screen::FirmwareBlocked => {
                (self.screen, 0, 0)
            }
        };
    }

    pub fn wipe_lines(&self) -> Vec<String> {
        let Some(disk) = self.selected_disk() else {
            return Vec::new();
        };
        let layout = self.current_layout();
        let Ok(plan) = self.layout_plan() else {
            return Vec::new();
        };
        let (wipe_choice, wipe_mode) = match self.old_data() {
            Some((choice, mode)) => (Some(choice), mode),
            None => (None, None),
        };
        let locked: Vec<&str> = disk
            .volumes
            .iter()
            .map(|volume| volume.drive.as_str())
            .filter(|drive| self.is_locked_volume(disk, drive))
            .collect();
        return plan::wipe_confirm_lines(disk, &layout, &plan, wipe_choice, wipe_mode, &locked);
    }

    pub fn edition_title(&self, index: usize) -> String {
        let Some(edition) = self.editions.get(index) else {
            return String::new();
        };
        let title = edition.title();
        let twins = self
            .editions
            .iter()
            .filter(|other| other.title() == title)
            .count();
        if twins > 1 {
            return format!("{title} (index {})", edition.index);
        }
        return title;
    }

    pub fn preserves(&self) -> bool {
        return matches!(self.old_data(), Some((WipeChoice::Preserve, _)));
    }

    pub fn erases(&self) -> bool {
        return !self.preserves() && self.needs_wipe_step();
    }

    pub fn review_lines(&self) -> Vec<String> {
        let mut lines = self.wipe_lines();
        lines.push(format!(
            "Edition: {}",
            self.edition_title(self.edition_index)
        ));
        let count = self.tweaks.selection.ids().len();
        lines.push(match self.tweaks.active_tier() {
            _ if count == 0 => String::from("Tweaks: none"),
            Some(tier) => format!("Tweaks: {count} ({} preset)", model::tier_button(tier)),
            None => format!("Tweaks: {count}"),
        });
        lines.push(format!("Username: {}", self.username));
        lines.push(format!("Region: {}", self.locale_label()));
        lines.push(format!("Keyboard: {}", self.keyboard_label()));
        let mut encryption = format!("Disk encryption: {}", self.encryption_label());
        if let Some(outcome) = self.encryption_outcome() {
            encryption.push(' ');
            encryption.push_str(outcome);
        }
        lines.push(encryption);
        return lines;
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
    let glyphs = theme::g();
    lines.extend([
        (
            String::from("j / k / h / l"),
            String::from("Move down or up, left or right pane"),
        ),
        (
            String::from("gg / G"),
            String::from("Go to the top or bottom"),
        ),
        (
            String::from("Ctrl+d / Ctrl+u"),
            String::from("Move half a page down or up"),
        ),
        (
            String::from("{ / }"),
            String::from("Previous or next tweak group"),
        ),
        (
            String::from("/"),
            String::from("Search tweaks (Enter keeps the search, Esc clears it)"),
        ),
        (
            String::from("n / N"),
            String::from("Next or previous search match"),
        ),
        (
            String::from("Enter"),
            String::from("Select the highlighted option or continue"),
        ),
        (
            String::from("Esc"),
            String::from("Go back or close an overlay"),
        ),
        (
            String::from("t"),
            String::from("Switch mode: Auto / Guided / Shell"),
        ),
        (String::from("q"), String::from("Quit or cancel deploy")),
        (
            String::from("d"),
            String::from("In Layout editing: turn the extra data D: partition on or off"),
        ),
        (
            String::from("y / n"),
            String::from("On the review screen: start the install / go back"),
        ),
        (
            String::from("s"),
            String::from("On the review screen: save your choices to the USB stick"),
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
            String::from("Move through lists, search results and long review details"),
        ),
        (
            String::from("Tab"),
            String::from("In the keyboard picker: toggle the highlighted layout"),
        ),
        (
            String::from("Delete"),
            String::from("In the keyboard picker: clear marked layouts"),
        ),
        (String::from("Esc"), String::from("In a picker: cancel it")),
        (
            String::from("Fast / Secure / Preserve"),
            String::from("Wipe methods; Preserve needs a Windows install or Windows.old"),
        ),
        (
            String::from("Badges"),
            format!(
                "{} needs a reboot   {} needs sign out   {} restarts File Explorer   {} risky",
                glyphs.reboot, glyphs.logoff, glyphs.explorer, glyphs.danger
            ),
        ),
    ]);
    return lines;
}

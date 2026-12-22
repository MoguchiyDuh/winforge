use std::collections::BTreeMap;

use crate::deploy::carry::BitLockerKey;
use crate::deploy::config::EncryptionMode;
use crate::deploy::detect::FirmwareMode;
use crate::deploy::disks::{Disk, DiskSource, SystemDisks, obvious_disk};
use crate::deploy::editions::picker_needed;
use crate::deploy::extras::validate_recovery_password;
use crate::deploy::intl::{self};
use crate::deploy::layout::{self, LayoutKind, default_c_bytes, parse_size};
use crate::deploy::plan::{
    DeployPlan, InteractionTier, WipeChoice, is_home_edition, validate_credentials,
};
use crate::deploy::unlock;
use crate::schema::Os;
use crate::select::{self};
use crate::tui::deploy::app::{
    AccountField, DeployApp, OldInstall, Screen, TweaksFocus, WipeOption, gb_text,
};
use crate::tui::deploy::{plan, probe_old_installs};

impl DeployApp {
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
        self.wipe = self.predeclared;
        self.recovery_key.clear();
        self.layout.kind = LayoutKind::WholeDisk;
        self.layout.cursor = 0;
        self.layout.editing_size = false;
        self.layout.advanced_data = false;
        self.layout.error = None;
        let default_c = self
            .selected_disk()
            .map_or(layout::MIN_WINDOWS_BYTES, |disk| {
                default_c_bytes(disk.size_bytes)
            });
        self.layout.c_bytes = default_c;
        self.layout.c_size_text = gb_text(default_c);
        self.notice = None;
        if !self.apply_saved_layout() {
            self.notice = Some(String::from("The saved layout doesn't fit this disk."));
        }
        self.show(self.screen_after_disk(true));
    }

    fn show(&mut self, next: Screen) {
        self.history.push(self.screen);
        self.enter(next);
    }

    fn enter(&mut self, next: Screen) {
        self.screen = next;
        match next {
            Screen::Edition => self.edition_cursor = self.edition_index,
            Screen::Wipe => self.wipe_cursor = self.chosen_wipe_cursor(),
            Screen::Tweaks => self.tweaks_focus = TweaksFocus::List,
            _ => {}
        }
    }

    pub fn back(&mut self) {
        let Some(previous) = self.history.pop() else {
            self.notice = Some(String::from("This is the first screen."));
            return;
        };
        if previous == Screen::Disk {
            self.disk_cursor = self.disk_index;
        }
        self.enter(previous);
    }

    fn disk_shown(&self) -> bool {
        return self.history.contains(&Screen::Disk);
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
        self.apply_saved_size();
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
                self.show(if picker_needed(&self.editions) {
                    Screen::Edition
                } else {
                    Screen::Tweaks
                });
                self.notice = None;
            }
            Err(message) => {
                self.layout.error = Some(message);
            }
        }
    }

    pub fn confirm_edition(&mut self) {
        if self.editions.is_empty() {
            self.show(Screen::Tweaks);
            return;
        }
        self.edition_index = self.edition_cursor.min(self.editions.len() - 1);
        let target_build = self
            .editions
            .get(self.edition_index)
            .and_then(|edition| edition.build);
        let target_os = target_build.map(|build| Os::from_build(build.number));
        self.tweaks.set_target(target_os, target_build);
        self.show(Screen::Tweaks);
        self.notice = None;
    }

    pub fn confirm_tweaks(&mut self) {
        self.notice = None;
        if let Some((first, second)) =
            select::selected_conflicts(&self.tweaks.packs, &self.tweaks.selection).first()
        {
            self.notice = Some(format!(
                "{first} conflicts with {second}. Turn one of them off."
            ));
            return;
        }
        self.prefill_username();
        self.search = None;
        self.field = if !self.username.is_empty() && self.password.is_empty() {
            AccountField::Password
        } else {
            AccountField::Username
        };
        self.show(Screen::Account);
    }

    fn prefill_username(&mut self) {
        if self.username_edited && !self.username.is_empty() {
            return;
        }
        self.username_edited = false;
        self.username = self
            .old_install()
            .filter(|_| self.preserves())
            .and_then(|old| old.username.clone())
            .unwrap_or_default();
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
        if self.encryption == EncryptionMode::BitLocker && !self.tpm {
            self.encryption = EncryptionMode::Auto;
            self.notice = Some(String::from(plan::NO_TPM_NOTICE));
            return;
        }
        if self.encryption == EncryptionMode::BitLocker
            && self
                .editions
                .get(self.edition_index)
                .is_some_and(|edition| is_home_edition(&edition.label()))
        {
            self.notice = Some(String::from(
                "Windows Home has no BitLocker. Set disk encryption to Automatic or Off.",
            ));
            return;
        }
        if self.needs_wipe_step() && self.wipe.is_none() {
            self.show(Screen::Wipe);
            return;
        }
        self.open_review();
    }

    pub fn confirm_wipe(&mut self) {
        let options = self.wipe_options();
        let Some(option) = options.get(self.wipe_cursor).copied() else {
            return;
        };
        match option {
            WipeOption::Fast | WipeOption::Secure => {
                self.wipe = Some((WipeChoice::Wipe, option.mode()));
                self.show(self.screen_after_old_data(self.disk_shown()));
            }
            WipeOption::Preserve => {
                if self.locked_drive().is_some() {
                    self.wipe = None;
                    self.recovery_key.clear();
                    self.show(Screen::Unlock);
                    return;
                }
                self.wipe = Some((WipeChoice::Preserve, None));
                self.show(self.screen_after_old_data(self.disk_shown()));
            }
            WipeOption::Cancel => {
                self.outcome = Some(crate::tui::deploy::Outcome::Cancelled);
                self.should_quit = true;
            }
        }
    }

    fn open_review(&mut self) {
        if let Err(message) = self.layout_plan() {
            self.notice = Some(message);
            self.show(Screen::Layout);
            return;
        }
        self.confirm_scroll = 0;
        self.show(Screen::Review);
    }

    pub fn confirm_unlock(&mut self) {
        let Some(drive) = self.locked_drive().map(str::to_owned) else {
            return;
        };
        let key = match validate_recovery_password(&self.recovery_key_text()) {
            Ok(password) => BitLockerKey::RecoveryPassword(password),
            Err(_) => {
                self.notice = Some(String::from(
                    "That key isn't valid. Check the 48 digits for a typo.",
                ));
                return;
            }
        };
        if unlock::unlock(&drive, &key).is_err() {
            self.notice = Some(String::from(
                "This key doesn't open the disk. Compare its key ID with the one shown here.",
            ));
            return;
        }
        match SystemDisks.list() {
            Ok(disks) => {
                let old_installs = probe_old_installs(&disks);
                self.unlocked(&drive, &disks, old_installs);
            }
            Err(message) => self.notice = Some(message),
        }
    }

    pub(super) fn unlocked(
        &mut self,
        drive: &str,
        disks: &[Disk],
        old_installs: BTreeMap<u32, OldInstall>,
    ) {
        self.recovery_key.clear();
        self.old_installs = old_installs;
        for disk in &mut self.disks {
            if let Some(fresh) = disks.iter().find(|fresh| fresh.number == disk.number) {
                disk.volumes.clone_from(&fresh.volumes);
            }
        }
        if self.wipe_options().contains(&WipeOption::Preserve) {
            self.wipe = Some((WipeChoice::Preserve, None));
            let next = self.screen_after_old_data(self.disk_shown());
            self.enter(next);
            return;
        }
        if self.history.last() == Some(&Screen::Wipe) {
            self.history.pop();
        }
        self.wipe = None;
        self.enter(Screen::Wipe);
        self.notice = Some(format!("{drive} is open now, but it holds no Windows."));
    }

    pub fn confirm_review(&mut self) {
        self.finish_plan();
    }

    pub fn cycle_tier(&mut self) {
        self.search = None;
        self.tier = self.tier.next();
        self.notice = Some(format!("Mode: {}", self.tier.label()));
        self.history.clear();
        self.wipe = self.predeclared;
        self.recovery_key.clear();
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
            InteractionTier::Auto => self.enter_first_screen(),
        }
    }

    pub fn confirm_shell(&mut self) {
        self.shell_requested = true;
    }

    pub fn return_from_shell(&mut self, found: Option<(Vec<Disk>, BTreeMap<u32, OldInstall>)>) {
        if let Some((disks, old_installs)) = found {
            let previous = self.selected_disk().map(|disk| disk.number);
            self.disks = disks;
            self.old_installs = old_installs;
            self.disk_index = self
                .disks
                .iter()
                .position(|disk| Some(disk.number) == previous)
                .or_else(|| obvious_disk(&self.disks))
                .unwrap_or(0);
        }
        self.disk_cursor = self.disk_index;
        self.wipe = self.predeclared;
        self.history.clear();
        self.recovery_key.clear();
        self.notice = None;
        self.tier = InteractionTier::Guided;
        self.screen = if self.firmware == FirmwareMode::Bios {
            Screen::FirmwareBlocked
        } else {
            Screen::Disk
        };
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
        let edition_index =
            edition.map_or((self.edition_index + 1) as u32, |edition| edition.index);
        let edition_name = edition.map_or_else(
            || String::from("default"),
            crate::deploy::editions::Edition::label,
        );
        let target_build = edition.and_then(|edition| edition.build);
        let target_os = target_build.map(|build| Os::from_build(build.number));
        let mut tweak_ids = self.tweaks.selection.ids();
        tweak_ids.sort();
        let (wipe_choice, wipe_mode) = match self.old_data() {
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
        self.outcome = Some(crate::tui::deploy::Outcome::Plan(
            Box::new(plan),
            self.encryption,
        ));
        self.should_quit = true;
    }
}

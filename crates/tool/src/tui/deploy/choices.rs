use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::deploy::config::{EncryptionMode, LayoutMode, WipeMode};
use crate::deploy::intl;
use crate::deploy::layout::{self, LayoutKind, default_c_bytes};
use crate::deploy::plan::WipeChoice;
use crate::schema::Os;
use crate::tui::deploy::app::{DeployApp, Screen, WipeOption, gb_text};

const FILE_NAME: &str = "winforge-choices.toml";
const LOADED_NOTICE: &str = "Choices loaded from the stick.";
const BROKEN_NOTICE: &str = "The saved choices on the stick can't be read, so they're ignored.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OldData {
    Preserve,
    Fast,
    Secure,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choices {
    pub layout: LayoutMode,
    pub c_size_bytes: Option<u64>,
    pub data_partition: bool,
    pub edition: Option<String>,
    pub tweaks: Vec<String>,
    pub username: String,
    pub locale: Option<String>,
    pub keyboards: Vec<u32>,
    pub encryption: EncryptionMode,
    pub old_data: Option<OldData>,
}

impl Choices {
    pub fn wipe_option(&self) -> Option<WipeOption> {
        return self.old_data.map(|old| match old {
            OldData::Preserve => WipeOption::Preserve,
            OldData::Fast => WipeOption::Fast,
            OldData::Secure => WipeOption::Secure,
        });
    }

    fn layout_kind(&self) -> LayoutKind {
        return match self.layout {
            LayoutMode::Whole | LayoutMode::KeepOtherDisks => LayoutKind::WholeDisk,
            LayoutMode::Split => LayoutKind::WithData,
            LayoutMode::Advanced => LayoutKind::Advanced,
        };
    }
}

pub fn default_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    return Some(exe.parent()?.join(FILE_NAME));
}

fn load(path: &Path) -> Result<Option<Choices>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.to_string()),
    };
    return toml::from_str(&text)
        .map(Some)
        .map_err(|err| err.to_string());
}

fn save(path: &Path, choices: &Choices) -> Result<(), String> {
    let text = toml::to_string(choices).map_err(|err| err.to_string())?;
    return std::fs::write(path, text).map_err(|err| err.to_string());
}

impl DeployApp {
    pub fn load_choices(&mut self) {
        let Some(path) = self.choices_path.clone() else {
            return;
        };
        let messages = match load(&path) {
            Ok(None) => return,
            Ok(Some(choices)) => self.apply_choices(choices),
            Err(err) => {
                log::warn!(target: "main", "Can't read {}: {err}", path.display());
                vec![String::from(BROKEN_NOTICE)]
            }
        };
        let mut notice: Vec<String> = self.notice.take().into_iter().collect();
        notice.extend(messages);
        self.notice = Some(notice.join(" "));
    }

    fn apply_choices(&mut self, choices: Choices) -> Vec<String> {
        let mut messages = vec![String::from(LOADED_NOTICE)];
        if let Some(name) = &choices.edition {
            match (0..self.editions.len()).find(|index| self.edition_title(*index) == *name) {
                Some(index) => {
                    self.edition_index = index;
                    self.edition_cursor = index;
                    let build = self.editions.get(index).and_then(|edition| edition.build);
                    self.tweaks
                        .set_target(build.map(|build| Os::from_build(build.number)), build);
                }
                None => messages.push(format!("Edition '{name}' isn't in this image.")),
            }
        }
        let mut unknown = 0usize;
        for id in &choices.tweaks {
            let known = self
                .tweaks
                .packs
                .iter()
                .any(|pack| pack.tweak.iter().any(|tweak| tweak.id == *id));
            if known {
                self.tweaks.selection.select_tweak(id, true);
            } else {
                unknown += 1;
            }
        }
        self.tweaks.prune_unselectable();
        if unknown > 0 {
            messages.push(format!("Unknown tweaks ignored: {unknown}."));
        }
        self.username.clone_from(&choices.username);
        self.username_edited = !self.username.is_empty();
        self.locale = choices
            .locale
            .as_deref()
            .and_then(|tag| intl::LOCALES.iter().position(|entry| entry.tag == tag));
        self.keyboard = choices
            .keyboards
            .iter()
            .filter_map(|id| intl::KEYBOARDS.iter().position(|entry| entry.id == *id))
            .collect();
        self.encryption = choices.encryption;
        if self.encryption == EncryptionMode::BitLocker
            && let Some(blocker) = self.bitlocker_blocker()
        {
            self.encryption = EncryptionMode::Auto;
            messages.push(String::from(blocker));
        }
        self.saved = Some(choices);
        if self.screen == Screen::Wipe {
            self.wipe_cursor = self.default_wipe_cursor();
        }
        if !self.apply_saved_layout() {
            messages.push(String::from("The saved layout doesn't fit this disk."));
        }
        return messages;
    }

    pub(super) fn apply_saved_layout(&mut self) -> bool {
        let Some(kind) = self.saved.as_ref().map(Choices::layout_kind) else {
            return true;
        };
        let Some(disk_bytes) = self.selected_disk().map(|disk| disk.size_bytes) else {
            return true;
        };
        self.layout.kind = kind;
        self.layout.cursor = LayoutKind::ALL
            .iter()
            .position(|entry| *entry == kind)
            .unwrap_or(0);
        self.apply_saved_size();
        if self.layout_plan().is_ok() {
            return true;
        }
        let default_c = if disk_bytes == 0 {
            layout::MIN_WINDOWS_BYTES
        } else {
            default_c_bytes(disk_bytes)
        };
        self.layout.kind = LayoutKind::WholeDisk;
        self.layout.cursor = 0;
        self.layout.advanced_data = false;
        self.layout.c_bytes = default_c;
        self.layout.c_size_text = gb_text(default_c);
        return false;
    }

    pub(super) fn apply_saved_size(&mut self) {
        let Some(saved) = &self.saved else {
            return;
        };
        if saved.layout_kind() != self.layout.kind {
            return;
        }
        if let Some(bytes) = saved.c_size_bytes {
            self.layout.c_bytes = bytes;
            self.layout.c_size_text = gb_text(bytes);
        }
        self.layout.advanced_data = saved.data_partition;
    }

    fn current_choices(&self) -> Choices {
        let (layout, sized) = match self.layout.kind {
            LayoutKind::WholeDisk => (LayoutMode::Whole, false),
            LayoutKind::WithData => (LayoutMode::Split, true),
            LayoutKind::Advanced => (LayoutMode::Advanced, true),
        };
        let mut tweaks = self.tweaks.selection.ids();
        tweaks.sort();
        return Choices {
            layout,
            c_size_bytes: sized.then_some(self.layout.c_bytes),
            data_partition: self.layout.kind == LayoutKind::Advanced && self.layout.advanced_data,
            edition: self
                .editions
                .get(self.edition_index)
                .map(|_| self.edition_title(self.edition_index)),
            tweaks,
            username: self.username.clone(),
            locale: self.locale_choice().map(|entry| entry.tag.to_owned()),
            keyboards: self
                .keyboard_choices()
                .iter()
                .map(|entry| entry.id)
                .collect(),
            encryption: self.encryption,
            old_data: self.old_data().map(|(choice, mode)| match choice {
                WipeChoice::Preserve => OldData::Preserve,
                WipeChoice::Wipe => match mode.unwrap_or_default() {
                    WipeMode::Fast => OldData::Fast,
                    WipeMode::Secure => OldData::Secure,
                },
            }),
        };
    }

    pub fn save_choices(&mut self) {
        let Some(path) = self.choices_path.clone() else {
            self.notice = Some(String::from("Can't find the stick to save the choices."));
            return;
        };
        self.notice = Some(match save(&path, &self.current_choices()) {
            Ok(()) => String::from("Choices saved to the stick. The password isn't saved."),
            Err(err) => format!("Couldn't save the choices: {err}"),
        });
    }
}

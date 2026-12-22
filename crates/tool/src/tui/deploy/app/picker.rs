use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::deploy::intl::{self};
use crate::tui::deploy::app::DeployApp;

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

impl DeployApp {
    pub(super) fn open_picker(&mut self, kind: PickerKind, initial: Option<char>) {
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
        picker.cursor = (picker.cursor as i64 + i64::from(delta)).clamp(0, last as i64) as usize;
    }

    pub(super) fn handle_picker_key(&mut self, key: KeyEvent) {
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
}

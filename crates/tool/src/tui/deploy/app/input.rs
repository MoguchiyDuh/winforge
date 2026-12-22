use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};

use crate::deploy::config::EncryptionMode;
use crate::deploy::layout::LayoutKind;
use crate::select::Selection;
use crate::tui::deploy::app::picker::PickerKind;
use crate::tui::deploy::app::{
    AccountField, DeployApp, DeployModal, Screen, TweaksFocus, contains,
};
use crate::tui::keys::Command;
use crate::tui::search::{Hit, Search};
use crate::tui::{modal, model};

impl DeployApp {
    pub fn handle_event(&mut self, event: &Event) {
        match event {
            Event::Key(key) => self.handle_key(*key),
            Event::Mouse(mouse) => self.handle_mouse(*mouse),
            _ => {}
        }
    }

    fn searching(&self) -> bool {
        return self.screen == Screen::Tweaks
            && self.search.as_ref().is_some_and(Search::is_editing);
    }

    fn digits_only(&self) -> bool {
        return self.screen == Screen::Unlock
            || (self.screen == Screen::Layout && self.layout.editing_size);
    }

    fn typing(&self) -> bool {
        return self.picker.is_some()
            || self.searching()
            || self.digits_only()
            || (self.screen == Screen::Account && self.field != AccountField::Encryption);
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        if control && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }
        if self.picker.is_some() {
            self.keymap.reset();
            self.handle_picker_key(key);
            return;
        }
        if self.modal.is_some() {
            self.handle_modal_key(key);
            return;
        }
        if self.searching() {
            self.handle_search_key(key);
            return;
        }
        let command = if self.digits_only() && key.code == KeyCode::Char('?') {
            Some(Command::Help)
        } else if self.typing() {
            self.keymap.reset();
            None
        } else {
            self.keymap.feed(key)
        };
        match command {
            Some(Command::ScrollAbout(delta)) => {
                self.about_scroll = self.about_scroll.saturating_add_signed(delta as isize);
                return;
            }
            Some(Command::ToggleAbout) => {
                self.about_forced = !self.about_forced;
                return;
            }
            Some(Command::FullAbout) => {
                self.about_full_scroll = 0;
                self.modal = Some(DeployModal::FullAbout);
                return;
            }
            Some(Command::FullLog) => {
                self.log_scroll = 0;
                self.log_x = 0;
                self.modal = Some(DeployModal::FullLog);
                return;
            }
            Some(Command::Help) => {
                self.about_full_scroll = 0;
                self.modal = Some(DeployModal::Help);
                return;
            }
            None if control && !self.typing() => return,
            _ => {}
        }
        if !self.typing()
            && key.code == KeyCode::Char('t')
            && !matches!(
                self.screen,
                Screen::Account | Screen::Review | Screen::FirmwareBlocked
            )
        {
            self.cycle_tier();
            return;
        }
        self.notice = None;
        match self.screen {
            Screen::FirmwareBlocked => self.key_firmware_blocked(key),
            Screen::Disk => self.key_disk(command),
            Screen::Layout => self.key_layout(key, command),
            Screen::Edition => self.key_edition(key, command),
            Screen::Tweaks => self.key_tweaks(key, command),
            Screen::Account => self.key_account(key, command),
            Screen::Wipe => self.key_wipe(key, command),
            Screen::Unlock => self.key_unlock(key),
            Screen::Review => self.key_review(key, command),
            Screen::Shell => self.key_shell(key),
        }
    }

    fn handle_search_key(&mut self, key: KeyEvent) {
        let Some(mut search) = self.search.take() else {
            return;
        };
        self.notice = None;
        match key.code {
            KeyCode::Esc => {
                self.notice = Some(String::from("Search cancelled."));
                return;
            }
            KeyCode::Enter => {
                if search.is_empty() {
                    self.notice = Some(String::from("Search cleared."));
                    return;
                }
                search.accept();
            }
            KeyCode::Backspace => {
                let hit = search.backspace(&self.tweaks.packs);
                self.search_jump(hit);
            }
            KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                let hit = search.push(&self.tweaks.packs, ch);
                self.search_jump(hit);
            }
            _ => {}
        }
        self.search = Some(search);
    }

    fn search_jump(&mut self, hit: Option<Hit>) {
        let Some(hit) = hit else {
            return;
        };
        self.tweaks.set_category(hit.pack);
        if let Some(row) = self
            .tweaks
            .rows()
            .iter()
            .position(|row| matches!(row, model::Row::Tweak(tweak) if *tweak == hit.tweak))
        {
            self.tweaks.cursor = row;
        }
        self.tweaks_focus = TweaksFocus::List;
    }

    fn half_page(&self, direction: i32) -> i32 {
        let half = i32::try_from(self.page / 2).unwrap_or(i32::MAX);
        return direction.saturating_mul(half.max(1));
    }

    fn moved(&self, command: Option<Command>, cursor: usize, len: usize) -> usize {
        let last = len.saturating_sub(1);
        let delta = match command {
            Some(Command::Move(delta)) => delta,
            Some(Command::HalfPage(direction)) => self.half_page(direction),
            Some(Command::Top) => return 0,
            Some(Command::Bottom) => return last,
            _ => return cursor,
        };
        return cursor.saturating_add_signed(delta as isize).min(last);
    }

    fn cancel(&mut self) {
        self.outcome = Some(crate::tui::deploy::Outcome::Cancelled);
        self.should_quit = true;
    }

    pub(super) fn handle_modal_key(&mut self, key: KeyEvent) {
        let Some(active) = self.modal else {
            return;
        };
        let log = active == DeployModal::FullLog;
        match self.keymap.feed(key) {
            Some(Command::Top) => {
                if log {
                    self.log_scroll = usize::MAX;
                } else {
                    self.about_full_scroll = 0;
                }
                return;
            }
            Some(Command::Bottom) => {
                if log {
                    self.log_scroll = 0;
                } else {
                    self.about_full_scroll = usize::MAX;
                }
                return;
            }
            Some(Command::HalfPage(direction)) => {
                let delta = direction as isize * 10;
                if log {
                    self.log_scroll = self.log_scroll.saturating_add_signed(-delta);
                } else {
                    self.about_full_scroll = self.about_full_scroll.saturating_add_signed(delta);
                }
                return;
            }
            _ => {}
        }
        match active {
            DeployModal::Help => match modal::full_about_key(key.code) {
                modal::ScrollStep::Close => self.modal = None,
                modal::ScrollStep::Scroll(delta) => {
                    self.about_full_scroll =
                        self.about_full_scroll.saturating_add_signed(delta as isize);
                }
                modal::ScrollStep::Ignore => {}
            },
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
                    self.about_full_scroll =
                        self.about_full_scroll.saturating_add_signed(delta as isize);
                }
                modal::ScrollStep::Ignore => {}
            },
        }
    }

    pub(super) fn handle_mouse(&mut self, mouse: MouseEvent) {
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
        if self.screen == Screen::Layout && self.layout.editing_size {
            return;
        }
        self.notice = None;
        match self.screen {
            Screen::Disk => {
                if self.disks.is_empty() {
                    return;
                }
                let last = self.disks.len() - 1;
                self.disk_cursor =
                    (self.disk_cursor as i64 + i64::from(delta)).clamp(0, last as i64) as usize;
            }
            Screen::Layout => {
                let last = LayoutKind::ALL.len() - 1;
                self.layout.cursor =
                    (self.layout.cursor as i64 + i64::from(delta)).clamp(0, last as i64) as usize;
            }
            Screen::Edition => {
                if self.editions.is_empty() {
                    return;
                }
                let last = self.editions.len() - 1;
                self.edition_cursor =
                    (self.edition_cursor as i64 + i64::from(delta)).clamp(0, last as i64) as usize;
            }
            Screen::Tweaks => match self.tweaks_focus {
                TweaksFocus::Categories => self.tweaks.move_category(delta),
                TweaksFocus::List => self.tweaks.move_cursor(delta),
            },
            Screen::Wipe => {
                let last = self.wipe_options().len().saturating_sub(1);
                self.wipe_cursor =
                    (self.wipe_cursor as i64 + i64::from(delta)).clamp(0, last as i64) as usize;
            }
            Screen::Review => {
                self.confirm_scroll = self.confirm_scroll.saturating_add_signed(delta as isize);
            }
            Screen::Account | Screen::Unlock | Screen::Shell | Screen::FirmwareBlocked => {}
        }
    }

    fn key_firmware_blocked(&mut self, key: KeyEvent) {
        if matches!(key.code, KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter) {
            self.cancel();
        }
    }

    fn key_disk(&mut self, command: Option<Command>) {
        match command {
            Some(Command::Apply) => self.confirm_disk(),
            Some(Command::Quit) => self.cancel(),
            _ => self.disk_cursor = self.moved(command, self.disk_cursor, self.disks.len()),
        }
    }

    fn key_layout(&mut self, key: KeyEvent, command: Option<Command>) {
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
                KeyCode::Char('d' | 'D') if self.layout.kind == LayoutKind::Advanced => {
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
        match command {
            Some(Command::Apply) => {
                let kind = kinds[self.layout.cursor.min(kinds.len() - 1)];
                self.set_layout_kind(kind);
                if !self.layout.editing_size {
                    self.advance_layout();
                }
            }
            Some(Command::Quit) if key.code == KeyCode::Esc => self.back(),
            Some(Command::Quit) => self.cancel(),
            _ => self.layout.cursor = self.moved(command, self.layout.cursor, kinds.len()),
        }
    }

    fn key_edition(&mut self, key: KeyEvent, command: Option<Command>) {
        match command {
            Some(Command::Apply) => self.confirm_edition(),
            Some(Command::Quit) if key.code == KeyCode::Esc => self.back(),
            Some(Command::Quit) => self.cancel(),
            _ => {
                self.edition_cursor = self.moved(command, self.edition_cursor, self.editions.len());
            }
        }
    }

    fn key_tweaks(&mut self, key: KeyEvent, command: Option<Command>) {
        if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
            self.tweaks_focus = match self.tweaks_focus {
                TweaksFocus::Categories => TweaksFocus::List,
                TweaksFocus::List => TweaksFocus::Categories,
            };
            return;
        }
        let Some(command) = command else {
            return;
        };
        let categories = self.tweaks_focus == TweaksFocus::Categories;
        match command {
            Command::Move(delta) if categories => self.tweaks.move_category(delta),
            Command::Move(delta) => self.tweaks.move_cursor(delta),
            Command::HalfPage(direction) if categories => {
                self.tweaks.move_category(self.half_page(direction));
            }
            Command::HalfPage(direction) => self.tweaks.move_cursor(self.half_page(direction)),
            Command::Top if categories => self.tweaks.set_category(0),
            Command::Top => self.tweaks.jump_top(),
            Command::Bottom if categories => self.tweaks.set_category(usize::MAX),
            Command::Bottom => self.tweaks.jump_bottom(),
            Command::NextGroup => self.tweaks.next_group(true),
            Command::PrevGroup => self.tweaks.next_group(false),
            Command::NextCategory => self.tweaks.move_category(1),
            Command::PrevCategory => self.tweaks.move_category(-1),
            Command::FocusLeft => self.tweaks_focus = TweaksFocus::Categories,
            Command::FocusRight => self.tweaks_focus = TweaksFocus::List,
            Command::Toggle => match self.tweaks_focus {
                TweaksFocus::Categories => self.notice = Some(self.tweaks.toggle_category()),
                TweaksFocus::List => self.notice = self.tweaks.toggle_hovered(),
            },
            Command::SelectCategory => self.notice = Some(self.tweaks.toggle_category()),
            Command::SelectAll => self.notice = Some(self.tweaks.toggle_all()),
            Command::Clear => {
                self.tweaks.selection = Selection::new();
                self.notice = Some(String::from("Selection cleared."));
            }
            Command::Preset(tier) => self.notice = Some(self.tweaks.apply_preset(tier)),
            Command::Search => self.search = Some(Search::new()),
            Command::SearchNext => {
                let hit = self.search.as_mut().and_then(Search::next);
                self.search_jump(hit);
            }
            Command::SearchPrev => {
                let hit = self.search.as_mut().and_then(Search::prev);
                self.search_jump(hit);
            }
            Command::Apply => self.confirm_tweaks(),
            Command::Quit if key.code != KeyCode::Esc => self.cancel(),
            Command::Quit => {
                if self.search.take().is_some() {
                    self.notice = Some(String::from("Search cleared."));
                } else {
                    self.back();
                }
            }
            _ => {}
        }
    }

    fn key_account(&mut self, key: KeyEvent, command: Option<Command>) {
        if matches!(key.code, KeyCode::Char(_)) {
            match command {
                Some(Command::Move(1)) => {
                    self.field = self.field.next();
                    return;
                }
                Some(Command::Move(-1)) => {
                    self.field = self.field.previous();
                    return;
                }
                Some(Command::Top) => {
                    self.field = AccountField::Username;
                    return;
                }
                Some(Command::Bottom) => {
                    self.field = AccountField::Encryption;
                    return;
                }
                Some(Command::Quit) => {
                    self.cancel();
                    return;
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::Tab | KeyCode::Down => self.field = self.field.next(),
            KeyCode::BackTab | KeyCode::Up => self.field = self.field.previous(),
            KeyCode::Backspace => match self.field {
                AccountField::Username => {
                    self.username.pop();
                    self.username_edited = true;
                }
                AccountField::Password => {
                    self.password.pop();
                }
                AccountField::Confirm => {
                    self.password_confirm.pop();
                }
                AccountField::Locale => self.locale = None,
                AccountField::Keyboard => self.keyboard.clear(),
                AccountField::Encryption => self.encryption = EncryptionMode::Auto,
            },
            KeyCode::Enter => match self.field {
                AccountField::Locale => self.open_picker(PickerKind::Locale, None),
                AccountField::Keyboard => self.open_picker(PickerKind::Keyboard, None),
                _ => self.confirm_account(),
            },
            KeyCode::Char(' ')
                if matches!(
                    self.field,
                    AccountField::Locale | AccountField::Keyboard | AccountField::Encryption
                ) =>
            {
                match self.field {
                    AccountField::Locale => self.open_picker(PickerKind::Locale, None),
                    AccountField::Keyboard => self.open_picker(PickerKind::Keyboard, None),
                    AccountField::Encryption => self.cycle_encryption(),
                    _ => {}
                }
            }
            KeyCode::Right | KeyCode::Char('l') if self.field == AccountField::Encryption => {
                self.cycle_encryption();
            }
            KeyCode::Left | KeyCode::Char('h') if self.field == AccountField::Encryption => {
                if self.bitlocker_blocker().is_none() {
                    self.cycle_encryption();
                }
                self.cycle_encryption();
            }
            KeyCode::Esc => self.back(),
            KeyCode::Char(ch) if !ch.is_control() => match self.field {
                AccountField::Username => {
                    self.username.push(ch);
                    self.username_edited = true;
                }
                AccountField::Password => self.password.push(ch),
                AccountField::Confirm => self.password_confirm.push(ch),
                AccountField::Locale => self.open_picker(PickerKind::Locale, Some(ch)),
                AccountField::Keyboard => self.open_picker(PickerKind::Keyboard, Some(ch)),
                AccountField::Encryption => {}
            },
            _ => {}
        }
    }

    fn key_wipe(&mut self, key: KeyEvent, command: Option<Command>) {
        match command {
            Some(Command::Apply) => self.confirm_wipe(),
            Some(Command::Quit) if key.code == KeyCode::Esc => self.back(),
            Some(Command::Quit) => self.cancel(),
            _ => {
                let len = self.wipe_options().len();
                self.wipe_cursor = self.moved(command, self.wipe_cursor, len);
            }
        }
    }

    fn key_unlock(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char(ch) if ch.is_ascii_digit() && self.recovery_key.len() < 48 => {
                self.recovery_key.push(ch);
            }
            KeyCode::Backspace => {
                self.recovery_key.pop();
            }
            KeyCode::Enter => self.confirm_unlock(),
            KeyCode::Esc => {
                self.recovery_key.clear();
                self.back();
            }
            _ => {}
        }
    }

    fn key_review(&mut self, key: KeyEvent, command: Option<Command>) {
        if !key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('y' | 'Y') => return self.confirm_review(),
                KeyCode::Char('n' | 'N') => return self.back(),
                KeyCode::Char('s') => return self.save_choices(),
                KeyCode::PageDown => {
                    self.confirm_scroll = self.confirm_scroll.saturating_add(5);
                    return;
                }
                KeyCode::PageUp => {
                    self.confirm_scroll = self.confirm_scroll.saturating_sub(5);
                    return;
                }
                KeyCode::Home => {
                    self.confirm_scroll = 0;
                    return;
                }
                _ => {}
            }
        }
        match command {
            Some(Command::Apply) => self.confirm_review(),
            Some(Command::Quit) if key.code == KeyCode::Esc => self.back(),
            Some(Command::Quit) => self.cancel(),
            Some(Command::Move(delta)) => {
                self.confirm_scroll = self.confirm_scroll.saturating_add_signed(delta as isize);
            }
            Some(Command::HalfPage(direction)) => {
                let delta = self.half_page(direction);
                self.confirm_scroll = self.confirm_scroll.saturating_add_signed(delta as isize);
            }
            Some(Command::Top) => self.confirm_scroll = 0,
            Some(Command::Bottom) => self.confirm_scroll = usize::MAX,
            _ => {}
        }
    }

    fn key_shell(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Enter => self.confirm_shell(),
            KeyCode::Esc | KeyCode::Char('q') => self.cancel(),
            _ => {}
        }
    }
}

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use crate::select::Selection;
use crate::tui::draw;
use crate::tui::jobs::Request;
use crate::tui::keys::Command;
use crate::tui::layout;
use crate::tui::modal;
use crate::tui::modal::{Modal, Mode};
use crate::tui::{App, Focus, Screen, Step};

impl App {
    pub(super) fn command(&mut self, command: Command) {
        if self.screen == Screen::Apps {
            match command {
                Command::Clear => {
                    self.apps.selected = Selection::new();
                    return;
                }
                Command::SelectCategory
                | Command::SelectAll
                | Command::Preset(_)
                | Command::Undo => return,
                _ => {}
            }
        }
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
            Command::Help => {
                self.about_full_scroll = 0;
                self.modal = Some(Modal::Help);
            }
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
            Command::RollbackOrUpdate => match self.screen {
                Screen::Apps => self.request_app(Mode::Update),
                Screen::Category(_) => self.request_rollback(),
                Screen::Activate => {}
            },
            Command::UninstallApps => {
                if self.screen == Screen::Apps {
                    self.request_app(Mode::Uninstall);
                }
            }
            Command::InstallFallback => self.request_fallback(),
            Command::PrepareUsb => self.open_usb(),
        }
    }

    pub(super) fn handle(&mut self, event: &Event) {
        match event {
            Event::Key(key) => self.handle_key(*key),
            Event::Mouse(mouse) => self.handle_mouse(*mouse),
            _ => {}
        }
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) {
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

    pub(super) fn handle_search_key(&mut self, key: KeyEvent) {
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

    pub(super) fn handle_modal_key(&mut self, key: KeyEvent) {
        if key.kind != KeyEventKind::Press {
            return;
        }
        let step = match self.modal.as_ref() {
            None => return,
            Some(Modal::Usb) => {
                self.usb_key(key);
                return;
            }
            Some(Modal::FullLog) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => Step::Close,
                KeyCode::Char('j') | KeyCode::Down => Step::Scroll(-1),
                KeyCode::Char('k') | KeyCode::Up => Step::Scroll(1),
                KeyCode::Char('h') | KeyCode::Left => Step::ScrollX(-1),
                KeyCode::Char('l') | KeyCode::Right => Step::ScrollX(1),
                KeyCode::PageDown => Step::Scroll(-10),
                KeyCode::PageUp => Step::Scroll(10),
                _ => Step::Nothing,
            },
            Some(Modal::Help | Modal::FullAbout) => match modal::full_about_key(key.code) {
                modal::ScrollStep::Close => Step::Close,
                modal::ScrollStep::Scroll(delta) => Step::Scroll(delta),
                modal::ScrollStep::Ignore => Step::Nothing,
            },
            Some(Modal::Quit) => match key.code {
                KeyCode::Char('y' | 'Y') | KeyCode::Enter => Step::Quit,
                KeyCode::Char('n' | 'N') | KeyCode::Esc => Step::Close,
                _ => Step::Nothing,
            },
            Some(Modal::Unavailable { .. }) => match key.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => Step::Close,
                _ => Step::Nothing,
            },
            Some(Modal::Confirm { .. }) => match key.code {
                KeyCode::Char('y' | 'Y') | KeyCode::Enter => Step::Confirm,
                KeyCode::Char('n' | 'N') | KeyCode::Esc => Step::Close,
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
                Some(Modal::Help | Modal::FullAbout) => {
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

    pub(super) fn handle_mouse(&mut self, mouse: MouseEvent) {
        if matches!(self.modal, Some(Modal::Usb)) {
            self.usb_mouse(mouse);
            return;
        }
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
            } else if matches!(self.modal, Some(Modal::Help | Modal::FullAbout)) {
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

    pub(super) fn click(&mut self, x: u16, y: u16) {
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
        let cell_x = x - rect.x - (column - col_offset) as u16 * column_width;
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
}

pub(super) fn contains(rect: ratatui::layout::Rect, x: u16, y: u16) -> bool {
    return x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height;
}

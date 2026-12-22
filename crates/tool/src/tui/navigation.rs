use crate::tui::model;
use crate::tui::search::{Hit, Search};
use crate::tui::{App, Focus, Screen};

impl App {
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
        let next = (current as i64 + i64::from(delta)).clamp(0, entries.len() as i64 - 1) as usize;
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

    pub(super) fn move_cursor(&mut self, delta: i32) {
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
        let next = (current as i64 + i64::from(delta)).clamp(0, selectable.len() as i64 - 1);
        self.apps.cursor = selectable[next as usize];
    }

    pub(super) fn jump_top(&mut self) {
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

    pub(super) fn jump_bottom(&mut self) {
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
            self.apps.cursor = self
                .apps
                .grid(self.list_height)
                .flat_len()
                .saturating_sub(1);
            return;
        }
        self.tweaks.jump_bottom();
    }

    pub(super) fn next_category(&mut self, forward: bool) {
        if self.tweaks.packs.is_empty() {
            return;
        }
        self.tweaks.next_category(forward);
        self.set_screen(Screen::Category(self.tweaks.category));
    }

    pub(super) fn search_open(&mut self) {
        self.search = Some(Search::new());
        self.notice = None;
        self.keymap.reset();
    }

    pub(super) fn search_jump(&mut self, hit: Option<Hit>) {
        if let Some(hit) = hit {
            self.set_screen(Screen::Category(hit.pack));
            if let Some(row) = self
                .tweaks
                .rows_for(hit.pack)
                .iter()
                .position(|row| matches!(row, model::Row::Tweak(tweak) if *tweak == hit.tweak))
            {
                self.tweaks.cursor = row;
            }
            self.focus = Focus::List;
        }
    }
}

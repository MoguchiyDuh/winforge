use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::select::Tier;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Move(i32),
    HalfPage(i32),
    Top,
    Bottom,
    NextGroup,
    PrevGroup,
    NextCategory,
    PrevCategory,
    FocusLeft,
    FocusRight,
    ScrollAbout(i32),
    Toggle,
    SelectCategory,
    SelectAll,
    Clear,
    Preset(Tier),
    Apply,
    Undo,
    Search,
    SearchNext,
    SearchPrev,
    Rescan,
    ToggleAbout,
    Help,
    FullLog,
    FullAbout,
    Quit,
    ForceQuit,
    RepairWinget,
    RollbackOrUpdate,
    UninstallApps,
    InstallFallback,
    PrepareUsb,
}

#[derive(Default)]
pub struct Keymap {
    pending_g: bool,
}

impl Keymap {
    pub fn new() -> Keymap {
        return Keymap { pending_g: false };
    }

    pub fn reset(&mut self) {
        self.pending_g = false;
    }

    pub fn pending(&self) -> bool {
        return self.pending_g;
    }

    pub fn feed(&mut self, key: KeyEvent) -> Option<Command> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return match key.code {
                KeyCode::Char('c') => Some(Command::ForceQuit),
                KeyCode::Char('d') => Some(Command::HalfPage(1)),
                KeyCode::Char('u') => Some(Command::HalfPage(-1)),
                KeyCode::Char('e') => Some(Command::ScrollAbout(1)),
                KeyCode::Char('y') => Some(Command::ScrollAbout(-1)),
                _ => None,
            };
        }
        if self.pending_g {
            self.pending_g = false;
            return match key.code {
                KeyCode::Char('g') => Some(Command::Top),
                _ => None,
            };
        }
        return match key.code {
            KeyCode::Char('j') | KeyCode::Down => Some(Command::Move(1)),
            KeyCode::Char('k') | KeyCode::Up => Some(Command::Move(-1)),
            KeyCode::Char('h') | KeyCode::Left => Some(Command::FocusLeft),
            KeyCode::Char('l') | KeyCode::Right | KeyCode::Tab => Some(Command::FocusRight),
            KeyCode::Char('g') => {
                self.pending_g = true;
                None
            }
            KeyCode::Char('G') | KeyCode::End => Some(Command::Bottom),
            KeyCode::Char('}') => Some(Command::NextGroup),
            KeyCode::Char('{') => Some(Command::PrevGroup),
            KeyCode::Char(']') => Some(Command::NextCategory),
            KeyCode::Char('[') => Some(Command::PrevCategory),
            KeyCode::Char(' ') => Some(Command::Toggle),
            KeyCode::Char('a') => Some(Command::SelectCategory),
            KeyCode::Char('A') => Some(Command::SelectAll),
            KeyCode::Char('c' | '0') => Some(Command::Clear),
            KeyCode::Char('1' | 'm') => Some(Command::Preset(Tier::Min)),
            KeyCode::Char('2' | 's') => Some(Command::Preset(Tier::Std)),
            KeyCode::Char('3' | 'M') => Some(Command::Preset(Tier::Max)),
            KeyCode::Enter => Some(Command::Apply),
            KeyCode::Char('u') => Some(Command::Undo),
            KeyCode::Char('/') => Some(Command::Search),
            KeyCode::Char('n') => Some(Command::SearchNext),
            KeyCode::Char('N') => Some(Command::SearchPrev),
            KeyCode::Char('R') => Some(Command::Rescan),
            KeyCode::Char('i') => Some(Command::ToggleAbout),
            KeyCode::Char('?') => Some(Command::Help),
            KeyCode::Char('L') => Some(Command::FullLog),
            KeyCode::Char('I') => Some(Command::FullAbout),
            KeyCode::Char('r') => Some(Command::RepairWinget),
            KeyCode::Char('U') => Some(Command::RollbackOrUpdate),
            KeyCode::Char('D') => Some(Command::UninstallApps),
            KeyCode::Char('F') => Some(Command::InstallFallback),
            KeyCode::Char('p') => Some(Command::PrepareUsb),
            KeyCode::Char('q') | KeyCode::Esc => Some(Command::Quit),
            _ => None,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn key(code: KeyCode) -> KeyEvent {
        return KeyEvent::new(code, KeyModifiers::NONE);
    }

    fn feed(keymap: &mut Keymap, code: KeyCode) -> Option<Command> {
        return keymap.feed(key(code));
    }

    #[test]
    fn navigation_keys() {
        let mut keymap = Keymap::new();
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('j')),
            Some(Command::Move(1))
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('k')),
            Some(Command::Move(-1))
        );
        assert_eq!(feed(&mut keymap, KeyCode::Down), Some(Command::Move(1)));
        assert_eq!(feed(&mut keymap, KeyCode::Up), Some(Command::Move(-1)));
        assert_eq!(feed(&mut keymap, KeyCode::Char('G')), Some(Command::Bottom));
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('}')),
            Some(Command::NextGroup)
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('{')),
            Some(Command::PrevGroup)
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char(']')),
            Some(Command::NextCategory)
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('[')),
            Some(Command::PrevCategory)
        );
    }

    #[test]
    fn gg_needs_two_presses_and_eats_the_next_key() {
        let mut keymap = Keymap::new();
        assert_eq!(feed(&mut keymap, KeyCode::Char('g')), None);
        assert!(keymap.pending());
        assert_eq!(feed(&mut keymap, KeyCode::Char('g')), Some(Command::Top));
        assert!(!keymap.pending());
        assert_eq!(feed(&mut keymap, KeyCode::Char('g')), None);
        assert_eq!(feed(&mut keymap, KeyCode::Char('j')), None);
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('j')),
            Some(Command::Move(1))
        );
    }

    #[test]
    fn half_page_and_control_keys() {
        let mut keymap = Keymap::new();
        let ctrl_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
        let ctrl_u = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let ctrl_e = KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL);
        let ctrl_y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
        assert_eq!(keymap.feed(ctrl_d), Some(Command::HalfPage(1)));
        assert_eq!(keymap.feed(ctrl_u), Some(Command::HalfPage(-1)));
        assert_eq!(keymap.feed(ctrl_c), Some(Command::ForceQuit));
        assert_eq!(keymap.feed(ctrl_e), Some(Command::ScrollAbout(1)));
        assert_eq!(keymap.feed(ctrl_y), Some(Command::ScrollAbout(-1)));
    }

    #[test]
    fn selection_and_preset_keys() {
        let mut keymap = Keymap::new();
        assert_eq!(feed(&mut keymap, KeyCode::Char(' ')), Some(Command::Toggle));
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('a')),
            Some(Command::SelectCategory)
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('A')),
            Some(Command::SelectAll)
        );
        assert_eq!(feed(&mut keymap, KeyCode::Char('c')), Some(Command::Clear));
        assert_eq!(feed(&mut keymap, KeyCode::Char('0')), Some(Command::Clear));
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('1')),
            Some(Command::Preset(Tier::Min))
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('2')),
            Some(Command::Preset(Tier::Std))
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('3')),
            Some(Command::Preset(Tier::Max))
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('m')),
            Some(Command::Preset(Tier::Min))
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('s')),
            Some(Command::Preset(Tier::Std))
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('M')),
            Some(Command::Preset(Tier::Max))
        );
    }

    #[test]
    fn action_keys() {
        let mut keymap = Keymap::new();
        assert_eq!(feed(&mut keymap, KeyCode::Enter), Some(Command::Apply));
        assert_eq!(feed(&mut keymap, KeyCode::Char('u')), Some(Command::Undo));
        assert_eq!(feed(&mut keymap, KeyCode::Char('/')), Some(Command::Search));
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('n')),
            Some(Command::SearchNext)
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('N')),
            Some(Command::SearchPrev)
        );
        assert_eq!(feed(&mut keymap, KeyCode::Char('R')), Some(Command::Rescan));
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('i')),
            Some(Command::ToggleAbout)
        );
        assert_eq!(feed(&mut keymap, KeyCode::Char('?')), Some(Command::Help));
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('I')),
            Some(Command::FullAbout)
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('L')),
            Some(Command::FullLog)
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('r')),
            Some(Command::RepairWinget)
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('U')),
            Some(Command::RollbackOrUpdate)
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('D')),
            Some(Command::UninstallApps)
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('F')),
            Some(Command::InstallFallback)
        );
    }

    #[test]
    fn quit_keys() {
        let mut keymap = Keymap::new();
        assert_eq!(feed(&mut keymap, KeyCode::Char('q')), Some(Command::Quit));
        assert_eq!(feed(&mut keymap, KeyCode::Esc), Some(Command::Quit));
    }

    #[test]
    fn focus_keys() {
        let mut keymap = Keymap::new();
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('h')),
            Some(Command::FocusLeft)
        );
        assert_eq!(
            feed(&mut keymap, KeyCode::Char('l')),
            Some(Command::FocusRight)
        );
        assert_eq!(feed(&mut keymap, KeyCode::Tab), Some(Command::FocusRight));
    }

    #[test]
    fn key_releases_are_ignored() {
        let mut keymap = Keymap::new();
        let release = KeyEvent {
            code: KeyCode::Char('j'),
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Release,
            state: crossterm::event::KeyEventState::NONE,
        };
        assert_eq!(keymap.feed(release), None);
    }

    #[test]
    fn unknown_keys_do_nothing() {
        let mut keymap = Keymap::new();
        assert_eq!(feed(&mut keymap, KeyCode::F(5)), None);
        assert_eq!(feed(&mut keymap, KeyCode::Char('z')), None);
    }

    #[test]
    fn reset_clears_the_prefix() {
        let mut keymap = Keymap::new();
        assert_eq!(feed(&mut keymap, KeyCode::Char('g')), None);
        keymap.reset();
        assert!(!keymap.pending());
        assert_eq!(feed(&mut keymap, KeyCode::Char('g')), None);
        assert_eq!(feed(&mut keymap, KeyCode::Char('g')), Some(Command::Top));
    }
}

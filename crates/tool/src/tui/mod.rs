mod about;
mod apps;
pub mod deploy;
mod draw;
mod events;
mod input;
mod jobs;
mod keys;
mod layout;
mod marquee;
mod modal;
mod model;
mod navigation;
mod requests;
mod search;
#[cfg(test)]
mod tests;
mod theme;
mod tweaklist;
mod usb;
mod widgets;

pub use model::char_width;

use std::collections::HashMap;
use std::io::{self, Write};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture};
use crossterm::execute;
use ratatui::Frame;

use crate::catalog;
use crate::schema::{Build, Os, Pack};
use crate::select::Tier;
use crate::status::{self, StatusMsg, TweakEval};
use crate::sys;
use crate::tui::apps::Apps;
use crate::tui::jobs::Jobs;
use crate::tui::keys::Keymap;
use crate::tui::modal::Modal;
use crate::tui::search::Search;
use crate::tui::tweaklist::TweakList;
use crate::tui::usb::Usb;

pub const WIFI_NOT_ELEVATED: &str =
    "Not running as administrator, so the Wi-Fi password was not captured.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Category(usize),
    Apps,
    Activate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Sidebar,
    List,
}

enum Step {
    Nothing,
    Close,
    Quit,
    Confirm,
    Scroll(i32),
    ScrollX(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Queued,
    Running,
    Done,
    Skipped,
    Failed,
}

#[derive(Default)]
pub struct Regions {
    pub sidebar: ratatui::layout::Rect,
    pub sidebar_offset: usize,
    pub list: ratatui::layout::Rect,
    pub list_offset: usize,
    pub about: Option<ratatui::layout::Rect>,
    pub presets: Vec<(ratatui::layout::Rect, Tier)>,
    pub apps: Option<(ratatui::layout::Rect, usize, usize)>,
    pub modal_buttons: Vec<(ratatui::layout::Rect, draw::ModalButton)>,
    pub log: ratatui::layout::Rect,
}

pub struct App {
    pub edition: String,
    pub foreign_user: Option<String>,
    pub screen: Screen,
    pub focus: Focus,
    pub list_offset: usize,
    pub list_height: usize,
    pub sidebar_cursor: usize,
    pub sidebar_offset: usize,
    pub tweaks: TweakList,
    pub evals: HashMap<String, TweakEval>,
    pub status_idle: bool,
    pub status_generation: u64,
    pub service: status::Service,
    pub status_rx: Receiver<StatusMsg>,
    pub jobs: Jobs,
    pub marks: HashMap<String, Mark>,
    pub apps: Apps,
    pub usb: Usb,
    pub modal: Option<Modal>,
    pub notice: Option<String>,
    pub search: Option<Search>,
    pub about_forced: bool,
    pub about_scroll: usize,
    pub about_full_scroll: usize,
    pub about_key: Option<(Screen, usize)>,
    pub marquee_active: bool,
    pub log_scroll: usize,
    pub log_x: usize,
    pub regions: Regions,
    pub should_quit: bool,
    pub tick: usize,
    keymap: Keymap,
}

impl App {
    fn new(mut packs: Vec<Pack>) -> App {
        let os = sys::current_os();
        let build = sys::current_build();
        for pack in &mut packs {
            for tweak in &mut pack.tweak {
                tweak.action.retain(|action| action.applies(os, build));
            }
        }
        let packs = Arc::new(packs);
        let evaluator: Arc<dyn status::Evaluator> =
            Arc::new(status::RealEvaluator::new(Arc::clone(&packs)));
        let jobs = Jobs::start(Arc::clone(&packs));
        return App::assemble(packs, evaluator, os, build, jobs);
    }

    fn assemble(
        packs: Arc<Vec<Pack>>,
        evaluator: Arc<dyn status::Evaluator>,
        os: Option<Os>,
        build: Option<Build>,
        jobs: Jobs,
    ) -> App {
        let (service, status_rx) = status::Service::start(evaluator);
        let tweaks = TweakList::new(packs, os, build, "This tweak does not apply to this PC.");
        let mut app = App {
            edition: edition_label(),
            foreign_user: sys::foreign_user_warning(),
            screen: Screen::Category(0),
            focus: Focus::List,
            list_offset: 0,
            list_height: 1,
            sidebar_cursor: 0,
            sidebar_offset: 0,
            tweaks,
            evals: HashMap::new(),
            status_idle: false,
            status_generation: 0,
            service,
            status_rx,
            jobs,
            marks: HashMap::new(),
            apps: Apps::new(catalog::app_groups()),
            usb: Usb::system(),
            modal: None,
            notice: None,
            search: None,
            about_forced: false,
            about_scroll: 0,
            about_full_scroll: 0,
            about_key: None,
            marquee_active: false,
            log_scroll: 0,
            log_x: 0,
            regions: Regions::default(),
            should_quit: false,
            tick: 0,
            keymap: Keymap::new(),
        };
        app.submit_status(&[]);
        app.set_screen(Screen::Category(0));
        return app;
    }

    pub fn eval(&self, tweak: &crate::schema::Tweak) -> Option<&TweakEval> {
        return self.evals.get(&tweak.id);
    }

    pub fn evals_for(&self, pack: &Pack) -> model::Counts {
        return model::counts(pack, self.tweaks.os, self.tweaks.build, |tweak| {
            return self.evals.get(&tweak.id).map(|eval| eval.status);
        });
    }

    pub fn mark(&self, id: &str) -> Option<Mark> {
        return self.marks.get(id).copied();
    }

    pub fn spinner(&self) -> &'static str {
        return theme::spinner(self.tick);
    }

    fn shutdown(&mut self) {
        self.jobs.shutdown();
        self.usb.join();
    }

    pub fn checking(&self) -> (u64, usize) {
        return (self.service.generation(), self.service.pending());
    }

    pub fn key_pending(&self) -> bool {
        return self.keymap.pending();
    }

    pub fn animating(&self) -> bool {
        return self.marquee_active
            || self.apps.winget_busy
            || self.usb.running()
            || self
                .marks
                .values()
                .any(|mark| matches!(mark, Mark::Running));
    }

    fn advance_ticks(&mut self, ticks: usize) {
        if self.animating() {
            self.tick = self.tick.wrapping_add(ticks);
        }
    }
}

fn edition_label() -> String {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE};
    let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        KEY_QUERY_VALUE,
    );
    let Ok(key) = key else {
        return String::new();
    };
    let raw: String = key.get_value("EditionID").unwrap_or_default();
    return match raw.as_str() {
        "Professional" | "ProfessionalN" => String::from("Pro"),
        "Core" | "CoreN" | "CoreSingleLanguage" => String::from("Home"),
        "Enterprise" | "EnterpriseN" => String::from("Enterprise"),
        "Education" | "EducationN" => String::from("Education"),
        "IoTEnterprise" | "IoTEnterpriseS" | "EnterpriseS" | "EnterpriseSN" => String::from("LTSC"),
        "ServerRdsh" => String::from("Enterprise multi-session"),
        "" => String::new(),
        other => other.to_string(),
    };
}

fn unicode_console() -> bool {
    use windows_sys::Win32::System::Console::{GetConsoleOutputCP, SetConsoleOutputCP};
    if std::env::var("WINFORGE_ASCII").is_ok() {
        return false;
    }
    unsafe {
        if GetConsoleOutputCP() != 65001 && SetConsoleOutputCP(65001) == 0 {
            return false;
        }
    }
    return true;
}

pub fn run() -> Result<(), String> {
    sys::enable_vt();
    theme::init(unicode_console());
    let packs = catalog::all_packs();
    if packs.is_empty() {
        println!("winforge: No tweak packs found.");
        pause();
        return Ok(());
    }
    let mut app = App::new(packs);
    let mut terminal =
        ratatui::try_init().map_err(|err| format!("Couldn't start the terminal: {err}."))?;
    let _ = execute!(io::stdout(), EnableMouseCapture);
    let mut dirty = true;
    let mut last_tick = Instant::now();
    let mut failure: Option<String> = None;
    loop {
        if app.poll() {
            dirty = true;
        }
        app.ensure_app_scan();
        if app.animating() {
            let elapsed = last_tick.elapsed();
            if elapsed >= Duration::from_millis(marquee::TICK_MS) {
                let ticks = (elapsed.as_millis() / u128::from(marquee::TICK_MS)) as usize;
                app.advance_ticks(ticks.max(1));
                last_tick = Instant::now();
                dirty = true;
            }
        } else {
            last_tick = Instant::now();
        }
        if dirty {
            if let Err(err) = terminal.draw(|frame: &mut Frame| draw::draw(frame, &mut app)) {
                failure = Some(format!("Couldn't draw the screen: {err}."));
                break;
            }
            dirty = false;
        }
        let (_, pending_checks) = app.checking();
        let timeout = if app.animating() {
            Duration::from_millis(marquee::TICK_MS).saturating_sub(last_tick.elapsed())
        } else if pending_checks > 0 || app.jobs.pending() > 0 {
            Duration::from_millis(50)
        } else {
            Duration::from_millis(250)
        };
        match event::poll(timeout) {
            Ok(true) => match event::read() {
                Ok(ev) => {
                    app.handle(&ev);
                    dirty = true;
                }
                Err(err) => {
                    failure = Some(format!("Couldn't read keyboard input: {err}."));
                    break;
                }
            },
            Ok(false) => {}
            Err(err) => {
                failure = Some(format!("Couldn't check for input: {err}."));
                break;
            }
        }
        if app.should_quit {
            break;
        }
    }
    let _ = execute!(io::stdout(), DisableMouseCapture);
    let _ = ratatui::try_restore();
    app.shutdown();
    if let Some(message) = failure {
        return Err(message);
    }
    return Ok(());
}

fn pause() {
    print!("Press Enter to exit… ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
}

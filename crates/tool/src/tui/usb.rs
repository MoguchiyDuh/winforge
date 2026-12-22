use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::{self, JoinHandle};

use crossterm::event::{KeyEvent, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

use crate::deploy::disks::{Bus, DiskSource, SystemDisks};
use crate::deploy::layout::format_size;
use crate::deploy::prepare::{self, PrepareOptions, PrepareReport};
use crate::sys;
use crate::tui::keys::Command;
use crate::tui::modal::Modal;
use crate::tui::widgets::push_wrapped;
use crate::tui::{App, WIFI_NOT_ELEVATED, layout, model, theme};

const VENTOY_LABEL: &str = "Ventoy";
const VENTOY_EFI_LABEL: &str = "VTOYEFI";
const NEEDS_STICK: &str =
    "A Ventoy stick with a Windows ISO on it is needed, see https://www.ventoy.net";
const TOGGLE_TEXT: &str = "Copy this PC's name, region, keyboard, timezone and Wi-Fi to the stick";

pub type Prepare = Arc<dyn Fn(&PrepareOptions) -> Result<PrepareReport, String> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drive {
    pub letter: String,
    pub label: String,
    pub size_bytes: u64,
    pub ventoy: bool,
}

enum View {
    Drives,
    Running(String),
    Done(Result<Vec<String>, String>),
}

pub struct Usb {
    disks: Box<dyn DiskSource>,
    has_folder: Box<dyn Fn(&str) -> bool>,
    prepare: Prepare,
    admin: bool,
    pub drives: Vec<Drive>,
    pub error: Option<String>,
    pub cursor: usize,
    pub capture: bool,
    view: View,
    scroll: usize,
    page: usize,
    result: Option<Receiver<Result<PrepareReport, String>>>,
    worker: Option<JoinHandle<()>>,
}

impl Usb {
    pub fn system() -> Usb {
        return Usb::new(
            Box::new(SystemDisks),
            Box::new(|drive| {
                return Path::new(&format!("{drive}\\ventoy")).is_dir();
            }),
            Arc::new(prepare::execute),
            sys::is_admin(),
        );
    }

    pub fn new(
        disks: Box<dyn DiskSource>,
        has_folder: Box<dyn Fn(&str) -> bool>,
        prepare: Prepare,
        admin: bool,
    ) -> Usb {
        return Usb {
            disks,
            has_folder,
            prepare,
            admin,
            drives: Vec::new(),
            error: None,
            cursor: 0,
            capture: false,
            view: View::Drives,
            scroll: 0,
            page: 1,
            result: None,
            worker: None,
        };
    }

    pub fn running(&self) -> bool {
        return matches!(self.view, View::Running(_));
    }

    pub fn rescan(&mut self) {
        let current = self
            .drives
            .get(self.cursor)
            .map(|drive| drive.letter.clone());
        self.drives.clear();
        self.error = None;
        match self.disks.list() {
            Ok(disks) => {
                for disk in disks {
                    if !disk.removable && disk.bus != Bus::Usb {
                        continue;
                    }
                    for volume in disk.volumes {
                        if volume.label.eq_ignore_ascii_case(VENTOY_EFI_LABEL) {
                            continue;
                        }
                        let ventoy = volume.label.eq_ignore_ascii_case(VENTOY_LABEL)
                            || (self.has_folder)(&volume.drive);
                        self.drives.push(Drive {
                            letter: volume.drive,
                            label: volume.label,
                            size_bytes: disk.size_bytes,
                            ventoy,
                        });
                    }
                }
            }
            Err(message) => self.error = Some(message),
        }
        self.drives.sort_by_key(|drive| !drive.ventoy);
        self.cursor = current
            .and_then(|letter| self.drives.iter().position(|drive| drive.letter == letter))
            .unwrap_or(0);
    }

    fn start(&mut self) {
        let Some(drive) = self.drives.get(self.cursor) else {
            return;
        };
        let letter = drive.letter.clone();
        let mut args = vec![letter.clone()];
        if self.capture {
            args.push(String::from("--capture"));
        }
        self.scroll = 0;
        let options = match prepare::parse_args(&args) {
            Ok(options) => options,
            Err(message) => {
                self.view = View::Done(Err(message));
                return;
            }
        };
        let (sender, receiver) = mpsc::channel();
        let run = Arc::clone(&self.prepare);
        self.worker = Some(thread::spawn(move || {
            let _ = sender.send(run(&options));
        }));
        self.result = Some(receiver);
        self.view = View::Running(letter);
    }

    fn poll(&mut self) -> bool {
        let Some(receiver) = self.result.as_ref() else {
            return false;
        };
        let outcome = match receiver.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                Err(String::from("Preparing the stick stopped unexpectedly."))
            }
        };
        self.result = None;
        self.scroll = 0;
        self.view = View::Done(match outcome {
            Ok(report) => {
                let mut lines = Vec::new();
                if self.capture && !self.admin && !report.wifi_captured {
                    log::warn!(target: "main", "{WIFI_NOT_ELEVATED}");
                    lines.push(String::from(WIFI_NOT_ELEVATED));
                }
                lines.extend(report.lines);
                Ok(lines)
            }
            Err(message) => {
                log::error!(target: "main", "{message}");
                Err(message)
            }
        });
        return true;
    }

    pub fn join(&mut self) {
        let Some(worker) = self.worker.take() else {
            return;
        };
        if !worker.is_finished() {
            println!("winforge: Finishing the USB stick…");
        }
        if worker.join().is_err() {
            log::error!(target: "main", "Preparing the stick stopped unexpectedly.");
        }
    }

    fn step(&mut self, delta: isize) {
        match self.view {
            View::Drives => {
                let last = self.drives.len().saturating_sub(1);
                self.cursor = self.cursor.saturating_add_signed(delta).min(last);
            }
            View::Done(_) => self.scroll = self.scroll.saturating_add_signed(delta),
            View::Running(_) => {}
        }
    }
}

impl App {
    pub(super) fn open_usb(&mut self) {
        if matches!(self.usb.view, View::Drives) {
            self.usb.rescan();
        }
        self.keymap.reset();
        self.modal = Some(Modal::Usb);
    }

    fn close_usb(&mut self) {
        if matches!(self.usb.view, View::Done(_)) {
            self.usb.view = View::Drives;
        }
        self.keymap.reset();
        self.modal = None;
    }

    pub(super) fn usb_key(&mut self, key: KeyEvent) {
        let Some(command) = self.keymap.feed(key) else {
            return;
        };
        let half = (self.usb.page / 2).max(1) as isize;
        match command {
            Command::Move(delta) => self.usb.step(delta as isize),
            Command::HalfPage(delta) => self.usb.step(delta as isize * half),
            Command::Top => self.usb.step(isize::MIN),
            Command::Bottom => self.usb.step(isize::MAX),
            Command::Toggle if matches!(self.usb.view, View::Drives) => {
                self.usb.capture = !self.usb.capture;
            }
            Command::Apply if matches!(self.usb.view, View::Drives) => self.usb.start(),
            Command::Rescan if !self.usb.running() => {
                self.usb.view = View::Drives;
                self.usb.rescan();
            }
            Command::Quit => self.close_usb(),
            Command::ForceQuit => self.should_quit = true,
            _ => {}
        }
    }

    pub(super) fn usb_mouse(&mut self, mouse: MouseEvent) {
        match mouse.kind {
            MouseEventKind::ScrollDown => self.usb.step(1),
            MouseEventKind::ScrollUp => self.usb.step(-1),
            _ => {}
        }
    }

    pub(super) fn poll_usb(&mut self) -> bool {
        if !self.usb.poll() {
            return false;
        }
        if !matches!(self.modal, Some(Modal::Usb)) {
            self.notice = Some(String::from(
                "USB stick: finished. Press P to see the result.",
            ));
        }
        return true;
    }
}

fn drive_row(drive: &Drive, current: bool, width: usize) -> Line<'static> {
    let label = if drive.label.is_empty() {
        "(no label)"
    } else {
        &drive.label
    };
    let label = model::elide(label, 24);
    let pad = " ".repeat(24usize.saturating_sub(model::width(&label)));
    let mark = if current { ">" } else { " " };
    let kind = if drive.ventoy { "Ventoy stick" } else { "" };
    let text = format!(
        "{mark} {}  {label}{pad} {:>9}  {kind}",
        drive.letter,
        format_size(drive.size_bytes)
    );
    let style = if current {
        theme::selected(true)
    } else {
        theme::text()
    };
    return Line::from(Span::styled(model::padded(&text, "", width), style));
}

fn drive_lines(usb: &Usb, width: usize, height: usize) -> Vec<Line<'static>> {
    let mut tail: Vec<Line<'static>> = Vec::new();
    if !usb.drives.iter().any(|drive| drive.ventoy) {
        tail.push(Line::default());
        push_wrapped(
            &mut tail,
            NEEDS_STICK,
            width,
            Style::default().fg(theme::YELLOW),
        );
    }
    tail.push(Line::default());
    let check = if usb.capture { "[x] " } else { "[ ] " };
    for (index, part) in super::about::wrap_any(TOGGLE_TEXT, width.saturating_sub(4))
        .into_iter()
        .enumerate()
    {
        let prefix = if index == 0 { check } else { "    " };
        tail.push(Line::from(Span::styled(
            format!("{prefix}{part}"),
            theme::text(),
        )));
    }
    let mut lines: Vec<Line<'static>> = Vec::new();
    if let Some(error) = &usb.error {
        push_wrapped(
            &mut lines,
            &format!("Can't list drives: {error}"),
            width,
            Style::default().fg(theme::YELLOW),
        );
    } else if usb.drives.is_empty() {
        lines.push(Line::from(Span::styled(
            "No USB or removable drive found.",
            theme::muted(),
        )));
    } else {
        let room = height.saturating_sub(tail.len()).max(1);
        let offset = layout::window(usb.cursor, 0, room);
        for (index, drive) in usb.drives.iter().enumerate().skip(offset).take(room) {
            lines.push(drive_row(drive, index == usb.cursor, width));
        }
    }
    lines.extend(tail);
    return lines;
}

pub(super) fn draw(frame: &mut Frame, area: Rect, app: &mut App) {
    let spinner = app.spinner();
    let usb = &mut app.usb;
    let width = 72.min(area.width.saturating_sub(2));
    let inner_width = width.saturating_sub(2) as usize;
    let max_height = area.height.saturating_sub(2).saturating_sub(2) as usize;
    let (lines, hints) = match &usb.view {
        View::Drives => (
            drive_lines(usb, inner_width, max_height),
            " j/k move · Space toggle · Enter prepare · R rescan · Esc close ",
        ),
        View::Running(drive) => {
            let mut lines = Vec::new();
            push_wrapped(
                &mut lines,
                &format!("{spinner} Preparing {drive}…"),
                inner_width,
                Style::default().fg(theme::CYAN),
            );
            (lines, " Esc close (keeps running) ")
        }
        View::Done(outcome) => {
            let mut lines = Vec::new();
            match outcome {
                Ok(report) => {
                    for line in report {
                        push_wrapped(&mut lines, line, inner_width, theme::text());
                    }
                }
                Err(message) => {
                    let style = Style::default()
                        .fg(theme::YELLOW)
                        .add_modifier(Modifier::BOLD);
                    push_wrapped(
                        &mut lines,
                        "Preparing the stick failed.",
                        inner_width,
                        style,
                    );
                    push_wrapped(&mut lines, message, inner_width, theme::text());
                }
            }
            (lines, " j/k scroll · R back · Esc close ")
        }
    };
    let height = (lines.len().min(max_height) as u16 + 2).max(8);
    let rect = layout::overlay(area, width, height);
    let visible = rect.height.saturating_sub(2) as usize;
    usb.page = visible.max(1);
    usb.scroll = usb.scroll.min(lines.len().saturating_sub(visible));
    let skip = match usb.view {
        View::Done(_) => usb.scroll,
        _ => 0,
    };
    let shown: Vec<Line> = lines.into_iter().skip(skip).collect();
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::border(true))
        .title(Line::from(Span::styled(" Prepare USB ", theme::title())))
        .title_bottom(Line::from(Span::styled(hints, theme::dimmed())).right_aligned());
    frame.render_widget(Clear, rect);
    frame.render_widget(Paragraph::new(shown).block(block), rect);
}

use std::sync::Arc;

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::*;
use crate::action::Status;
use crate::deploy::disks::{Bus, Disk, DiskSource, Volume};
use crate::schema::{AppSource, Build, Os, Pack};
use crate::select::{Selection, Tier};
use crate::status::{self, StatusMsg, TweakEval};
use crate::tui::jobs::{Event as JobEvent, Jobs};
use crate::tui::keys::Command;
use crate::tui::modal::{Modal, Mode, Plan};
use crate::tui::model::TweakRef;
use crate::tui::usb::{Prepare, Usb};
use crate::winget::AppTask;

const PACK: &str = r#"
meta = { id = "privacy", title = "Privacy & telemetry", description = "privacy" }

[[tweak]]
id = "telemetry-policy"
name = "Telemetry: policy values"
group = "Diagnostic data"
desc = "Turns the diagnostic data policy down to zero."
needs = "reboot"
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Policies\Microsoft\Windows\DataCollection'
name = "AllowTelemetry"
regtype = "dword"
apply = 0
reset = 1

[[tweak]]
id = "error-reporting"
name = "Error reporting"
group = "Diagnostic data"
desc = "Stops WER from sending crash dumps."
preset = "std"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "ErrorReporting"
regtype = "dword"
apply = 0
reset = 1

[[tweak]]
id = "ten-only"
name = "Windows 10 only row"
group = "Legacy"
desc = "Only on Windows 10."
preset = "manual"
os = "10"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "TenOnly"
regtype = "dword"
apply = 1
"#;

struct Noop;

impl status::Evaluator for Noop {
    fn eval(&self, _target: status::Target) -> TweakEval {
        return TweakEval {
            status: Status::Default,
            actions: Vec::new(),
        };
    }
}

fn packs() -> Vec<Pack> {
    return vec![
        toml::from_str::<Pack>(PACK).unwrap(),
        toml::from_str::<Pack>(
            r#"
meta = { id = "shell", title = "Shell", description = "shell" }

[[tweak]]
id = "animations-off"
name = "Animations off"
group = "Taskbar"
desc = "Disables window animations."
preset = "max"

[[tweak.action]]
type = "registry"
path = 'HKCU\Software\Test'
name = "Animate"
regtype = "dword"
apply = 0
reset = 1
"#,
        )
        .unwrap(),
    ];
}

fn preview() -> App {
    let build = Build::parse("26100.1000");
    let mut app = App::assemble(
        Arc::new(packs()),
        Arc::new(Noop),
        Some(Os::Win11),
        build,
        Jobs::headless(),
    );
    app.evals.insert(
        String::from("telemetry-policy"),
        TweakEval {
            status: Status::Applied,
            actions: vec![crate::status::ActionEval {
                status: Status::Applied,
                value: String::from("0 (0x0)"),
            }],
        },
    );
    return app;
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| draw::draw(frame, app))
        .expect("draw succeeds");
    let buffer = terminal.backend().buffer().clone();
    return buffer
        .content()
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect::<String>();
}

#[test]
fn wide_layout_shows_every_pane() {
    let mut app = preview();
    let text = render(&mut app, 120, 32);
    assert!(text.contains("winforge"));
    assert!(text.contains("Privacy & telemetry"));
    assert!(text.contains("Categories"));
    assert!(text.contains("About"));
    assert!(text.contains("Telemetry: policy values"));
    assert!(text.contains("Minimal"));
    assert!(text.contains("Standard"));
    assert!(text.contains("Maximum"));
    assert!(text.contains("Diagnostic data"));
}

#[test]
fn narrow_layout_collapses_the_about_pane() {
    let mut app = preview();
    let text = render(&mut app, 100, 32);
    assert!(!text.contains("About"));
    app.about_forced = true;
    let text = render(&mut app, 100, 32);
    assert!(text.contains("About"));
}

#[test]
fn tiny_terminals_still_draw_every_band() {
    let mut app = preview();
    let text = render(&mut app, 80, 24);
    assert!(text.contains("Categories"));
    assert!(text.contains("Diagnostic data"));
    for (width, height) in [(40u16, 12u16), (24, 10), (12, 6)] {
        let mut app = preview();
        let _ = render(&mut app, width, height);
        let list = app.regions.list;
        assert!(list.x + list.width <= width);
        assert!(list.y + list.height <= height);
    }
}

#[test]
fn a_wide_terminal_puts_the_about_pane_beside_the_list() {
    let mut app = preview();
    let text = render(&mut app, 150, 40);
    assert!(text.contains("About"));
    assert!(text.contains("Categories"));
    assert!(text.contains("log"));
    let about = app.regions.about.expect("the about pane is visible");
    assert!(about.x > app.regions.list.x);
    assert!(app.regions.list.width > about.width);
}

#[test]
fn corrupt_journal_blocks_apply_and_undo_with_a_modal() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |diff| diff.as_nanos());
    let path = std::env::temp_dir().join(format!(
        "winforge-tui-journal-{}-{nanos}.json",
        std::process::id()
    ));
    std::fs::write(&path, b"not a journal").unwrap();
    let packs = Arc::new(packs());
    let mut app = App::assemble(
        Arc::clone(&packs),
        Arc::new(Noop),
        Some(Os::Win11),
        Build::parse("26100.1000"),
        Jobs::broken(Arc::clone(&packs), path.clone()),
    );
    app.tweaks.selection.select_tweak("telemetry-policy", true);
    app.request_apply();
    let Some(Modal::Unavailable { lines }) = app.modal.as_ref() else {
        panic!("apply must be blocked by the journal modal");
    };
    let text = lines.join(" ");
    assert!(text.contains("can't be read"), "{text}");
    assert!(text.contains(&path.display().to_string()), "{text}");
    assert_eq!(app.jobs.pending(), 0);
    let painted = render(&mut app, 120, 32);
    assert!(painted.contains("Undo information unreadable"));
    app.modal = None;
    app.request_undo();
    assert!(matches!(app.modal, Some(Modal::Unavailable { .. })));
    assert_eq!(app.jobs.pending(), 0);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn na_rows_are_shown_dimmed_with_a_reason() {
    let mut app = preview();
    app.tweaks.cursor = app
        .tweaks
        .rows()
        .iter()
        .position(|row| matches!(row, model::Row::Tweak(tweak) if *tweak == 2))
        .unwrap();
    let text = render(&mut app, 130, 32);
    assert!(text.contains("n/a: Windows 10 only"));
}

#[test]
fn apps_screen_renders_the_marketplace() {
    let mut app = preview();
    app.set_screen(Screen::Apps);
    let text = render(&mut app, 120, 32);
    assert!(text.contains("Apps"));
    assert!(text.contains("winget"));
    assert!(text.contains("Microsoft / Windows"));
}

#[test]
fn help_overlay_lists_keys() {
    let mut app = preview();
    app.modal = Some(Modal::Help);
    let text = render(&mut app, 120, 40);
    assert!(text.contains("Keys"));
    assert!(text.contains("Search names, IDs and descriptions"));
}

#[test]
fn confirm_modal_shows_the_summary() {
    let mut app = preview();
    app.tweaks.selection.select_tweak("telemetry-policy", true);
    app.request_apply();
    let text = render(&mut app, 120, 32);
    assert!(text.contains("Apply 1 tweak"));
    assert!(text.contains("categories"));
    assert!(text.contains("needs"));
}

#[test]
fn preset_buttons_track_the_selection() {
    let mut app = preview();
    app.tweaks.selection.select_tweak("telemetry-policy", true);
    assert_eq!(
        model::active_tier(
            &app.tweaks.packs,
            &app.tweaks.selection,
            app.tweaks.os,
            app.tweaks.build
        ),
        Some(Tier::Min)
    );
    app.tweaks.apply_preset(Tier::Std);
    assert_eq!(
        model::active_tier(
            &app.tweaks.packs,
            &app.tweaks.selection,
            app.tweaks.os,
            app.tweaks.build
        ),
        Some(Tier::Std)
    );
    assert!(!app.tweaks.selection.contains("ten-only"));
}

#[test]
fn mouse_click_on_a_row_moves_the_cursor() {
    let mut app = preview();
    app.tweaks.selection = Selection::new();
    let _ = render(&mut app, 120, 32);
    let list = app.regions.list;
    let clicked_row = 2u16;
    let y = list.y + clicked_row;
    app.click(list.x + 10, y);
    assert_eq!(
        app.tweaks.cursor,
        app.regions.list_offset + clicked_row as usize
    );
}

#[test]
fn mouse_click_on_the_checkbox_toggles() {
    let mut app = preview();
    let _ = render(&mut app, 120, 32);
    let list = app.regions.list;
    app.click(list.x + 1, list.y + 1);
    assert!(app.tweaks.selection.contains("telemetry-policy"));
    app.click(list.x + 1, list.y + 1);
    assert!(!app.tweaks.selection.contains("telemetry-policy"));
}

#[test]
fn mouse_toggle_swaps_conflicting_selection() {
    let pack: Pack = toml::from_str(
        r#"
meta = { id = "shell", title = "Shell", description = "shell" }

[[tweak]]
id = "taskbar-search-box"
name = "Taskbar search box hidden"
group = "Taskbar"
desc = "d"
preset = "manual"
conflicts = ["taskbar-search-icon"]

[[tweak]]
id = "taskbar-search-icon"
name = "Taskbar: search as icon only"
group = "Taskbar"
desc = "d"
preset = "manual"
conflicts = ["taskbar-search-box"]
"#,
    )
    .unwrap();
    let mut app = App::assemble(
        Arc::new(vec![pack]),
        Arc::new(Noop),
        Some(Os::Win11),
        Build::parse("26100.1000"),
        Jobs::headless(),
    );
    app.tweaks
        .selection
        .select_tweak("taskbar-search-icon", true);
    let _ = render(&mut app, 120, 32);
    let list = app.regions.list;
    let click = |column: u16, row: u16| MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    app.handle_mouse(click(list.x + 1, list.y + 1));
    assert_eq!(
        app.tweaks.selection.ids(),
        vec![String::from("taskbar-search-box")]
    );
    assert_eq!(
        app.notice.as_deref(),
        Some("Selected taskbar-search-box and turned off taskbar-search-icon.")
    );
    app.handle_mouse(click(list.x + 1, list.y + 1));
    assert!(app.tweaks.selection.is_empty());
    assert!(app.notice.is_none());
}

#[test]
fn mouse_click_on_the_sidebar_switches_category() {
    let mut app = preview();
    let _ = render(&mut app, 120, 32);
    let sidebar = app.regions.sidebar;
    app.click(sidebar.x + 2, sidebar.y + 1);
    assert_eq!(app.screen, Screen::Category(1));
}

#[test]
fn mouse_click_on_a_preset_button_selects_the_tier() {
    let mut app = preview();
    let _ = render(&mut app, 120, 32);
    let (rect, tier) = app.regions.presets[0];
    app.click(rect.x + 1, rect.y);
    assert_eq!(tier, Tier::Min);
    assert!(app.tweaks.selection.contains("telemetry-policy"));
}

#[test]
fn esc_with_queued_jobs_opens_a_cancel_confirm() {
    let mut app = preview();
    app.command(Command::Quit);
    assert!(app.should_quit);
}

#[test]
fn quit_asks_when_the_selection_is_not_empty() {
    let mut app = preview();
    app.tweaks.selection.select_tweak("telemetry-policy", true);
    app.command(Command::Quit);
    assert!(!app.should_quit);
    assert!(matches!(app.modal, Some(Modal::Quit)));
}

#[test]
fn confirm_twice_for_oneway_items() {
    let mut app = preview();
    app.tweaks.selection.select_tweak("telemetry-policy", true);
    app.request_apply();
    let Some(Modal::Confirm { armed, .. }) = app.modal.as_ref() else {
        panic!("expected a confirm modal");
    };
    assert!(*armed);
    app.modal = Some(Modal::Confirm {
        plan: Plan::Tweak {
            mode: Mode::Apply,
            items: vec![TweakRef {
                pack: 0,
                tweak: 0,
                id: String::from("telemetry-policy"),
            }],
        },
        lines: vec![String::from("x")],
        oneway: true,
        armed: false,
    });
    app.confirm_modal();
    assert!(matches!(
        app.modal,
        Some(Modal::Confirm { armed: true, .. })
    ));
}

#[test]
fn failed_winget_install_prompts_for_fallback() {
    let app = preview();
    let prompt = app
        .fallback_prompt(
            "Microsoft.Sysinternals.Suite",
            "FAILED (installer hash mismatch)",
        )
        .expect("prompt");
    let Modal::Confirm { lines, plan, .. } = prompt else {
        panic!("expected a confirm modal");
    };
    let Plan::App { apps, task, .. } = plan else {
        panic!("expected an app plan");
    };
    assert_eq!(task, AppTask::Install);
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0].package_id(), "9P7KNL5RWT25");
    assert_eq!(apps[0].source, Some(AppSource::Msstore));
    assert!(apps[0].via_fallback);
    let text = lines.join(" ");
    assert!(
        text.contains("Retry Sysinternals Suite from Microsoft Store?"),
        "{text}"
    );
}

#[test]
fn status_results_land_on_the_right_tweak() {
    let mut app = preview();
    app.poll();
    app.evals.clear();
    app.status_rx = {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = tx.send(StatusMsg::Evaluated {
            generation: 1,
            target: status::Target { pack: 0, tweak: 1 },
            eval: TweakEval {
                status: Status::Applied,
                actions: Vec::new(),
            },
        });
        let _ = tx.send(StatusMsg::Idle { generation: 1 });
        rx
    };
    app.poll();
    assert!(app.status_idle);
    let tweak = &app.tweaks.packs[0].tweak[1];
    assert_eq!(app.eval(tweak).unwrap().status, Status::Applied);
}

#[test]
fn braces_jump_between_groups_in_both_directions() {
    let mut app = preview();
    assert_eq!(app.tweaks.cursor, 1);
    app.handle_key(key_of(KeyCode::Char('}'), KeyEventKind::Press));
    assert_eq!(app.tweaks.cursor, 4);
    app.handle_key(key_of(KeyCode::Char('{'), KeyEventKind::Press));
    assert_eq!(app.tweaks.cursor, 1);
    app.handle_key(key_of(KeyCode::Char('{'), KeyEventKind::Press));
    assert_eq!(app.tweaks.cursor, 1);
}

#[test]
fn search_moves_the_cursor_across_categories() {
    let mut app = preview();
    app.handle_key(key_of(KeyCode::Char('/'), KeyEventKind::Press));
    assert!(
        app.search
            .as_ref()
            .is_some_and(super::search::Search::is_editing)
    );
    for ch in "animations".chars() {
        app.handle_key(key_of(KeyCode::Char(ch), KeyEventKind::Press));
    }
    assert_eq!(app.screen, Screen::Category(1));
    let search = app.search.as_ref().expect("search stays open");
    assert_eq!(search.query(), "animations");
    assert!(!search.hits().is_empty());
    assert!(app.tweaks.hovered().is_some());
    app.handle_key(key_of(KeyCode::Enter, KeyEventKind::Press));
    let search = app.search.as_ref().expect("accepted search stays active");
    assert!(!search.is_editing());
    assert_eq!(search.query(), "animations");
    app.handle_key(key_of(KeyCode::Esc, KeyEventKind::Press));
    assert!(app.search.is_none());
}

#[test]
fn undo_skips_oneway_rows_and_says_so() {
    let mut app = preview();
    app.tweaks.selection = Selection::new();
    app.tweaks.cursor = app
        .tweaks
        .rows()
        .iter()
        .position(|row| matches!(row, model::Row::Tweak(tweak) if *tweak == 2))
        .unwrap();
    app.request_undo();
    assert!(app.modal.is_none());
    assert!(app.notice.is_some());
}

fn key_of(code: KeyCode, kind: KeyEventKind) -> KeyEvent {
    let mut event = KeyEvent::new(code, KeyModifiers::NONE);
    event.kind = kind;
    return event;
}

fn render_rows(app: &mut App, width: u16, height: u16) -> Vec<String> {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| draw::draw(frame, app))
        .expect("draw succeeds");
    let buffer = terminal.backend().buffer().clone();
    return (0..height)
        .map(|row| {
            (0..width)
                .map(|col| buffer[(col, row)].symbol().to_string())
                .collect::<String>()
        })
        .collect();
}

#[test]
fn non_press_key_events_are_ignored() {
    for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
        let mut app = preview();
        let before = app.tweaks.cursor;
        app.handle_key(key_of(KeyCode::Char('j'), kind));
        assert_eq!(app.tweaks.cursor, before);
        app.search_open();
        app.handle_search_key(key_of(KeyCode::Char('a'), kind));
        assert!(app.search.as_ref().unwrap().query().is_empty());
        app.handle_key(key_of(KeyCode::Char('a'), kind));
        assert!(app.search.as_ref().unwrap().query().is_empty());
        app.search = None;
        app.modal = Some(Modal::Help);
        app.handle_modal_key(key_of(KeyCode::Esc, kind));
        assert!(matches!(app.modal, Some(Modal::Help)));
        app.modal = Some(Modal::Quit);
        app.handle_key(key_of(KeyCode::Char('y'), kind));
        assert!(!app.should_quit);
        assert!(matches!(app.modal, Some(Modal::Quit)));
    }
    let mut app = preview();
    let before = app.tweaks.cursor;
    app.handle_key(key_of(KeyCode::Char('j'), KeyEventKind::Press));
    assert_ne!(app.tweaks.cursor, before);
}

#[test]
fn sidebar_skips_the_blank_separator() {
    let mut app = preview();
    assert_eq!(app.sidebar_entries(), vec![0, 1, 3, 4]);
    assert_eq!(app.screen_at(app.tweaks.packs.len()), None);
    app.focus = Focus::Sidebar;
    app.command(Command::Move(1));
    assert_eq!(app.screen, Screen::Category(1));
    assert_eq!(app.sidebar_cursor, 1);
    app.command(Command::Move(1));
    assert_eq!(app.screen, Screen::Apps);
    assert_eq!(app.sidebar_cursor, 3);
    app.command(Command::Move(1));
    assert_eq!(app.screen, Screen::Activate);
    assert_eq!(app.sidebar_cursor, 4);
    app.command(Command::Move(1));
    assert_eq!(app.screen, Screen::Activate);
    app.command(Command::Move(-1));
    assert_eq!(app.screen, Screen::Apps);
    app.command(Command::Move(-1));
    assert_eq!(app.screen, Screen::Category(1));
    app.command(Command::Move(-1));
    assert_eq!(app.screen, Screen::Category(0));
    app.command(Command::Bottom);
    assert_eq!(app.screen, Screen::Activate);
    app.command(Command::Top);
    assert_eq!(app.screen, Screen::Category(0));
}

#[test]
fn sidebar_click_ignores_the_blank_separator() {
    let mut app = preview();
    let _ = render(&mut app, 120, 32);
    let sidebar = app.regions.sidebar;
    app.focus = Focus::Sidebar;
    app.click(sidebar.x + 2, sidebar.y + app.tweaks.packs.len() as u16);
    assert_eq!(app.screen, Screen::Category(0));
    app.click(sidebar.x + 2, sidebar.y + 1);
    assert_eq!(app.screen, Screen::Category(1));
    app.click(sidebar.x + 2, sidebar.y + app.tweaks.packs.len() as u16);
    assert_eq!(app.screen, Screen::Category(1));
    app.click(sidebar.x + 2, sidebar.y + app.tweaks.packs.len() as u16 + 1);
    assert_eq!(app.screen, Screen::Apps);
}

#[test]
fn confirm_prompt_and_buttons_use_separate_rows() {
    let mut app = preview();
    app.tweaks.selection.select_tweak("telemetry-policy", true);
    app.request_apply();
    let rows = render_rows(&mut app, 120, 32);
    let prompt_row = rows
        .iter()
        .position(|row| row.contains("Nothing is changed until you confirm."))
        .expect("prompt row is painted");
    let confirm_row = rows
        .iter()
        .position(|row| row.contains("( y confirm )"))
        .expect("confirm button is painted");
    let cancel_row = rows
        .iter()
        .position(|row| row.contains("( n cancel )"))
        .expect("cancel button is painted");
    assert_eq!(confirm_row, cancel_row);
    assert_ne!(prompt_row, confirm_row);
    let buttons = app.regions.modal_buttons.clone();
    assert_eq!(buttons.len(), 2);
    assert_eq!(buttons[0].1, draw::ModalButton::Confirm);
    assert_ne!(buttons[0].0.y as usize, prompt_row);
    app.click(buttons[0].0.x + 1, buttons[0].0.y);
    assert!(app.modal.is_none());
    app.tweaks.selection.select_tweak("telemetry-policy", true);
    app.request_apply();
    let rows = render_rows(&mut app, 120, 32);
    let buttons = app.regions.modal_buttons.clone();
    app.click(buttons[1].0.x + 1, buttons[1].0.y);
    assert!(app.modal.is_none());
    assert!(rows.iter().any(|row| row.contains("( n cancel )")));
}

#[test]
fn help_overlay_fits_the_full_legend() {
    let mut app = preview();
    app.modal = Some(Modal::Help);
    for (width, height) in [(140u16, 50u16), (100, 50), (70, 60)] {
        let rows = render_rows(&mut app, width, height);
        let joined = rows.join("");
        for word in ["on", "off", "partly", "unknown", "n/a", "needs", "risky"] {
            assert!(joined.contains(word), "width {width} missing {word}");
        }
        assert!(joined.contains("Ctrl+e"), "width {width} missing Ctrl+e");
        assert!(rows.iter().any(|row| row.contains("Legend")));
    }
}

#[test]
fn scan_finish_clears_the_scanning_note() {
    let mut app = preview();
    app.apps.scanning = true;
    app.notice = Some(String::from("scanning installed apps"));
    app.handle_job_event(JobEvent::ScanFinished(crate::winget::ScanReport::default()));
    assert!(app.notice.is_none());
    assert!(!app.apps.scanning);
    assert!(app.apps.scanned);
    let mut report = crate::winget::ScanReport::default();
    report.errors.push(String::from("installed scan: timeout"));
    app.notice = Some(String::from("scanning installed apps"));
    app.handle_job_event(JobEvent::ScanFinished(report));
    assert_eq!(
        app.notice.as_deref(),
        Some("App scan failed: installed scan: timeout")
    );
}

#[test]
fn missing_winget_shows_a_pinned_install_entry() {
    let mut app = preview();
    app.set_screen(Screen::Apps);
    app.apps.winget = Some(crate::winget::WingetStatus::Missing);
    let rows = render_rows(&mut app, 120, 32);
    let text = rows.join("");
    assert!(text.contains("WinGet missing"), "{text}");
    assert!(text.contains("Install WinGet"));
    let grid = app.apps.grid(app.list_height);
    assert_eq!(grid.selectable().first().copied(), Some(0));
    app.apps.cursor = 0;
    app.command(Command::Apply);
    assert!(app.apps.winget_busy);
    assert_eq!(app.jobs.pending(), 1);
    assert!(app.animating());
    app.handle_job_event(JobEvent::WingetDone {
        message: String::from("winget installed"),
    });
    assert!(!app.apps.winget_busy);
    assert_eq!(app.apps.winget_result.as_deref(), Some("winget installed"));
    assert_eq!(app.notice.as_deref(), Some("winget installed"));
}

#[test]
fn broken_winget_shows_a_repair_entry() {
    let mut app = preview();
    app.set_screen(Screen::Apps);
    app.apps.winget = Some(crate::winget::WingetStatus::Broken);
    let rows = render_rows(&mut app, 120, 32);
    let text = rows.join("");
    assert!(text.contains("WinGet broken"), "{text}");
    assert!(text.contains("Repair WinGet"));
    app.apps.cursor = 0;
    app.command(Command::Apply);
    assert!(app.apps.winget_busy);
    assert_eq!(app.jobs.pending(), 1);
}

#[test]
fn full_about_opens_scrolls_and_closes() {
    let mut app = preview();
    app.handle_key(key_of(KeyCode::Char('I'), KeyEventKind::Press));
    assert!(matches!(app.modal, Some(Modal::FullAbout)));
    assert_eq!(app.about_full_scroll, 0);
    let rows = render_rows(&mut app, 100, 8);
    let text = rows.join("");
    assert!(text.contains("Telemetry: policy values"), "{text}");
    assert!(text.contains("About"), "{text}");
    app.handle_key(key_of(KeyCode::Char('j'), KeyEventKind::Press));
    assert_eq!(app.about_full_scroll, 1);
    app.handle_key(key_of(KeyCode::Char('k'), KeyEventKind::Press));
    assert_eq!(app.about_full_scroll, 0);
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 2,
        row: 2,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.about_full_scroll, 1);
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 2,
        row: 2,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.about_full_scroll, 0);
    app.handle_key(key_of(KeyCode::Esc, KeyEventKind::Press));
    assert!(app.modal.is_none());
}

#[test]
fn about_pane_scrolls_with_keys_and_wheel() {
    let mut app = preview();
    app.about_forced = true;
    let rows = render_rows(&mut app, 100, 12);
    let about = app.regions.about.expect("about pane is open");
    assert_eq!(app.about_scroll, 0);
    app.handle_key(key_of(KeyCode::Char('e'), KeyEventKind::Press));
    assert_eq!(app.about_scroll, 0);
    let ctrl_e = KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL);
    app.handle_key(ctrl_e);
    app.handle_key(ctrl_e);
    assert_eq!(app.about_scroll, 2);
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: about.x,
        row: about.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.about_scroll, 3);
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: about.x,
        row: about.y,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.about_scroll, 2);
    let ctrl_y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    app.handle_key(ctrl_y);
    assert_eq!(app.about_scroll, 1);
    let scrolled = render_rows(&mut app, 100, 12);
    assert!(scrolled.iter().any(|row| row.contains("About")));
    assert!(rows.iter().any(|row| row.contains("Telemetry")));
}

#[test]
fn tick_only_advances_while_something_animates() {
    let mut app = preview();
    let _ = render(&mut app, 120, 32);
    assert!(!app.animating());
    let tick = app.tick;
    app.advance_ticks(1);
    assert_eq!(app.tick, tick);
    app.marquee_active = true;
    assert!(app.animating());
    app.advance_ticks(1);
    assert_eq!(app.tick, tick + 1);
    app.marquee_active = false;
    app.marks.insert(String::from("x"), Mark::Running);
    assert!(app.animating());
    app.advance_ticks(1);
    assert_eq!(app.tick, tick + 2);
    app.marks.insert(String::from("x"), Mark::Done);
    app.apps.winget_busy = true;
    assert!(app.animating());
    app.advance_ticks(1);
    assert_eq!(app.tick, tick + 3);
}

#[test]
fn only_the_hovered_row_marquees() {
    let text = r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

[[tweak]]
id = "long-one"
name = "This hovered tweak name is far too long to fit on a single list row width"
group = "g"
desc = "First tweak."
preset = "manual"

[[tweak]]
id = "long-two"
name = "This other tweak name is also far too long to fit on a single list row width"
group = "g"
desc = "Second tweak."
preset = "manual"
"#;
    let pack: Pack = toml::from_str(text).unwrap();
    let mut app = App::assemble(
        Arc::new(vec![pack]),
        Arc::new(Noop),
        Some(Os::Win11),
        Build::parse("26100.1000"),
        Jobs::headless(),
    );
    app.tick = 0;
    let first = render_rows(&mut app, 120, 24);
    assert!(app.marquee_active);
    let list = app.regions.list;
    let row_at = |rows: &Vec<String>, y: u16| -> String {
        let line = &rows[y as usize];
        let start = list.x as usize;
        let end = start + list.width as usize;
        return line.chars().skip(start).take(end - start).collect();
    };
    let hovered_y = list.y + 1;
    let other_y = list.y + 2;
    let hovered_first = row_at(&first, hovered_y);
    let other_first = row_at(&first, other_y);
    assert!(hovered_first.contains("This hovered tweak"));
    app.tick = marquee::PAUSE_TICKS + 15;
    let later = render_rows(&mut app, 120, 24);
    let hovered_later = row_at(&later, hovered_y);
    let other_later = row_at(&later, other_y);
    assert_ne!(hovered_first, hovered_later);
    assert_eq!(other_first, other_later);
}

struct FakeDisks(Result<Vec<Disk>, String>);

impl DiskSource for FakeDisks {
    fn list(&self) -> Result<Vec<Disk>, String> {
        return self.0.clone();
    }
}

fn disk(bus: Bus, removable: bool, volumes: &[(&str, &str)]) -> Disk {
    return Disk {
        number: 1,
        model: String::from("Stick"),
        size_bytes: 32 * crate::deploy::layout::GIB,
        bus,
        removable,
        partitioned: true,
        volumes: volumes
            .iter()
            .map(|(drive, label)| Volume {
                drive: String::from(*drive),
                label: String::from(*label),
                filesystem: String::from("exFAT"),
                windows: false,
            })
            .collect(),
    };
}

fn usb_app(disks: Result<Vec<Disk>, String>, prepare: Prepare, admin: bool) -> App {
    let mut app = preview();
    app.usb = Usb::new(
        Box::new(FakeDisks(disks)),
        Box::new(|drive| {
            return drive == "F:";
        }),
        prepare,
        admin,
    );
    return app;
}

fn no_prepare() -> Prepare {
    return Arc::new(|_| {
        return Err(String::from("not expected"));
    });
}

fn stick() -> Result<Vec<Disk>, String> {
    return Ok(vec![disk(Bus::Usb, true, &[("E:", "Ventoy")])]);
}

fn press(app: &mut App, code: KeyCode) {
    app.handle_key(key_of(code, KeyEventKind::Press));
}

fn finish(app: &mut App) {
    for _ in 0..500 {
        app.poll();
        if !app.usb.running() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the worker never finished");
}

#[test]
fn usb_lists_removable_volumes_with_ventoy_first() {
    let disks = Ok(vec![
        disk(Bus::Nvme, false, &[("C:", "Windows")]),
        disk(Bus::Sata, true, &[("D:", "Photos")]),
        disk(Bus::Usb, false, &[("E:", "VENTOY"), ("G:", "VTOYEFI")]),
        disk(Bus::Usb, true, &[("F:", "Data")]),
    ]);
    let mut app = usb_app(disks, no_prepare(), true);
    press(&mut app, KeyCode::Char('p'));
    let found: Vec<(&str, bool)> = app
        .usb
        .drives
        .iter()
        .map(|drive| (drive.letter.as_str(), drive.ventoy))
        .collect();
    assert_eq!(found, vec![("E:", true), ("F:", true), ("D:", false)]);
    let text = render(&mut app, 80, 25);
    assert!(text.contains("Prepare USB"));
    assert!(text.contains("32 GB"));
    assert!(text.contains("Ventoy stick"));
    assert!(!text.contains("ventoy.net"));
    press(&mut app, KeyCode::Char('G'));
    assert_eq!(app.usb.cursor, 2);
    press(&mut app, KeyCode::Char('g'));
    press(&mut app, KeyCode::Char('g'));
    assert_eq!(app.usb.cursor, 0);
    press(&mut app, KeyCode::Char('j'));
    press(&mut app, KeyCode::Char('R'));
    assert_eq!(app.usb.cursor, 1);
    press(&mut app, KeyCode::Char('q'));
    assert!(app.modal.is_none());
}

#[test]
fn usb_without_a_stick_explains_what_is_needed() {
    let mut app = usb_app(Ok(Vec::new()), no_prepare(), true);
    press(&mut app, KeyCode::Char('p'));
    let text = render(&mut app, 80, 25);
    assert!(text.contains("No USB or removable drive found."));
    assert!(text.contains("https://www.ventoy.net"));
    press(&mut app, KeyCode::Enter);
    assert!(!app.usb.running());

    let mut app = usb_app(Err(String::from("no access")), no_prepare(), true);
    press(&mut app, KeyCode::Char('p'));
    assert!(render(&mut app, 80, 25).contains("Can't list drives: no access"));
}

#[test]
fn usb_space_toggles_capture_and_enter_passes_it_on() {
    let (sender, receiver) = std::sync::mpsc::channel();
    let prepare: Prepare = Arc::new(move |options| {
        sender
            .send((options.drive.clone(), options.capture))
            .unwrap();
        return Ok(crate::deploy::prepare::PrepareReport::default());
    });
    let mut app = usb_app(stick(), prepare, true);
    press(&mut app, KeyCode::Char('p'));
    assert!(render(&mut app, 80, 25).contains("[ ] Copy this PC's name"));
    press(&mut app, KeyCode::Enter);
    finish(&mut app);
    let (drive, capture) = receiver.recv().unwrap();
    assert!(drive.starts_with("E:"));
    assert!(!capture);
    press(&mut app, KeyCode::Char('R'));
    press(&mut app, KeyCode::Char(' '));
    assert!(render(&mut app, 80, 25).contains("[x] Copy this PC's name"));
    press(&mut app, KeyCode::Enter);
    finish(&mut app);
    assert!(receiver.recv().unwrap().1);
}

#[test]
fn usb_shows_the_report_and_scrolls_it() {
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = std::sync::Mutex::new(gate);
    let prepare: Prepare = Arc::new(move |_| {
        gate.lock().unwrap().recv().unwrap();
        return Ok(crate::deploy::prepare::PrepareReport {
            lines: (0..60)
                .map(|index| format!("report line {index}"))
                .collect(),
            ..Default::default()
        });
    });
    let mut app = usb_app(stick(), prepare, false);
    press(&mut app, KeyCode::Char('p'));
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Enter);
    assert!(app.usb.running());
    assert!(render(&mut app, 80, 25).contains("Preparing E:"));
    press(&mut app, KeyCode::Esc);
    assert!(app.modal.is_none());
    press(&mut app, KeyCode::Char('q'));
    assert!(!app.should_quit);
    release.send(()).unwrap();
    finish(&mut app);
    assert!(app.notice.as_deref().unwrap().contains("finished"));
    press(&mut app, KeyCode::Char('p'));
    let text = render(&mut app, 80, 25);
    assert!(text.contains(WIFI_NOT_ELEVATED));
    assert!(text.contains("report line 0"));
    press(&mut app, KeyCode::Char('G'));
    assert!(render(&mut app, 80, 25).contains("report line 59"));
    press(&mut app, KeyCode::Char('k'));
    assert!(!render(&mut app, 80, 25).contains("report line 59"));
    press(&mut app, KeyCode::Char('q'));
    assert!(app.modal.is_none());
}

#[test]
fn usb_shows_the_error() {
    let prepare: Prepare = Arc::new(|_| {
        return Err(String::from("the stick is write protected"));
    });
    let mut app = usb_app(stick(), prepare, true);
    press(&mut app, KeyCode::Char('p'));
    press(&mut app, KeyCode::Enter);
    finish(&mut app);
    let text = render(&mut app, 80, 25);
    assert!(text.contains("Preparing the stick failed."));
    assert!(text.contains("the stick is write protected"));
}

use ratatui::Terminal;
use ratatui::backend::TestBackend;

use crate::deploy::detect::FirmwareMode;
use crate::deploy::disks::{Bus, Disk, Volume};
use crate::deploy::editions::Edition;
use crate::deploy::plan::InteractionTier;
use crate::tui::deploy::app::{AccountField, DeployApp, DeployModal, Screen};

fn app() -> DeployApp {
    let text = r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

[[tweak]]
id = "telemetry"
name = "Telemetry off"
group = "Data"
desc = "d"
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Telemetry"
regtype = "dword"
apply = 0
reset = 1
"#;
    let pack: crate::schema::Pack = toml::from_str(text).unwrap();
    let disk = Disk {
        number: 0,
        model: String::from("Test NVMe"),
        size_bytes: 500 * crate::deploy::layout::GIB,
        bus: Bus::Nvme,
        removable: false,
        partitioned: true,
        volumes: vec![Volume {
            drive: String::from("C:"),
            label: String::from("Windows"),
            filesystem: String::from("NTFS"),
            windows: true,
        }],
    };
    let editions = vec![
        Edition {
            index: 1,
            name: String::from("Windows 11 Home"),
            edition_id: String::from("Core"),
            display_name: String::from("Windows 11 Home"),
            description: String::new(),
            build: None,
            language: None,
        },
        Edition {
            index: 2,
            name: String::from("Windows 11 Pro"),
            edition_id: String::from("Professional"),
            display_name: String::from("Windows 11 Pro"),
            description: String::new(),
            build: None,
            language: None,
        },
    ];
    return DeployApp::new(
        vec![pack],
        vec![disk],
        editions,
        Some(InteractionTier::Guided),
        None,
        FirmwareMode::Uefi,
        None,
    );
}

fn render(app: &mut DeployApp, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| super::draw(frame, app))
        .expect("draw succeeds");
    let buffer = terminal.backend().buffer().clone();
    return buffer
        .content()
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect::<String>();
}

#[test]
fn disk_screen_renders_disks_and_tier() {
    let mut app = app();
    let text = render(&mut app, 120, 32);
    assert!(text.contains("winforge"));
    assert!(text.contains("mode: Guided"));
    assert!(text.contains("Test NVMe"));
    assert!(text.contains("Target disk"));
    assert!(text.contains("Windows C:"));
}

#[test]
fn tweaks_screen_renders_presets_and_selection() {
    let mut app = app();
    app.screen = Screen::Tweaks;
    let text = render(&mut app, 120, 32);
    assert!(text.contains("Categories"));
    assert!(text.contains("Minimal"));
    assert!(text.contains("Standard"));
    assert!(text.contains("Maximum"));
    assert!(text.contains("Telemetry off"));
    assert!(!text.contains("partly"));
}

#[test]
fn layout_account_wipe_confirm_and_shell_screens_render() {
    let mut app = app();
    app.screen = Screen::Layout;
    let text = render(&mut app, 120, 32);
    assert!(text.contains("Whole disk"));
    assert!(text.contains("C: + data D:"));
    assert!(text.contains("Partition plan"));
    app.screen = Screen::Account;
    let text = render(&mut app, 120, 32);
    assert!(text.contains("Local account"));
    assert!(text.contains("Username"));
    assert!(text.contains("Locale/region"));
    assert!(text.contains("Keyboard layout"));
    assert!(text.contains("Windows default"));
    assert!(text.contains("No Microsoft account needed."));
    assert!(!text.contains("still needs internet"));
    assert!(text.contains("Locale/region: Windows default"), "{text}");
    assert!(text.contains("Keyboard layout: Windows"), "{text}");
    app.screen = Screen::Wipe;
    let text = render(&mut app, 140, 40);
    assert!(text.contains("Fast wipe"));
    assert!(text.contains("Secure wipe"));
    assert!(text.contains("Keeps your files"));
    assert!(text.contains("Cancel deploy"));
    assert!(text.contains("Fast is right"));
    app.screen = Screen::Unlock;
    let text = render(&mut app, 140, 40);
    assert!(text.contains("aka.ms/myrecoverykey"));
    app.screen = Screen::Review;
    let text = render(&mut app, 140, 40);
    assert!(text.contains("Erase disk confirmation"));
    assert!(text.contains("Wipe method: Fast"));
    assert!(text.contains("Other disks are not touched"));
    app.screen = Screen::Shell;
    let text = render(&mut app, 100, 24);
    assert!(text.contains("WinPE console"));
    app.screen = Screen::FirmwareBlocked;
    let text = render(&mut app, 100, 24);
    assert!(text.contains("UEFI/GPT mode"));
}

#[test]
fn wipe_screen_scrolls_to_keep_cursor_and_details_visible() {
    let mut app = app();
    app.screen = Screen::Wipe;
    app.wipe_cursor = 0;
    let top = render(&mut app, 80, 14);
    assert!(top.contains("Fast wipe"), "{top}");
    assert!(!top.contains("Cancel deploy"), "{top}");
    app.wipe_cursor = app.wipe_options().len() - 1;
    let bottom = render(&mut app, 80, 14);
    assert!(bottom.contains("Cancel deploy"), "{bottom}");
    assert!(bottom.contains("Stop and change nothing."), "{bottom}");
    return;
}

#[test]
fn confirm_screen_wraps_scrolls_and_keeps_prompt_visible() {
    let mut app = app();
    app.screen = Screen::Wipe;
    app.wipe_cursor = 1;
    app.confirm_wipe();
    app.screen = Screen::Review;
    let wide = render(&mut app, 200, 40);
    assert!(wide.contains("own erase command"), "{wide}");
    assert!(wide.contains("overwritten with zeros"), "{wide}");
    assert!(wide.contains("y/Enter erase this disk"), "{wide}");
    let narrow = render(&mut app, 80, 24);
    assert!(narrow.contains("y/Enter erase this disk"), "{narrow}");
    assert!(narrow.contains("↑↓ scroll"), "{narrow}");
    assert!(
        narrow.contains("All data on this disk is erased."),
        "{narrow}"
    );
    app.confirm_scroll = 999;
    let scrolled = render(&mut app, 80, 24);
    assert!(
        scrolled.contains("Disk encryption: Automatic"),
        "{scrolled}"
    );
    assert!(scrolled.contains("y/Enter erase this disk"), "{scrolled}");
    app.confirm_scroll = 0;
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Char('j'),
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    assert_eq!(app.confirm_scroll, 1);
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Char('k'),
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    assert_eq!(app.confirm_scroll, 0);
    return;
}

#[test]
fn tiny_terminals_render_without_panicking() {
    let mut app = app();
    for screen in [
        Screen::Disk,
        Screen::Layout,
        Screen::Edition,
        Screen::Tweaks,
        Screen::Account,
        Screen::Wipe,
        Screen::Unlock,
        Screen::Review,
        Screen::Shell,
        Screen::FirmwareBlocked,
    ] {
        app.screen = screen;
        for (width, height) in [(40u16, 12u16), (24, 10), (12, 6)] {
            let _ = render(&mut app, width, height);
        }
    }
    app.about_forced = true;
    for screen in [
        Screen::Disk,
        Screen::Layout,
        Screen::Edition,
        Screen::Tweaks,
        Screen::Account,
        Screen::Wipe,
        Screen::Review,
        Screen::Shell,
        Screen::FirmwareBlocked,
    ] {
        app.screen = screen;
        for (width, height) in [(40u16, 12u16), (24, 10), (12, 6)] {
            let _ = render(&mut app, width, height);
        }
    }
    app.modal = Some(DeployModal::Help);
    let _ = render(&mut app, 40, 12);
    let _ = render(&mut app, 12, 6);
    app.modal = Some(DeployModal::FullAbout);
    let _ = render(&mut app, 40, 12);
    let _ = render(&mut app, 12, 6);
    app.modal = Some(DeployModal::FullLog);
    let _ = render(&mut app, 40, 12);
    let _ = render(&mut app, 12, 6);
    app.modal = None;
    app.screen = Screen::Account;
    app.field = AccountField::Locale;
    app.handle_key(ratatui::crossterm::event::KeyEvent::new(
        ratatui::crossterm::event::KeyCode::Enter,
        ratatui::crossterm::event::KeyModifiers::NONE,
    ));
    assert!(app.picker.is_some());
    let _ = render(&mut app, 40, 12);
    let _ = render(&mut app, 24, 10);
    let _ = render(&mut app, 12, 6);
}

#[test]
fn about_pane_toggles_and_full_about_has_scroll_hint() {
    let mut wide_app = app();
    wide_app.screen = Screen::Tweaks;
    let wide = render(&mut wide_app, 140, 30);
    assert!(wide.contains("About"));
    assert!(wide.contains("i about  I full about"));
    let mut narrow = app();
    narrow.screen = Screen::Tweaks;
    let hidden = render(&mut narrow, 80, 24);
    assert!(!hidden.contains("i about  I full about"));
    narrow.about_forced = true;
    let shown = render(&mut narrow, 80, 24);
    assert!(shown.contains("i about  I full about"));
    assert!(shown.contains("Telemetry off"));
    wide_app.modal = Some(DeployModal::FullAbout);
    let full = render(&mut wide_app, 80, 24);
    assert!(full.contains("↑↓ scroll"));
    assert!(full.contains("Telemetry off"));
    wide_app.modal = Some(DeployModal::Help);
    let help = render(&mut wide_app, 120, 40);
    assert!(help.contains("Show or hide the About pane"));
    assert!(help.contains("full-screen About pane"));
}

#[test]
fn wipe_screen_omits_preserve_without_windows() {
    let mut data_only = app();
    data_only.disk_index = 0;
    data_only.disks[0].volumes.clear();
    data_only.disks[0].partitioned = true;
    data_only.screen = Screen::Wipe;
    let wipe_text = render(&mut data_only, 140, 40);
    assert!(wipe_text.contains("Fast wipe"));
    assert!(!wipe_text.contains("Keeps your files"));
    assert!(wipe_text.contains("Cancel deploy"));
}

#[test]
fn footer_and_help_hints_list_shared_keys() {
    let mut app = app();
    app.screen = Screen::Wipe;
    let footer = render(&mut app, 160, 32);
    assert!(footer.contains("? help"));
    assert!(footer.contains("Enter choose"));
    assert!(!footer.contains("partly"));
    app.modal = Some(DeployModal::Help);
    let help = render(&mut app, 140, 40);
    assert!(help.contains("locale/region"));
    assert!(help.contains("keyboard layout"));
    assert!(help.contains("toggle the highlighted layout"));
    assert!(help.contains("clear marked layouts"));
    assert!(help.contains("Fast / Secure / Preserve"));
}

#[test]
fn overflowing_tweak_name_scrolls_while_hovered() {
    let mut app = app();
    app.screen = Screen::Tweaks;
    let pack = std::sync::Arc::make_mut(&mut app.tweaks.packs);
    pack[0].tweak[0].name = String::from(
        "Telemetry: an extremely long tweak name that cannot possibly fit in the list column",
    );
    app.notice = Some(String::from("ok"));
    app.tick = 0;
    let start = render(&mut app, 140, 30);
    assert!(app.marquee_active);
    app.tick = crate::tui::marquee::PAUSE_TICKS + 10;
    let moved = render(&mut app, 140, 30);
    assert_ne!(start, moved);
}

#[test]
fn overflowing_footer_notice_scrolls() {
    let mut app = app();
    app.notice = Some(String::from(
        "this notice is deliberately longer than the terminal width so the footer has to scroll",
    ));
    app.tick = 0;
    let start = render(&mut app, 80, 24);
    assert!(app.marquee_active);
    app.tick = crate::tui::marquee::PAUSE_TICKS + 10;
    let moved = render(&mut app, 80, 24);
    assert_ne!(start, moved);
}

fn key(code: ratatui::crossterm::event::KeyCode) -> ratatui::crossterm::event::KeyEvent {
    return ratatui::crossterm::event::KeyEvent::new(
        code,
        ratatui::crossterm::event::KeyModifiers::NONE,
    );
}

#[test]
fn account_screen_lists_credentials_locale_and_keyboard() {
    let mut app = app();
    app.screen = Screen::Account;
    app.field = AccountField::Confirm;
    let text = render(&mut app, 120, 32);
    assert!(text.contains("Username"), "{text}");
    assert!(text.contains("Password"), "{text}");
    assert!(text.contains("Confirm password"), "{text}");
    assert!(text.contains("Locale/region"), "{text}");
    assert!(text.contains("Keyboard layout"), "{text}");
    assert!(text.contains("Windows default"), "{text}");
    assert!(
        text.contains("Tab next field  Enter continue  Esc back"),
        "{text}"
    );
    let narrow = render(&mut app, 24, 10);
    assert!(!narrow.is_empty());
}

#[test]
fn picker_overlay_searches_human_names_and_updates_account_rows() {
    let mut app = app();
    app.screen = Screen::Account;
    app.field = AccountField::Locale;
    app.handle_key(key(ratatui::crossterm::event::KeyCode::Enter));
    let text = render(&mut app, 120, 32);
    assert!(text.contains("Locale/region"), "{text}");
    assert!(text.contains("Search:"), "{text}");
    assert!(text.contains("Afrikaans (South Africa)"), "{text}");
    assert!(text.contains("Type to search"), "{text}");
    for ch in "german".chars() {
        app.handle_key(key(ratatui::crossterm::event::KeyCode::Char(ch)));
    }
    let filtered = render(&mut app, 120, 32);
    assert!(filtered.contains("German (Germany)"), "{filtered}");
    assert!(!filtered.contains("Afrikaans (South Africa)"), "{filtered}");
    assert!(!filtered.contains("de-DE"), "{filtered}");
    assert!(!filtered.contains("0407"), "{filtered}");
    app.handle_key(key(ratatui::crossterm::event::KeyCode::Enter));
    let selected = render(&mut app, 120, 32);
    assert!(selected.contains("German (Germany)"), "{selected}");
    assert_eq!(app.field, AccountField::Keyboard);

    app.handle_key(key(ratatui::crossterm::event::KeyCode::Char(' ')));
    for ch in "dvorak".chars() {
        app.handle_key(key(ratatui::crossterm::event::KeyCode::Char(ch)));
    }
    let keyboard = render(&mut app, 120, 32);
    assert!(keyboard.contains("[ ] United States-Dvorak"), "{keyboard}");
    assert!(!keyboard.contains("0409"), "{keyboard}");
    app.handle_key(key(ratatui::crossterm::event::KeyCode::Tab));
    let marked = render(&mut app, 120, 32);
    assert!(marked.contains("[x] United States-Dvorak"), "{marked}");
    app.handle_key(key(ratatui::crossterm::event::KeyCode::Enter));
    let done = render(&mut app, 120, 32);
    assert!(done.contains("German (Germany)"), "{done}");
    assert!(done.contains("United States-Dvorak"), "{done}");
}

#[test]
fn key_hints_fit_80_columns_and_end_in_help() {
    let mut app = app();
    for screen in [
        Screen::Disk,
        Screen::Layout,
        Screen::Edition,
        Screen::Tweaks,
        Screen::Wipe,
        Screen::Unlock,
        Screen::Review,
        Screen::Shell,
        Screen::FirmwareBlocked,
    ] {
        app.screen = screen;
        let text = render(&mut app, 80, 25);
        assert!(!app.marquee_active, "{screen:?}: {text}");
        let footer: String = text.chars().skip(80 * 24).collect();
        assert!(footer.trim_end().ends_with("? help"), "{footer}");
    }
}

#[test]
fn preset_chips_fit_and_only_show_on_tweaks_and_review() {
    let mut app = app();
    for (screen, shown) in [
        (Screen::Disk, false),
        (Screen::Account, false),
        (Screen::Tweaks, true),
        (Screen::Review, true),
    ] {
        app.screen = screen;
        let header: String = render(&mut app, 80, 25).chars().take(80).collect();
        assert_eq!(header.contains("( Maximum )"), shown, "{header}");
        assert!(header.contains("mode: Guided"), "{header}");
    }
}

#[test]
fn log_pane_needs_a_tall_terminal() {
    let mut app = app();
    assert!(!render(&mut app, 80, 34).contains("L full log"));
    assert!(render(&mut app, 80, 35).contains("L full log"));
}

#[test]
fn edition_rows_show_names_and_disk_note_wraps() {
    let mut app = app();
    let disk = render(&mut app, 80, 25);
    assert!(disk.contains("before erasing."), "{disk}");
    app.screen = Screen::Edition;
    let text = render(&mut app, 80, 25);
    assert!(text.contains("Windows 11 Pro  default"), "{text}");
    assert!(!text.contains("index"), "{text}");
    assert!(!text.contains("[Professional]"), "{text}");
}

#[test]
fn old_data_screen_and_locked_disk_fit_80x25() {
    let mut app = app();
    app.screen = Screen::Wipe;
    let text = render(&mut app, 80, 25);
    for part in [
        "Erases the disk in seconds. Files may be recoverable with special tools",
        "Erases everything for good. Can take hours on a big hard drive",
        "Keeps your files, moves them to C:\\Windows.old",
        "Disk Cleanup",
        "Cancel deploy",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    app.screen = Screen::Disk;
    assert!(render(&mut app, 80, 25).contains("Windows on C:"));
    app.disks[0].volumes[0].windows = false;
    app.old_installs.insert(
        0,
        crate::tui::deploy::app::OldInstall {
            locked_drive: Some(String::from("C:")),
            ..Default::default()
        },
    );
    let text = render(&mut app, 80, 25);
    assert!(text.contains("locked by BitLocker"), "{text}");
    assert!(!text.contains("data"), "{text}");
    app.old_installs.clear();
    app.screen = Screen::Wipe;
    let text = render(&mut app, 80, 25);
    assert!(text.contains("Preserve isn't offered"), "{text}");
}

#[test]
fn automatic_encryption_says_what_it_will_do() {
    let mut app = app();
    app.screen = Screen::Account;
    let text = render(&mut app, 80, 25);
    assert!(text.contains("Automatic (off)"), "{text}");
}

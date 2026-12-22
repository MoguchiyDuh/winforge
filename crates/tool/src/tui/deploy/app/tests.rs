use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::*;
use crate::deploy::config::{EncryptionMode, WipeMode};
use crate::deploy::detect::FirmwareMode;
use crate::deploy::disks::Disk;
use crate::deploy::disks::{Bus, Volume};
use crate::deploy::editions::Edition;
use crate::deploy::intl::{self};
use crate::deploy::layout::{GIB, LayoutKind};
use crate::deploy::plan::{InteractionTier, WipeChoice};
use crate::schema::Build;
use crate::schema::{Os, Pack};
use crate::select::{Selection, Tier};

fn pack() -> Pack {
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

[[tweak]]
id = "error-reporting"
name = "Error reporting off"
group = "Data"
desc = "d"
preset = "max"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "ErrorReporting"
regtype = "dword"
apply = 0
reset = 1
"#;
    return toml::from_str::<Pack>(text).unwrap();
}

fn empty_disk() -> Disk {
    return Disk {
        number: 0,
        model: String::from("Test NVMe"),
        size_bytes: 500 * GIB,
        bus: Bus::Nvme,
        removable: false,
        partitioned: false,
        volumes: Vec::new(),
    };
}

fn filled_disk() -> Disk {
    let mut disk = empty_disk();
    disk.volumes.push(Volume {
        drive: String::from("C:"),
        label: String::from("Windows"),
        filesystem: String::from("NTFS"),
        windows: true,
    });
    return disk;
}

fn editions() -> Vec<Edition> {
    return vec![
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
}

fn app_with(disks: Vec<Disk>, tier: Option<InteractionTier>) -> DeployApp {
    return DeployApp::new(
        vec![pack()],
        disks,
        editions(),
        tier,
        None,
        FirmwareMode::Uefi,
        None,
    );
}

fn key(code: KeyCode) -> KeyEvent {
    return KeyEvent::new(code, KeyModifiers::NONE);
}

#[test]
fn auto_skips_disk_layout_when_single_empty_disk() {
    let app = app_with(vec![empty_disk()], None);
    assert_eq!(app.tier, InteractionTier::Auto);
    assert_eq!(app.screen, Screen::Edition);
    assert_eq!(app.disk_index, 0);
    assert_eq!(app.edition_index, 1);
}

#[test]
fn auto_skips_edition_picker_with_one_edition() {
    let mut one = editions();
    one.truncate(1);
    let app = DeployApp::new(
        vec![pack()],
        vec![empty_disk()],
        one,
        None,
        None,
        FirmwareMode::Uefi,
        None,
    );
    assert_eq!(app.screen, Screen::Tweaks);
}

#[test]
fn guided_has_full_picker_and_existing_install_choice() {
    let mut app = app_with(vec![filled_disk()], None);
    assert_eq!(app.tier, InteractionTier::Guided);
    assert_eq!(app.screen, Screen::Disk);
    app.confirm_disk();
    assert_eq!(app.screen, Screen::Wipe);
    assert_eq!(app.wipe_options().len(), 4);
    assert_eq!(app.wipe_cursor, 2);
    app.wipe_cursor = 0;
    app.confirm_wipe();
    assert_eq!(app.screen, Screen::Layout);
    app.set_layout_kind(LayoutKind::WholeDisk);
    app.advance_layout();
    assert_eq!(app.screen, Screen::Edition);
    app.confirm_edition();
    assert_eq!(app.screen, Screen::Tweaks);
    app.tweaks.apply_preset(Tier::Min);
    assert!(app.tweaks.selection.contains("telemetry"));
    assert!(!app.tweaks.selection.contains("error-reporting"));
    app.confirm_tweaks();
    app.username = String::from("alice");
    app.password = String::from("secret");
    app.password_confirm = String::from("secret");
    app.confirm_account();
    assert_eq!(app.screen, Screen::Review);
    assert_eq!(app.wipe, Some((WipeChoice::Wipe, Some(WipeMode::Fast))));
    let lines = app.wipe_lines().join(" ");
    assert!(lines.contains("Test NVMe"));
    assert!(lines.contains("Wipe method: Fast"));
    app.confirm_review();
    let Some(super::super::Outcome::Plan(plan, _)) = app.outcome else {
        panic!("expected a deploy plan");
    };
    assert_eq!(plan.image_path, None);
    assert_eq!(plan.disk_number, 0);
    assert_eq!(plan.tweak_ids, vec![String::from("telemetry")]);
    assert_eq!(plan.username, "alice");
    assert_eq!(plan.wipe_choice, Some(WipeChoice::Wipe));
    assert_eq!(plan.wipe_mode, Some(WipeMode::Fast));
    assert_eq!(plan.edition_index, 2);
}

#[test]
fn auto_existing_install_escalates_without_predeclared_intent() {
    let app = app_with(vec![filled_disk()], None);
    assert_eq!(app.tier, InteractionTier::Guided);
}

#[test]
fn predeclared_wipe_keeps_auto_and_still_confirms() {
    let mut app = DeployApp::new(
        vec![pack()],
        vec![filled_disk()],
        editions(),
        None,
        Some((WipeChoice::Wipe, None)),
        FirmwareMode::Uefi,
        None,
    );
    assert_eq!(app.tier, InteractionTier::Auto);
    assert_eq!(app.screen, Screen::Edition);
    app.confirm_edition();
    app.confirm_tweaks();
    app.username = String::from("alice");
    app.password = String::from("secret");
    app.password_confirm = String::from("secret");
    app.confirm_account();
    assert_eq!(app.screen, Screen::Review);
    assert_eq!(app.wipe, Some((WipeChoice::Wipe, None)));
}

#[test]
fn predeclared_wipe_method_carries_mode() {
    let mut app = DeployApp::new(
        vec![pack()],
        vec![filled_disk()],
        editions(),
        Some(InteractionTier::Guided),
        Some((WipeChoice::Wipe, Some(WipeMode::Secure))),
        FirmwareMode::Uefi,
        None,
    );
    app.confirm_edition();
    app.confirm_tweaks();
    app.username = String::from("alice");
    app.password = String::from("secret");
    app.password_confirm = String::from("secret");
    app.confirm_account();
    assert_eq!(app.screen, Screen::Review);
    assert_eq!(app.wipe, Some((WipeChoice::Wipe, Some(WipeMode::Secure))));
    assert!(app.wipe_lines().join(" ").contains("Wipe method: Secure"));
    app.confirm_review();
    let Some(super::super::Outcome::Plan(plan, _)) = app.outcome else {
        panic!("expected a deploy plan");
    };
    assert_eq!(plan.wipe_mode, Some(WipeMode::Secure));
}

#[test]
fn leaving_a_predeclared_review_returns_to_the_account_screen() {
    let mut app = DeployApp::new(
        vec![pack()],
        vec![filled_disk()],
        editions(),
        Some(InteractionTier::Guided),
        Some((WipeChoice::Wipe, None)),
        FirmwareMode::Uefi,
        None,
    );
    app.confirm_disk();
    app.advance_layout();
    app.confirm_edition();
    app.confirm_tweaks();
    app.username = String::from("alice");
    app.password = String::from("secret");
    app.password_confirm = String::from("secret");
    app.confirm_account();
    assert_eq!(app.screen, Screen::Review);
    app.back();
    assert_eq!(app.screen, Screen::Account);
    let mut explicit = DeployApp::new(
        vec![pack()],
        vec![filled_disk()],
        editions(),
        Some(InteractionTier::Guided),
        Some((WipeChoice::Wipe, Some(WipeMode::Secure))),
        FirmwareMode::Uefi,
        None,
    );
    explicit.confirm_disk();
    explicit.advance_layout();
    explicit.confirm_edition();
    explicit.confirm_tweaks();
    explicit.username = String::from("alice");
    explicit.password = String::from("secret");
    explicit.password_confirm = String::from("secret");
    explicit.confirm_account();
    assert_eq!(explicit.screen, Screen::Review);
    explicit.back();
    assert_eq!(explicit.screen, Screen::Account);
    assert!(explicit.outcome.is_none());
    return;
}

#[test]
fn predeclared_preserve_is_reviewed_before_starting() {
    let mut app = DeployApp::new(
        vec![pack()],
        vec![filled_disk()],
        editions(),
        None,
        Some((WipeChoice::Preserve, None)),
        FirmwareMode::Uefi,
        None,
    );
    app.confirm_edition();
    app.confirm_tweaks();
    app.username = String::from("alice");
    app.password = String::from("secret");
    app.password_confirm = String::from("secret");
    app.confirm_account();
    assert_eq!(app.screen, Screen::Review);
    assert!(app.outcome.is_none());
    app.confirm_review();
    let Some(super::super::Outcome::Plan(plan, _)) = app.outcome else {
        panic!("expected a deploy plan");
    };
    assert_eq!(plan.wipe_choice, Some(WipeChoice::Preserve));
    assert_eq!(plan.wipe_mode, None);
}

#[test]
fn predeclared_preserve_skips_wipe_screen_in_guided() {
    let mut app = DeployApp::new(
        vec![pack()],
        vec![filled_disk()],
        editions(),
        Some(InteractionTier::Guided),
        Some((WipeChoice::Preserve, None)),
        FirmwareMode::Uefi,
        None,
    );
    assert_eq!(app.screen, Screen::Disk);
    app.confirm_disk();
    assert_eq!(app.screen, Screen::Edition);
    app.confirm_edition();
    app.confirm_tweaks();
    app.username = String::from("alice");
    app.password = String::from("secret");
    app.password_confirm = String::from("secret");
    app.confirm_account();
    assert_eq!(app.screen, Screen::Review);
    assert!(app.outcome.is_none());
}

#[test]
fn partitioned_unmounted_disk_forces_wipe_without_preserve() {
    let mut disk = empty_disk();
    disk.partitioned = true;
    let mut app = app_with(vec![disk], Some(InteractionTier::Guided));
    assert!(app.needs_wipe_step());
    let options = app.wipe_options();
    assert_eq!(
        options,
        vec![WipeOption::Fast, WipeOption::Secure, WipeOption::Cancel]
    );
    app.confirm_disk();
    assert_eq!(app.screen, Screen::Wipe);
    app.confirm_wipe();
    app.advance_layout();
    app.confirm_edition();
    app.confirm_tweaks();
    app.username = String::from("alice");
    app.password = String::from("secret");
    app.password_confirm = String::from("secret");
    app.confirm_account();
    assert_eq!(app.screen, Screen::Review);
}

#[test]
fn wipe_cursor_starts_on_preserve_when_there_is_something_to_keep() {
    let app = app_with(vec![filled_disk()], Some(InteractionTier::Guided));
    assert_eq!(
        app.wipe_options()[app.default_wipe_cursor()],
        WipeOption::Preserve
    );
    let app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    assert_eq!(
        app.wipe_options()[app.default_wipe_cursor()],
        WipeOption::Fast
    );
}

#[test]
fn locked_old_windows_offers_preserve_and_asks_for_the_key() {
    let mut disk = empty_disk();
    disk.partitioned = true;
    let number = disk.number;
    let mut app = app_with(vec![disk], Some(InteractionTier::Guided));
    assert!(!app.wipe_options().contains(&WipeOption::Preserve));
    app.old_installs.insert(
        number,
        OldInstall {
            locked_drive: Some(String::from("C:")),
            ..OldInstall::default()
        },
    );
    app.screen = Screen::Wipe;
    app.wipe_cursor = app.default_wipe_cursor();
    app.confirm_wipe();
    assert_eq!(app.screen, Screen::Unlock);
    for ch in "12q34567".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    assert_eq!(app.recovery_key_text(), "123456-7");
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.screen, Screen::Unlock);
    assert!(app.notice.is_some());
    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.screen, Screen::Wipe);
    assert!(app.recovery_key.is_empty());
    assert!(app.outcome.is_none());
}

#[test]
fn account_screen_suggests_the_old_username() {
    let disk = filled_disk();
    let number = disk.number;
    let mut app = app_with(vec![disk], Some(InteractionTier::Guided));
    app.old_installs.insert(
        number,
        OldInstall {
            username: Some(String::from("kate")),
            ..OldInstall::default()
        },
    );
    app.wipe = Some((WipeChoice::Preserve, None));
    app.confirm_tweaks();
    assert_eq!(app.username, "kate");
}

#[test]
fn image_path_is_carried_into_plan() {
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    app.image_path = Some(PathBuf::from(r"D:\sources\install.wim"));
    app.confirm_disk();
    app.set_layout_kind(LayoutKind::WholeDisk);
    app.advance_layout();
    app.confirm_edition();
    app.confirm_tweaks();
    app.username = String::from("alice");
    app.password = String::from("secret");
    app.password_confirm = String::from("secret");
    app.confirm_account();
    app.confirm_review();
    let Some(super::super::Outcome::Plan(plan, _)) = app.outcome else {
        panic!("expected a deploy plan");
    };
    assert_eq!(
        plan.image_path,
        Some(PathBuf::from(r"D:\sources\install.wim"))
    );
}

#[test]
fn layout_size_input_validates_and_rejects_bad_sizes() {
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    app.confirm_disk();
    app.set_layout_kind(LayoutKind::WithData);
    app.layout.c_size_text = String::from("10");
    app.advance_layout();
    assert!(app.layout.error.is_some());
    assert_eq!(app.screen, Screen::Layout);
    app.layout.c_size_text = String::from("200");
    app.advance_layout();
    assert!(app.layout.error.is_none());
    assert_eq!(app.screen, Screen::Edition);
    assert_eq!(app.layout.c_bytes, 200 * GIB);
}

#[test]
fn tweaks_screen_presets_and_validation_flow() {
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    app.confirm_disk();
    app.set_layout_kind(LayoutKind::WholeDisk);
    app.advance_layout();
    app.confirm_edition();
    app.handle_key(key(KeyCode::Char('1')));
    assert!(app.tweaks.selection.contains("telemetry"));
    app.handle_key(key(KeyCode::Char('3')));
    assert!(app.tweaks.selection.contains("error-reporting"));
    app.handle_key(key(KeyCode::Char('c')));
    assert!(app.tweaks.selection.is_empty());
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.screen, Screen::Account);
    app.handle_key(key(KeyCode::Char('a')));
    app.handle_key(key(KeyCode::Tab));
    app.handle_key(key(KeyCode::Char('p')));
    app.handle_key(key(KeyCode::Tab));
    app.handle_key(key(KeyCode::Char('q')));
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.screen, Screen::Account);
    assert!(app.notice.is_some());
    assert!(app.outcome.is_none());
    app.field = AccountField::Confirm;
    app.handle_key(key(KeyCode::Backspace));
    app.handle_key(key(KeyCode::Char('p')));
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.screen, Screen::Review);
    app.handle_key(key(KeyCode::Enter));
    assert!(matches!(app.outcome, Some(super::super::Outcome::Plan(..))));
}

#[test]
fn account_fields_cycle_and_submit_with_windows_defaults() {
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    app.screen = Screen::Account;
    assert_eq!(app.field, AccountField::Username);
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(app.field, AccountField::Password);
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(app.field, AccountField::Confirm);
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(app.field, AccountField::Locale);
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(app.field, AccountField::Keyboard);
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(app.field, AccountField::Encryption);
    app.handle_key(key(KeyCode::Char(' ')));
    assert_eq!(app.encryption, EncryptionMode::BitLocker);
    app.handle_key(key(KeyCode::Backspace));
    assert_eq!(app.encryption, EncryptionMode::Auto);
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(app.field, AccountField::Username);
    app.handle_key(key(KeyCode::BackTab));
    assert_eq!(app.field, AccountField::Encryption);
    app.handle_key(key(KeyCode::BackTab));
    assert_eq!(app.field, AccountField::Keyboard);
    app.handle_key(key(KeyCode::BackTab));
    assert_eq!(app.field, AccountField::Locale);
    app.handle_key(key(KeyCode::BackTab));
    assert_eq!(app.field, AccountField::Confirm);
    app.handle_key(key(KeyCode::BackTab));
    assert_eq!(app.field, AccountField::Password);
    app.handle_key(key(KeyCode::BackTab));
    assert_eq!(app.field, AccountField::Username);
    app.handle_key(key(KeyCode::Down));
    assert_eq!(app.field, AccountField::Password);
    app.handle_key(key(KeyCode::Up));
    assert_eq!(app.field, AccountField::Username);
    for ch in "alice".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    assert_eq!(app.username, "alice");
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.screen, Screen::Account);
    assert!(app.notice.is_some());
    assert!(app.outcome.is_none());
    app.handle_key(key(KeyCode::Tab));
    for ch in "secret".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    app.handle_key(key(KeyCode::Tab));
    for ch in "secret".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    app.handle_key(key(KeyCode::Enter));
    app.handle_key(key(KeyCode::Char('y')));
    let Some(super::super::Outcome::Plan(plan, _)) = app.outcome else {
        panic!("expected a deploy plan");
    };
    assert_eq!(plan.username, "alice");
    assert_eq!(plan.locale, None);
    assert_eq!(plan.keyboard, None);
    assert_eq!(plan.wipe_choice, None);
    assert_eq!(plan.wipe_mode, None);
}

#[test]
fn account_escape_returns_to_tweaks_and_text_fields_consume_keys() {
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    app.screen = Screen::Account;
    app.field = AccountField::Confirm;
    app.handle_key(key(KeyCode::Char('l')));
    app.handle_key(key(KeyCode::Char('k')));
    assert_eq!(app.password_confirm, "lk");
    app.screen = Screen::Tweaks;
    app.confirm_tweaks();
    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.screen, Screen::Tweaks);
}

fn account_app() -> DeployApp {
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    app.screen = Screen::Account;
    app.username = String::from("alice");
    app.password = String::from("secret");
    app.password_confirm = String::from("secret");
    return app;
}

#[test]
fn account_locale_and_keyboard_pickers_select_human_names_and_pair_ids() {
    let mut app = account_app();
    app.field = AccountField::Locale;
    app.handle_key(key(KeyCode::Enter));
    let picker = app.picker.as_ref().expect("locale picker opens");
    assert_eq!(picker.kind, PickerKind::Locale);
    assert_eq!(picker.query, "");
    assert_eq!(picker.matches.len(), intl::LOCALES.len());
    for ch in "german".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    let picker = app.picker.as_ref().expect("picker stays open");
    assert_eq!(picker.query, "german");
    assert_eq!(intl::LOCALES[picker.matches[0]].name, "German (Germany)");
    app.handle_key(key(KeyCode::Enter));
    assert!(app.picker.is_none());
    assert_eq!(app.field, AccountField::Keyboard);
    assert_eq!(app.locale_label(), "German (Germany)");
    assert_eq!(app.locale_choice().unwrap().tag, "de-DE");

    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.picker.as_ref().unwrap().kind, PickerKind::Keyboard);
    for ch in "us".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    let picker = app.picker.as_ref().expect("keyboard picker stays open");
    assert_eq!(intl::KEYBOARDS[picker.matches[0]].name, "US");
    app.handle_key(key(KeyCode::Enter));
    assert!(app.picker.is_none());
    assert_eq!(app.field, AccountField::Encryption);
    assert_eq!(app.keyboard_label(), "US");

    app.confirm_account();
    app.confirm_review();
    let Some(super::super::Outcome::Plan(plan, _)) = app.outcome else {
        panic!("expected a deploy plan");
    };
    assert_eq!(plan.locale.as_deref(), Some("de-DE"));
    assert_eq!(plan.keyboard.as_deref(), Some("0407:00000409"));
}

#[test]
fn account_picker_opens_from_typing_and_space_and_cancels_cleanly() {
    let mut app = account_app();
    app.field = AccountField::Locale;
    app.handle_key(key(KeyCode::Char('j')));
    assert_eq!(app.picker.as_ref().unwrap().kind, PickerKind::Locale);
    assert_eq!(app.picker.as_ref().unwrap().query, "j");
    for ch in "apanese".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    assert_eq!(
        intl::LOCALES[app.picker.as_ref().unwrap().matches[0]].name,
        "Japanese (Japan)"
    );
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.field, AccountField::Keyboard);
    assert_eq!(app.locale_choice().unwrap().tag, "ja-JP");

    app.handle_key(key(KeyCode::Char(' ')));
    assert_eq!(app.picker.as_ref().unwrap().kind, PickerKind::Keyboard);
    assert_eq!(app.picker.as_ref().unwrap().query, "");
    app.handle_key(key(KeyCode::Esc));
    assert!(app.picker.is_none());
    assert_eq!(app.field, AccountField::Keyboard);
    assert!(app.keyboard.is_empty());

    app.handle_key(key(KeyCode::Enter));
    for ch in "zzzz".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    assert!(app.picker.as_ref().unwrap().matches.is_empty());
    app.handle_key(key(KeyCode::Enter));
    assert!(app.picker.is_some());
    assert_eq!(app.field, AccountField::Keyboard);
    app.handle_key(key(KeyCode::Esc));
    assert!(app.picker.is_none());

    app.locale = Some(0);
    app.keyboard = vec![0];
    app.field = AccountField::Locale;
    app.handle_key(key(KeyCode::Backspace));
    assert_eq!(app.locale, None);
    app.field = AccountField::Keyboard;
    app.handle_key(key(KeyCode::Backspace));
    assert!(app.keyboard.is_empty());
}

#[test]
fn account_picker_supports_locale_only_and_keyboard_only_plans() {
    let mut app = account_app();
    app.field = AccountField::Locale;
    app.handle_key(key(KeyCode::Char('g')));
    for ch in "erman".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    app.handle_key(key(KeyCode::Enter));
    app.confirm_account();
    app.confirm_review();
    let Some(super::super::Outcome::Plan(plan, _)) = app.outcome else {
        panic!("expected a deploy plan");
    };
    assert_eq!(plan.locale.as_deref(), Some("de-DE"));
    assert_eq!(plan.keyboard, None);

    let mut app = account_app();
    app.field = AccountField::Keyboard;
    app.handle_key(key(KeyCode::Enter));
    for ch in "us".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.field, AccountField::Encryption);
    app.confirm_account();
    app.confirm_review();
    let Some(super::super::Outcome::Plan(plan, _)) = app.outcome else {
        panic!("expected a deploy plan");
    };
    assert_eq!(plan.locale, None);
    assert_eq!(plan.keyboard.as_deref(), Some("0409:00000409"));
}

#[test]
fn keyboard_picker_supports_multiple_layouts_in_selection_order() {
    let mut app = account_app();
    app.field = AccountField::Keyboard;
    app.handle_key(key(KeyCode::Enter));
    for ch in "us".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.field, AccountField::Encryption);
    assert_eq!(app.keyboard_label(), "US");

    app.field = AccountField::Keyboard;
    app.handle_key(key(KeyCode::Enter));
    for ch in "german".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(app.picker.as_ref().unwrap().selected.len(), 2);
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.keyboard_label(), "US, German");
    assert_eq!(app.keyboard.len(), 2);

    app.locale = Some(
        intl::LOCALES
            .iter()
            .position(|entry| entry.tag == "de-DE")
            .unwrap(),
    );
    app.confirm_account();
    app.confirm_review();
    let Some(super::super::Outcome::Plan(plan, _)) = app.outcome else {
        panic!("expected a deploy plan");
    };
    assert_eq!(plan.locale.as_deref(), Some("de-DE"));
    assert_eq!(
        plan.keyboard.as_deref(),
        Some("0407:00000409;0407:00000407")
    );

    let mut app = account_app();
    app.keyboard = vec![
        intl::KEYBOARDS
            .iter()
            .position(|entry| entry.name == "US")
            .unwrap(),
        intl::KEYBOARDS
            .iter()
            .position(|entry| entry.name == "German")
            .unwrap(),
    ];
    app.field = AccountField::Keyboard;
    app.handle_key(key(KeyCode::Enter));
    for ch in "german".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    app.handle_key(key(KeyCode::Tab));
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.keyboard_label(), "US");
    app.confirm_account();
    app.confirm_review();
    let Some(super::super::Outcome::Plan(plan, _)) = app.outcome else {
        panic!("expected a deploy plan");
    };
    assert_eq!(plan.keyboard.as_deref(), Some("0409:00000409"));
}

#[test]
fn picker_query_does_not_trigger_global_shortcuts() {
    let mut app = account_app();
    app.field = AccountField::Locale;
    app.handle_key(key(KeyCode::Char('i')));
    for ch in "IL?t".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    let picker = app.picker.as_ref().expect("picker stays open");
    assert_eq!(picker.query, "iIL?t");
    app.handle_key(key(KeyCode::Char(' ')));
    assert_eq!(app.picker.as_ref().unwrap().query, "iIL?t ");
    assert!(!app.about_forced);
    assert!(app.modal.is_none());
    app.handle_key(key(KeyCode::Esc));
    assert!(app.picker.is_none());
    assert_eq!(app.field, AccountField::Locale);
}

#[test]
fn bios_firmware_blocks_and_shell_tier_opens_a_console() {
    let blocked = DeployApp::new(
        vec![pack()],
        vec![empty_disk()],
        editions(),
        None,
        None,
        FirmwareMode::Bios,
        None,
    );
    assert_eq!(blocked.screen, Screen::FirmwareBlocked);
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Shell));
    assert_eq!(app.screen, Screen::Shell);
    app.handle_key(key(KeyCode::Enter));
    assert!(app.shell_requested);
    assert!(app.outcome.is_none());
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Auto));
    app.cycle_tier();
    assert_eq!(app.tier, InteractionTier::Guided);
    assert_eq!(app.screen, Screen::Disk);
    app.cycle_tier();
    assert_eq!(app.tier, InteractionTier::Shell);
    assert_eq!(app.screen, Screen::Shell);
    app.cycle_tier();
    assert_eq!(app.tier, InteractionTier::Auto);
    assert_eq!(app.screen, Screen::Edition);
}

#[test]
fn wipe_cancel_outcome_and_data_only_options() {
    let mut data_only = empty_disk();
    data_only.volumes.push(Volume {
        drive: String::from("D:"),
        label: String::from("Data"),
        filesystem: String::from("NTFS"),
        windows: false,
    });
    let app = DeployApp::new(
        vec![pack()],
        vec![data_only],
        editions(),
        Some(InteractionTier::Guided),
        None,
        FirmwareMode::Uefi,
        None,
    );
    assert_eq!(app.wipe_options().len(), 3);
    let mut app = app_with(vec![filled_disk()], Some(InteractionTier::Guided));
    app.screen = Screen::Wipe;
    app.wipe_cursor = app.wipe_options().len() - 1;
    app.confirm_wipe();
    assert!(matches!(
        app.outcome,
        Some(super::super::Outcome::Cancelled)
    ));
    assert!(app.should_quit);
}

#[test]
fn guided_disk_picker_defaults_to_obvious_disk_and_refuses_usb() {
    let usb = Disk {
        number: 0,
        model: String::from("Ventoy USB"),
        size_bytes: 64 * GIB,
        bus: Bus::Usb,
        removable: true,
        partitioned: false,
        volumes: Vec::new(),
    };
    let internal = Disk {
        number: 1,
        model: String::from("Internal NVMe"),
        size_bytes: 500 * GIB,
        bus: Bus::Nvme,
        removable: false,
        partitioned: false,
        volumes: Vec::new(),
    };
    let mut app = app_with(vec![usb, internal], Some(InteractionTier::Guided));
    assert_eq!(app.disk_cursor, 1);
    app.disk_cursor = 0;
    app.confirm_disk();
    assert_eq!(app.screen, Screen::Disk);
    assert!(app.notice.is_some());
    app.disk_cursor = 1;
    app.confirm_disk();
    assert_eq!(app.screen, Screen::Layout);
}

#[test]
fn missing_image_editions_block_plan() {
    let mut app = DeployApp::new(
        vec![pack()],
        vec![empty_disk()],
        Vec::new(),
        Some(InteractionTier::Guided),
        None,
        FirmwareMode::Uefi,
        None,
    );
    app.confirm_disk();
    app.set_layout_kind(LayoutKind::WholeDisk);
    app.advance_layout();
    assert_eq!(app.screen, Screen::Tweaks);
    app.confirm_tweaks();
    app.username = String::from("alice");
    app.password = String::from("secret");
    app.password_confirm = String::from("secret");
    app.confirm_account();
    assert_eq!(app.screen, Screen::Account);
    assert!(app.outcome.is_none());
    assert!(app.notice.is_some());
}

#[test]
fn edition_build_gates_deploy_tweak_selection() {
    let pack: Pack = toml::from_str(
        r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

[[tweak]]
id = "win10-only"
name = "Win10 only"
group = "Data"
desc = "d"
preset = "min"
os = "10"

[[tweak]]
id = "win11-only"
name = "Win11 only"
group = "Data"
desc = "d"
preset = "min"
os = "11"
"#,
    )
    .unwrap();
    let editions = vec![Edition {
        index: 1,
        name: String::from("Windows 11 Pro"),
        edition_id: String::from("Professional"),
        display_name: String::from("Windows 11 Pro"),
        description: String::new(),
        build: Some(Build {
            number: 26300,
            ubr: 9457,
        }),
        language: None,
    }];
    let mut app = DeployApp::new(
        vec![pack],
        vec![empty_disk()],
        editions,
        Some(InteractionTier::Auto),
        None,
        FirmwareMode::Uefi,
        None,
    );
    assert_eq!(app.screen, Screen::Tweaks);
    assert_eq!(app.tweaks.os, Some(Os::Win11));
    assert_eq!(
        app.tweaks.build,
        Some(Build {
            number: 26300,
            ubr: 9457
        })
    );
    app.tweaks.apply_preset(Tier::Min);
    assert!(app.tweaks.selection.contains("win11-only"));
    assert!(!app.tweaks.selection.contains("win10-only"));
    app.tweaks.selection = Selection::new();
    app.tweaks.toggle_all();
    assert_eq!(app.tweaks.selection.ids(), vec![String::from("win11-only")]);
    app.tweaks.selection = Selection::new();
    app.tweaks.cursor = 1;
    app.handle_key(key(KeyCode::Char(' ')));
    assert!(app.tweaks.selection.is_empty());
    assert!(app.notice.is_some());
}

#[test]
fn toggle_tweak_swaps_conflicting_selection() {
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
    let mut app = DeployApp::new(
        vec![pack],
        vec![empty_disk()],
        editions(),
        Some(InteractionTier::Guided),
        None,
        FirmwareMode::Uefi,
        None,
    );
    app.screen = Screen::Tweaks;
    app.tweaks
        .selection
        .select_tweak("taskbar-search-icon", true);
    app.tweaks.cursor = 1;
    app.handle_key(key(KeyCode::Char(' ')));
    assert_eq!(
        app.tweaks.selection.ids(),
        vec![String::from("taskbar-search-box")]
    );
    assert_eq!(
        app.notice.as_deref(),
        Some("Selected taskbar-search-box and turned off taskbar-search-icon.")
    );
    app.handle_key(key(KeyCode::Char(' ')));
    assert!(app.tweaks.selection.is_empty());
    assert!(app.notice.is_none());
}

#[test]
fn confirm_tweaks_rejects_conflicting_selection() {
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
    let mut app = DeployApp::new(
        vec![pack],
        vec![empty_disk()],
        editions(),
        Some(InteractionTier::Guided),
        None,
        FirmwareMode::Uefi,
        None,
    );
    app.screen = Screen::Tweaks;
    app.tweaks
        .selection
        .select_tweak("taskbar-search-box", true);
    app.tweaks
        .selection
        .select_tweak("taskbar-search-icon", true);
    app.confirm_tweaks();
    assert_eq!(app.screen, Screen::Tweaks);
    assert_eq!(
        app.notice.as_deref(),
        Some("taskbar-search-box conflicts with taskbar-search-icon. Turn one of them off.")
    );
    app.tweaks
        .selection
        .select_tweak("taskbar-search-icon", false);
    app.confirm_tweaks();
    assert_eq!(app.screen, Screen::Account);
    assert!(app.notice.is_none());
}

#[test]
fn history_tiers_step_down_and_auto_skips() {
    let mut app = app_with(vec![empty_disk()], None);
    assert_eq!(app.screen, Screen::Edition);
    app.cycle_tier();
    assert_eq!(app.screen, Screen::Disk);
    app.cycle_tier();
    assert_eq!(app.screen, Screen::Shell);
    app.cycle_tier();
    assert_eq!(app.screen, Screen::Edition);
}

#[test]
fn about_and_help_keys_toggle_and_scroll() {
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    assert!(!app.about_forced);
    app.handle_key(key(KeyCode::Char('i')));
    assert!(app.about_forced);
    app.handle_key(key(KeyCode::Char('i')));
    assert!(!app.about_forced);
    let ctrl_e = KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL);
    let ctrl_y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    app.handle_key(ctrl_e);
    app.handle_key(ctrl_e);
    assert_eq!(app.about_scroll, 2);
    app.handle_key(ctrl_y);
    assert_eq!(app.about_scroll, 1);
    app.handle_key(key(KeyCode::Char('I')));
    assert_eq!(app.modal, Some(DeployModal::FullAbout));
    app.handle_key(key(KeyCode::Char('j')));
    assert_eq!(app.about_full_scroll, 1);
    app.handle_key(key(KeyCode::PageDown));
    assert_eq!(app.about_full_scroll, 11);
    app.handle_key(key(KeyCode::PageUp));
    assert_eq!(app.about_full_scroll, 1);
    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.modal, None);
    app.handle_key(key(KeyCode::Char('?')));
    assert_eq!(app.modal, Some(DeployModal::Help));
    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.modal, None);
    app.handle_key(key(KeyCode::Char('L')));
    assert_eq!(app.modal, Some(DeployModal::FullLog));
    app.handle_key(key(KeyCode::Char('k')));
    assert_eq!(app.log_scroll, 1);
    app.handle_key(key(KeyCode::Char('j')));
    assert_eq!(app.log_scroll, 0);
    app.handle_key(key(KeyCode::Char('l')));
    assert_eq!(app.log_x, 1);
    app.handle_key(key(KeyCode::Char('h')));
    assert_eq!(app.log_x, 0);
    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.modal, None);
}

#[test]
fn about_and_help_keys_do_not_steal_text_entry() {
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    app.screen = Screen::Account;
    for ch in ['i', 'I', 'L', '?', 't'] {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    assert_eq!(app.username, "iIL?t");
    assert!(!app.about_forced);
    assert_eq!(app.modal, None);
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    app.screen = Screen::Layout;
    app.set_layout_kind(LayoutKind::WithData);
    app.layout.c_size_text.clear();
    app.handle_key(key(KeyCode::Char('i')));
    app.handle_key(key(KeyCode::Char('?')));
    assert_eq!(app.layout.c_size_text, "i");
    assert!(!app.about_forced);
    assert_eq!(app.modal, Some(DeployModal::Help));
}

#[test]
fn ticks_only_advance_while_something_animates() {
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    let tick = app.tick;
    app.advance_ticks(1);
    assert_eq!(app.tick, tick);
    app.marquee_active = true;
    app.advance_ticks(2);
    assert_eq!(app.tick, tick + 2);
}

#[test]
fn help_covers_deploy_keys() {
    let text = help_lines()
        .into_iter()
        .map(|(keys, _)| keys)
        .collect::<Vec<_>>()
        .join(" ");
    for key in [
        "↑↓",
        "←→ / Tab",
        "[ / ]",
        "Space",
        "a / A",
        "c / 0",
        "1 / 2 / 3",
        "I",
        "i",
        "L",
        "Ctrl+e / Ctrl+y",
        "?",
        "Ctrl+c",
        "Enter",
        "Esc",
        "t",
        "q",
        "d",
        "y / n",
        "s",
        "gg / G",
        "n / N",
        "Badges",
        "Tab / Shift+Tab",
        "Enter / Space",
        "Typing",
        "Tab",
        "Delete",
        "Fast / Secure / Preserve",
    ] {
        assert!(text.contains(key), "missing {key}");
    }
}

fn type_credentials(app: &mut DeployApp) {
    app.username = String::from("alice");
    app.password = String::from("secret-value");
    app.password_confirm = String::from("secret-value");
}

fn ctrl(ch: char) -> KeyEvent {
    return KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL);
}

fn press(app: &mut DeployApp, keys: &str) {
    for ch in keys.chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
}

fn temp_choices(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("winforge-{name}-{}.toml", std::process::id()));
    let _ = std::fs::remove_file(&path);
    return path;
}

#[test]
fn empty_disk_is_reviewed_without_erase_wording() {
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    app.screen = Screen::Account;
    type_credentials(&mut app);
    app.confirm_account();
    assert_eq!(app.screen, Screen::Review);
    assert!(app.outcome.is_none());
    assert!(!app.erases());
    let text = app.review_lines().join("\n");
    for part in [
        "Disk 0: Test NVMe",
        "Existing content: empty.",
        "Windows C:",
        "Edition: Windows 11 Pro",
        "Tweaks: none",
        "Username: alice",
        "Region: Windows default",
        "Keyboard: Windows default",
        "Disk encryption: Automatic",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.to_lowercase().contains("erase"), "{text}");
    assert!(!text.contains("secret-value"), "{text}");
    press(&mut app, "n");
    assert_eq!(app.screen, Screen::Account);
    app.confirm_account();
    press(&mut app, "y");
    assert!(app.outcome.is_some());
}

#[test]
fn preserve_review_keeps_and_explains_defaults() {
    let mut app = app_with(vec![filled_disk()], Some(InteractionTier::Guided));
    app.tweaks.apply_preset(Tier::Min);
    app.confirm_disk();
    app.handle_key(key(KeyCode::Enter));
    app.confirm_edition();
    app.confirm_tweaks();
    type_credentials(&mut app);
    app.confirm_account();
    assert_eq!(app.screen, Screen::Review);
    assert!(!app.erases());
    let text = app.review_lines().join("\n");
    assert!(text.contains("Existing content: kept."), "{text}");
    assert!(text.contains("Partitions: kept as they are."), "{text}");
    assert!(text.contains("Tweaks: 1 (Minimal preset)"), "{text}");
    assert!(text.contains("Region: Same as before"), "{text}");
    assert!(!text.to_lowercase().contains("erase"), "{text}");
    escape_to(
        &mut app,
        &[
            Screen::Account,
            Screen::Tweaks,
            Screen::Edition,
            Screen::Wipe,
        ],
    );
    assert_eq!(app.wipe_options()[app.wipe_cursor], WipeOption::Preserve);
    assert!(app.outcome.is_none());
}

#[test]
fn erase_review_scrolls_with_vim_keys_and_goes_back() {
    let mut app = app_with(vec![filled_disk()], Some(InteractionTier::Guided));
    app.confirm_disk();
    press(&mut app, "gg");
    assert_eq!(app.wipe_cursor, 0);
    press(&mut app, "G");
    assert_eq!(app.wipe_cursor, app.wipe_options().len() - 1);
    press(&mut app, "ggj");
    app.handle_key(key(KeyCode::Enter));
    to_account(&mut app);
    type_credentials(&mut app);
    app.confirm_account();
    assert_eq!(app.screen, Screen::Review);
    assert!(app.erases());
    let text = app.review_lines().join("\n");
    assert!(text.contains("All data on this disk is erased."), "{text}");
    app.page = 8;
    app.handle_key(ctrl('d'));
    assert_eq!(app.confirm_scroll, 4);
    app.handle_key(ctrl('u'));
    assert_eq!(app.confirm_scroll, 0);
    press(&mut app, "G");
    assert_eq!(app.confirm_scroll, usize::MAX);
    press(&mut app, "gg");
    assert_eq!(app.confirm_scroll, 0);
    app.handle_key(ctrl('y'));
    assert!(app.outcome.is_none());
    press(&mut app, "n");
    assert_eq!(app.screen, Screen::Account);
    escape_to(
        &mut app,
        &[
            Screen::Tweaks,
            Screen::Edition,
            Screen::Layout,
            Screen::Wipe,
        ],
    );
    assert_eq!(app.wipe_cursor, 1);
}

#[test]
fn tweak_list_has_jumps_search_and_back() {
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    app.screen = Screen::Edition;
    app.confirm_edition();
    press(&mut app, "gg");
    assert_eq!(app.tweaks.cursor, 1);
    press(&mut app, "G");
    assert_eq!(app.tweaks.cursor, 2);
    press(&mut app, "gg/reporting");
    assert_eq!(app.tweaks.cursor, 2);
    app.handle_key(key(KeyCode::Enter));
    press(&mut app, "/off");
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.tweaks.cursor, 1);
    press(&mut app, "n");
    assert_eq!(app.tweaks.cursor, 2);
    press(&mut app, "N");
    assert_eq!(app.tweaks.cursor, 1);
    press(&mut app, "/qt");
    assert_eq!(app.tier, InteractionTier::Guided);
    assert!(!app.should_quit);
    app.handle_key(key(KeyCode::Esc));
    assert!(app.search.is_none());
    press(&mut app, "/off");
    app.handle_key(key(KeyCode::Enter));
    app.handle_key(key(KeyCode::Esc));
    assert!(app.search.is_none());
    assert_eq!(app.screen, Screen::Tweaks);
    press(&mut app, "h");
    assert_eq!(app.tweaks_focus, TweaksFocus::Categories);
    app.handle_key(key(KeyCode::Right));
    assert_eq!(app.tweaks_focus, TweaksFocus::List);
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(app.tweaks_focus, TweaksFocus::Categories);
    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.screen, Screen::Edition);
}

#[test]
fn saved_choices_round_trip_without_password_or_disk() {
    let path = temp_choices("round-trip");
    let mut app = app_with(vec![filled_disk()], Some(InteractionTier::Guided));
    app.choices_path = Some(path.clone());
    app.confirm_disk();
    choose(&mut app, WipeOption::Secure);
    app.set_layout_kind(LayoutKind::WithData);
    app.layout.c_size_text = String::from("200");
    app.advance_layout();
    app.edition_cursor = 0;
    app.confirm_edition();
    app.tweaks.apply_preset(Tier::Min);
    app.confirm_tweaks();
    type_credentials(&mut app);
    app.locale = Some(3);
    app.keyboard = vec![2, 0];
    app.encryption = EncryptionMode::None;
    app.confirm_account();
    press(&mut app, "s");
    assert!(app.outcome.is_none());
    assert_eq!(app.screen, Screen::Review);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("secret-value"), "{text}");
    assert!(!text.contains("password"), "{text}");
    assert!(!text.contains("disk_number"), "{text}");
    let mut fresh = app_with(vec![filled_disk()], Some(InteractionTier::Guided));
    fresh.choices_path = Some(path.clone());
    fresh.load_choices();
    assert_eq!(
        fresh.notice.as_deref(),
        Some("Choices loaded from the stick.")
    );
    assert_eq!(fresh.screen, Screen::Disk);
    assert!(fresh.outcome.is_none());
    assert!(fresh.wipe.is_none());
    assert_eq!(fresh.edition_index, 0);
    assert!(fresh.tweaks.selection.contains("telemetry"));
    assert_eq!(fresh.username, "alice");
    assert!(fresh.password.is_empty());
    assert_eq!(fresh.locale, Some(3));
    assert_eq!(fresh.keyboard, vec![2, 0]);
    assert_eq!(fresh.encryption, EncryptionMode::None);
    fresh.confirm_disk();
    assert_eq!(fresh.layout.kind, LayoutKind::WithData);
    assert_eq!(fresh.layout.c_bytes, 200 * GIB);
    assert_eq!(fresh.screen, Screen::Wipe);
    assert_eq!(fresh.wipe_options()[fresh.wipe_cursor], WipeOption::Secure);
    fresh.confirm_wipe();
    fresh.set_layout_kind(LayoutKind::WithData);
    assert_eq!(fresh.layout.c_bytes, 200 * GIB);
    fresh.advance_layout();
    fresh.confirm_edition();
    fresh.confirm_tweaks();
    fresh.password = String::from("x");
    fresh.password_confirm = String::from("x");
    fresh.confirm_account();
    assert_eq!(fresh.screen, Screen::Review);
    assert!(fresh.outcome.is_none());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn bad_saved_choices_only_show_a_notice() {
    let path = temp_choices("broken");
    std::fs::write(&path, "layout = [").unwrap();
    let mut app = app_with(vec![empty_disk()], None);
    app.choices_path = Some(path.clone());
    app.load_choices();
    assert!(app.notice.as_deref().unwrap().contains("can't be read"));
    assert_eq!(app.screen, Screen::Edition);
    assert!(app.outcome.is_none());
    std::fs::write(
        &path,
        "edition = \"Windows 95\"\ntweaks = [\"gone\", \"telemetry\"]\n",
    )
    .unwrap();
    app.notice = None;
    app.load_choices();
    let notice = app.notice.clone().unwrap();
    assert!(notice.contains("Windows 95"), "{notice}");
    assert!(notice.contains("Unknown tweaks ignored: 1."), "{notice}");
    assert_eq!(app.edition_index, 1);
    assert_eq!(app.tweaks.selection.ids(), vec![String::from("telemetry")]);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn bitlocker_is_skipped_without_tpm_or_on_home() {
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    app.tpm = false;
    app.screen = Screen::Account;
    app.field = AccountField::Encryption;
    press(&mut app, " ");
    assert_eq!(app.encryption, EncryptionMode::None);
    assert_eq!(
        app.notice.as_deref(),
        Some(crate::tui::deploy::plan::NO_TPM_NOTICE)
    );
    press(&mut app, " ");
    assert_eq!(app.encryption, EncryptionMode::Auto);
    app.tpm = true;
    app.edition_index = 0;
    press(&mut app, " ");
    assert_eq!(app.encryption, EncryptionMode::None);
    assert!(app.notice.as_deref().unwrap().contains("Home"));
    let path = temp_choices("tpm");
    std::fs::write(&path, "encryption = \"bitlocker\"\n").unwrap();
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    app.tpm = false;
    app.choices_path = Some(path.clone());
    app.load_choices();
    assert_eq!(app.encryption, EncryptionMode::Auto);
    assert!(app.notice.as_deref().unwrap().contains("no TPM"));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn saved_keep_other_disks_layout_still_loads() {
    let path = temp_choices("keep-disks");
    std::fs::write(&path, "layout = \"keep-other-disks\"\n").unwrap();
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    app.choices_path = Some(path.clone());
    app.load_choices();
    assert_eq!(app.layout.kind, LayoutKind::WholeDisk);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn equal_edition_names_keep_their_index() {
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Guided));
    assert_eq!(app.edition_title(1), "Windows 11 Pro");
    app.editions[0].display_name = String::from("Windows 11 Pro");
    assert_eq!(app.edition_title(1), "Windows 11 Pro (index 2)");
}

#[test]
fn returning_from_the_console_shows_fresh_disks() {
    let mut app = app_with(vec![empty_disk()], Some(InteractionTier::Shell));
    app.handle_key(key(KeyCode::Enter));
    assert!(app.shell_requested);
    app.return_from_shell(Some((vec![filled_disk()], BTreeMap::new())));
    assert_eq!(app.screen, Screen::Disk);
    assert_eq!(app.tier, InteractionTier::Guided);
    assert!(app.disks[0].has_windows());
}

fn kept_app(username: &str, encrypted: bool) -> DeployApp {
    let mut app = app_with(vec![filled_disk()], Some(InteractionTier::Guided));
    app.old_installs.insert(
        0,
        OldInstall {
            username: Some(String::from(username)),
            encrypted: Some(encrypted),
            ..OldInstall::default()
        },
    );
    return app;
}

fn choose(app: &mut DeployApp, option: WipeOption) {
    app.wipe_cursor = app
        .wipe_options()
        .iter()
        .position(|entry| *entry == option)
        .unwrap();
    app.handle_key(key(KeyCode::Enter));
}

fn to_account(app: &mut DeployApp) {
    if app.screen == Screen::Layout {
        app.handle_key(key(KeyCode::Enter));
    }
    app.handle_key(key(KeyCode::Enter));
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.screen, Screen::Account);
}

fn escape_to(app: &mut DeployApp, screens: &[Screen]) {
    for screen in screens {
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.screen, *screen);
    }
}

#[test]
fn preserve_skips_layout_and_goes_back_the_same_way() {
    let mut app = kept_app("kate", false);
    app.confirm_disk();
    assert_eq!(app.screen, Screen::Wipe);
    choose(&mut app, WipeOption::Preserve);
    assert_eq!(app.screen, Screen::Edition);
    to_account(&mut app);
    assert_eq!(app.username, "kate");
    assert_eq!(app.field, AccountField::Password);
    assert_eq!(app.locale_label(), "Same as before");
    assert_eq!(app.keyboard_label(), "Same as before");
    assert_eq!(app.encryption_outcome(), Some("(stays off)"));
    press(&mut app, "pw");
    app.handle_key(key(KeyCode::Tab));
    press(&mut app, "pw");
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.screen, Screen::Review);
    let text = app.review_lines().join("\n");
    assert!(
        text.contains(crate::tui::deploy::plan::WINDOWS_OLD_NOTE),
        "{text}"
    );
    assert!(
        text.contains("Disk encryption: Automatic (stays off)"),
        "{text}"
    );
    escape_to(
        &mut app,
        &[
            Screen::Account,
            Screen::Tweaks,
            Screen::Edition,
            Screen::Wipe,
            Screen::Disk,
        ],
    );
}

#[test]
fn erase_goes_through_layout_and_back_the_same_way() {
    let mut app = kept_app("kate", true);
    app.confirm_disk();
    choose(&mut app, WipeOption::Secure);
    assert_eq!(app.screen, Screen::Layout);
    to_account(&mut app);
    assert!(app.username.is_empty());
    assert_eq!(app.field, AccountField::Username);
    assert_eq!(app.locale_label(), "Windows default");
    assert_eq!(app.encryption_outcome(), Some("(off)"));
    escape_to(
        &mut app,
        &[
            Screen::Tweaks,
            Screen::Edition,
            Screen::Layout,
            Screen::Wipe,
        ],
    );
    assert_eq!(app.wipe_options()[app.wipe_cursor], WipeOption::Secure);
    escape_to(&mut app, &[Screen::Disk]);
}

#[test]
fn prefill_follows_the_choice_but_keeps_typed_values() {
    let mut app = kept_app("kate", true);
    app.confirm_disk();
    choose(&mut app, WipeOption::Preserve);
    to_account(&mut app);
    assert_eq!(app.username, "kate");
    assert_eq!(app.encryption_outcome(), Some("(stays on)"));
    escape_to(&mut app, &[Screen::Tweaks, Screen::Edition, Screen::Wipe]);
    choose(&mut app, WipeOption::Fast);
    to_account(&mut app);
    assert!(app.username.is_empty());
    press(&mut app, "bob");
    escape_to(
        &mut app,
        &[
            Screen::Tweaks,
            Screen::Edition,
            Screen::Layout,
            Screen::Wipe,
        ],
    );
    choose(&mut app, WipeOption::Preserve);
    to_account(&mut app);
    assert_eq!(app.username, "bob");
    assert_eq!(app.field, AccountField::Password);
}

#[test]
fn another_disk_recomputes_the_prefill() {
    let mut second = filled_disk();
    second.number = 1;
    let mut app = app_with(vec![filled_disk(), second], Some(InteractionTier::Guided));
    for (number, name) in [(0, "kate"), (1, "liam")] {
        app.old_installs.insert(
            number,
            OldInstall {
                username: Some(String::from(name)),
                ..OldInstall::default()
            },
        );
    }
    app.disk_cursor = 0;
    app.confirm_disk();
    choose(&mut app, WipeOption::Preserve);
    to_account(&mut app);
    assert_eq!(app.username, "kate");
    escape_to(
        &mut app,
        &[Screen::Tweaks, Screen::Edition, Screen::Wipe, Screen::Disk],
    );
    press(&mut app, "j");
    app.handle_key(key(KeyCode::Enter));
    choose(&mut app, WipeOption::Preserve);
    to_account(&mut app);
    assert_eq!(app.username, "liam");
}

#[test]
fn unlocking_prefills_the_account_and_skips_back_over_the_key() {
    let mut locked = empty_disk();
    locked.partitioned = true;
    locked.volumes.push(Volume {
        drive: String::from("C:"),
        label: String::new(),
        filesystem: String::new(),
        windows: false,
    });
    let mut app = app_with(vec![locked], Some(InteractionTier::Guided));
    app.old_installs.insert(
        0,
        OldInstall {
            locked_drive: Some(String::from("C:")),
            encrypted: Some(true),
            ..OldInstall::default()
        },
    );
    assert_eq!(app.contents(&app.disks[0]), "locked by BitLocker C:");
    app.confirm_disk();
    choose(&mut app, WipeOption::Preserve);
    assert_eq!(app.screen, Screen::Unlock);
    let open = BTreeMap::from([(
        0,
        OldInstall {
            username: Some(String::from("kate")),
            encrypted: Some(true),
            ..OldInstall::default()
        },
    )]);
    app.unlocked("C:", &[filled_disk()], open);
    assert_eq!(app.screen, Screen::Edition);
    assert!(app.preserves());
    to_account(&mut app);
    assert_eq!(app.username, "kate");
    assert_eq!(app.field, AccountField::Password);
    escape_to(
        &mut app,
        &[Screen::Tweaks, Screen::Edition, Screen::Wipe, Screen::Disk],
    );
}

#[test]
fn auto_mode_asks_about_old_data_first() {
    let mut app = app_with(vec![filled_disk()], Some(InteractionTier::Auto));
    assert_eq!(app.screen, Screen::Wipe);
    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.screen, Screen::Wipe);
    assert!(app.notice.is_some());
    choose(&mut app, WipeOption::Fast);
    assert_eq!(app.screen, Screen::Edition);
    escape_to(&mut app, &[Screen::Wipe]);
}

#[test]
fn leftover_windows_old_can_still_be_kept() {
    let mut disk = filled_disk();
    disk.volumes[0].windows = false;
    let mut app = app_with(vec![disk], Some(InteractionTier::Guided));
    app.set_old_installs(BTreeMap::from([(
        0,
        OldInstall {
            leftover: true,
            ..OldInstall::default()
        },
    )]));
    app.confirm_disk();
    assert_eq!(app.wipe_options()[app.wipe_cursor], WipeOption::Preserve);
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.screen, Screen::Edition);
    assert!(app.preserves());
}

use std::io::{self};
use std::path::PathBuf;
use std::process::ExitCode;

use super::*;
use crate::catalog;
use crate::cli::console::{aborted, confirm_answer, prompt_with};
use crate::cli::gate::journal_gate;
use crate::cli::install::{
    DeployOverrides, apply_deploy_flags, apply_deploy_overrides, cancelled_deploy_exit,
};
use crate::cli::tweaks::{Mode, collect_targets};
use crate::deploy;
use crate::executor;
use crate::tui;

fn args(list: &[&str]) -> Vec<String> {
    return list.iter().map(|item| (*item).to_owned()).collect();
}

#[test]
fn os_filtered_ids_are_skipped_but_unknown_ids_fail() {
    let all = catalog::all_packs();
    let mut filtered = all.clone();
    for pack in &mut filtered {
        pack.tweak.retain(|tweak| tweak.id != "explorer-3d-objects");
    }
    let cli = parse_args(&args(&[
        "--select",
        "context-menu-new",
        "explorer-3d-objects",
        "--apply",
    ]))
    .unwrap();
    let selection = resolve_selection(&filtered, &all, &cli).unwrap();
    assert_eq!(selection.ids(), vec![String::from("context-menu-new")]);
    let cli = parse_args(&args(&[
        "--select",
        "context-menu-new",
        "no-such-tweak",
        "--apply",
    ]))
    .unwrap();
    assert!(resolve_selection(&filtered, &all, &cli).is_err());
}

#[test]
fn jobs_defaults_to_the_pool_size() {
    let cli = parse_args(&args(&["--select", "x", "--apply"])).unwrap();
    assert_eq!(cli.jobs, executor::DEFAULT_JOBS);
}

#[test]
fn jobs_flag_is_parsed() {
    let cli = parse_args(&args(&["--select", "x", "--apply", "--jobs", "1"])).unwrap();
    assert_eq!(cli.jobs, 1);
    let cli = parse_args(&args(&["--jobs", "7", "--select", "x", "--reset"])).unwrap();
    assert_eq!(cli.jobs, 7);
}

#[test]
fn jobs_flag_rejects_bad_values() {
    assert!(parse_args(&args(&["--select", "x", "--apply", "--jobs"])).is_err());
    assert!(parse_args(&args(&["--select", "x", "--apply", "--jobs", "0"])).is_err());
    assert!(parse_args(&args(&["--select", "x", "--apply", "--jobs", "-1"])).is_err());
    assert!(parse_args(&args(&["--select", "x", "--apply", "--jobs", "two"])).is_err());
}

#[test]
fn corrupt_journal_stops_the_cli_before_any_work() {
    let path =
        std::env::temp_dir().join(format!("winforge-cli-journal-{}.json", std::process::id()));
    std::fs::write(&path, b"not a journal").unwrap();
    let message = journal_gate(&path).expect("corrupt journal must be reported");
    assert!(message.contains("corrupt"), "{message}");
    assert!(message.contains(&path.display().to_string()), "{message}");
    let _ = std::fs::remove_file(&path);
    assert!(journal_gate(&path).is_none());
}

#[test]
fn solo_flags_name_the_extra_argument() {
    assert_eq!(solo_extra(&args(&["--list", "--yes"])), Some("--yes"));
    assert_eq!(solo_extra(&args(&["--dump", "--yes"])), Some("--yes"));
    assert_eq!(solo_extra(&args(&["--winget-repair", "x"])), Some("x"));
    assert_eq!(solo_extra(&args(&["--list"])), None);
    assert_eq!(solo_extra(&args(&["--apply"])), None);
}

#[test]
fn confirmation_handles_answers_and_eof() {
    assert!(!confirm_answer(None));
    assert!(!confirm_answer(Some("")));
    assert!(!confirm_answer(Some("n")));
    assert!(!confirm_answer(Some("no")));
    assert!(confirm_answer(Some("y")));
    assert!(confirm_answer(Some("YES")));
    let mut empty = io::Cursor::new("");
    assert_eq!(prompt_with("q", &mut empty), None);
    let mut line = io::Cursor::new("n\n");
    assert_eq!(prompt_with("q", &mut line), Some(String::from("n")));
}

#[test]
fn aborted_confirmation_exits_failure() {
    assert_eq!(aborted(), ExitCode::FAILURE);
    assert!(!confirm_answer(
        prompt_with("q", &mut io::Cursor::new("")).as_deref()
    ));
    let apply = parse_args(&args(&["--select", "ceip", "--apply"])).unwrap();
    let reset = parse_args(&args(&["--select", "ceip", "--reset"])).unwrap();
    assert!(matches!(apply.mode, Mode::Apply));
    assert!(matches!(reset.mode, Mode::Reset));
    for answer in [None, Some("n\n"), Some("\n")] {
        let mut reader = io::Cursor::new(answer.unwrap_or(""));
        let confirmed = confirm_answer(prompt_with("q", &mut reader).as_deref());
        assert!(!confirmed);
        assert_eq!(aborted(), ExitCode::FAILURE);
    }
}

#[test]
fn targets_follow_catalog_order() {
    let packs = catalog::packs();
    let ids = packs
        .iter()
        .flat_map(|pack| pack.tweak.iter().map(|tweak| tweak.id.clone()))
        .collect::<Vec<String>>();
    let targets = collect_targets(&packs, &ids);
    let mut expected = 0usize;
    for (pack_index, pack) in packs.iter().enumerate() {
        for (tweak_index, _) in pack.tweak.iter().enumerate() {
            let target = targets[expected];
            assert_eq!(target.pack, pack_index);
            assert_eq!(target.tweak, tweak_index);
            expected += 1;
        }
    }
    assert_eq!(expected, targets.len());
}

#[test]
fn winpe_cancelled_deploy_fails_instead_of_exiting_success() {
    assert_eq!(cancelled_deploy_exit(true), ExitCode::FAILURE);
    assert_eq!(cancelled_deploy_exit(false), ExitCode::SUCCESS);
    return;
}

#[test]
fn bitlocker_overrides_require_bitlocker_config() {
    let overrides = DeployOverrides {
        bitlocker_pin: Some(String::from("123456")),
        bitlocker_screen: true,
        ..DeployOverrides::default()
    };
    assert!(overrides.has_bitlocker_options());
    let mut options = deploy::driver::DriverOptions::default();
    let err = apply_deploy_overrides(&mut options, &overrides).unwrap_err();
    assert!(err.contains("need encryption = \"bitlocker\""), "{err}");
    let mut configured = deploy::driver::DriverOptions {
        encryption: deploy::config::EncryptionMode::BitLocker,
        ..deploy::driver::DriverOptions::default()
    };
    apply_deploy_overrides(&mut configured, &overrides).unwrap();
    assert_eq!(configured.bitlocker_pin.as_deref(), Some("123456"));
    assert!(configured.bitlocker_export.show_on_screen);
    let mut clean = deploy::driver::DriverOptions::default();
    apply_deploy_overrides(&mut clean, &DeployOverrides::default()).unwrap();
    assert!(!DeployOverrides::default().has_bitlocker_options());
    return;
}

#[test]
fn deploy_flags_override_config_wipe_and_tier() {
    let disk = deploy::disks::Disk {
        number: 0,
        model: String::from("Disk"),
        size_bytes: 64 * 1024 * 1024 * 1024,
        bus: deploy::disks::Bus::Nvme,
        removable: false,
        partitioned: false,
        volumes: Vec::new(),
    };
    let layout = deploy::layout::Layout::WholeDisk;
    let partition_plan = deploy::layout::plan(disk.size_bytes, &layout).unwrap();
    let mut plan = deploy::plan::DeployPlan {
        tier: deploy::plan::InteractionTier::Auto,
        disk_number: 0,
        disk_model: disk.model.clone(),
        disk_bytes: disk.size_bytes,
        layout,
        partition_plan,
        image_path: Some(PathBuf::from(r"D:\sources\install.wim")),
        edition_index: 1,
        edition_name: String::from("Windows 11 Pro"),
        target_os: None,
        target_build: None,
        tweak_ids: Vec::new(),
        username: String::from("alice"),
        password: String::from("secret"),
        wipe_choice: Some(deploy::plan::WipeChoice::Wipe),
        wipe_mode: Some(deploy::config::WipeMode::Fast),
        locale: None,
        keyboard: None,
    };
    let mut options = deploy::driver::DriverOptions {
        wipe_mode: Some(deploy::config::WipeMode::Fast),
        ..deploy::driver::DriverOptions::default()
    };
    let mut flags = tui::deploy::Flags {
        force_winpe: false,
        tier: Some(deploy::plan::InteractionTier::Guided),
        image: None,
        wipe: Some(deploy::plan::WipeChoice::Wipe),
        wipe_mode: None,
    };
    apply_deploy_flags(&mut plan, &mut options, &flags);
    assert_eq!(plan.tier, deploy::plan::InteractionTier::Guided);
    assert_eq!(plan.wipe_choice, Some(deploy::plan::WipeChoice::Wipe));
    assert_eq!(plan.wipe_mode, None);
    assert_eq!(options.wipe_mode, None);
    flags.wipe = Some(deploy::plan::WipeChoice::Preserve);
    apply_deploy_flags(&mut plan, &mut options, &flags);
    assert_eq!(plan.wipe_choice, Some(deploy::plan::WipeChoice::Preserve));
    assert_eq!(plan.wipe_mode, None);
    flags.wipe = None;
    flags.wipe_mode = Some(deploy::config::WipeMode::Secure);
    apply_deploy_flags(&mut plan, &mut options, &flags);
    assert_eq!(plan.wipe_choice, Some(deploy::plan::WipeChoice::Wipe));
    assert_eq!(plan.wipe_mode, Some(deploy::config::WipeMode::Secure));
    assert_eq!(options.wipe_mode, Some(deploy::config::WipeMode::Secure));
    return;
}

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::catalog;
use crate::cli::console::report_error;
use crate::cli::gate::{gate_cli, require_admin};
use crate::deploy;
use crate::schema::Build;
use crate::sys;
use crate::tui;

pub(super) fn deploy_dispatch(args: &[String]) -> Option<ExitCode> {
    if args.first().map(String::as_str) == Some("--prepare-usb") {
        return Some(run_prepare_usb(&args[1..]));
    }
    let mut rest: Vec<String> = args.to_vec();
    let subcommand = rest.first().map(String::as_str) == Some("deploy");
    if subcommand {
        rest.remove(0);
    }
    let (from_config, overrides, filtered) = match parse_deploy_args(&rest) {
        Ok(parsed) => parsed,
        Err(code) => return Some(code),
    };
    let flags = match tui::deploy::parse_flags(&filtered) {
        Ok(flags) => flags,
        Err(message) => {
            report_error(&message);
            return Some(ExitCode::from(2));
        }
    };
    let explicit = subcommand || from_config.is_some() || flags.is_some();
    if !explicit {
        if !args.is_empty() {
            return None;
        }
        let detection = deploy::detect::detect_environment();
        if !tui::deploy::should_enter_deploy(None, detection) {
            return None;
        }
        return Some(run_deploy_tui(&tui::deploy::Flags::default(), &overrides));
    }
    if flags.is_none()
        && let Some(extra) = filtered.first()
    {
        report_error(&format!("Unknown deploy option '{extra}'."));
        return Some(ExitCode::from(2));
    }
    if let Some(path) = from_config {
        return Some(run_deploy_from_config(&path, flags.as_ref(), &overrides));
    }
    return Some(run_deploy_tui(&flags.unwrap_or_default(), &overrides));
}

fn parse_deploy_args(
    rest: &[String],
) -> Result<(Option<PathBuf>, DeployOverrides, Vec<String>), ExitCode> {
    let mut from_config: Option<PathBuf> = None;
    let mut overrides = DeployOverrides::default();
    let mut filtered: Vec<String> = Vec::with_capacity(rest.len());
    let mut index = 0usize;
    while index < rest.len() {
        match rest[index].as_str() {
            "--from-config" => {
                let value =
                    deploy_value(rest, index, "--from-config needs a TOML config file path.")?;
                from_config = Some(PathBuf::from(value));
                index += 2;
            }
            "--drivers" => {
                let value =
                    deploy_value(rest, index, "--drivers needs a folder or .inf file path.")?;
                overrides.drivers.push(value.to_owned());
                index += 2;
            }
            "--bitlocker-export" => {
                let value = deploy_value(
                    rest,
                    index,
                    "--bitlocker-export needs a file path on the USB stick, such as winforge-bitlocker-recovery.txt.",
                )?;
                overrides.bitlocker_export = Some(value.to_owned());
                index += 2;
            }
            "--bitlocker-screen" => {
                overrides.bitlocker_screen = true;
                index += 1;
            }
            "--bitlocker-pin" => {
                let value =
                    deploy_value(rest, index, "--bitlocker-pin needs a 6 to 20 digit PIN.")?;
                sys::register_secret(value);
                overrides.bitlocker_pin = Some(value.to_owned());
                index += 2;
            }
            "--carry-recovery-password" => {
                let value = deploy_value(
                    rest,
                    index,
                    "--carry-recovery-password needs 8 groups of 6 digits separated by dashes, each divisible by 11 and below 720896.",
                )?;
                sys::register_secret(value);
                overrides.carry_recovery_password = Some(value.to_owned());
                index += 2;
            }
            "--carry-recovery-key" => {
                let value =
                    deploy_value(rest, index, "--carry-recovery-key needs a .bek file path.")?;
                overrides.carry_recovery_key = Some(value.to_owned());
                index += 2;
            }
            _ => {
                filtered.push(rest[index].clone());
                index += 1;
            }
        }
    }
    return Ok((from_config, overrides, filtered));
}

fn deploy_value<'a>(rest: &'a [String], index: usize, missing: &str) -> Result<&'a str, ExitCode> {
    let Some(value) = rest.get(index + 1) else {
        report_error(missing);
        return Err(ExitCode::from(2));
    };
    return Ok(value.as_str());
}

const BITLOCKER_OPTIONS_ERROR: &str =
    "BitLocker options need encryption = \"bitlocker\" in --from-config.";

#[derive(Default)]
pub(super) struct DeployOverrides {
    pub(super) drivers: Vec<String>,
    pub(super) bitlocker_export: Option<String>,
    pub(super) bitlocker_screen: bool,
    pub(super) bitlocker_pin: Option<String>,
    pub(super) carry_recovery_password: Option<String>,
    pub(super) carry_recovery_key: Option<String>,
}

impl DeployOverrides {
    pub(super) fn has_bitlocker_options(&self) -> bool {
        return self.bitlocker_export.is_some()
            || self.bitlocker_screen
            || self.bitlocker_pin.is_some();
    }
}

pub(super) fn apply_deploy_overrides(
    options: &mut deploy::driver::DriverOptions,
    overrides: &DeployOverrides,
) -> Result<(), String> {
    options.reboot = true;
    options
        .driver_paths
        .extend(overrides.drivers.iter().cloned());
    if let Some(path) = &overrides.bitlocker_export {
        options.bitlocker_export.file_path = Some(path.clone());
        options.bitlocker_export.volume_guid = None;
        options.bitlocker_export.volume_label = None;
    }
    if overrides.bitlocker_screen {
        options.bitlocker_export.show_on_screen = true;
    }
    if let Some(pin) = &overrides.bitlocker_pin {
        sys::register_secret(pin);
        options.bitlocker_pin = Some(pin.clone());
    }
    if let Some(password) = &overrides.carry_recovery_password {
        sys::register_secret(password);
        options.carry_unlock = Some(deploy::carry::BitLockerKey::RecoveryPassword(
            password.clone(),
        ));
    }
    if let Some(path) = &overrides.carry_recovery_key {
        options.carry_unlock = Some(deploy::carry::BitLockerKey::RecoveryKeyFile(path.clone()));
    }
    if options.encryption != deploy::config::EncryptionMode::BitLocker
        && overrides.has_bitlocker_options()
    {
        return Err(String::from(BITLOCKER_OPTIONS_ERROR));
    }
    return Ok(());
}

fn run_prepare_usb(args: &[String]) -> ExitCode {
    if let Some(code) = gate_cli() {
        return code;
    }
    let options = match deploy::prepare::parse_args(args) {
        Ok(options) => options,
        Err(message) => {
            report_error(&message);
            return ExitCode::from(2);
        }
    };
    return match deploy::prepare::execute(&options) {
        Ok(report) => {
            if options.capture && !sys::is_admin() && !report.wifi_captured {
                let message = tui::WIFI_NOT_ELEVATED;
                log::warn!(target: "main", "{message}");
                eprintln!("winforge: {message}");
            }
            for line in &report.lines {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(message) => {
            report_error(&message);
            ExitCode::FAILURE
        }
    };
}

fn run_deploy_tui(flags: &tui::deploy::Flags, overrides: &DeployOverrides) -> ExitCode {
    if overrides.has_bitlocker_options() {
        report_error(BITLOCKER_OPTIONS_ERROR);
        return ExitCode::from(2);
    }
    if let Some(code) = gate_cli() {
        return code;
    }
    if let Some(code) = require_admin("Installing Windows needs administrator rights.") {
        return code;
    }
    let winpe = deploy::backend::is_winpe();
    return match tui::deploy::run(flags) {
        Ok(tui::deploy::Outcome::Plan(plan, encryption)) => {
            let mut options = deploy::driver::DriverOptions {
                reboot: true,
                encryption,
                ..deploy::driver::DriverOptions::default()
            };
            options.disk_bus = deploy::disks::DiskSource::list(&deploy::disks::SystemDisks)
                .ok()
                .and_then(|disks| {
                    disks
                        .into_iter()
                        .find(|disk| disk.number == plan.disk_number)
                        .map(|disk| disk.bus)
                });
            if let Err(message) = apply_deploy_overrides(&mut options, overrides) {
                report_error(&message);
                return ExitCode::from(2);
            }
            run_deploy_driver(&plan, &options)
        }
        Ok(tui::deploy::Outcome::Cancelled) => {
            if winpe {
                report_error("Deploy was cancelled in WinPE. Nothing was changed.");
            }
            cancelled_deploy_exit(winpe)
        }
        Err(message) => {
            report_error(&message);
            ExitCode::FAILURE
        }
    };
}

pub(super) fn cancelled_deploy_exit(winpe: bool) -> ExitCode {
    if winpe {
        return ExitCode::FAILURE;
    }
    return ExitCode::SUCCESS;
}

fn run_deploy_driver(
    plan: &deploy::plan::DeployPlan,
    options: &deploy::driver::DriverOptions,
) -> ExitCode {
    return match deploy::driver::execute(plan, options, &mut deploy::backend::RealBackend) {
        Ok(report) => {
            let offline_count = report.offline_ids.len();
            let logon_count = report.logon_ids.len();
            let offline_noun = if offline_count == 1 {
                "tweak"
            } else {
                "tweaks"
            };
            let offline_verb = if offline_count == 1 { "was" } else { "were" };
            let logon_noun = if logon_count == 1 { "tweak" } else { "tweaks" };
            let logon_tail = if logon_count == 1 {
                format!("{logon_count} {logon_noun}")
            } else {
                format!("all {logon_count} {logon_noun}")
            };
            println!(
                "winforge: Windows is installed. {offline_count} {offline_noun} {offline_verb} applied during install and {logon_tail} will be applied again at first sign-in. Log: {}",
                report.log_path
            );
            ExitCode::SUCCESS
        }
        Err(message) => {
            report_error(&message);
            ExitCode::FAILURE
        }
    };
}

fn run_deploy_from_config(
    path: &Path,
    flags: Option<&tui::deploy::Flags>,
    overrides: &DeployOverrides,
) -> ExitCode {
    if let Some(code) = gate_cli() {
        return code;
    }
    if let Some(code) = require_admin("Installing Windows needs administrator rights.") {
        return code;
    }
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            report_error(&format!("Can't read config {}: {err}.", path.display()));
            return ExitCode::FAILURE;
        }
    };
    let mut config = match deploy::config::load_config(&text) {
        Ok(config) => config,
        Err(message) => {
            report_error(&message);
            return ExitCode::from(2);
        }
    };
    sys::register_secret(&config.credentials.password);
    if let Some(wifi) = &config.wifi
        && let Some(password) = &wifi.password
    {
        sys::register_secret(password);
    }
    if let Some(bitlocker) = &config.bitlocker
        && let Some(pin) = &bitlocker.pin
    {
        sys::register_secret(pin);
    }
    let Some(image_path) = flags.and_then(|flags| flags.image.clone()) else {
        report_error("--from-config needs --image <path to install.wim or install.esd>.");
        return ExitCode::from(2);
    };
    let target_build = match resolve_config_edition(&mut config, &image_path) {
        Ok(build) => build,
        Err(message) => {
            report_error(&message);
            return ExitCode::FAILURE;
        }
    };
    let disks = match deploy::disks::DiskSource::list(&deploy::disks::SystemDisks) {
        Ok(disks) => disks,
        Err(message) => {
            report_error(&message);
            return ExitCode::FAILURE;
        }
    };
    let tweak_ids = match &config.tweaks {
        Some(selection) => {
            match deploy::offline_tweaks::resolve_tweak_selection(&catalog::all_packs(), selection)
            {
                Ok(ids) => ids,
                Err(message) => {
                    report_error(&message);
                    return ExitCode::FAILURE;
                }
            }
        }
        None => Vec::new(),
    };
    let plan = match deploy::config::plan_from_config(
        &config,
        &disks,
        Some(image_path),
        tweak_ids,
        target_build,
    ) {
        Ok(plan) => plan,
        Err(message) => {
            report_error(&message);
            return ExitCode::FAILURE;
        }
    };
    let mut options = match deploy::config::options_from_config(&config, &disks) {
        Ok(options) => options,
        Err(message) => {
            report_error(&message);
            return ExitCode::FAILURE;
        }
    };
    let mut plan = plan;
    if let Some(flags) = flags {
        apply_deploy_flags(&mut plan, &mut options, flags);
    }
    if let Err(message) = apply_deploy_overrides(&mut options, overrides) {
        report_error(&message);
        return ExitCode::from(2);
    }
    if plan.username.is_empty() && plan.wipe_choice != Some(deploy::plan::WipeChoice::Preserve) {
        report_error("credentials.username is missing from the deploy config.");
        return ExitCode::from(2);
    }
    return run_deploy_driver(&plan, &options);
}

pub(super) fn apply_deploy_flags(
    plan: &mut deploy::plan::DeployPlan,
    options: &mut deploy::driver::DriverOptions,
    flags: &tui::deploy::Flags,
) {
    if let Some(tier) = flags.tier {
        plan.tier = tier;
    }
    if let Some(choice) = flags.wipe {
        plan.wipe_choice = Some(choice);
        plan.wipe_mode = None;
        options.wipe_mode = None;
    }
    if let Some(mode) = flags.wipe_mode {
        plan.wipe_choice = Some(deploy::plan::WipeChoice::Wipe);
        plan.wipe_mode = Some(mode);
        options.wipe_mode = Some(mode);
    }
}

fn resolve_config_edition(
    config: &mut deploy::config::DeployConfig,
    image_path: &Path,
) -> Result<Option<Build>, String> {
    let editions = deploy::editions::read_editions(image_path)?;
    if editions.is_empty() {
        return Err(format!(
            "No Windows editions were found in {}.",
            image_path.display()
        ));
    }
    if let Some(index) = config.edition.index
        && !editions.iter().any(|edition| edition.index == index)
    {
        return Err(format!(
            "Edition index {index} was not found in {}. Check edition.index in the config.",
            image_path.display()
        ));
    }
    if config.edition.index.is_none() || config.edition.name.is_none() {
        if let Some(index) = config.edition.index {
            if config.edition.name.is_none()
                && let Some(edition) = editions.iter().find(|edition| edition.index == index)
            {
                config.edition.name = Some(edition_label(edition));
            }
        } else if let Some(name) = config.edition.name.as_deref() {
            let found = editions.iter().find(|edition| {
                edition.name.eq_ignore_ascii_case(name.trim())
                    || edition.display_name.eq_ignore_ascii_case(name.trim())
                    || edition.edition_id.eq_ignore_ascii_case(name.trim())
            });
            let Some(edition) = found else {
                return Err(format!(
                    "Edition '{name}' was not found in {}. Check edition.name or edition.index in the config.",
                    image_path.display()
                ));
            };
            config.edition.index = Some(edition.index);
        } else {
            let index = deploy::editions::default_edition_index(&editions);
            let Some(edition) = editions.get(index) else {
                return Err(String::from(
                    "No default Windows edition was found in the install image.",
                ));
            };
            config.edition.index = Some(edition.index);
            config.edition.name = Some(edition_label(edition));
        }
        if config.edition.name.is_none()
            && let Some(index) = config.edition.index
        {
            config.edition.name = Some(format!("Edition {index}"));
        }
    }
    let build = config
        .edition
        .index
        .and_then(|index| editions.iter().find(|edition| edition.index == index))
        .and_then(|edition| edition.build);
    return Ok(build);
}

fn edition_label(edition: &deploy::editions::Edition) -> String {
    if !edition.display_name.is_empty() {
        return edition.display_name.clone();
    }
    return edition.name.clone();
}

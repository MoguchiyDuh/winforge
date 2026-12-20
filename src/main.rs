#[cfg(not(windows))]
compile_error!("winforge targets Windows only");

mod action;
mod catalog;
pub mod deploy;
mod elevation;
mod engine;
mod executor;
pub mod journal;
#[path = "../shared/logger.rs"]
mod logger;
mod mas;
pub mod offline;
mod schema;
mod select;
mod status;
mod sys;
mod tui;
mod unattend;
#[cfg(test)]
mod validate;
mod winget;

use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use crate::action::Status;
use crate::schema::{Build, Pack, Preset};
use crate::select::{Selection, Tier};

const MIN_BUILD: u32 = 17763;

const USAGE: &str = "\
Windows tweak, debloat and install tool

Usage:
  winforge                          open the tweak screen
  winforge --dump                   print the built-in tweak list as JSON
  winforge --list                   list tweaks and whether they are applied
  winforge --select <name>... [--preset <mode>] (--apply | --reset) [--yes]
  winforge --winget-repair          install or repair WinGet only, no apps
  winforge --prepare-usb <drive> [--iso <path-or-dir>] [--drivers <dir>] [--capture] [--scrub]

Names:
  <tweak-id>       one tweak
  <pack-id>:all    every tweak in one category
  all              every tweak in every category

Options:
  --select <name>...  tweaks and categories to use; repeatable
  --preset <mode>     min | std | max; adds every matching tweak (one-way ones too)
  --apply             apply the selection
  --reset             reset the selection to Windows defaults
  --yes               skip confirmation
  --jobs <n>          run tweaks on n parallel workers (default 4; 1 = one at a time)
  --verbose           include debug command and tool output in the log
  --dump              print the built-in tweak list as JSON
  --list              list tweaks and whether they are applied
  --winget-repair     install or repair WinGet (needs internet); installs no apps
  --help              show this help

Install Windows from a USB stick (deploy):
  winforge deploy [--winpe] [--tier auto|guided|shell] [--image <path>]
                  [--wipe preserve|wipe|quick|overwrite|secure-erase]
  --tier <mode>                    setup mode: auto | guided | shell
  --image <path>                   install.wim or install.esd
  --wipe <mode>                    wipe = media default; legacy aliases zero-fill, crypto-erase
  winforge --from-config <toml> --image <path> [deploy options]
  --drivers <dir>                  add .inf drivers to the install image
  --bitlocker-export <path>        save the recovery password to a file on the USB stick (relative path)
  --bitlocker-screen               show the recovery password on screen
  --bitlocker-pin <digits>         set a TPM startup PIN (6 to 20 digits; default TPM only)
  --carry-reown                    give your old Windows.old files to the new user
  --carry-recovery-password <48 digits>  unlock a BitLocker-locked disk that holds your old files
  --carry-recovery-key <path>      unlock a BitLocker-locked disk with a .bek file
  --prepare-usb <drive> [--iso <path-or-dir>] [--drivers <dir>] [--capture] [--scrub]

One-way tweaks can never be undone. Applying one prints a warning first.
";

enum Mode {
    Apply,
    Reset,
}

struct Cli {
    specs: Vec<String>,
    preset: Option<Tier>,
    mode: Mode,
    yes: bool,
    jobs: usize,
}

fn report_error(message: &str) {
    let text = sys::redact(message);
    eprintln!("winforge: {text}");
    log::error!(target: "main", "{text}");
}

fn main() -> ExitCode {
    sys::cleanup_stale_err_logs();
    sys::init_log(std::env::args().skip(1).any(|arg| arg == "--verbose"));
    log::info!(
        target: "main",
        "winforge start v{} pid {}",
        env!("CARGO_PKG_VERSION"),
        std::process::id()
    );
    if let Err(message) = sys::claim_instance() {
        report_error(&message);
        maybe_wait();
        return ExitCode::FAILURE;
    }
    let code = run();
    sys::shutdown_hosts();
    if code == ExitCode::SUCCESS {
        log::info!(target: "main", "winforge exit ok");
    } else {
        log::error!(target: "main", "winforge exit failure");
    }
    if code != ExitCode::SUCCESS
        && !deploy::backend::is_winpe()
        && let Some(path) = sys::log_file_path()
    {
        eprintln!("winforge: Log: {}", path.display());
    }
    return code;
}

fn run() -> ExitCode {
    let (mut args, origin) = split_origin(std::env::args().skip(1).collect());
    args.retain(|arg| arg != "--verbose");
    sys::set_origin_sid(origin);
    if args.iter().any(|arg| arg == "--help") {
        let _ = write!(
            io::stdout(),
            "winforge {}\n{USAGE}",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }
    if let Some(extra) = solo_extra(&args) {
        report_error(&format!("Unknown argument '{extra}'."));
        let _ = write!(io::stderr(), "\n{USAGE}");
        return ExitCode::from(2);
    }
    if let Some(code) = deploy_dispatch(&args) {
        return code;
    }
    if args.len() == 1 && args[0] == "--dump" {
        return cmd_dump();
    }
    if args.is_empty() {
        return run_tui();
    }
    if args.len() == 1 && args[0] == "--list" {
        if let Some(code) = gate_cli() {
            return code;
        }
        if !sys::is_admin() {
            let message = "Not running as administrator. Some statuses may show as unknown.";
            log::warn!(target: "main", "{message}");
            eprintln!("winforge: {message}");
        }
        return cmd_list();
    }
    if args.len() == 1 && args[0] == "--winget-repair" {
        if let Some(code) = gate_cli() {
            return code;
        }
        if let Some(code) = require_admin(
            "--winget-repair needs administrator rights. Run it from an elevated console.",
        ) {
            return code;
        }
        return cmd_winget_repair();
    }
    let cli = match parse_args(&args) {
        Ok(cli) => cli,
        Err(message) => {
            report_error(&message);
            let _ = write!(io::stderr(), "\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let packs = catalog::packs();
    let selection = match resolve_selection(&packs, &catalog::all_packs(), &cli) {
        Ok(selection) => selection,
        Err(message) => {
            report_error(&message);
            return ExitCode::from(2);
        }
    };
    if let Some(code) = gate_cli() {
        return code;
    }
    return execute(&packs, &selection, &cli);
}

fn solo_extra(args: &[String]) -> Option<&str> {
    let first = args.first()?.as_str();
    if !matches!(first, "--dump" | "--list" | "--winget-repair") {
        return None;
    }
    if args.len() <= 1 {
        return None;
    }
    return Some(args[1].as_str());
}

fn split_origin(raw: Vec<String>) -> (Vec<String>, Option<String>) {
    let mut args = Vec::with_capacity(raw.len());
    let mut origin = None;
    let mut iter = raw.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--origin-sid" {
            origin = iter.next();
            continue;
        }
        args.push(arg);
    }
    return (args, origin);
}

fn cmd_winget_repair() -> ExitCode {
    sys::enable_vt();
    println!("{}", dim("winforge: Installing or repairing WinGet (needs internet)…"));
    match winget::repair() {
        Ok(text) => {
            println!("{}", ok(&format!("winforge: {text}")));
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            log::error!(target: "main", "WinGet repair failed: {message}");
            println!("{}", err(&format!("winforge: {message}")));
            for line in sys::log_tail(40) {
                println!("  {}", dim(&line));
            }
            return ExitCode::FAILURE;
        }
    }
}

fn parse_args(args: &[String]) -> Result<Cli, String> {
    let mut specs: Vec<String> = Vec::new();
    let mut preset: Option<Tier> = None;
    let mut mode: Option<Mode> = None;
    let mut yes = false;
    let mut jobs = executor::DEFAULT_JOBS;
    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "--select" => {
                if mode.is_some() {
                    return Err(String::from("--select must come before --apply or --reset."));
                }
                index += 1;
                let mut taken = 0usize;
                while index < args.len() && !args[index].starts_with("--") {
                    specs.push(args[index].clone());
                    taken += 1;
                    index += 1;
                }
                if taken == 0 {
                    return Err(String::from("--select needs at least one tweak or category name."));
                }
            }
            "--preset" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err(String::from("--preset needs min, std or max."));
                };
                preset = Some(match value.as_str() {
                    "min" => Tier::Min,
                    "std" => Tier::Std,
                    "max" => Tier::Max,
                    other => {
                        return Err(format!(
                            "Unknown preset '{other}'. Use min, std or max."
                        ));
                    }
                });
                index += 1;
            }
            "--jobs" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err(String::from("--jobs needs a worker count of 1 or more."));
                };
                jobs = match value.parse::<usize>() {
                    Ok(count) if count >= 1 => count,
                    _ => {
                        return Err(format!(
                            "Invalid --jobs value '{value}'. Use 1 or more."
                        ));
                    }
                };
                index += 1;
            }
            "--apply" | "--reset" => {
                if mode.is_some() {
                    return Err(String::from("Use either --apply or --reset, not both."));
                }
                mode = Some(if arg == "--apply" {
                    Mode::Apply
                } else {
                    Mode::Reset
                });
                index += 1;
            }
            "--yes" => {
                yes = true;
                index += 1;
            }
            other => return Err(format!("Unknown argument '{other}'.")),
        }
    }
    let Some(mode) = mode else {
        return Err(String::from("Nothing to do. Pass --apply or --reset."));
    };
    return Ok(Cli {
        specs,
        preset,
        mode,
        yes,
        jobs,
    });
}

fn skip_unavailable(spec: &str) {
    let message = format!("Skipping '{spec}': it isn't available on this Windows version.");
    log::warn!(target: "main", "{message}");
    eprintln!("winforge: {message}");
    return;
}

fn resolve_selection(packs: &[Pack], all: &[Pack], cli: &Cli) -> Result<Selection, String> {
    let mut selection = Selection::new();
    for spec in &cli.specs {
        if spec == "all" {
            selection.select_all(packs, true);
            continue;
        }
        if let Some(category) = spec.strip_suffix(":all") {
            if packs.iter().any(|pack| pack.meta.id == category) {
                selection.select_category(packs, category, true);
                continue;
            }
            if all.iter().any(|pack| pack.meta.id == category) {
                skip_unavailable(spec);
                continue;
            }
            return Err(format!("Unknown tweak or category '{spec}'."));
        }
        if packs
            .iter()
            .any(|pack| pack.tweak.iter().any(|tweak| &tweak.id == spec))
        {
            selection.select_tweak(spec, true);
            continue;
        }
        if all
            .iter()
            .any(|pack| pack.tweak.iter().any(|tweak| &tweak.id == spec))
        {
            skip_unavailable(spec);
            continue;
        }
        return Err(format!("Unknown tweak or category '{spec}'."));
    }
    if let Some(tier) = cli.preset {
        selection.apply_preset(packs, tier, false);
    }
    if let Some((first, second)) = select::selected_conflicts(packs, &selection).first() {
        return Err(format!(
            "'{first}' and '{second}' conflict. Select only one of them."
        ));
    }
    return Ok(selection);
}

fn execute(packs: &[Pack], selection: &Selection, cli: &Cli) -> ExitCode {
    sys::enable_vt();
    if selection.is_empty() {
        println!("winforge: Nothing selected.");
        return ExitCode::SUCCESS;
    }
    let admin = sys::is_admin();
    let os = sys::current_os();
    let build = sys::current_build();
    let mut runnable = Selection::new();
    let mut skipped: Vec<String> = Vec::new();
    for id in selection.ids() {
        if !admin
            && select::find_tweak(packs, &id)
                .is_some_and(|tweak| tweak.needs_admin(os, build))
        {
            skipped.push(id);
            continue;
        }
        runnable.select_tweak(&id, true);
    }
    for id in &skipped {
        let message = format!("Skipping '{id}': it needs administrator rights.");
        log::warn!(target: "main", "{message}");
        eprintln!("winforge: {message}");
    }
    if runnable.is_empty() {
        print_skipped_summary(skipped.len());
        return ExitCode::FAILURE;
    }
    if journal_gate(&journal_path_for_run()).is_some() {
        return ExitCode::FAILURE;
    }
    let ids = runnable.ids();
    let apply = match cli.mode {
        Mode::Apply => true,
        Mode::Reset => false,
    };
    let oneway = selection_hits_oneway(packs, &runnable);
    if cli.yes {
        if apply && oneway {
            println!(
                "{}",
                err("Warning: the selection includes one-way tweaks. They can't be undone.")
            );
        }
    } else {
        let noun = if ids.len() == 1 { "tweak" } else { "tweaks" };
        let question = match (apply, oneway) {
            (true, true) => format!(
                "Apply {} {noun}? This can't be undone.",
                ids.len()
            ),
            (true, false) => format!("Apply {} {noun}?", ids.len()),
            (false, _) => format!("Reset {} {noun} to default?", ids.len()),
        };
        if !confirm(&question) {
            return aborted();
        }
    }
    let targets = collect_targets(packs, &ids);
    if targets.is_empty() {
        if !skipped.is_empty() {
            print_skipped_summary(skipped.len());
        }
        return ExitCode::SUCCESS;
    }
    let mode = match cli.mode {
        Mode::Apply => executor::Mode::Apply,
        Mode::Reset => executor::Mode::Reset,
    };
    let options = executor::Options {
        jobs: cli.jobs,
        post: Arc::new(executor::Refresh),
        ..executor::Options::default()
    };
    let run = match executor::run(packs, &targets, mode, options) {
        Ok(run) => run,
        Err(message) => {
            let message = sys::redact(&message);
            log::error!(target: "main", "Executor failed: {message}");
            println!("{}", err(&format!("winforge: {message}")));
            if !skipped.is_empty() {
                print_skipped_summary(skipped.len());
            }
            return ExitCode::FAILURE;
        }
    };
    let report = run.summary.report();
    for pack in run.summary.packs() {
        print_report(
            &format!("winforge: {}", packs[pack].meta.id),
            &run.summary.pack_report(pack),
        );
    }
    for line in &run.post {
        if line.warn {
            println!("{}", warn(&line.text));
        } else {
            println!("{}", dim(&line.text));
        }
    }
    if !skipped.is_empty() {
        print_skipped_summary(skipped.len());
    }
    return if report.ok() && skipped.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    };
}

fn print_skipped_summary(count: usize) {
    let text = if count == 1 {
        String::from(
            "Skipped 1 tweak that needs administrator rights. Run winforge from an elevated console to apply it.",
        )
    } else {
        format!(
            "Skipped {count} tweaks that need administrator rights. Run winforge from an elevated console to apply them."
        )
    };
    log::warn!(target: "main", "{text}");
    eprintln!("winforge: {text}");
}

fn journal_path_for_run() -> PathBuf {
    if sys::is_admin() {
        return journal::default_path();
    }
    return journal::user_path();
}

fn journal_gate(path: &std::path::Path) -> Option<String> {
    let message = journal::Journal::open(path.to_path_buf()).err()?;
    log::error!(target: "main", "Undo information unavailable: {message}");
    println!("{}", err(&format!("winforge: {message}")));
    println!(
        "{}",
        dim("winforge: Move that file aside and run the command again.")
    );
    return Some(message);
}

fn collect_targets(packs: &[Pack], ids: &[String]) -> Vec<executor::Target> {
    let mut targets = Vec::new();
    for (pack_index, pack) in packs.iter().enumerate() {
        for (tweak_index, tweak) in pack.tweak.iter().enumerate() {
            if ids.iter().any(|id| id == &tweak.id) {
                targets.push(executor::Target {
                    pack: pack_index,
                    tweak: tweak_index,
                });
            }
        }
    }
    return targets;
}

fn selection_hits_oneway(packs: &[Pack], selection: &Selection) -> bool {
    for pack in packs {
        for tweak in &pack.tweak {
            if tweak.oneway() && selection.contains(&tweak.id) {
                return true;
            }
        }
    }
    return false;
}

fn cmd_list() -> ExitCode {
    sys::enable_vt();
    let packs = Arc::new(catalog::packs());
    if packs.is_empty() {
        report_error("No tweak packs are built into this copy of winforge.");
        return ExitCode::FAILURE;
    }
    let evaluator = Arc::new(status::RealEvaluator::new(Arc::clone(&packs)));
    let (service, events) = status::Service::start(evaluator);
    let generation = service.submit(status::order(&packs, None, &[]));
    let mut statuses: HashMap<(usize, usize), Status> = HashMap::new();
    while let Ok(message) = events.recv() {
        match message {
            status::StatusMsg::Evaluated { target, eval, .. } => {
                statuses.insert((target.pack, target.tweak), eval.status);
            }
            status::StatusMsg::Idle { generation: done }
                if done == generation
                    && service.generation() == generation
                    && service.pending() == 0 =>
            {
                break;
            }
            _ => {}
        }
    }
    drop(service);
    for (pack_index, pack) in packs.iter().enumerate() {
        println!("# {}  {}", pack.meta.id, pack.meta.title);
        for (tweak_index, tweak) in pack.tweak.iter().enumerate() {
            let status = statuses
                .get(&(pack_index, tweak_index))
                .copied()
                .unwrap_or_else(|| engine::single_status(pack, tweak_index));
            let letter = match status {
                Status::Applied | Status::Neutral => 'A',
                Status::Default => 'D',
                Status::Mixed => 'M',
                Status::Unknown => 'U',
                Status::Absent => 'X',
            };
            let preset = match tweak.preset {
                Preset::Min => "min",
                Preset::Std => "std",
                Preset::Max => "max",
                Preset::Manual => "manual",
            };
            println!("  [{letter}] {preset}  {}  {}", tweak.id, tweak.name);
        }
    }
    return ExitCode::SUCCESS;
}

fn run_tui() -> ExitCode {
    if let Some(code) = gate_tui() {
        return code;
    }
    let result = tui::run();
    sys::shutdown_hosts();
    return match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            report_error(&message);
            ExitCode::FAILURE
        }
    };
}

fn deploy_dispatch(args: &[String]) -> Option<ExitCode> {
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
        return Some(run_deploy_tui(
            &tui::deploy::Flags::default(),
            &overrides,
        ));
    }
    if let Some(path) = from_config {
        return Some(run_deploy_from_config(&path, flags.as_ref(), &overrides));
    }
    return Some(run_deploy_tui(
        &flags.unwrap_or_default(),
        &overrides,
    ));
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
                let value = deploy_value(
                    rest,
                    index,
                    "--bitlocker-pin needs a 6 to 20 digit PIN.",
                )?;
                sys::register_secret(value);
                overrides.bitlocker_pin = Some(value.to_owned());
                index += 2;
            }
            "--carry-reown" => {
                overrides.carry_reown = true;
                index += 1;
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
                let value = deploy_value(
                    rest,
                    index,
                    "--carry-recovery-key needs a .bek file path.",
                )?;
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

fn deploy_value<'a>(
    rest: &'a [String],
    index: usize,
    missing: &str,
) -> Result<&'a str, ExitCode> {
    let Some(value) = rest.get(index + 1) else {
        report_error(missing);
        return Err(ExitCode::from(2));
    };
    return Ok(value.as_str());
}

const BITLOCKER_OPTIONS_ERROR: &str =
    "BitLocker options need encryption = \"bitlocker\" in --from-config.";

#[derive(Default)]
struct DeployOverrides {
    drivers: Vec<String>,
    bitlocker_export: Option<String>,
    bitlocker_screen: bool,
    bitlocker_pin: Option<String>,
    carry_reown: bool,
    carry_recovery_password: Option<String>,
    carry_recovery_key: Option<String>,
}

impl DeployOverrides {
    fn has_bitlocker_options(&self) -> bool {
        return self.bitlocker_export.is_some()
            || self.bitlocker_screen
            || self.bitlocker_pin.is_some();
    }
}

fn apply_deploy_overrides(
    options: &mut deploy::driver::DriverOptions,
    overrides: &DeployOverrides,
) -> Result<(), String> {
    options.reboot = true;
    options.driver_paths.extend(overrides.drivers.iter().cloned());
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
    if overrides.carry_reown {
        options.carry_reown = true;
    }
    if let Some(password) = &overrides.carry_recovery_password {
        sys::register_secret(password);
        options.carry_unlock = Some(deploy::carry::BitLockerKey::RecoveryPassword(
            password.clone(),
        ));
    }
    if let Some(path) = &overrides.carry_recovery_key {
        options.carry_unlock = Some(deploy::carry::BitLockerKey::RecoveryKeyFile(
            path.clone(),
        ));
    }
    if options.encryption == deploy::config::EncryptionMode::None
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
                let message =
                    "Not running as administrator, so the Wi-Fi password was not captured.";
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

fn run_deploy_tui(
    flags: &tui::deploy::Flags,
    overrides: &DeployOverrides,
) -> ExitCode {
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
        Ok(tui::deploy::Outcome::Plan(plan)) => {
            let mut options = deploy::driver::DriverOptions {
                reboot: true,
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
        Ok(tui::deploy::Outcome::Shell) => {
            let message = tui::deploy::shell_stub()
                .err()
                .unwrap_or_else(|| String::from("The WinPE console isn't available yet."));
            report_error(&message);
            ExitCode::FAILURE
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

fn cancelled_deploy_exit(winpe: bool) -> ExitCode {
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
            let offline_noun = if offline_count == 1 { "tweak" } else { "tweaks" };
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
        Some(selection) => match deploy::offline_tweaks::resolve_tweak_selection(
            &catalog::all_packs(),
            selection,
        ) {
            Ok(ids) => ids,
            Err(message) => {
                report_error(&message);
                return ExitCode::FAILURE;
            }
        },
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
    return run_deploy_driver(&plan, &options);
}

fn apply_deploy_flags(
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

fn gate_build() -> Option<ExitCode> {
    let build = match sys::windows_build() {
        Ok(build) => build,
        Err(message) => {
            report_error(&message);
            maybe_wait();
            return Some(ExitCode::FAILURE);
        }
    };
    if build < MIN_BUILD {
        let message = format!(
            "Windows build {build} is too old. Build {MIN_BUILD} (1809) or newer is required."
        );
        log::error!(target: "main", "cli refused: {message}");
        println!("winforge: {message}");
        maybe_wait();
        return Some(ExitCode::from(1));
    }
    return None;
}

fn warn_foreign_user() {
    if let Some(warning) = sys::foreign_user_warning() {
        println!("{}", warn(&format!("winforge: {warning}")));
        log::warn!(target: "main", "{warning}");
    }
    return;
}

fn gate_tui() -> Option<ExitCode> {
    if let Some(code) = gate_build() {
        return Some(code);
    }
    if !sys::is_admin() {
        println!("winforge: Requesting administrator rights…");
        let mut relaunch = Vec::new();
        if let Some(sid) = sys::current_user_sid() {
            relaunch.push(String::from("--origin-sid"));
            relaunch.push(sid);
        }
        match sys::elevate(&relaunch) {
            Ok(()) => {
                log::info!(target: "main", "relaunched elevated");
                return Some(ExitCode::SUCCESS);
            }
            Err(message) => {
                println!("winforge: {message}");
                log::error!(target: "main", "Elevation failed: {message}");
                maybe_wait();
                return Some(ExitCode::FAILURE);
            }
        }
    }
    warn_foreign_user();
    return None;
}

fn gate_cli() -> Option<ExitCode> {
    if let Some(code) = gate_build() {
        return Some(code);
    }
    if sys::is_admin() {
        warn_foreign_user();
    }
    return None;
}

fn require_admin(message: &str) -> Option<ExitCode> {
    if sys::is_admin() {
        return None;
    }
    log::error!(target: "main", "cli refused: {message}");
    eprintln!("winforge: {message}");
    return Some(ExitCode::FAILURE);
}

fn maybe_wait() {
    if sys::stdin_is_console() {
        wait_enter();
    }
}

fn cmd_dump() -> ExitCode {
    let packs = catalog::packs();
    if packs.is_empty() {
        report_error("No tweak packs are built into this copy of winforge.");
        return ExitCode::FAILURE;
    }
    match serde_json::to_string_pretty(&packs) {
        Ok(text) => {
            println!("{text}");
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            report_error(&format!("Can't write the JSON dump: {err}."));
            return ExitCode::FAILURE;
        }
    }
}

fn print_report(label: &str, report: &engine::Report) {
    let line = format!(
        "{label}: {} done, {} skipped, {} failed",
        report.done, report.skipped, report.failed
    );
    if report.ok() {
        println!("{}", ok(&line));
    } else {
        println!("{}", err(&line));
    }
    for failure in &report.failures {
        println!("  {}", warn(&format!("Failed: {failure}")));
    }
}

fn ok(text: &str) -> String {
    return colored("32", text);
}

fn warn(text: &str) -> String {
    return colored("33", text);
}

fn err(text: &str) -> String {
    return colored("31", text);
}

fn dim(text: &str) -> String {
    return colored("90", text);
}

fn colored(code: &str, text: &str) -> String {
    return format!("\x1b[{code}m{text}\x1b[0m");
}

fn aborted() -> ExitCode {
    println!("winforge: Aborted.");
    return ExitCode::FAILURE;
}

fn prompt(text: &str) -> Option<String> {
    return prompt_with(text, &mut io::stdin().lock());
}

fn prompt_with<R: BufRead>(text: &str, reader: &mut R) -> Option<String> {
    print!("{text} ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    return match reader.read_line(&mut line) {
        Ok(0) => None,
        Ok(_) => Some(line.trim().to_string()),
        Err(_) => None,
    };
}

fn confirm(text: &str) -> bool {
    let answer = prompt(&format!("{text} [y/N]"));
    return confirm_answer(answer.as_deref());
}

fn confirm_answer(answer: Option<&str>) -> bool {
    let Some(answer) = answer else {
        return false;
    };
    return answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes");
}

fn wait_enter() {
    print!("Press Enter to exit… ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().lock().read_line(&mut line);
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let cli = parse_args(&args(&["--select", "context-menu-new", "no-such-tweak", "--apply"])).unwrap();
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
        let path = std::env::temp_dir().join(format!(
            "winforge-cli-journal-{}.json",
            std::process::id()
        ));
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
        assert!(!confirm_answer(prompt_with("q", &mut io::Cursor::new("")).as_deref()));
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
            wipe_mode: Some(deploy::config::WipeMode::Quick),
            locale: None,
            keyboard: None,
        };
        let mut options = deploy::driver::DriverOptions {
            wipe_mode: Some(deploy::config::WipeMode::Quick),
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
        flags.wipe_mode = Some(deploy::config::WipeMode::Overwrite);
        apply_deploy_flags(&mut plan, &mut options, &flags);
        assert_eq!(plan.wipe_choice, Some(deploy::plan::WipeChoice::Wipe));
        assert_eq!(plan.wipe_mode, Some(deploy::config::WipeMode::Overwrite));
        assert_eq!(options.wipe_mode, Some(deploy::config::WipeMode::Overwrite));
        return;
    }
}

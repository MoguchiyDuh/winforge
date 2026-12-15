#[cfg(not(windows))]
compile_error!("winforge targets Windows only");

mod action;
mod catalog;
pub mod deploy;
mod elevation;
mod engine;
mod executor;
pub mod journal;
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
use crate::schema::{Pack, Preset};
use crate::select::{Selection, Tier};

const MIN_BUILD: u32 = 17763;

const USAGE: &str = "\
windows tweak engine

usage:
  winforge                          interactive mode
  winforge --dump                   print the embedded pack catalog as JSON
  winforge --list                   list packs, tweaks and their status
  winforge --select <spec>... [--preset <tier>] (--apply | --reset) [--yes]
  winforge --winget-repair          install or repair winget only, no apps
  winforge --prepare-usb <drive> [--iso <path-or-dir>] [--drivers <dir>] [--capture] [--scrub]

specs:
  <tweak-id>       act on one tweak
  <pack-id>:all    act on every tweak of one category
  all              act on every tweak of every category

options:
  --select <spec>...  tweaks and categories to act on; repeatable
  --preset <tier>     min | std | max; adds every matching tweak (oneway included)
  --apply             apply the selection
  --reset             reset the selection to Windows defaults
  --yes               skip confirmation
  --jobs <n>          run tweaks on n parallel workers (default 4; 1 = serial)
  --dump              print the embedded pack catalog as JSON
  --list              list packs, tweaks and their status
  --winget-repair     install or repair winget (internet), install no apps
  --help              show this help

oneway tweaks are one-way: applying them prints a warning and can never be undone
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

fn main() -> ExitCode {
    sys::cleanup_stale_err_logs();
    let code = run();
    sys::shutdown_hosts();
    return code;
}

fn run() -> ExitCode {
    let (args, origin) = split_origin(std::env::args().skip(1).collect());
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
        eprintln!("winforge: unknown argument '{extra}'");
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
        if let Some(code) = gate(&args) {
            return code;
        }
        return cmd_list();
    }
    if args.len() == 1 && args[0] == "--winget-repair" {
        if let Some(code) = gate(&args) {
            return code;
        }
        return cmd_winget_repair();
    }
    let cli = match parse_args(&args) {
        Ok(cli) => cli,
        Err(message) => {
            eprintln!("winforge: {message}");
            let _ = write!(io::stderr(), "\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let packs = catalog::packs();
    let selection = match resolve_selection(&packs, &catalog::all_packs(), &cli) {
        Ok(selection) => selection,
        Err(message) => {
            eprintln!("winforge: {message}");
            return ExitCode::from(2);
        }
    };
    if let Some(code) = gate(&args) {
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
    println!("{}", dim("winforge: installing/repairing winget (needs internet)..."));
    match winget::repair() {
        Ok(text) => {
            println!("{}", ok(&format!("winforge: {text}")));
            return ExitCode::SUCCESS;
        }
        Err(message) => {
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
                    return Err(String::from("--select must appear before --apply/--reset"));
                }
                index += 1;
                let mut taken = 0usize;
                while index < args.len() && !args[index].starts_with("--") {
                    specs.push(args[index].clone());
                    taken += 1;
                    index += 1;
                }
                if taken == 0 {
                    return Err(String::from("--select requires at least one spec"));
                }
            }
            "--preset" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err(String::from("--preset requires min|std|max"));
                };
                preset = Some(match value.as_str() {
                    "min" => Tier::Min,
                    "std" => Tier::Std,
                    "max" => Tier::Max,
                    other => return Err(format!("unknown preset '{other}'; expected min|std|max")),
                });
                index += 1;
            }
            "--jobs" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return Err(String::from("--jobs requires a worker count of 1 or more"));
                };
                jobs = match value.parse::<usize>() {
                    Ok(count) if count >= 1 => count,
                    _ => return Err(format!("invalid --jobs value '{value}'; expected 1 or more")),
                };
                index += 1;
            }
            "--apply" | "--reset" => {
                if mode.is_some() {
                    return Err(String::from("--apply and --reset are mutually exclusive"));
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
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    let Some(mode) = mode else {
        return Err(String::from("nothing to do; pass --apply or --reset"));
    };
    return Ok(Cli {
        specs,
        preset,
        mode,
        yes,
        jobs,
    });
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
                eprintln!("winforge: skipping '{spec}': not available on this Windows version");
                continue;
            }
            return Err(format!("unknown tweak or pack '{spec}'"));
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
            eprintln!("winforge: skipping '{spec}': not available on this Windows version");
            continue;
        }
        return Err(format!("unknown tweak or pack '{spec}'"));
    }
    if let Some(tier) = cli.preset {
        selection.apply_preset(packs, tier, false);
    }
    if let Some((first, second)) = select::selected_conflicts(packs, &selection).first() {
        return Err(format!(
            "'{first}' and '{second}' conflict; select one of them"
        ));
    }
    return Ok(selection);
}

fn execute(packs: &[Pack], selection: &Selection, cli: &Cli) -> ExitCode {
    sys::enable_vt();
    if selection.is_empty() {
        println!("winforge: nothing selected");
        return ExitCode::SUCCESS;
    }
    if journal_gate(&journal::default_path()).is_some() {
        return ExitCode::FAILURE;
    }
    let ids = selection.ids();
    let apply = match cli.mode {
        Mode::Apply => true,
        Mode::Reset => false,
    };
    let oneway = selection_hits_oneway(packs, selection);
    if cli.yes {
        if apply && oneway {
            println!(
                "{}",
                err("WARNING: the selection includes one-way tweaks; this CANNOT be undone")
            );
        }
    } else {
        let question = match (apply, oneway) {
            (true, true) => format!("apply {} tweaks? this cannot be undone", ids.len()),
            (true, false) => format!("apply {} tweaks?", ids.len()),
            (false, _) => format!("reset {} tweaks to default?", ids.len()),
        };
        if !confirm(&question) {
            return aborted();
        }
    }
    let targets = collect_targets(packs, &ids);
    if targets.is_empty() {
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
            println!("{}", err(&format!("winforge: {message}")));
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
    return if report.ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    };
}

fn journal_gate(path: &std::path::Path) -> Option<String> {
    let message = journal::Journal::open(path.to_path_buf()).err()?;
    println!("{}", err(&format!("winforge: {message}")));
    println!(
        "{}",
        dim("winforge: move that file aside and run the command again")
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
        eprintln!("winforge: no packs embedded");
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
    if let Some(code) = gate(&[]) {
        return code;
    }
    tui::run();
    sys::shutdown_hosts();
    sys::log("winforge exit");
    return ExitCode::SUCCESS;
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
    let mut from_config: Option<PathBuf> = None;
    let mut overrides = DeployOverrides::default();
    let mut filtered: Vec<String> = Vec::with_capacity(rest.len());
    let mut index = 0usize;
    while index < rest.len() {
        match rest[index].as_str() {
            "--from-config" => {
                let Some(value) = rest.get(index + 1) else {
                    eprintln!("winforge: --from-config requires a TOML file path");
                    return Some(ExitCode::from(2));
                };
                from_config = Some(PathBuf::from(value));
                index += 2;
            }
            "--drivers" => {
                let Some(value) = rest.get(index + 1) else {
                    eprintln!("winforge: --drivers requires a directory or .inf path");
                    return Some(ExitCode::from(2));
                };
                overrides.drivers.push(value.clone());
                index += 2;
            }
            "--bitlocker-export" => {
                let Some(value) = rest.get(index + 1) else {
                    eprintln!("winforge: --bitlocker-export requires a file path on the USB");
                    return Some(ExitCode::from(2));
                };
                overrides.bitlocker_export = Some(value.clone());
                index += 2;
            }
            "--bitlocker-screen" => {
                overrides.bitlocker_screen = true;
                index += 1;
            }
            "--bitlocker-pin" => {
                let Some(value) = rest.get(index + 1) else {
                    eprintln!("winforge: --bitlocker-pin requires a numeric PIN");
                    return Some(ExitCode::from(2));
                };
                overrides.bitlocker_pin = Some(value.clone());
                index += 2;
            }
            "--throwaway-recovery-password" => {
                let Some(value) = rest.get(index + 1) else {
                    eprintln!(
                        "winforge: --throwaway-recovery-password requires a 48-digit recovery password"
                    );
                    return Some(ExitCode::from(2));
                };
                overrides.throwaway_recovery_password = Some(value.clone());
                index += 2;
            }
            "--carry-reown" => {
                overrides.carry_reown = true;
                index += 1;
            }
            "--carry-recovery-password" => {
                let Some(value) = rest.get(index + 1) else {
                    eprintln!(
                        "winforge: --carry-recovery-password requires a 48-digit recovery password"
                    );
                    return Some(ExitCode::from(2));
                };
                overrides.carry_recovery_password = Some(value.clone());
                index += 2;
            }
            "--carry-recovery-key" => {
                let Some(value) = rest.get(index + 1) else {
                    eprintln!("winforge: --carry-recovery-key requires a .bek file path");
                    return Some(ExitCode::from(2));
                };
                overrides.carry_recovery_key = Some(value.clone());
                index += 2;
            }
            _ => {
                filtered.push(rest[index].clone());
                index += 1;
            }
        }
    }
    let flags = match tui::deploy::parse_flags(&filtered) {
        Ok(flags) => flags,
        Err(message) => {
            eprintln!("winforge: {message}");
            return Some(ExitCode::from(2));
        }
    };
    let explicit = subcommand || from_config.is_some() || flags.is_some();
    if !explicit {
        if !args.is_empty() {
            return None;
        }
        let detection = tui::deploy::detect_environment();
        if !tui::deploy::should_enter_deploy(None, detection) {
            return None;
        }
        return Some(run_deploy_tui(&tui::deploy::Flags::default(), &overrides));
    }
    if let Some(path) = from_config {
        return Some(run_deploy_from_config(&path, flags.as_ref(), &overrides));
    }
    return Some(run_deploy_tui(&flags.unwrap_or_default(), &overrides));
}

#[derive(Default)]
struct DeployOverrides {
    drivers: Vec<String>,
    bitlocker_export: Option<String>,
    bitlocker_screen: bool,
    bitlocker_pin: Option<String>,
    throwaway_recovery_password: Option<String>,
    carry_reown: bool,
    carry_recovery_password: Option<String>,
    carry_recovery_key: Option<String>,
}

fn apply_deploy_overrides(
    options: &mut deploy::driver::DriverOptions,
    overrides: &DeployOverrides,
) {
    options.reboot = true;
    options.driver_paths.extend(overrides.drivers.iter().cloned());
    if let Some(path) = &overrides.bitlocker_export {
        options.bitlocker_export.file_path = Some(path.clone());
    }
    if overrides.bitlocker_screen {
        options.bitlocker_export.show_on_screen = true;
    }
    if let Some(pin) = &overrides.bitlocker_pin {
        options.bitlocker_pin = Some(pin.clone());
    }
    if let Some(password) = &overrides.throwaway_recovery_password {
        options.throwaway_recovery_password = Some(password.clone());
    }
    if overrides.carry_reown {
        options.carry_reown = true;
    }
    if let Some(password) = &overrides.carry_recovery_password {
        options.carry_unlock = Some(deploy::carry::BitLockerKey::RecoveryPassword(
            password.clone(),
        ));
    }
    if let Some(path) = &overrides.carry_recovery_key {
        options.carry_unlock = Some(deploy::carry::BitLockerKey::RecoveryKeyFile(
            path.clone(),
        ));
    }
}

fn run_prepare_usb(args: &[String]) -> ExitCode {
    let options = match deploy::prepare::parse_args(args) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("winforge: {message}");
            return ExitCode::from(2);
        }
    };
    return match deploy::prepare::execute(&options) {
        Ok(report) => {
            for line in &report.lines {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("winforge: {message}");
            ExitCode::FAILURE
        }
    };
}

fn run_deploy_tui(flags: &tui::deploy::Flags, overrides: &DeployOverrides) -> ExitCode {
    return match tui::deploy::run(flags) {
        Ok(tui::deploy::Outcome::Plan(plan)) => {
            let mut options = deploy::driver::DriverOptions {
                reboot: true,
                ..deploy::driver::DriverOptions::default()
            };
            options.disk_bus = tui::deploy::DiskSource::list(&tui::deploy::SystemDisks)
                .ok()
                .and_then(|disks| {
                    disks
                        .into_iter()
                        .find(|disk| disk.number == plan.disk_number)
                        .map(|disk| disk.bus)
                });
            apply_deploy_overrides(&mut options, overrides);
            run_deploy_driver(&plan, &options)
        }
        Ok(tui::deploy::Outcome::Shell) => ExitCode::FAILURE,
        Ok(tui::deploy::Outcome::Cancelled) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("winforge: {message}");
            ExitCode::FAILURE
        }
    };
}

fn run_deploy_driver(
    plan: &tui::deploy::DeployPlan,
    options: &deploy::driver::DriverOptions,
) -> ExitCode {
    return match deploy::driver::execute(plan, options, &mut deploy::driver::RealBackend) {
        Ok(report) => {
            println!(
                "winforge: deploy complete: {} offline, {} firstboot, {} user; log {}",
                report.offline_ids.len(),
                report.firstboot_ids.len(),
                report.user_ids.len(),
                report.log_path
            );
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("winforge: {message}");
            ExitCode::FAILURE
        }
    };
}

fn run_deploy_from_config(
    path: &Path,
    flags: Option<&tui::deploy::Flags>,
    overrides: &DeployOverrides,
) -> ExitCode {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("winforge: cannot read config {}: {err}", path.display());
            return ExitCode::FAILURE;
        }
    };
    let mut config = match deploy::driver::load_config(&text) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("winforge: {message}");
            return ExitCode::from(2);
        }
    };
    let Some(image_path) = flags.and_then(|flags| flags.image.clone()) else {
        eprintln!(
            "winforge: --from-config requires --image <path to install.wim or install.esd>"
        );
        return ExitCode::from(2);
    };
    if let Err(message) = resolve_config_edition(&mut config, &image_path) {
        eprintln!("winforge: {message}");
        return ExitCode::FAILURE;
    }
    let disks = match tui::deploy::DiskSource::list(&tui::deploy::SystemDisks) {
        Ok(disks) => disks,
        Err(message) => {
            eprintln!("winforge: {message}");
            return ExitCode::FAILURE;
        }
    };
    let tweak_ids = match &config.tweaks {
        Some(selection) => match deploy::driver::resolve_tweak_selection(
            &catalog::all_packs(),
            selection,
        ) {
            Ok(ids) => ids,
            Err(message) => {
                eprintln!("winforge: {message}");
                return ExitCode::FAILURE;
            }
        },
        None => Vec::new(),
    };
    let plan = match deploy::driver::plan_from_config(
        &config,
        &disks,
        Some(image_path),
        tweak_ids,
    ) {
        Ok(plan) => plan,
        Err(message) => {
            eprintln!("winforge: {message}");
            return ExitCode::FAILURE;
        }
    };
    let mut options = match deploy::driver::options_from_config(&config, &disks) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("winforge: {message}");
            return ExitCode::FAILURE;
        }
    };
    apply_deploy_overrides(&mut options, overrides);
    return run_deploy_driver(&plan, &options);
}

fn resolve_config_edition(
    config: &mut deploy::config::DeployConfig,
    image_path: &Path,
) -> Result<(), String> {
    if config.edition.index.is_some() && config.edition.name.is_some() {
        return Ok(());
    }
    let editions = tui::deploy::editions::read_editions(image_path)?;
    if editions.is_empty() {
        return Err(format!(
            "no editions found in {}",
            image_path.display()
        ));
    }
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
            return Err(format!("edition '{name}' not found in {}", image_path.display()));
        };
        config.edition.index = Some(edition.index);
    } else {
        let index = tui::deploy::editions::default_edition_index(&editions);
        let Some(edition) = editions.get(index) else {
            return Err(String::from("no default edition found"));
        };
        config.edition.index = Some(edition.index);
        config.edition.name = Some(edition_label(edition));
    }
    if config.edition.name.is_none()
        && let Some(index) = config.edition.index
    {
        config.edition.name = Some(format!("Edition {index}"));
    }
    return Ok(());
}

fn edition_label(edition: &tui::deploy::Edition) -> String {
    if !edition.display_name.is_empty() {
        return edition.display_name.clone();
    }
    return edition.name.clone();
}

fn gate(args: &[String]) -> Option<ExitCode> {
    sys::log("winforge start");
    let build = match sys::windows_build() {
        Ok(build) => build,
        Err(message) => {
            eprintln!("winforge: {message}");
            maybe_wait();
            return Some(ExitCode::FAILURE);
        }
    };
    if build < MIN_BUILD {
        println!(
            "winforge: Windows build {build} is too old; build {MIN_BUILD} (1809) or newer is required"
        );
        maybe_wait();
        return Some(ExitCode::from(1));
    }
    if !sys::is_admin() {
        println!("winforge: requesting administrator rights...");
        let mut relaunch = args.to_vec();
        if let Some(sid) = sys::current_user_sid() {
            relaunch.push(String::from("--origin-sid"));
            relaunch.push(sid);
        }
        match sys::elevate(&relaunch) {
            Ok(()) => {
                sys::log("relaunched elevated");
                return Some(ExitCode::SUCCESS);
            }
            Err(message) => {
                println!("winforge: {message}");
                sys::log(&format!("elevation failed: {message}"));
                maybe_wait();
                return Some(ExitCode::FAILURE);
            }
        }
    }
    if let Some(warning) = sys::foreign_user_warning() {
        println!("{}", warn(&format!("winforge: {warning}")));
        sys::log(&warning);
    }
    return None;
}

fn maybe_wait() {
    if sys::stdin_is_console() {
        wait_enter();
    }
}

fn cmd_dump() -> ExitCode {
    let packs = catalog::packs();
    if packs.is_empty() {
        eprintln!("winforge: no packs embedded");
        return ExitCode::FAILURE;
    }
    match serde_json::to_string_pretty(&packs) {
        Ok(text) => {
            println!("{text}");
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            eprintln!("winforge: dump serialization failed: {err}");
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
        println!("  {}", warn(&format!("failed: {failure}")));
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
    println!("winforge: aborted");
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
    print!("press ENTER to exit... ");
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
}

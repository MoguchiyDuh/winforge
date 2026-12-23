mod console;
mod gate;
mod install;
#[cfg(test)]
mod tests;
mod tweaks;

use std::collections::HashMap;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use crate::action::Status;
use crate::catalog;
use crate::cli::console::{dim, err, ok};
use crate::cli::gate::{gate_cli, gate_tui, require_admin};
use crate::cli::install::deploy_dispatch;
use crate::cli::tweaks::{execute, parse_args, resolve_selection};
use crate::deploy;
use crate::engine;
use crate::schema::Preset;
use crate::status;
use crate::sys;
use crate::tui;
use crate::unattend;
use crate::winget;

pub use crate::cli::console::{maybe_wait, report_error};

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
                  [--wipe preserve|fast|secure]
  --tier <mode>                    setup mode: auto | guided | shell
  --image <path>                   install.wim or install.esd
  --wipe <mode>                    fast (default when wiping): seconds; secure: erase for good; preserve: keep files in Windows.old
  winforge --from-config <toml> --image <path> [deploy options]
  --drivers <dir>                  add .inf drivers to the install image
  --bitlocker-export <path>        save the recovery password to a file on the USB stick (relative path)
  --bitlocker-screen               show the recovery password on screen
  --bitlocker-pin <digits>         set a TPM startup PIN (6 to 20 digits; default TPM only)
  --carry-recovery-password <48 digits>  unlock a BitLocker-locked disk that holds your old files
  --carry-recovery-key <path>      unlock a BitLocker-locked disk with a .bek file
  --prepare-usb <drive> [--iso <path-or-dir>] [--drivers <dir>] [--capture] [--scrub]

One-way tweaks can never be undone. Applying one prints a warning first.
";

pub fn run() -> ExitCode {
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
    if let [flag, folder] = args.as_slice()
        && flag == "--own"
    {
        return cmd_own(folder);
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

pub fn mode_name(args: &[String]) -> &'static str {
    const MODES: [(&str, &str); 12] = [
        (unattend::FORGET_AUTOLOGON_FLAG, "forget sign-in password"),
        ("--help", "help"),
        ("--own", "take ownership"),
        ("--prepare-usb", "prepare usb"),
        ("deploy", "deploy"),
        ("--from-config", "deploy"),
        ("--winpe", "deploy"),
        ("--dump", "dump"),
        ("--list", "list"),
        ("--winget-repair", "winget repair"),
        ("--apply", "apply"),
        ("--reset", "reset"),
    ];
    if let Some((_, name)) = MODES
        .iter()
        .find(|(flag, _)| args.iter().any(|arg| arg == flag))
    {
        return name;
    }
    let tui = args
        .first()
        .is_none_or(|arg| arg == "--origin-sid" || arg == "--verbose");
    return if tui { "tui" } else { "unknown" };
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

fn cmd_own(folder: &str) -> ExitCode {
    return match deploy::own::take_over(Path::new(folder)) {
        Ok(count) => {
            log::info!(target: "deploy", "Gave {count} items in {folder} to the new user.");
            ExitCode::SUCCESS
        }
        Err(message) => {
            report_error(&message);
            ExitCode::FAILURE
        }
    };
}

fn cmd_winget_repair() -> ExitCode {
    sys::enable_vt();
    println!(
        "{}",
        dim("winforge: Installing or repairing WinGet (needs internet)…")
    );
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

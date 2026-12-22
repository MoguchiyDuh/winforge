use std::path::PathBuf;
use std::process::ExitCode;

use crate::cli::console::{dim, err, maybe_wait, report_error, warn};
use crate::journal;
use crate::sys;

const MIN_BUILD: u32 = 17763;

pub(super) fn journal_path_for_run() -> PathBuf {
    if sys::is_admin() {
        return journal::default_path();
    }
    return journal::user_path();
}

pub(super) fn journal_gate(path: &std::path::Path) -> Option<String> {
    let message = journal::Journal::open(path.to_path_buf()).err()?;
    log::error!(target: "main", "Undo information unavailable: {message}");
    println!("{}", err(&format!("winforge: {message}")));
    println!(
        "{}",
        dim("winforge: Move that file aside and run the command again.")
    );
    return Some(message);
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

pub(super) fn gate_tui() -> Option<ExitCode> {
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

pub(super) fn gate_cli() -> Option<ExitCode> {
    if let Some(code) = gate_build() {
        return Some(code);
    }
    if sys::is_admin() {
        warn_foreign_user();
    }
    return None;
}

pub(super) fn require_admin(message: &str) -> Option<ExitCode> {
    if sys::is_admin() {
        return None;
    }
    log::error!(target: "main", "cli refused: {message}");
    eprintln!("winforge: {message}");
    return Some(ExitCode::FAILURE);
}

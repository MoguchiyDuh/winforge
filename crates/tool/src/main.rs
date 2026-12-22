#[cfg(not(windows))]
compile_error!("winforge targets Windows only");

mod action;
mod catalog;
mod cli;
pub mod deploy;
mod elevation;
mod engine;
mod executor;
pub mod journal;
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

use std::process::ExitCode;

fn main() -> ExitCode {
    sys::cleanup_stale_err_logs();
    sys::init_log(std::env::args().skip(1).any(|arg| arg == "--verbose"));
    log::info!(
        target: "main",
        "winforge start v{} pid {}",
        env!("CARGO_PKG_VERSION"),
        std::process::id()
    );
    if std::env::args()
        .nth(1)
        .is_some_and(|arg| arg == unattend::FORGET_AUTOLOGON_FLAG)
    {
        return match deploy::autologon::forget_password() {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                cli::report_error(&message);
                ExitCode::FAILURE
            }
        };
    }
    if let Err(message) = sys::claim_instance() {
        cli::report_error(&message);
        cli::maybe_wait();
        return ExitCode::FAILURE;
    }
    let code = cli::run();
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

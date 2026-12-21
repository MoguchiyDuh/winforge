use std::process::ExitCode;

use live_killer_core::cli::{self, Mode};
use live_killer_core::platform as sys;
use live_killer_core::status;

use crate::{kill, reset};

fn setup_privileges() -> Result<(), String> {
    let required = [
        "SeLoadDriverPrivilege",
        "SeDebugPrivilege",
        "SeImpersonatePrivilege",
        "SeBackupPrivilege",
        "SeRestorePrivilege",
    ];
    for name in required {
        if !sys::enable_privilege(name) {
            return Err(format!(
                "cannot enable {name}; run elevated as Administrator"
            ));
        }
    }
    Ok(())
}

fn exit_code(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            sys::log_err(&format!("[-] {err}"));
            ExitCode::from(1)
        }
    }
}

pub fn run() -> ExitCode {
    sys::init_log(false);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let invocation = match cli::parse(&args) {
        Ok(invocation) => invocation,
        Err(err) => {
            sys::log_err(&format!("[-] {err}"));
            if err.shows_usage() {
                status::usage();
            }
            return ExitCode::from(2);
        }
    };
    let mode = invocation.mode;
    if mode == Mode::Help {
        status::usage();
        return ExitCode::SUCCESS;
    }
    if mode == Mode::Status {
        status::run_status();
        return ExitCode::SUCCESS;
    }
    if let Err(err) = setup_privileges() {
        sys::log_err(&format!("[-] {err}"));
        return ExitCode::from(2);
    }
    if mode == Mode::Reset {
        return exit_code(reset::run());
    }
    let (do_defender, do_ai) = match mode {
        Mode::Default => (true, true),
        Mode::Defender => (true, false),
        Mode::Ai => (false, true),
        Mode::Reset | Mode::Status | Mode::Help => unreachable!(),
    };
    return exit_code(kill::run(do_defender, do_ai, invocation.rm_rf));
}

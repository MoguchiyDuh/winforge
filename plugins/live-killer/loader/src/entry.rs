use std::env;
use std::path::PathBuf;

use live_killer_core::cli::{self, CliError, Mode};
use live_killer_core::platform as sys;
use live_killer_core::status;

use crate::{elevation, staging};

pub const OUT_ARG: &str = "--winforge-stdout=";
pub const ERR_ARG: &str = "--winforge-stderr=";

fn strip_internal(args: &mut Vec<String>) -> Option<(PathBuf, PathBuf)> {
    if args.len() >= 2
        && let Some(out) = args[0].strip_prefix(OUT_ARG)
        && let Some(err) = args[1].strip_prefix(ERR_ARG)
    {
        let paths = (PathBuf::from(out), PathBuf::from(err));
        args.drain(..2);
        return Some(paths);
    }
    return None;
}

fn handle_local(args: &[String]) -> Option<i32> {
    return match cli::parse(args) {
        Ok(invocation) => match invocation.mode {
            Mode::Help => {
                status::usage();
                Some(0)
            }
            Mode::Status => {
                status::run_status();
                Some(0)
            }
            _ => None,
        },
        Err(CliError::ResetWithRmRf) => None,
        Err(err) => {
            sys::log_err(&format!("[-] {err}"));
            if err.shows_usage() {
                status::usage();
            }
            Some(2)
        }
    };
}

pub fn run() {
    let mut args: Vec<String> = env::args().skip(1).collect();
    let redirected = strip_internal(&mut args);
    if let Some((out_path, err_path)) = &redirected
        && elevation::redirect_stdio(out_path, err_path).is_err()
    {
        std::process::exit(1);
    }
    sys::init_log(false);
    if let Some(code) = handle_local(&args) {
        std::process::exit(code);
    }
    if !sys::is_admin() {
        match elevation::relaunch_elevated(&args) {
            Ok(code) => {
                if args.is_empty() {
                    staging::pause();
                }
                std::process::exit(code);
            }
            Err(err) => {
                sys::log_err(&format!("[-] {err}"));
                if args.is_empty() {
                    staging::pause();
                }
                std::process::exit(1);
            }
        }
    }
    match staging::run(&args) {
        Ok(code) => {
            if args.is_empty() && redirected.is_none() {
                staging::pause();
            }
            std::process::exit(code);
        }
        Err(err) => {
            sys::log_err(&format!("[-] {err}"));
            if args.is_empty() && redirected.is_none() {
                staging::pause();
            }
            std::process::exit(1);
        }
    }
}

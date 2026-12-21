use std::path::PathBuf;

pub use shared::capabilities::enable_privilege;
pub use shared::proc::{
    drain, is_admin, output_text, powershell_exe, run, run_env, system32, wait_captured,
};
pub use shared::service::{
    DriverService, ServiceStartError, ServiceStatusInfo, TiServiceError, ensure_trusted_installer,
    find_trusted_installer_pid, load_driver, query_service, query_service_pid, service_start,
    start_service, stop_service,
};
pub use shared::token::{OwnedHandle, TokenError, duplicate_token, open_process_token};
pub use shared::wide::{from_wide_nul, ps_quote, to_wide, wide, wide_path};

pub use crate::logger::log_dir;
pub use crate::process::{
    ProcessInfo, delete_file_retry, pid_alive, process_has_module, process_path, processes,
    processes_using_modules, terminate_pid,
};

pub fn init_log(verbose: bool) {
    crate::logger::init_log(
        crate::logger::LoggerConfig {
            crate_name: env!("CARGO_CRATE_NAME"),
            pkg_name: env!("CARGO_PKG_NAME"),
        },
        verbose,
    );
}

pub fn winforge_dir() -> PathBuf {
    return shared::paths::winforge_dir();
}

pub fn log(line: &str) {
    println!("{line}");
    if line.starts_with("[!]") {
        log::warn!(target: "live-killer", "{line}");
    } else {
        log::info!(target: "live-killer", "{line}");
    }
}

pub fn log_err(line: &str) {
    eprintln!("{line}");
    if line.starts_with("[!]") {
        log::warn!(target: "live-killer", "{line}");
    } else {
        log::error!(target: "live-killer", "{line}");
    }
}

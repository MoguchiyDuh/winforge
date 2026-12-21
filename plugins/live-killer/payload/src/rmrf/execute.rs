use std::path::Path;
use std::time::Duration;

use live_killer_core::platform as sys;
use live_killer_core::powershell;
use live_killer_core::registry;
use live_killer_core::targets;

use winreg::enums::HKEY_LOCAL_MACHINE;

use crate::btr;
use crate::ti;

use super::plan::{self, Op};

const SHELL_PROCESS_NAMES: &[&str] = &[
    "powershell.exe",
    "pwsh.exe",
    "cmd.exe",
    "conhost.exe",
    "openconsole.exe",
    "windowsterminal.exe",
    "explorer.exe",
    "qemu-ga.exe",
];

pub(super) fn remove_amsi_providers() {
    let mut removed = 0usize;
    for subkey in targets::AMSI_PROVIDER_KEYS {
        if !registry::key_exists(HKEY_LOCAL_MACHINE, subkey) {
            continue;
        }
        match registry::delete_tree_hklm(subkey) {
            Ok(()) => removed += 1,
            Err(code) => {
                sys::log_err(&format!(
                    "[-] cannot remove AMSI key {subkey}: error {code}"
                ));
            }
        }
    }
    if removed > 0 {
        sys::log(&format!(
            "[*] AMSI provider registrations removed ({removed})"
        ));
    }
}

pub(super) fn stop_mpwpp_traces() {
    let logman = sys::system32("logman.exe");
    let Ok(output) = sys::run(&logman, &["query", "-ets"], Duration::from_secs(30)) else {
        return;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut stopped = 0usize;
    for line in text.lines() {
        let name = line.split_whitespace().next().unwrap_or("");
        if !name.to_ascii_lowercase().starts_with("mpwpp") {
            continue;
        }
        let _ = sys::run(
            &logman,
            &["stop", name, "-ets"],
            Duration::from_secs(30),
        );
        stopped += 1;
    }
    if stopped > 0 {
        sys::log(&format!(
            "[*] Stopped {stopped} Defender trace session(s)"
        ));
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn services_for_pid(pid: u32) -> Vec<String> {
    let filter = format!("PID eq {pid}");
    let Ok(output) = sys::run(
        &sys::system32("tasklist.exe"),
        &["/svc", "/fi", &filter, "/fo", "csv", "/nh"],
        Duration::from_secs(30),
    ) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut services = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim().trim_matches('"');
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split("\",\"").collect();
        if parts.len() < 3 {
            continue;
        }
        let field = parts[2].trim().trim_matches('"');
        for item in field.split(',') {
            let name = item.trim();
            if name.is_empty() || name.eq_ignore_ascii_case("N/A") {
                continue;
            }
            if !services
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(name))
            {
                services.push(name.to_owned());
            }
        }
    }
    return services;
}

fn add_restart_service(list: &mut Vec<String>, name: &str) {
    if !list
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(name))
    {
        list.push(name.to_owned());
    }
}

pub(super) fn release_defender_modules(restart_services: &mut Vec<String>) -> bool {
    let modules = ["MpClient.dll", "MpOAV.dll"];
    let self_pid = std::process::id();
    for _round in 0..8 {
        let holders = sys::processes_using_modules(&modules);
        let mut active = false;
        for process in holders {
            if process.pid == self_pid {
                continue;
            }
            let lower = process.name.to_ascii_lowercase();
            if SHELL_PROCESS_NAMES.contains(&lower.as_str()) {
                continue;
            }
            active = true;
            let services = services_for_pid(process.pid);
            if services.is_empty() {
                if sys::pid_alive(process.pid)
                    && let Err(err) = sys::terminate_pid(process.pid)
                    && modules
                        .iter()
                        .any(|module| sys::process_has_module(process.pid, module))
                {
                    sys::log_err(&format!(
                        "[-] cannot terminate {} ({}): {err}",
                        process.name, process.pid
                    ));
                }
                continue;
            }
            for service in &services {
                let was_running = sys::query_service(service)
                    .map(|info| info.state == 4)
                    .unwrap_or(false);
                if was_running {
                    add_restart_service(restart_services, service);
                }
                let _ = sys::stop_service(service, 8000);
            }
            std::thread::sleep(Duration::from_millis(400));
            let still_holds = sys::pid_alive(process.pid)
                && modules
                    .iter()
                    .any(|module| sys::process_has_module(process.pid, module));
            if still_holds {
                if let Err(err) = sys::terminate_pid(process.pid)
                    && modules
                        .iter()
                        .any(|module| sys::process_has_module(process.pid, module))
                {
                    sys::log_err(&format!(
                        "[-] cannot terminate holder {} ({}): {err}",
                        process.name, process.pid
                    ));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(500));
        let remaining = sys::processes_using_modules(&modules)
            .into_iter()
            .filter(|process| {
                if process.pid == self_pid {
                    return false;
                }
                let lower = process.name.to_ascii_lowercase();
                return !SHELL_PROCESS_NAMES.contains(&lower.as_str());
            })
            .count();
        if remaining == 0 {
            return true;
        }
        if !active {
            std::thread::sleep(Duration::from_millis(300));
        }
    }
    let leftover: Vec<String> = sys::processes_using_modules(&modules)
        .into_iter()
        .map(|process| format!("{}:{}", process.name, process.pid))
        .collect();
    if !leftover.is_empty() {
        sys::log_err(&format!(
            "[-] Defender DLLs still loaded by: {}",
            leftover.join(", ")
        ));
    }
    return false;
}

pub(super) fn restart_tracked_services(list: &[String]) {
    for name in list {
        let running = sys::query_service(name)
            .map(|info| info.state == 4)
            .unwrap_or(false);
        if running {
            continue;
        }
        match sys::start_service(name, 15000) {
            Ok(()) => sys::log(&format!("[*] Restarted {name}")),
            Err(err) => sys::log_err(&format!(
                "[!] could not restart {name}: {}",
                err.message()
            )),
        }
    }
}

pub(super) struct EventLogGuard {
    stopped: bool,
}

impl EventLogGuard {
    pub(super) fn stop() -> Self {
        let running = sys::query_service("EventLog")
            .map(|info| info.state == 4)
            .unwrap_or(false);
        if !running {
            return Self { stopped: false };
        }
        match sys::stop_service("EventLog", 15000) {
            Ok(()) => {
                sys::log("[*] EventLog stopped for event log removal");
                return Self { stopped: true };
            }
            Err(err) => {
                sys::log_err(&format!("[-] EventLog stop failed: {err}"));
                return Self { stopped: false };
            }
        }
    }

    pub(super) fn restart(&mut self) {
        if !self.stopped {
            return;
        }
        self.stopped = false;
        match sys::start_service("EventLog", 15000) {
            Ok(()) => sys::log("[+] EventLog restarted"),
            Err(err) => sys::log_err(&format!(
                "[-] EventLog restart failed: {}",
                err.message()
            )),
        }
    }
}

impl Drop for EventLogGuard {
    fn drop(&mut self) {
        self.restart();
    }
}

fn run_ti_fallback(work_dir: &Path, ops: &[Op]) -> Result<(), String> {
    let mut body = String::from("$ErrorActionPreference = 'SilentlyContinue'\n");
    for op in ops {
        match op {
            Op::File(path) | Op::Dir(path) => {
                body.push_str(&format!(
                    "Remove-Item -LiteralPath {} -Force -Recurse -ErrorAction SilentlyContinue\n",
                    powershell::ps_quote(path)
                ));
            }
            Op::Key(nt) => {
                if let Some(provider) = plan::registry_provider_path(nt) {
                    body.push_str(&format!(
                        "Remove-Item -LiteralPath {} -Recurse -Force -ErrorAction SilentlyContinue\n",
                        powershell::ps_quote(&provider)
                    ));
                }
            }
            Op::Value(nt, name) => {
                if let Some(provider) = plan::registry_provider_path(nt) {
                    body.push_str(&format!(
                        "Remove-ItemProperty -LiteralPath {} -Name {} -Force -ErrorAction SilentlyContinue\n",
                        powershell::ps_quote(&provider),
                        powershell::ps_quote(name)
                    ));
                }
            }
        }
    }
    body.push_str("Write-Log 'FALLBACK-DONE'\n");
    let lines = ti::run_script(work_dir, "fallback_cleanup", &body, 180000)?;
    if !lines.iter().any(|line| line == "FALLBACK-DONE") {
        return Err(format!(
            "TrustedInstaller fallback cleanup did not complete: {}",
            lines.join(" | ")
        ));
    }
    return Ok(());
}

fn mpengine_index(ops: &[Op]) -> Option<usize> {
    return ops.iter().position(|op| match op {
        Op::File(path) => Path::new(path)
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| name.eq_ignore_ascii_case("MpEngine.dll"))
            .unwrap_or(false),
        _ => false,
    });
}

fn run_btr_slice(work_dir: &Path, ops: &[Op], errors: &mut Vec<String>) {
    for chunk in ops.chunks(128) {
        let actions: Vec<_> = chunk.iter().map(|op| op.btr_action()).collect();
        if let Err(err) = btr::execute_live(work_dir, &actions) {
            errors.push(format!("BTR delete batch failed: {err}"));
        }
    }
}

pub(super) fn remaining_ops(ops: &[Op]) -> Vec<Op> {
    return ops.iter().filter(|op| op.exists()).cloned().collect();
}

pub(super) fn remaining_summary(ops: &[Op]) -> (usize, Vec<String>) {
    let mut count = 0usize;
    let mut examples = Vec::new();
    for op in ops {
        if op.exists() {
            count += 1;
            if examples.len() < 8 {
                examples.push(op.description());
            }
        }
    }
    return (count, examples);
}

pub(super) fn process_ops(
    work_dir: &Path,
    ops: &[Op],
    errors: &mut Vec<String>,
    do_defender: bool,
    restart_services: &mut Vec<String>,
) {
    let btr_available = btr::find_mpengine().is_some();
    if btr_available {
        let mut btr_errors = Vec::new();
        let index = mpengine_index(ops);
        let (pre_ops, tail_ops): (Vec<Op>, Vec<Op>) = match index {
            Some(position) => (ops[..position].to_vec(), ops[position..].to_vec()),
            None => (ops.to_vec(), Vec::new()),
        };
        let mut pending = pre_ops;
        if !pending.is_empty() {
            run_btr_slice(work_dir, &pending, &mut btr_errors);
            pending = remaining_ops(&pending);
        }
        if !pending.is_empty() {
            let examples: Vec<String> = pending.iter().take(4).map(Op::description).collect();
            sys::log(&format!(
                "[*] {} removal target(s) remain ({}); releasing holders and using TI fallback",
                pending.len(),
                examples.join(", ")
            ));
            if do_defender {
                stop_mpwpp_traces();
                release_defender_modules(restart_services);
            }
            let count = pending.len();
            let examples: Vec<String> = pending.iter().take(4).map(Op::description).collect();
            sys::log(&format!(
                "[*] TrustedInstaller fallback for {count} target(s): {}",
                examples.join(", ")
            ));
            match run_ti_fallback(work_dir, &pending) {
                Ok(()) => sys::log(&format!(
                    "[*] TrustedInstaller cleanup pass covered {count} target(s)"
                )),
                Err(err) => {
                    sys::log_err(&format!("[-] TrustedInstaller cleanup failed: {err}"));
                    btr_errors.push(err);
                }
            }
            pending = remaining_ops(&pending);
            if !pending.is_empty() {
                run_btr_slice(work_dir, &pending, &mut btr_errors);
                pending = remaining_ops(&pending);
            }
        }
        if !pending.is_empty() {
            let examples: Vec<String> = pending.iter().take(8).map(Op::description).collect();
            btr_errors.push(format!(
                "{} removal target(s) remain before final transaction: {}",
                pending.len(),
                examples.join(", ")
            ));
        }
        if !tail_ops.is_empty() {
            let actions: Vec<_> = tail_ops.iter().map(|op| op.btr_action()).collect();
            if let Err(err) = btr::execute_live(work_dir, &actions) {
                btr_errors.push(format!("BTR final batch failed: {err}"));
            }
            let tail_pending = remaining_ops(&tail_ops);
            if !tail_pending.is_empty() {
                let count = tail_pending.len();
                let examples: Vec<String> = tail_pending
                    .iter()
                    .take(4)
                    .map(Op::description)
                    .collect();
                sys::log(&format!(
                    "[*] TrustedInstaller final fallback for {count} target(s): {}",
                    examples.join(", ")
                ));
                match run_ti_fallback(work_dir, &tail_pending) {
                    Ok(()) => sys::log(&format!(
                        "[*] TrustedInstaller cleanup pass covered {count} final target(s)"
                    )),
                    Err(err) => {
                        sys::log_err(&format!(
                            "[-] TrustedInstaller final cleanup failed: {err}"
                        ));
                        btr_errors.push(err);
                    }
                }
            }
        }
        for err in btr_errors {
            sys::log_err(&format!("[-] {err}"));
            errors.push(err);
        }
    } else {
        sys::log("[*] MpEngine.dll not available; removing via TrustedInstaller");
        match run_ti_fallback(work_dir, ops) {
            Ok(()) => {}
            Err(err) => {
                sys::log_err(&format!("[-] TrustedInstaller cleanup failed: {err}"));
                errors.push(err);
            }
        }
    }
    let (left_count, examples) = remaining_summary(ops);
    if left_count > 0 {
        errors.push(format!(
            "{left_count} removal target(s) remain: {}",
            examples.join(", ")
        ));
    }
}

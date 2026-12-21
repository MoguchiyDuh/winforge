use crate::status::{
    AI_SERVICES, DEFENDER_IFEO, DEFENDER_SERVICES, collect_targets, run_status, service_start,
    usage,
};
use crate::{ai, btr, ifeo, journal, kernel, policies, reg, rmrf, sys, tasks};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

use windows_sys::Win32::Security::{
    SE_BACKUP_NAME, SE_DEBUG_NAME, SE_IMPERSONATE_NAME, SE_LOAD_DRIVER_NAME, SE_RESTORE_NAME,
};

use crate::journal::{Entry, IfeoState, Journal, RegistryState, ServiceState, TaskState};

const AMSI_PROVIDER_KEYS: &[&str] = &[
    r"HKLM\SOFTWARE\Microsoft\AMSI\Providers\{2781761E-28E0-4109-99FE-B9D127C57AFE}",
    r"HKLM\SOFTWARE\Microsoft\AMSI\Providers2\{2781761E-28E0-4109-99FE-B9D127C57AFE}",
    r"HKLM\SOFTWARE\Microsoft\AMSI\UacProviders\{2781761E-28E2-4109-99FE-B9D127C57AFE}",
];

const SERVICE_RUNNING: u32 = 4;

fn disable_amsi_providers(journal: &mut Journal) -> Result<usize, String> {
    let mut removed = 0usize;
    for path in AMSI_PROVIDER_KEYS {
        match reg::delete_registry_key_captured(journal, path) {
            Ok(true) => removed += 1,
            Ok(false) => {}
            Err(err) => return Err(err),
        }
    }
    return Ok(removed);
}

struct WorkDir {
    path: PathBuf,
}

impl WorkDir {
    fn create() -> Result<Self, String> {
        let base = match std::env::var("SystemRoot") {
            Ok(root) => PathBuf::from(root).join("Temp"),
            Err(_) => std::env::temp_dir(),
        };
        let path = base.join(format!("winforge-live-killer-{}", std::process::id()));
        if path.exists() {
            let _ = std::fs::remove_dir_all(&path);
        }
        std::fs::create_dir_all(&path)
            .map_err(|err| format!("create work dir {} failed: {err}", path.display()))?;
        return Ok(Self { path });
    }

    fn path(&self) -> &Path {
        return &self.path;
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
        return;
    }
}

fn setup_privileges() -> Result<(), String> {
    let required = [
        ("SeLoadDriverPrivilege", SE_LOAD_DRIVER_NAME),
        ("SeDebugPrivilege", SE_DEBUG_NAME),
        ("SeImpersonatePrivilege", SE_IMPERSONATE_NAME),
        ("SeBackupPrivilege", SE_BACKUP_NAME),
        ("SeRestorePrivilege", SE_RESTORE_NAME),
    ];
    for (label, name) in required {
        if !sys::enable_privilege(name) {
            return Err(format!("cannot enable {label}; run elevated as Administrator"));
        }
    }
    return Ok(());
}

fn capture_services(journal: &mut Journal, services: &[&str]) -> Result<(), String> {
    let mut changed = false;
    for service in services {
        let key = journal::service_key(service);
        if journal.contains(&key) {
            continue;
        }
        let start = match service_start(service) {
            Some(value) => value,
            None => continue,
        };
        let running = sys::query_service(service)
            .map(|info| info.state == SERVICE_RUNNING)
            .unwrap_or(false);
        let entry = Entry::Service {
            name: (*service).to_owned(),
            state: ServiceState { start, running },
        };
        changed |= journal.capture(key, entry);
    }
    if changed {
        journal.save()?;
    }
    return Ok(());
}

fn run_kill(do_defender: bool, do_ai: bool, rm_rf: bool) -> Result<(), String> {
    let mut label = String::new();
    if do_defender && do_ai {
        label.push_str("Defender + AI");
    } else if do_defender {
        label.push_str("Defender");
    } else {
        label.push_str("AI");
    }
    if rm_rf {
        label.push_str(" (rm-rf)");
    }
    sys::log(&format!("[*] live-killer: {label}"));
    let mut journal = Journal::open_default()?;
    let work = WorkDir::create()?;

    if do_defender {
        match disable_amsi_providers(&mut journal) {
            Ok(count) => sys::log(&format!("[+] AMSI provider entries disabled ({count})")),
            Err(err) => sys::log_err(&format!("[-] AMSI provider disable: {err}")),
        }
    }

    if do_ai {
        match policies::apply_ai_policies(&mut journal) {
            Ok(count) => sys::log(&format!("[+] AI policies applied ({count} values)")),
            Err(err) => sys::log_err(&format!("[-] AI policy warnings: {err}")),
        }
        if rm_rf {
            sys::log("[!] --rm-rf: permanently removing AI Core, Copilot, Recall and AIFabric");
        } else {
            sys::log(
                "[*] Recall/Copilot/CoreAI removal skipped (use --rm-rf to remove permanently)",
            );
        }
    }

    if do_defender {
        match policies::apply_defender_policies(&mut journal) {
            Ok(count) => sys::log(&format!("[+] Defender policies applied ({count} values)")),
            Err(err) => sys::log_err(&format!("[-] Defender policy warnings: {err}")),
        }
    }

    match tasks::disable_targets(&mut journal, work.path(), do_defender, do_ai) {
        Ok(count) => sys::log(&format!("[+] Scheduled tasks disabled ({count} tasks)")),
        Err(err) => sys::log_err(&format!("[-] Scheduled task disable failed: {err}")),
    }

    let mut ifeo_owned: Vec<String> = Vec::new();
    let mut services: Vec<&str> = Vec::new();
    if do_defender {
        for target in DEFENDER_IFEO {
            ifeo_owned.push((*target).to_owned());
        }
        services.extend_from_slice(DEFENDER_SERVICES);
    }
    if do_ai {
        for target in ai::discover_ai_exe_names() {
            if !ifeo_owned
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&target))
            {
                ifeo_owned.push(target);
            }
        }
        services.extend_from_slice(AI_SERVICES);
    }
    let ifeo_targets: Vec<&str> = ifeo_owned.iter().map(|target| target.as_str()).collect();
    ifeo::capture_targets(&mut journal, &ifeo_targets)?;
    if let Err(err) = ifeo::block_targets(work.path(), &ifeo_targets) {
        sys::log_err(&format!("[-] IFEO block failed: {err}"));
    } else {
        sys::log(&format!("[+] IFEO blocks applied ({} executables)", ifeo_targets.len()));
    }

    let existing_services: Vec<&str> = services
        .iter()
        .copied()
        .filter(|service| service_start(service).is_some())
        .collect();
    capture_services(&mut journal, &existing_services)?;
    if !existing_services.is_empty() {
        match btr::disable_services(work.path(), &existing_services) {
            Ok(list) => sys::log(&format!(
                "[+] Service start disabled via BTR: {}",
                list.join(", ")
            )),
            Err(err) => {
                let mut disabled: Vec<&str> = Vec::new();
                let mut failed: Vec<String> = Vec::new();
                for service in &existing_services {
                    match reg::write_service_start_direct(service, 4) {
                        Ok(()) if service_start(service) == Some(4) => disabled.push(service),
                        Ok(()) => failed.push(format!("{service}: Start did not change")),
                        Err(write_err) => failed.push(write_err),
                    }
                }
                if failed.is_empty() {
                    sys::log(&format!(
                        "[+] Service start disabled via direct registry write: {}",
                        disabled.join(", ")
                    ));
                } else {
                    sys::log_err(&format!("[-] BTR service disable failed: {err}"));
                    if !disabled.is_empty() {
                        sys::log(&format!(
                            "[+] Service start disabled via direct registry write: {}",
                            disabled.join(", ")
                        ));
                    }
                    sys::log_err(&format!(
                        "[-] Service start disable failed: {}",
                        failed.join("; ")
                    ));
                }
            }
        }
    }

    if do_ai {
        match sys::stop_service("WSAIFabricSvc", 3000) {
            Ok(()) => sys::log("[+] WSAIFabricSvc stopped"),
            Err(err) => sys::log_err(&format!("[-] WSAIFabricSvc stop: {err}")),
        }
    }

    let mut survivors: Vec<(u32, String)> = Vec::new();
    for attempt in 0..2 {
        let mut targets = collect_targets(do_defender, do_ai);
        if do_ai {
            if let Some(pid) = sys::query_service_pid("WSAIFabricSvc") {
                if pid != 0 && !targets.iter().any(|(existing, _)| *existing == pid) {
                    targets.push((pid, String::from("WSAIFabricSvc")));
                }
            }
        }
        if targets.is_empty() {
            survivors.clear();
            break;
        }
        if attempt > 0 {
            sys::log(&format!("[*] Retry kill for {} remaining process(es)", targets.len()));
        } else {
            let names: Vec<String> = targets
                .iter()
                .map(|(pid, name)| format!("{name}:{pid}"))
                .collect();
            sys::log(&format!("[*] Target processes: {}", names.join(", ")));
        }
        let report = kernel::kill_processes(work.path(), &targets);
        survivors = report.failed;
        std::thread::sleep(std::time::Duration::from_millis(600));
    }

    let remaining = collect_targets(do_defender, do_ai);
    if !remaining.is_empty() {
        let names: Vec<String> = remaining
            .iter()
            .map(|(pid, name)| format!("{name}:{pid}"))
            .collect();
        return Err(format!("processes still running: {}", names.join(", ")));
    }
    if !survivors.is_empty() {
        let names: Vec<String> = survivors
            .iter()
            .map(|(pid, name)| format!("{name}:{pid}"))
            .collect();
        return Err(format!("termination failures: {}", names.join(", ")));
    }
    sys::log("[+] All target processes terminated");
    if do_defender {
        cleanup_loader_exclusion(work.path());
    }
    if rm_rf {
        journal.mark_irreversible();
        journal.save()?;
        sys::log("[!] Journal marked irreversible; reset cannot restore removed files or packages");
        rmrf::run(work.path(), do_defender, do_ai)?;
        journal.clear_entries();
        journal.save()?;
        sys::log("[+] --rm-rf removal complete");
    } else if !journal.is_empty() {
        sys::log(&format!(
            "[*] Captured {} entries in {}; run 'live-killer reset' to restore",
            journal.len(),
            journal.path().display()
        ));
    }
    return Ok(());
}

fn cleanup_loader_exclusion(work_dir: &Path) {
    let path = match std::env::var("WF_LOADER_EXCLUSION_PATH") {
        Ok(value) if !value.is_empty() => value,
        _ => return,
    };
    let wanted = path.trim_end_matches('\\');
    let subkey = r"SOFTWARE\Microsoft\Windows Defender\Exclusions\Paths";
    let key = match RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(subkey) {
        Ok(key) => key,
        Err(_) => return,
    };
    let names: Vec<String> = key
        .enum_values()
        .flatten()
        .filter(|(name, _)| name.trim_end_matches('\\').eq_ignore_ascii_case(wanted))
        .map(|(name, _)| name)
        .collect();
    if names.is_empty() {
        return;
    }
    let key_nt = r"\Registry\Machine\SOFTWARE\Microsoft\Windows Defender\Exclusions\Paths";
    let actions: Vec<btr::BtrAction<'_>> = names
        .iter()
        .map(|name| btr::BtrAction::DeleteValue(key_nt, name.as_str()))
        .collect();
    match btr::execute_live(work_dir, &actions) {
        Ok(()) => {}
        Err(err) => sys::log_err(&format!("[-] loader Defender exclusion cleanup: {err}")),
    }
    return;
}

fn service_rank(name: &str) -> u8 {
    return match name.to_ascii_lowercase().as_str() {
        "windefend" => 0,
        "wdfilter" | "wdboot" | "wdnisdrv" => 1,
        "mdcoresvc" => 2,
        "wdnissvc" => 3,
        "wsaifabricsvc" => 4,
        _ => 5,
    };
}

fn run_reset() -> Result<(), String> {
    sys::log("[*] live-killer: reset");
    let mut journal = Journal::open_default()?;
    if journal.is_irreversible() {
        return Err(String::from(
            "journal is marked irreversible by --rm-rf; removed files and packages cannot be restored",
        ));
    }
    if journal.is_empty() {
        sys::log("[*] Nothing to restore");
        return Ok(());
    }
    let work = WorkDir::create()?;
    let mut errors: Vec<String> = Vec::new();
    let keys = journal.keys();

    let mut registry_items: Vec<(String, String, String, RegistryState)> = Vec::new();
    let mut registry_key_items: Vec<(String, String, bool)> = Vec::new();
    let mut ifeo_items: Vec<(String, String, IfeoState)> = Vec::new();
    let mut service_items: Vec<(String, String, ServiceState)> = Vec::new();
    let mut task_items: Vec<(String, String, String, TaskState)> = Vec::new();
    for key in keys {
        let Some(entry) = journal.get(&key) else {
            continue;
        };
        match entry {
            Entry::Registry { path, name, state } => {
                registry_items.push((key.clone(), path.clone(), name.clone(), state.clone()));
            }
            Entry::RegistryKey { path, existed } => {
                registry_key_items.push((key.clone(), path.clone(), *existed));
            }
            Entry::Ifeo { target, state } => {
                ifeo_items.push((key.clone(), target.clone(), state.clone()));
            }
            Entry::Service { name, state } => {
                service_items.push((key.clone(), name.clone(), state.clone()));
            }
            Entry::Task { path, name, state } => {
                task_items.push((key.clone(), path.clone(), name.clone(), state.clone()));
            }
        }
    }

    let mut restored_registry = 0usize;
    let mut sweep_paths: Vec<String> = Vec::new();
    for (key, path, name, state) in &registry_items {
        match reg::restore_registry(path, name, state) {
            Ok(()) => {
                if let RegistryState::Absent { created, .. } = state {
                    sweep_paths.extend(reg::created_paths(path, created));
                }
                journal.take(key);
                restored_registry += 1;
            }
            Err(err) => errors.push(err),
        }
    }
    if restored_registry > 0 {
        journal.save()?;
        sys::log(&format!("[+] Restored {restored_registry} registry values"));
    }
    if !sweep_paths.is_empty() {
        let (removed, sweep_errors) = reg::sweep_created(&sweep_paths);
        for err in sweep_errors {
            sys::log(&format!("[!] {err}"));
        }
        if removed > 0 {
            sys::log(&format!("[+] Removed {removed} empty policy keys"));
        }
    }

    if !registry_key_items.is_empty() {
        let mut restored_keys = 0usize;
        for (key, path, existed) in &registry_key_items {
            match reg::restore_registry_key(path, *existed) {
                Ok(()) => {
                    journal.take(key);
                    restored_keys += 1;
                }
                Err(err) => errors.push(err),
            }
        }
        if restored_keys > 0 {
            journal.save()?;
            sys::log(&format!("[+] Restored {restored_keys} registry keys"));
        }
    }

    if !ifeo_items.is_empty() {
        let requests: Vec<(String, IfeoState)> = ifeo_items
            .iter()
            .map(|(_, target, state)| (target.clone(), state.clone()))
            .collect();
        match ifeo::restore_targets(work.path(), &requests) {
            Ok(()) => {
                let count = ifeo_items.len();
                for (key, _, _) in &ifeo_items {
                    journal.take(key);
                }
                journal.save()?;
                sys::log(&format!("[+] Restored {count} IFEO entries"));
            }
            Err(err) => errors.push(format!("IFEO restore failed: {err}")),
        }
    }

    if !task_items.is_empty() {
        let requests: Vec<(String, String, bool)> = task_items
            .iter()
            .map(|(_, path, name, state)| (path.clone(), name.clone(), state.enabled))
            .collect();
        match tasks::restore_tasks(work.path(), &requests) {
            Ok(()) => {
                let count = task_items.len();
                for (key, _, _, _) in &task_items {
                    journal.take(key);
                }
                journal.save()?;
                sys::log(&format!("[+] Restored {count} scheduled tasks"));
            }
            Err(err) => errors.push(format!("scheduled task restore failed: {err}")),
        }
    }

    if !service_items.is_empty() {
        let changes: Vec<(&str, u32)> = service_items
            .iter()
            .map(|(_, name, state)| (name.as_str(), state.start))
            .collect();
        if let Err(err) = btr::set_service_starts(work.path(), &changes) {
            sys::log_err(&format!(
                "[-] BTR service start restore failed: {err}; trying direct writes"
            ));
            for (_, name, state) in &service_items {
                if let Err(direct) = reg::write_service_start_direct(name, state.start) {
                    sys::log_err(&format!("[-] {direct}"));
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        let mut ordered: Vec<&(String, String, ServiceState)> = service_items.iter().collect();
        ordered.sort_by(|left, right| {
            service_rank(&left.1)
                .cmp(&service_rank(&right.1))
                .then_with(|| left.1.cmp(&right.1))
        });
        let mut restored_services = 0usize;
        let mut deferred_services = 0usize;
        for (key, name, state) in ordered {
            let current = service_start(name);
            if current != Some(state.start) {
                errors.push(format!(
                    "service {name} Start is {current:?}, expected {}",
                    state.start
                ));
                continue;
            }
            if state.running {
                let mut started = false;
                let mut disabled = false;
                let mut last_error = String::new();
                for _ in 0..4 {
                    let running = sys::query_service(name)
                        .map(|info| info.state == SERVICE_RUNNING)
                        .unwrap_or(false);
                    if running {
                        started = true;
                        break;
                    }
                    match sys::start_service(name, 15000) {
                        Ok(()) => {
                            started = true;
                            break;
                        }
                        Err(err) => {
                            disabled = err.is_disabled();
                            last_error = err.message().to_owned();
                            std::thread::sleep(std::time::Duration::from_millis(700));
                        }
                    }
                }
                if !started {
                    if disabled {
                        deferred_services += 1;
                    } else {
                        errors.push(format!("start service {name}: {last_error}"));
                        continue;
                    }
                }
            }
            journal.take(key);
            restored_services += 1;
        }
        if restored_services > 0 {
            journal.save()?;
            sys::log(&format!("[+] Restored {restored_services} services"));
        }
        if deferred_services > 0 {
            sys::log(&format!(
                "[!] Reboot required to start {deferred_services} service(s); SCM cached the disabled state, Start values are restored"
            ));
        }
    }

    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    return Ok(());
}

pub fn run() -> ExitCode {
    sys::init_log(false);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut rm_rf = false;
    let mut mode: Option<String> = None;
    for arg in args {
        let lower = arg.to_ascii_lowercase();
        if lower == "--rm-rf" {
            rm_rf = true;
            continue;
        }
        if mode.is_none() {
            mode = Some(lower);
        } else {
            sys::log_err(&format!("[-] unexpected argument: {lower}"));
            usage();
            return ExitCode::from(2);
        }
    }
    let mut mode = mode.unwrap_or_default();
    if mode == "help" || mode == "-h" || mode == "--help" {
        usage();
        return ExitCode::SUCCESS;
    }
    if mode == "status" {
        if rm_rf {
            sys::log_err("[-] --rm-rf cannot be used with status");
            return ExitCode::from(2);
        }
        run_status();
        return ExitCode::SUCCESS;
    }
    if mode == "--reset" {
        mode = String::from("reset");
    }
    if mode == "reset" {
        if rm_rf {
            sys::log_err("[-] --rm-rf cannot be used with reset");
            return ExitCode::from(2);
        }
        if let Err(err) = setup_privileges() {
            sys::log_err(&format!("[-] {err}"));
            return ExitCode::from(2);
        }
        return match run_reset() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                sys::log_err(&format!("[-] {err}"));
                ExitCode::from(1)
            }
        };
    }
    let (do_defender, do_ai) = match mode.as_str() {
        "" => (true, true),
        "defender" => (true, false),
        "ai" => (false, true),
        other => {
            sys::log_err(&format!("[-] unknown command: {other}"));
            usage();
            return ExitCode::from(2);
        }
    };
    if let Err(err) = setup_privileges() {
        sys::log_err(&format!("[-] {err}"));
        return ExitCode::from(2);
    }
    match run_kill(do_defender, do_ai, rm_rf) {
        Ok(()) => return ExitCode::SUCCESS,
        Err(err) => {
            sys::log_err(&format!("[-] {err}"));
            return ExitCode::from(1);
        }
    }
}

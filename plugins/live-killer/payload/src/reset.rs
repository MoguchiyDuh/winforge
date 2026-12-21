use std::path::Path;

use live_killer_core::platform as sys;

use crate::journal::{Entry, IfeoState, Journal, RegistryState, ServiceState, TaskState};
use crate::registry as reg;
use crate::workdir::WorkDir;
use crate::{btr, ifeo, tasks};

const SERVICE_RUNNING: u32 = 4;

type RegistryItem = (String, String, String, RegistryState);
type RegistryKeyItem = (String, String, bool);
type IfeoItem = (String, String, IfeoState);
type ServiceItem = (String, String, ServiceState);
type TaskItem = (String, String, String, TaskState);

struct Entries {
    registry: Vec<RegistryItem>,
    registry_keys: Vec<RegistryKeyItem>,
    ifeo: Vec<IfeoItem>,
    services: Vec<ServiceItem>,
    tasks: Vec<TaskItem>,
}

fn collect_entries(journal: &Journal) -> Entries {
    let mut entries = Entries {
        registry: Vec::new(),
        registry_keys: Vec::new(),
        ifeo: Vec::new(),
        services: Vec::new(),
        tasks: Vec::new(),
    };
    for key in journal.keys() {
        let Some(entry) = journal.get(&key) else {
            continue;
        };
        match entry {
            Entry::Registry { path, name, state } => {
                entries
                    .registry
                    .push((key, path.clone(), name.clone(), state.clone()));
            }
            Entry::RegistryKey { path, existed } => {
                entries.registry_keys.push((key, path.clone(), *existed));
            }
            Entry::Ifeo { target, state } => {
                entries.ifeo.push((key, target.clone(), state.clone()));
            }
            Entry::Service { name, state } => {
                entries.services.push((key, name.clone(), state.clone()));
            }
            Entry::Task { path, name, state } => {
                entries.tasks.push((key, path.clone(), name.clone(), state.clone()));
            }
        }
    }
    entries
}

fn restore_registry_values(
    journal: &mut Journal,
    items: &[RegistryItem],
    errors: &mut Vec<String>,
) -> Result<(), String> {
    let mut restored = 0usize;
    let mut sweep_paths: Vec<String> = Vec::new();
    for (key, path, name, state) in items {
        match reg::restore_registry(path, name, state) {
            Ok(()) => {
                if let RegistryState::Absent { created, .. } = state {
                    sweep_paths.extend(reg::created_paths(path, created));
                }
                journal.take(key);
                restored += 1;
            }
            Err(err) => errors.push(err),
        }
    }
    if restored > 0 {
        journal.save()?;
        sys::log(&format!("[+] Restored {restored} registry values"));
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
    Ok(())
}

fn restore_registry_keys(
    journal: &mut Journal,
    items: &[RegistryKeyItem],
    errors: &mut Vec<String>,
) -> Result<(), String> {
    if items.is_empty() {
        return Ok(());
    }
    let mut restored = 0usize;
    for (key, path, existed) in items {
        match reg::restore_registry_key(path, *existed) {
            Ok(()) => {
                journal.take(key);
                restored += 1;
            }
            Err(err) => errors.push(err),
        }
    }
    if restored > 0 {
        journal.save()?;
        sys::log(&format!("[+] Restored {restored} registry keys"));
    }
    Ok(())
}

fn restore_ifeo_entries(
    journal: &mut Journal,
    work_dir: &Path,
    items: &[IfeoItem],
    errors: &mut Vec<String>,
) -> Result<(), String> {
    if items.is_empty() {
        return Ok(());
    }
    let requests: Vec<(String, IfeoState)> = items
        .iter()
        .map(|(_, target, state)| (target.clone(), state.clone()))
        .collect();
    match ifeo::restore_targets(work_dir, &requests) {
        Ok(()) => {
            let count = items.len();
            for (key, _, _) in items {
                journal.take(key);
            }
            journal.save()?;
            sys::log(&format!("[+] Restored {count} IFEO entries"));
        }
        Err(err) => errors.push(format!("IFEO restore failed: {err}")),
    }
    Ok(())
}

fn restore_task_entries(
    journal: &mut Journal,
    work_dir: &Path,
    items: &[TaskItem],
    errors: &mut Vec<String>,
) -> Result<(), String> {
    if items.is_empty() {
        return Ok(());
    }
    let requests: Vec<(String, String, bool)> = items
        .iter()
        .map(|(_, path, name, state)| (path.clone(), name.clone(), state.enabled))
        .collect();
    match tasks::restore_tasks(work_dir, &requests) {
        Ok(()) => {
            let count = items.len();
            for (key, _, _, _) in items {
                journal.take(key);
            }
            journal.save()?;
            sys::log(&format!("[+] Restored {count} scheduled tasks"));
        }
        Err(err) => errors.push(format!("scheduled task restore failed: {err}")),
    }
    Ok(())
}

fn service_rank(name: &str) -> u8 {
    match name.to_ascii_lowercase().as_str() {
        "windefend" => 0,
        "wdfilter" | "wdboot" | "wdnisdrv" => 1,
        "mdcoresvc" => 2,
        "wdnissvc" => 3,
        "wsaifabricsvc" => 4,
        _ => 5,
    }
}

fn restore_services(
    work_dir: &Path,
    journal: &mut Journal,
    items: &[ServiceItem],
    errors: &mut Vec<String>,
) -> Result<(), String> {
    if items.is_empty() {
        return Ok(());
    }
    let changes: Vec<(&str, u32)> = items
        .iter()
        .map(|(_, name, state)| (name.as_str(), state.start))
        .collect();
    if let Err(err) = btr::set_service_starts(work_dir, &changes) {
        sys::log_err(&format!(
            "[-] BTR service start restore failed: {err}; trying direct writes"
        ));
        for (_, name, state) in items {
            if let Err(direct) = reg::write_service_start_direct(name, state.start) {
                sys::log_err(&format!("[-] {direct}"));
            }
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    let mut ordered: Vec<&ServiceItem> = items.iter().collect();
    ordered.sort_by(|left, right| {
        service_rank(&left.1)
            .cmp(&service_rank(&right.1))
            .then_with(|| left.1.cmp(&right.1))
    });
    let mut restored = 0usize;
    let mut deferred = 0usize;
    for (key, name, state) in ordered {
        let current = sys::service_start(name);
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
                    deferred += 1;
                } else {
                    errors.push(format!("start service {name}: {last_error}"));
                    continue;
                }
            }
        }
        journal.take(key);
        restored += 1;
    }
    if restored > 0 {
        journal.save()?;
        sys::log(&format!("[+] Restored {restored} services"));
    }
    if deferred > 0 {
        sys::log(&format!(
            "[!] Reboot required to start {deferred} service(s); SCM cached the disabled state, Start values are restored"
        ));
    }
    Ok(())
}

pub fn run() -> Result<(), String> {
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
    let entries = collect_entries(&journal);

    restore_registry_values(&mut journal, &entries.registry, &mut errors)?;
    restore_registry_keys(&mut journal, &entries.registry_keys, &mut errors)?;
    restore_ifeo_entries(&mut journal, work.path(), &entries.ifeo, &mut errors)?;
    restore_task_entries(&mut journal, work.path(), &entries.tasks, &mut errors)?;
    restore_services(work.path(), &mut journal, &entries.services, &mut errors)?;

    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    Ok(())
}

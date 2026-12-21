use std::path::Path;

use live_killer_core::platform as sys;
use live_killer_core::status::collect_targets;
use live_killer_core::targets;

use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

use crate::journal::{Entry, Journal, ServiceState};
use crate::registry as reg;
use crate::workdir::WorkDir;
use crate::{ai, btr, ifeo, kernel, policies, tasks};

const SERVICE_RUNNING: u32 = 4;

fn disable_amsi_providers(journal: &mut Journal) -> Result<usize, String> {
    let mut removed = 0usize;
    for subkey in targets::AMSI_PROVIDER_KEYS {
        let path = format!("HKLM\\{subkey}");
        match reg::delete_registry_key_captured(journal, &path) {
            Ok(true) => removed += 1,
            Ok(false) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(removed)
}

fn capture_services(journal: &mut Journal, services: &[&str]) -> Result<(), String> {
    let mut changed = false;
    for service in services {
        let key = crate::journal::service_key(service);
        if journal.contains(&key) {
            continue;
        }
        let start = match sys::service_start(service) {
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
    Ok(())
}

fn target_processes(do_defender: bool, do_ai: bool) -> (Vec<String>, Vec<&'static str>) {
    let mut ifeo_owned: Vec<String> = Vec::new();
    let mut services: Vec<&str> = Vec::new();
    if do_defender {
        for target in targets::DEFENDER_IFEO {
            ifeo_owned.push((*target).to_owned());
        }
        services.extend_from_slice(targets::DEFENDER_SERVICES);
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
        services.extend_from_slice(targets::AI_SERVICES);
    }
    (ifeo_owned, services)
}

fn apply_ifeo(journal: &mut Journal, work_dir: &Path, owned: &[String]) -> Result<(), String> {
    let targets: Vec<&str> = owned.iter().map(|target| target.as_str()).collect();
    ifeo::capture_targets(journal, &targets)?;
    if let Err(err) = ifeo::block_targets(work_dir, &targets) {
        sys::log_err(&format!("[-] IFEO block failed: {err}"));
    } else {
        sys::log(&format!(
            "[+] IFEO blocks applied ({} executables)",
            targets.len()
        ));
    }
    Ok(())
}

fn disable_existing_services(
    work_dir: &Path,
    journal: &mut Journal,
    services: &[&str],
) -> Result<(), String> {
    let existing: Vec<&str> = services
        .iter()
        .copied()
        .filter(|service| sys::service_start(service).is_some())
        .collect();
    capture_services(journal, &existing)?;
    if existing.is_empty() {
        return Ok(());
    }
    match btr::disable_services(work_dir, &existing) {
        Ok(list) => sys::log(&format!(
            "[+] Service start disabled via BTR: {}",
            list.join(", ")
        )),
        Err(err) => {
            let mut disabled: Vec<&str> = Vec::new();
            let mut failed: Vec<String> = Vec::new();
            for service in &existing {
                match reg::write_service_start_direct(service, 4) {
                    Ok(()) if sys::service_start(service) == Some(4) => disabled.push(service),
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
    Ok(())
}

fn format_processes(items: &[(u32, String)]) -> String {
    items
        .iter()
        .map(|(pid, name)| format!("{name}:{pid}"))
        .collect::<Vec<String>>()
        .join(", ")
}

fn terminate_targets(work_dir: &Path, do_defender: bool, do_ai: bool) -> Result<(), String> {
    let mut survivors: Vec<(u32, String)> = Vec::new();
    for attempt in 0..2 {
        let mut current = collect_targets(do_defender, do_ai);
        if do_ai
            && let Some(pid) = sys::query_service_pid("WSAIFabricSvc")
            && pid != 0
            && !current.iter().any(|(existing, _)| *existing == pid)
        {
            current.push((pid, String::from("WSAIFabricSvc")));
        }
        if current.is_empty() {
            survivors.clear();
            break;
        }
        if attempt > 0 {
            sys::log(&format!(
                "[*] Retry kill for {} remaining process(es)",
                current.len()
            ));
        } else {
            sys::log(&format!(
                "[*] Target processes: {}",
                format_processes(&current)
            ));
        }
        let report = kernel::kill_processes(work_dir, &current);
        survivors = report.failed;
        std::thread::sleep(std::time::Duration::from_millis(600));
    }

    let remaining = collect_targets(do_defender, do_ai);
    if !remaining.is_empty() {
        return Err(format!(
            "processes still running: {}",
            format_processes(&remaining)
        ));
    }
    if !survivors.is_empty() {
        return Err(format!(
            "termination failures: {}",
            format_processes(&survivors)
        ));
    }
    sys::log("[+] All target processes terminated");
    Ok(())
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
    if let Err(err) = btr::execute_live(work_dir, &actions) {
        sys::log_err(&format!("[-] loader Defender exclusion cleanup: {err}"));
    }
}

pub fn run(do_defender: bool, do_ai: bool, rm_rf: bool) -> Result<(), String> {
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

    let (ifeo_owned, services) = target_processes(do_defender, do_ai);
    apply_ifeo(&mut journal, work.path(), &ifeo_owned)?;
    disable_existing_services(work.path(), &mut journal, &services)?;

    if do_ai {
        match sys::stop_service("WSAIFabricSvc", 3000) {
            Ok(()) => sys::log("[+] WSAIFabricSvc stopped"),
            Err(err) => sys::log_err(&format!("[-] WSAIFabricSvc stop: {err}")),
        }
    }

    terminate_targets(work.path(), do_defender, do_ai)?;
    if do_defender {
        cleanup_loader_exclusion(work.path());
    }
    if rm_rf {
        journal.mark_irreversible();
        journal.save()?;
        sys::log(
            "[!] Journal marked irreversible; reset cannot restore removed files or packages",
        );
        crate::rmrf::run(work.path(), do_defender, do_ai)?;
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
    Ok(())
}

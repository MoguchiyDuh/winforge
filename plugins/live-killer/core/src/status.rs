use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

use crate::platform::{log, process_path, processes, query_service, service_start};
use crate::targets::{
    AI_IFEO, AI_SERVICES, DEFENDER_IFEO, DEFENDER_SERVICES, is_ai_process, is_defender_process,
};

pub fn usage() {
    println!("live-killer - live Windows Defender and AI feature killer");
    println!("usage: live-killer [defender|ai|reset|status|help] [--rm-rf]");
    println!("  (no mode)   disable Defender and AI features, reversible with reset (default)");
    println!("  defender    disable Defender services, drivers, tasks, executables and Security Center");
    println!("  ai          disable Windows AI service, tasks, policies and AI executables");
    println!("  reset       restore the state captured before the first run");
    println!("  status      show relevant processes, services and IFEO blocks");
    println!("  --rm-rf     permanently remove Defender/AI Core files, packages, registry, tasks and caches");
}

fn debugger_for(target: &str) -> Option<String> {
    let path = format!(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\{target}"
    );
    let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(&path).ok()?;
    return key.get_value::<String, _>("Debugger").ok();
}

pub fn collect_targets(do_defender: bool, do_ai: bool) -> Vec<(u32, String)> {
    let mut result: Vec<(u32, String)> = Vec::new();
    for process in processes() {
        if process.pid <= 4 {
            continue;
        }
        if result.iter().any(|(pid, _)| *pid == process.pid) {
            continue;
        }
        if do_defender && is_defender_process(&process.name) {
            result.push((process.pid, process.name));
            continue;
        }
        if do_ai {
            let path = process_path(process.pid);
            if is_ai_process(&process.name, path.as_deref()) {
                result.push((process.pid, process.name));
            }
        }
    }
    return result;
}

pub fn run_status() {
    let defender_targets = collect_targets(true, false);
    let ai_targets = collect_targets(false, true);
    let mut defender_pids: Vec<String> = Vec::new();
    for (pid, name) in defender_targets {
        defender_pids.push(format!("{name}:{pid}"));
    }
    let mut ai_pids: Vec<String> = Vec::new();
    for (pid, name) in ai_targets {
        ai_pids.push(format!("{name}:{pid}"));
    }
    if defender_pids.is_empty() {
        log("[*] Defender processes: none");
    } else {
        log(&format!(
            "[*] Defender processes: {}",
            defender_pids.join(", ")
        ));
    }
    if ai_pids.is_empty() {
        log("[*] AI processes: none");
    } else {
        log(&format!("[*] AI processes: {}", ai_pids.join(", ")));
    }
    let mut services: Vec<&str> = Vec::new();
    services.extend_from_slice(DEFENDER_SERVICES);
    services.extend_from_slice(AI_SERVICES);
    for service in services {
        let state = match query_service(service) {
            Some(info) => match info.state {
                1 => String::from("stopped"),
                4 => format!("running(pid={})", info.pid),
                other => format!("state={other}"),
            },
            None => String::from("absent"),
        };
        let start = match service_start(service) {
            Some(value) => value.to_string(),
            None => String::from("?"),
        };
        log(&format!(
            "[*] service {service}: state={state} start={start}"
        ));
    }
    for target in DEFENDER_IFEO.iter().chain(AI_IFEO.iter()) {
        if let Some(debugger) = debugger_for(target) {
            log(&format!("[*] IFEO {target}: Debugger={debugger}"));
        }
    }
}

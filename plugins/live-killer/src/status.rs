use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

use crate::{ai, sys};

pub const DEFENDER_SERVICES: &[&str] = &[
    "WinDefend",
    "WdFilter",
    "WdBoot",
    "WdNisDrv",
    "WdNisSvc",
    "Sense",
    "MDCoreSvc",
    "SecurityHealthService",
    "wscsvc",
    "MsSecCore",
    "MsSecFlt",
    "MsSecWfp",
    "webthreatdefsvc",
    "webthreatdefusersvc",
];
pub const AI_SERVICES: &[&str] = &["WSAIFabricSvc"];
pub const DEFENDER_IFEO: &[&str] = &[
    "MsMpEng.exe",
    "MpDefenderCoreService.exe",
    "NisSrv.exe",
    "SecurityHealthService.exe",
    "SecurityHealthSystray.exe",
    "SecurityHealthHost.exe",
    "MsSense.exe",
    "MpCmdRun.exe",
    "MpSigStub.exe",
    "MpCopyAccelerator.exe",
    "MpDlpCmd.exe",
    "MpDlpService.exe",
    "DlpUserAgent.exe",
    "MipDlp.exe",
    "mpextms.exe",
    "ConfigSecurityPolicy.exe",
    "OfflineScannerShell.exe",
    "SenseCM.exe",
    "SenseDlpProcessor.exe",
    "SenseDlpService.exe",
    "SenseFx.exe",
    "SenseGPParser.exe",
    "SenseIdentity.exe",
    "SenseImdsCollector.exe",
    "SenseIR.exe",
    "SenseNAS.exe",
    "SenseNdr.exe",
    "SenseSampleUploader.exe",
    "SenseTracer.exe",
    "SenseTVM.exe",
    "SenseCE.exe",
    "SenseTask.exe",
    "wscadminui.exe",
    "WSCollect.exe",
];
const AI_IFEO: &[&str] = &[
    "ClickToDo.exe",
    "aicontext.exe",
    "CoPilotLibraryBroker.exe",
    "Copilot.exe",
    "Recall.exe",
    "AIXHost.exe",
];
const DEFENDER_PROCESS_NAMES: &[&str] = &[
    "msmpeng.exe",
    "mpdefendercoreservice.exe",
    "nissrv.exe",
    "securityhealthservice.exe",
    "securityhealthsystray.exe",
    "securityhealthhost.exe",
    "mssense.exe",
    "mpcmdrun.exe",
    "mpsigstub.exe",
    "mpcopyaccelerator.exe",
    "mpdlpcmd.exe",
    "mpdlpservice.exe",
    "dlpuseragent.exe",
    "mipdlp.exe",
    "mpextms.exe",
    "configsecuritypolicy.exe",
    "offlinescannershell.exe",
    "sensecm.exe",
    "sensedlpprocessor.exe",
    "sensedlpservice.exe",
    "sensefx.exe",
    "sensegpparser.exe",
    "senseidentity.exe",
    "senseimdscollector.exe",
    "senseir.exe",
    "sensenas.exe",
    "sensendr.exe",
    "sensesampleuploader.exe",
    "sensetracer.exe",
    "sensetvm.exe",
    "sensece.exe",
    "sensetask.exe",
    "wscadminui.exe",
    "wsccollect.exe",
];

pub fn usage() {
    println!("live-killer - live Windows Defender and AI feature killer");
    println!("usage: live-killer [defender|ai|reset|status|help] [--rm-rf]");
    println!("  (no mode)   disable Defender and AI features, reversible with reset (default)");
    println!("  defender    disable Defender services, drivers, tasks, executables and Security Center");
    println!("  ai          disable Windows AI service, tasks, policies and AI executables");
    println!("  reset       restore the state captured before the first run");
    println!("  status      show relevant processes, services and IFEO blocks");
    println!("  --rm-rf     permanently remove Defender/AI Core files, packages, registry, tasks and caches");
    return;
}

pub use crate::sys::service_start;

fn debugger_for(target: &str) -> Option<String> {
    let path = format!(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\{target}"
    );
    let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(&path).ok()?;
    return key.get_value::<String, _>("Debugger").ok();
}

pub fn collect_targets(do_defender: bool, do_ai: bool) -> Vec<(u32, String)> {
    let mut result: Vec<(u32, String)> = Vec::new();
    for process in sys::processes() {
        if process.pid <= 4 {
            continue;
        }
        if result.iter().any(|(pid, _)| *pid == process.pid) {
            continue;
        }
        let lower_name = process.name.to_ascii_lowercase();
        if do_defender && DEFENDER_PROCESS_NAMES.contains(&lower_name.as_str()) {
            result.push((process.pid, process.name));
            continue;
        }
        if do_ai {
            let path = sys::process_path(process.pid);
            if ai::is_ai_process(&process.name, path.as_deref()) {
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
        sys::log("[*] Defender processes: none");
    } else {
        sys::log(&format!("[*] Defender processes: {}", defender_pids.join(", ")));
    }
    if ai_pids.is_empty() {
        sys::log("[*] AI processes: none");
    } else {
        sys::log(&format!("[*] AI processes: {}", ai_pids.join(", ")));
    }
    let mut services: Vec<&str> = Vec::new();
    services.extend_from_slice(DEFENDER_SERVICES);
    services.extend_from_slice(AI_SERVICES);
    for service in services {
        let state = match sys::query_service(service) {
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
        sys::log(&format!("[*] service {service}: state={state} start={start}"));
    }
    for target in DEFENDER_IFEO.iter().chain(AI_IFEO.iter()) {
        if let Some(debugger) = debugger_for(target) {
            sys::log(&format!("[*] IFEO {target}: Debugger={debugger}"));
        }
    }
    return;
}

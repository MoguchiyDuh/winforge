use std::fs;
use std::path::Path;
use std::time::Duration;

use winreg::RegKey;
use winreg::enums::{HKEY_LOCAL_MACHINE, HKEY_USERS};

use crate::ai;
use crate::appx;
use crate::btr::{self, BtrAction};
use crate::sys;

const DEFENDER_SERVICES: &[&str] = &[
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

const AI_SERVICES: &[&str] = &["WSAIFabricSvc"];

const DEFENDER_IFEO: &[&str] = &[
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

const DEFENDER_TREES: &[&str] = &[
    r"C:\Program Files\Windows Defender",
    r"C:\Program Files (x86)\Windows Defender",
    r"C:\Program Files\Windows Defender Advanced Threat Protection",
    r"C:\ProgramData\Microsoft\Windows Defender Advanced Threat Protection",
];

const DEFENDER_DRIVER_FILES: &[&str] = &[
    r"C:\Windows\System32\drivers\WdBoot.sys",
    r"C:\Windows\System32\drivers\WdFilter.sys",
    r"C:\Windows\System32\drivers\WdNisDrv.sys",
    r"C:\Windows\System32\drivers\WdDevFlt.sys",
    r"C:\Windows\System32\drivers\msseccore.sys",
    r"C:\Windows\System32\drivers\mssecflt.sys",
    r"C:\Windows\System32\drivers\mssecwfp.sys",
];

const DEFENDER_SYSTEM32_FILES: &[&str] = &[
    r"C:\Windows\System32\SecurityHealthAgent.dll",
    r"C:\Windows\System32\SecurityHealthCore.dll",
    r"C:\Windows\System32\SecurityHealthHost.exe",
    r"C:\Windows\System32\SecurityHealthProxyStub.dll",
    r"C:\Windows\System32\SecurityHealthService.exe",
    r"C:\Windows\System32\SecurityHealthSSO.dll",
    r"C:\Windows\System32\SecurityHealthSsoUdk.dll",
    r"C:\Windows\System32\SecurityHealthSystray.exe",
    r"C:\Windows\System32\SecurityHealthUdk.dll",
    r"C:\Windows\System32\SenseSubAuth.dll",
    r"C:\Windows\System32\wscadminui.exe",
    r"C:\Windows\System32\wscapi.dll",
    r"C:\Windows\System32\wscinterop.dll",
    r"C:\Windows\System32\wscisvif.dll",
    r"C:\Windows\System32\WSClient.dll",
    r"C:\Windows\System32\WSCollect.exe",
    r"C:\Windows\System32\wscproxystub.dll",
    r"C:\Windows\System32\wscsvc.dll",
    r"C:\Windows\System32\wscui.cpl",
];

const AI_FILES: &[&str] = &[
    r"C:\Windows\System32\WSAIFabricHost.dll",
    r"C:\Windows\System32\SettingsHandlers_Copilot.dll",
];

const AI_EVENT_CHANNELS: &[&str] = &[
    "Microsoft-Windows-AI-Platform/Admin",
    "Microsoft-Windows-AI-Platform/Operational",
    "Microsoft-Windows-AgentConnector-FilesAgent/Admin",
    "Microsoft-Windows-AgentConnector-FilesAgent/Operational",
    "Microsoft-Windows-AgentConnector-FileSearch/Admin",
    "Microsoft-Windows-AgentConnector-FileSearch/Operational",
    "Microsoft-Windows-AgentConnector-Settings/Admin",
    "Microsoft-Windows-AgentConnector-Settings/Operational",
];

const DEFENDER_EVENT_CHANNELS: &[&str] = &[
    "Microsoft-Windows-Windows Defender/Operational",
    "Microsoft-Windows-Windows Defender/WHC",
];

const AMSI_PROVIDER_KEYS: &[&str] = &[
    r"SOFTWARE\Microsoft\AMSI\Providers\{2781761E-28E0-4109-99FE-B9D127C57AFE}",
    r"SOFTWARE\Microsoft\AMSI\Providers2\{2781761E-28E0-4109-99FE-B9D127C57AFE}",
    r"SOFTWARE\Microsoft\AMSI\UacProviders\{2781761E-28E2-4109-99FE-B9D127C57AFE}",
];

const DEFENDER_CLASS_KEYS: &[&str] = &[
    r"SOFTWARE\Classes\CLSID\{2781761E-28E0-4109-99FE-B9D127C57AFE}",
    r"SOFTWARE\Classes\CLSID\{2781761E-28E2-4109-99FE-B9D127C57AFE}",
    r"SOFTWARE\Classes\WOW6432Node\CLSID\{2781761E-28E0-4109-99FE-B9D127C57AFE}",
    r"SOFTWARE\WOW6432Node\Classes\CLSID\{2781761E-28E0-4109-99FE-B9D127C57AFE}",
    r"SOFTWARE\Classes\Interface\{E2D74550-8E41-460E-BB51-52E1F9522134}",
    r"SOFTWARE\Classes\WOW6432Node\Interface\{E2D74550-8E41-460E-BB51-52E1F9522134}",
];

const AI_APPID_KEYS: &[&str] = &[
    r"SOFTWARE\Classes\AppID\{7ca5a1de-7a7d-4771-90c5-b8d925ee38f9}",
    r"SOFTWARE\Classes\AppID\{9ec0258c-3677-4556-a971-6bf73a31aa69}",
    r"SOFTWARE\Classes\AppID\{B6439085-A717-435D-A99A-8D2A153E0204}",
    r"SOFTWARE\Classes\WOW6432Node\AppID\{7ca5a1de-7a7d-4771-90c5-b8d925ee38f9}",
    r"SOFTWARE\Classes\WOW6432Node\AppID\{9ec0258c-3677-4556-a971-6bf73a31aa69}",
    r"SOFTWARE\Classes\WOW6432Node\AppID\{B6439085-A717-435D-A99A-8D2A153E0204}",
    r"SOFTWARE\WOW6432Node\Classes\AppID\{7ca5a1de-7a7d-4771-90c5-b8d925ee38f9}",
    r"SOFTWARE\WOW6432Node\Classes\AppID\{9ec0258c-3677-4556-a971-6bf73a31aa69}",
    r"SOFTWARE\WOW6432Node\Classes\AppID\{B6439085-A717-435D-A99A-8D2A153E0204}",
];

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

#[derive(Clone)]
enum Op {
    File(String),
    Dir(String),
    Key(String),
    Value(String, String),
}

fn hklm_exists(subkey: &str) -> bool {
    return RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(subkey)
        .is_ok();
}

fn hklm_value_exists(subkey: &str, name: &str) -> bool {
    let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(subkey) else {
        return false;
    };
    return key.get_raw_value(name).is_ok();
}

fn hku_exists(subkey: &str) -> bool {
    return RegKey::predef(HKEY_USERS).open_subkey(subkey).is_ok();
}

fn hku_value_exists(subkey: &str, name: &str) -> bool {
    let Ok(key) = RegKey::predef(HKEY_USERS).open_subkey(subkey) else {
        return false;
    };
    return key.get_raw_value(name).is_ok();
}

fn push_hklm_key(ops: &mut Vec<Op>, subkey: &str) {
    if hklm_exists(subkey) {
        ops.push(Op::Key(format!(r"\Registry\Machine\{subkey}")));
    }
    return;
}

fn push_hklm_value(ops: &mut Vec<Op>, subkey: &str, name: &str) {
    if hklm_value_exists(subkey, name) {
        ops.push(Op::Value(
            format!(r"\Registry\Machine\{subkey}"),
            name.to_owned(),
        ));
    }
    return;
}

fn push_hku_key(ops: &mut Vec<Op>, subkey: &str) {
    if hku_exists(subkey) {
        ops.push(Op::Key(format!(r"\Registry\User\{subkey}")));
    }
    return;
}

fn push_hku_value(ops: &mut Vec<Op>, subkey: &str, name: &str) {
    if hku_value_exists(subkey, name) {
        ops.push(Op::Value(
            format!(r"\Registry\User\{subkey}"),
            name.to_owned(),
        ));
    }
    return;
}

fn collect_path(ops: &mut Vec<Op>, path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        ops.push(Op::File(path.to_string_lossy().into_owned()));
        return;
    }
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            collect_path(ops, &entry.path());
        }
    }
    ops.push(Op::Dir(path.to_string_lossy().into_owned()));
    return;
}

fn push_existing_path(ops: &mut Vec<Op>, path: &str) {
    let target = Path::new(path);
    if fs::symlink_metadata(target).is_ok() {
        collect_path(ops, target);
    }
    return;
}

fn scan_dir<F>(ops: &mut Vec<Op>, root: &str, predicate: F)
where
    F: Fn(&str) -> bool,
{
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if predicate(&name) {
            collect_path(ops, &entry.path());
        }
    }
    return;
}

fn user_hive_names() -> Vec<String> {
    let mut result = Vec::new();
    let users = RegKey::predef(HKEY_USERS);
    for name in users.enum_keys().flatten() {
        let lower = name.to_ascii_lowercase();
        if lower == ".default"
            || lower == "s-1-5-18"
            || (lower.starts_with("s-1-5-21-") && !lower.ends_with("_classes"))
        {
            result.push(name);
        }
    }
    return result;
}

fn profile_roots() -> Vec<std::path::PathBuf> {
    let mut roots = Vec::new();
    if let Ok(entries) = fs::read_dir(r"C:\Users") {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                roots.push(path);
            }
        }
    }
    roots.push(std::path::PathBuf::from(
        r"C:\Windows\System32\config\systemprofile",
    ));
    if let Ok(entries) = fs::read_dir(r"C:\Windows\ServiceProfiles") {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                roots.push(path);
            }
        }
    }
    return roots;
}

fn collect_taskcache_ids(root: &RegKey, path: &str, ids: &mut Vec<String>) {
    let Ok(key) = root.open_subkey(path) else {
        return;
    };
    if let Ok(id) = key.get_value::<String, _>("Id") {
        let trimmed = id.trim_matches('\0').trim().to_owned();
        if trimmed.starts_with('{') && trimmed.ends_with('}') && !ids.contains(&trimmed) {
            ids.push(trimmed);
        }
    }
    for child in key.enum_keys().flatten() {
        let child_path = format!(r"{path}\{child}");
        collect_taskcache_ids(root, &child_path, ids);
    }
    return;
}

fn push_task_removal(ops: &mut Vec<Op>, tree_subkey: &str, tasks_dir: &str) {
    let root = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mut ids = Vec::new();
    collect_taskcache_ids(&root, tree_subkey, &mut ids);
    for id in ids {
        let task_key =
            format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Schedule\TaskCache\Tasks\{id}");
        if hklm_exists(&task_key) {
            ops.push(Op::Key(format!(r"\Registry\Machine\{task_key}")));
        }
    }
    if hklm_exists(tree_subkey) {
        ops.push(Op::Key(format!(r"\Registry\Machine\{tree_subkey}")));
    }
    push_existing_path(ops, tasks_dir);
    return;
}

fn walk_appx_store(
    ops: &mut Vec<Op>,
    key: &RegKey,
    rel: &str,
    do_defender: bool,
    do_ai: bool,
) {
    let lower_rel = rel.to_ascii_lowercase();
    if lower_rel == "deprovisioned"
        || lower_rel == "endoflife"
        || lower_rel == r"deleted\endoflife"
    {
        return;
    }
    for name in key.enum_keys().flatten() {
        let child_rel = if rel.is_empty() {
            name.clone()
        } else {
            format!(r"{rel}\{name}")
        };
        let matched = (do_ai && ai::matches_ai_name(&name))
            || (do_defender && ai::matches_defender_app_name(&name));
        if matched {
            ops.push(Op::Key(format!(
                r"\Registry\Machine\SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore\{child_rel}"
            )));
            continue;
        }
        if let Ok(child) = key.open_subkey(&name) {
            walk_appx_store(ops, &child, &child_rel, do_defender, do_ai);
        }
    }
    return;
}

fn push_appx_store_removal(ops: &mut Vec<Op>, do_defender: bool, do_ai: bool) {
    let store_subkey = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore";
    let Ok(store) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(store_subkey) else {
        return;
    };
    walk_appx_store(ops, &store, "", do_defender, do_ai);
    return;
}

fn push_publisher_removals(ops: &mut Vec<Op>, do_defender: bool, do_ai: bool) {
    let root_path = r"SOFTWARE\Microsoft\Windows\CurrentVersion\WINEVT\Publishers";
    let Ok(root) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(root_path) else {
        return;
    };
    for name in root.enum_keys().flatten() {
        let Ok(key) = root.open_subkey(&name) else {
            continue;
        };
        let mut matched = false;
        for value in key.enum_values().flatten() {
            let raw = value.1;
            let vtype = raw.vtype as u32;
            if vtype != 1 && vtype != 2 {
                continue;
            }
            let units: Vec<u16> = raw
                .bytes
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .take_while(|unit| *unit != 0)
                .collect();
            let text = String::from_utf16_lossy(&units).to_ascii_lowercase();
            let defender = text.contains(r"\windows defender")
                || text.contains("mpoav.dll")
                || text.contains("mpclient.dll")
                || text.contains("securityhealth")
                || text.contains("msmpeng")
                || text.contains("senseir.exe")
                || text.contains("mssense.exe");
            let ai = text.contains("wsaaifabric")
                || text.contains("coreai")
                || text.contains("copilot")
                || text.contains("writingassistant")
                || text.contains("windowsai")
                || text.contains("aifabric")
                || text.contains("settingshandlers_copilot");
            if (do_defender && defender) || (do_ai && ai) {
                matched = true;
                break;
            }
        }
        if matched {
            push_hklm_key(ops, &format!(r"{root_path}\{name}"));
        }
    }
    return;
}

fn push_defender_ops(ops: &mut Vec<Op>, late: &mut Vec<Op>) {
    for service in DEFENDER_SERVICES {
        push_hklm_key(ops, &format!(r"SYSTEM\CurrentControlSet\Services\{service}"));
    }
    for subkey in AMSI_PROVIDER_KEYS {
        push_hklm_key(ops, subkey);
    }
    for subkey in DEFENDER_CLASS_KEYS {
        push_hklm_key(ops, subkey);
    }
    let roots = [
        r"SOFTWARE\Microsoft\Windows Defender",
        r"SOFTWARE\Microsoft\Windows Defender Security Center",
        r"SOFTWARE\Policies\Microsoft\Windows Defender",
        r"SOFTWARE\WOW6432Node\Policies\Microsoft\Windows Defender",
        r"SOFTWARE\Microsoft\Windows Advanced Threat Protection",
        r"SOFTWARE\Microsoft\Windows Security Health",
        r"SOFTWARE\Policies\Microsoft\Microsoft Antimalware",
        r"SOFTWARE\Microsoft\RemovalTools\MpGears",
        r"SYSTEM\CurrentControlSet\Control\WMI\Autologger\DefenderAuditLogger",
        r"SYSTEM\CurrentControlSet\Control\WMI\Autologger\DefenderApiLogger",
        r"SOFTWARE\Microsoft\WindowsRuntime\Server\WebThreatDefSvc",
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\VolumeCaches\Windows Defender",
        r"SOFTWARE\Microsoft\Edge\NativeMessagingHosts\com.microsoft.defender.browser_extension.native_message_host",
        r"SOFTWARE\WOW6432Node\Microsoft\Edge\NativeMessagingHosts\com.microsoft.defender.browser_extension.native_message_host",
    ];
    for root in roots {
        push_hklm_key(ops, root);
    }
    push_publisher_removals(ops, true, false);
    push_hklm_value(
        ops,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Svchost",
        "WebThreatDefense",
    );
    const RUN: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
    const STARTUP: &str =
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    for name in ["SecurityHealth", "WindowsDefender"] {
        push_hklm_value(ops, RUN, name);
    }
    for name in ["SecurityHealth", "Windows Defender"] {
        push_hklm_value(ops, STARTUP, name);
    }
    for channel in DEFENDER_EVENT_CHANNELS {
        push_hklm_key(
            ops,
            &format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\WINEVT\Channels\{channel}"),
        );
    }
    push_task_removal(
        ops,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Schedule\TaskCache\Tree\Microsoft\Windows\Windows Defender",
        r"C:\Windows\System32\Tasks\Microsoft\Windows\Windows Defender",
    );
    for target in DEFENDER_IFEO {
        push_hklm_key(
            ops,
            &format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\{target}"),
        );
    }
    for name in user_hive_names() {
        const USER_RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
        const USER_STARTUP: &str =
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
        for value in ["SecurityHealth", "Windows Defender"] {
            push_hku_value(ops, &format!(r"{name}\{USER_RUN}"), value);
            push_hku_value(ops, &format!(r"{name}\{USER_STARTUP}"), value);
        }
    }
    for path in DEFENDER_DRIVER_FILES {
        push_existing_path(ops, path);
    }
    for path in DEFENDER_SYSTEM32_FILES {
        push_existing_path(ops, path);
    }
    for tree in DEFENDER_TREES {
        push_existing_path(ops, tree);
    }
    push_existing_path(ops, r"C:\Windows\System32\drivers\wd");
    push_existing_path(ops, r"C:\Windows\System32\SecurityHealth");
    scan_dir(ops, r"C:\Program Files\WindowsApps", |name| {
        ai::matches_defender_app_name(name)
    });
    scan_dir(ops, r"C:\Windows\SystemApps", |name| {
        ai::matches_defender_app_name(name)
    });
    collect_defender_event_logs(ops);
    push_existing_path(late, r"C:\ProgramData\Microsoft\Windows Defender");
    return;
}

fn collect_defender_event_logs(ops: &mut Vec<Op>) {
    let log_dir = r"C:\Windows\System32\winevt\Logs";
    let Ok(entries) = fs::read_dir(log_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_ascii_lowercase();
        if lower.contains("microsoft-windows-windows defender") && lower.ends_with(".evtx") {
            collect_path(ops, &entry.path());
        }
    }
    return;
}

fn collect_ai_event_logs(ops: &mut Vec<Op>) {
    let log_dir = r"C:\Windows\System32\winevt\Logs";
    let Ok(entries) = fs::read_dir(log_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_ascii_lowercase();
        if (lower.contains("microsoft-windows-ai-")
            || lower.contains("microsoft-windows-agentconnector-")
            || lower.contains("microsoft-windows-windowsai"))
            && lower.ends_with(".evtx")
        {
            collect_path(ops, &entry.path());
        }
    }
    return;
}

fn collect_profile_data(ops: &mut Vec<Op>, do_defender: bool, do_ai: bool) {
    let predicate = |name: &str| -> bool {
        (do_ai && (ai::matches_ai_name(name) || name.to_ascii_lowercase().starts_with("coreaiplatform")))
            || (do_defender && ai::matches_defender_app_name(name))
    };
    for root in profile_roots() {
        let local = root.join("AppData").join("Local");
        if !local.is_dir() {
            continue;
        }
        let packages = local.join("Packages");
        if packages.is_dir() {
            scan_dir(ops, &packages.to_string_lossy(), predicate);
        }
        if let Ok(entries) = fs::read_dir(&local) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name.starts_with("coreaiplatform") && do_ai {
                    collect_path(ops, &entry.path());
                }
            }
        }
    }
    return;
}

fn push_ai_ops(ops: &mut Vec<Op>) {
    for service in AI_SERVICES {
        push_hklm_key(ops, &format!(r"SYSTEM\CurrentControlSet\Services\{service}"));
    }
    for subkey in AI_APPID_KEYS {
        push_hklm_key(ops, subkey);
    }
    push_publisher_removals(ops, false, true);
    push_hklm_value(
        ops,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Svchost",
        "WSAIFabricSvcGroup",
    );
    let roots = [
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsAI",
        r"SOFTWARE\Policies\Microsoft\Windows\WindowsAI",
        r"SOFTWARE\Policies\Microsoft\Windows\WindowsCopilot",
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Shell\Update\Packages\MicrosoftWindows.Client.CoreAI_cw5n1h2txyewy",
    ];
    for root in roots {
        push_hklm_key(ops, root);
    }
    if let Ok(key) =
        RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Shell\Update\Packages")
    {
        for name in key.enum_keys().flatten() {
            if ai::matches_ai_name(&name) {
                let subkey = format!(
                    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Shell\Update\Packages\{name}"
                );
                push_hklm_key(ops, &subkey);
            }
        }
    }
    for value in ["AIX", "AIContext", "CopilotNudges"] {
        push_hklm_value(
            ops,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Shell\Update\Packages\Components",
            value,
        );
    }
    for channel in AI_EVENT_CHANNELS {
        push_hklm_key(
            ops,
            &format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\WINEVT\Channels\{channel}"),
        );
    }
    push_task_removal(
        ops,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Schedule\TaskCache\Tree\Microsoft\Windows\WindowsAI",
        r"C:\Windows\System32\Tasks\Microsoft\Windows\WindowsAI",
    );
    for target in ai::discover_ai_exe_names() {
        push_hklm_key(
            ops,
            &format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\{target}"),
        );
    }
    let class_names = ["ms-office-ai", "ms-copilot", "ms-clicktodo"];
    for name in class_names {
        push_hklm_key(ops, &format!(r"SOFTWARE\Classes\{name}"));
    }
    for sid in user_hive_names() {
        let user_root = format!(r"{sid}\Software");
        let policy_keys = [
            r"Policies\Microsoft\Windows\WindowsAI",
            r"Policies\Microsoft\Windows\WindowsCopilot",
            r"Microsoft\Windows\Shell\ClickToDo",
        ];
        for suffix in policy_keys {
            push_hku_key(ops, &format!(r"{user_root}\{suffix}"));
        }
        for class in ["ms-office-ai", "ms-copilot", "ms-clicktodo"] {
            push_hku_key(ops, &format!(r"{user_root}\Classes\{class}"));
        }
        push_hku_value(
            ops,
            &format!(r"{user_root}\Microsoft\Windows\CurrentVersion\Explorer\Advanced"),
            "ShowCopilotButton",
        );
        push_hku_value(
            ops,
            &format!(r"{user_root}\Microsoft\Windows\CurrentVersion\Explorer\Advanced"),
            "TaskbarCompanion",
        );
    }
    for path in AI_FILES {
        push_existing_path(ops, path);
    }
    push_existing_path(ops, r"C:\ProgramData\Microsoft\Windows\WSAIFabric");
    for root in [r"C:\Windows\SystemApps", r"C:\Program Files\WindowsApps"] {
        scan_dir(ops, root, |name| ai::matches_ai_name(name));
    }
    let repo = r"C:\ProgramData\Microsoft\Windows\AppRepository";
    if let Ok(entries) = fs::read_dir(repo) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.to_ascii_lowercase().ends_with(".xml") {
                continue;
            }
            let stem = name.trim_end_matches(".xml").trim_end_matches(".XML");
            if ai::matches_ai_name(stem) {
                collect_path(ops, &entry.path());
            }
        }
    }
    scan_dir(ops, r"C:\ProgramData\Microsoft\Windows\AppRepository\Packages", |name| {
        ai::matches_ai_name(name)
    });
    collect_ai_event_logs(ops);
    return;
}

fn push_defender_package_data(ops: &mut Vec<Op>) {
    let repo = r"C:\ProgramData\Microsoft\Windows\AppRepository";
    if let Ok(entries) = fs::read_dir(repo) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.to_ascii_lowercase().ends_with(".xml") {
                continue;
            }
            let stem = name.trim_end_matches(".xml").trim_end_matches(".XML");
            if ai::matches_defender_app_name(stem) {
                collect_path(ops, &entry.path());
            }
        }
    }
    scan_dir(ops, r"C:\ProgramData\Microsoft\Windows\AppRepository\Packages", |name| {
        ai::matches_defender_app_name(name)
    });
    return;
}

fn remove_amsi_providers() {
    let mut removed = 0usize;
    for subkey in AMSI_PROVIDER_KEYS {
        if !hklm_exists(subkey) {
            continue;
        }
        match sys::delete_reg_tree_hklm(subkey) {
            Ok(()) => removed += 1,
            Err(code) => {
                sys::log_err(&format!("[-] cannot remove AMSI key {subkey}: error {code}"));
            }
        }
    }
    if removed > 0 {
        sys::log(&format!("[*] AMSI provider registrations removed ({removed})"));
    }
    return;
}

fn stop_mpwpp_traces() {
    let logman = sys::system32("logman.exe");
    let Ok(output) = sys::run(
        &logman,
        &["query", "-ets"],
        Duration::from_secs(30),
    ) else {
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
        sys::log(&format!("[*] Stopped {stopped} Defender trace session(s)"));
        std::thread::sleep(Duration::from_millis(500));
    }
    return;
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
    return;
}

fn release_defender_modules(restart_services: &mut Vec<String>) -> bool {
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

fn restart_tracked_services(list: &[String]) {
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
    return;
}

struct EventLogGuard {
    stopped: bool,
}

impl EventLogGuard {
    fn stop() -> Self {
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

    fn restart(&mut self) {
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
        return;
    }
}

impl Drop for EventLogGuard {
    fn drop(&mut self) {
        self.restart();
        return;
    }
}

fn ps_quote(text: &str) -> String {
    return format!("'{}'", text.replace('\'', "''"));
}

fn registry_provider_path(nt: &str) -> Option<String> {
    if let Some(rest) = nt.strip_prefix(r"\Registry\Machine\") {
        return Some(format!(r"Registry::HKEY_LOCAL_MACHINE\{rest}"));
    }
    if let Some(rest) = nt.strip_prefix(r"\Registry\User\") {
        return Some(format!(r"Registry::HKEY_USERS\{rest}"));
    }
    return None;
}

fn run_ti_fallback(work_dir: &Path, ops: &[Op]) -> Result<(), String> {
    let mut body = String::from("$ErrorActionPreference = 'SilentlyContinue'\n");
    for op in ops {
        match op {
            Op::File(path) | Op::Dir(path) => {
                body.push_str(&format!(
                    "Remove-Item -LiteralPath {} -Force -Recurse -ErrorAction SilentlyContinue\n",
                    ps_quote(path)
                ));
            }
            Op::Key(nt) => {
                if let Some(provider) = registry_provider_path(nt) {
                    body.push_str(&format!(
                        "Remove-Item -LiteralPath {} -Recurse -Force -ErrorAction SilentlyContinue\n",
                        ps_quote(&provider)
                    ));
                }
            }
            Op::Value(nt, name) => {
                if let Some(provider) = registry_provider_path(nt) {
                    body.push_str(&format!(
                        "Remove-ItemProperty -LiteralPath {} -Name {} -Force -ErrorAction SilentlyContinue\n",
                        ps_quote(&provider),
                        ps_quote(name)
                    ));
                }
            }
        }
    }
    body.push_str("Write-Log 'FALLBACK-DONE'\n");
    let lines = appx::run_ti_powershell(work_dir, "fallback_cleanup", &body, 180000)?;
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
        let mut actions: Vec<BtrAction<'_>> = Vec::with_capacity(chunk.len());
        for op in chunk {
            match op {
                Op::File(path) => actions.push(BtrAction::DeleteFile(path)),
                Op::Dir(path) => actions.push(BtrAction::DeleteDir(path)),
                Op::Key(path) => actions.push(BtrAction::DeleteKey(path)),
                Op::Value(path, name) => actions.push(BtrAction::DeleteValue(path, name)),
            }
        }
        if let Err(err) = btr::execute_live(work_dir, &actions) {
            errors.push(format!("BTR delete batch failed: {err}"));
        }
    }
    return;
}

fn nt_key_exists(nt: &str) -> bool {
    if let Some(rest) = nt.strip_prefix(r"\Registry\Machine\") {
        return RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(rest).is_ok();
    }
    if let Some(rest) = nt.strip_prefix(r"\Registry\User\") {
        return RegKey::predef(HKEY_USERS).open_subkey(rest).is_ok();
    }
    return false;
}

fn nt_value_exists(nt: &str, name: &str) -> bool {
    if let Some(rest) = nt.strip_prefix(r"\Registry\Machine\") {
        return RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey(rest)
            .ok()
            .and_then(|key| key.get_raw_value(name).ok())
            .is_some();
    }
    if let Some(rest) = nt.strip_prefix(r"\Registry\User\") {
        return RegKey::predef(HKEY_USERS)
            .open_subkey(rest)
            .ok()
            .and_then(|key| key.get_raw_value(name).ok())
            .is_some();
    }
    return false;
}

fn op_description(op: &Op) -> String {
    return match op {
        Op::File(path) => path.clone(),
        Op::Dir(path) => format!("{path} (dir)"),
        Op::Key(path) => path.clone(),
        Op::Value(path, name) => format!(r"{path}\\{name}"),
    };
}

fn op_exists(op: &Op) -> bool {
    return match op {
        Op::File(path) | Op::Dir(path) => fs::symlink_metadata(path).is_ok(),
        Op::Key(path) => nt_key_exists(path),
        Op::Value(path, name) => nt_value_exists(path, name),
    };
}

fn remaining_ops(ops: &[Op]) -> Vec<Op> {
    return ops.iter().filter(|op| op_exists(op)).cloned().collect();
}

fn remaining_summary(ops: &[Op]) -> (usize, Vec<String>) {
    let mut count = 0usize;
    let mut examples = Vec::new();
    for op in ops {
        if op_exists(op) {
            count += 1;
            if examples.len() < 8 {
                examples.push(op_description(op));
            }
        }
    }
    return (count, examples);
}

fn process_ops(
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
            let examples: Vec<String> = pending.iter().take(4).map(op_description).collect();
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
            let examples: Vec<String> = pending.iter().take(4).map(op_description).collect();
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
            let examples: Vec<String> = pending.iter().take(8).map(op_description).collect();
            btr_errors.push(format!(
                "{} removal target(s) remain before final transaction: {}",
                pending.len(),
                examples.join(", ")
            ));
        }
        if !tail_ops.is_empty() {
            let mut actions: Vec<BtrAction<'_>> = Vec::with_capacity(tail_ops.len());
            for op in &tail_ops {
                match op {
                    Op::File(path) => actions.push(BtrAction::DeleteFile(path)),
                    Op::Dir(path) => actions.push(BtrAction::DeleteDir(path)),
                    Op::Key(path) => actions.push(BtrAction::DeleteKey(path)),
                    Op::Value(path, name) => actions.push(BtrAction::DeleteValue(path, name)),
                }
            }
            if let Err(err) = btr::execute_live(work_dir, &actions) {
                btr_errors.push(format!("BTR final batch failed: {err}"));
            }
            let tail_pending = remaining_ops(&tail_ops);
            if !tail_pending.is_empty() {
                let count = tail_pending.len();
                let examples: Vec<String> = tail_pending
                    .iter()
                    .take(4)
                    .map(op_description)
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
    return;
}

pub fn run(work_dir: &Path, do_defender: bool, do_ai: bool) -> Result<(), String> {
    let mut errors: Vec<String> = Vec::new();
    let mut restart_services: Vec<String> = Vec::new();
    if do_defender {
        remove_amsi_providers();
    }
    if do_ai {
        if let Err(err) = ai::disable_recall_feature(work_dir) {
            sys::log_err(&format!("[-] Recall cleanup: {err}"));
            errors.push(err);
        }
        match appx::remove_packages(work_dir, ai::AI_PACKAGE_PATTERNS) {
            Ok(()) => sys::log("[+] AI AppX packages removed"),
            Err(err) => {
                sys::log_err(&format!("[-] AI AppX removal: {err}"));
                errors.push(err);
            }
        }
    }
    if do_defender {
        match appx::remove_packages(work_dir, ai::DEFENDER_APPX_PATTERNS) {
            Ok(()) => sys::log("[+] Windows Security AppX removed"),
            Err(err) => {
                sys::log_err(&format!("[-] Windows Security AppX removal: {err}"));
                errors.push(err);
            }
        }
        stop_mpwpp_traces();
        release_defender_modules(&mut restart_services);
    }
    let mut ops: Vec<Op> = Vec::new();
    let mut late: Vec<Op> = Vec::new();
    if do_ai {
        push_ai_ops(&mut ops);
    }
    if do_defender {
        push_defender_package_data(&mut ops);
        push_defender_ops(&mut ops, &mut late);
    }
    if do_defender || do_ai {
        collect_profile_data(&mut ops, do_defender, do_ai);
        push_appx_store_removal(&mut ops, do_defender, do_ai);
    }
    ops.append(&mut late);
    let file_count = ops
        .iter()
        .filter(|op| matches!(op, Op::File(_)))
        .count();
    let dir_count = ops.iter().filter(|op| matches!(op, Op::Dir(_))).count();
    let key_count = ops.iter().filter(|op| matches!(op, Op::Key(_))).count();
    let value_count = ops
        .iter()
        .filter(|op| matches!(op, Op::Value(_, _)))
        .count();
    sys::log(&format!(
        "[*] Removal plan: {file_count} file(s), {dir_count} directory(ies), {key_count} registry key(s), {value_count} value(s)"
    ));
    if !ops.is_empty() {
        let touches_event_logs = ops.iter().any(|op| match op {
            Op::File(path) => path.to_ascii_lowercase().contains(r"\winevt\logs\"),
            _ => false,
        });
        let mut event_log_guard = if touches_event_logs {
            Some(EventLogGuard::stop())
        } else {
            None
        };
        process_ops(
            work_dir,
            &ops,
            &mut errors,
            do_defender,
            &mut restart_services,
        );
        if let Some(guard) = event_log_guard.as_mut() {
            guard.restart();
        }
        drop(event_log_guard);
        restart_tracked_services(&restart_services);
        let (left_count, examples) = remaining_summary(&ops);
        if left_count > 0 {
            let message = format!(
                "{left_count} removal target(s) remain after restart: {}",
                examples.join(", ")
            );
            sys::log_err(&format!("[-] {message}"));
            errors.push(message);
        }
    } else {
        restart_tracked_services(&restart_services);
    }
    if errors.is_empty() {
        sys::log("[+] Disk and registry removal completed");
        return Ok(());
    }
    return Err(errors.join("; "));
}

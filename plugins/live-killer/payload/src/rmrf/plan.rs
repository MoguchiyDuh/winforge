use std::fs;
use std::path::Path;

use live_killer_core::registry;
use live_killer_core::targets;

use winreg::enums::{HKEY_LOCAL_MACHINE, HKEY_USERS};
use winreg::{HKEY, RegKey};

use crate::btr::BtrAction;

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

#[derive(Clone)]
pub(super) enum Op {
    File(String),
    Dir(String),
    Key(String),
    Value(String, String),
}

impl Op {
    pub(super) fn btr_action(&self) -> BtrAction<'_> {
        return match self {
            Op::File(path) => BtrAction::DeleteFile(path),
            Op::Dir(path) => BtrAction::DeleteDir(path),
            Op::Key(path) => BtrAction::DeleteKey(path),
            Op::Value(path, name) => BtrAction::DeleteValue(path, name),
        };
    }

    pub(super) fn description(&self) -> String {
        return match self {
            Op::File(path) => path.clone(),
            Op::Dir(path) => format!("{path} (dir)"),
            Op::Key(path) => path.clone(),
            Op::Value(path, name) => format!(r"{path}\\{name}"),
        };
    }

    pub(super) fn exists(&self) -> bool {
        return match self {
            Op::File(path) | Op::Dir(path) => fs::symlink_metadata(path).is_ok(),
            Op::Key(path) => nt_key_exists(path),
            Op::Value(path, name) => nt_value_exists(path, name),
        };
    }
}

fn nt_registry_parts(nt: &str) -> Option<(HKEY, &str)> {
    if let Some(rest) = nt.strip_prefix(r"\Registry\Machine\") {
        return Some((HKEY_LOCAL_MACHINE, rest));
    }
    if let Some(rest) = nt.strip_prefix(r"\Registry\User\") {
        return Some((HKEY_USERS, rest));
    }
    return None;
}

fn nt_key_exists(nt: &str) -> bool {
    return match nt_registry_parts(nt) {
        Some((root, rest)) => registry::key_exists(root, rest),
        None => false,
    };
}

fn nt_value_exists(nt: &str, name: &str) -> bool {
    return match nt_registry_parts(nt) {
        Some((root, rest)) => registry::value_exists(root, rest, name),
        None => false,
    };
}

pub(super) fn registry_provider_path(nt: &str) -> Option<String> {
    if let Some(rest) = nt.strip_prefix(r"\Registry\Machine\") {
        return Some(format!(r"Registry::HKEY_LOCAL_MACHINE\{rest}"));
    }
    if let Some(rest) = nt.strip_prefix(r"\Registry\User\") {
        return Some(format!(r"Registry::HKEY_USERS\{rest}"));
    }
    return None;
}

fn push_hklm_key(ops: &mut Vec<Op>, subkey: &str) {
    if registry::key_exists(HKEY_LOCAL_MACHINE, subkey) {
        ops.push(Op::Key(format!(r"\Registry\Machine\{subkey}")));
    }
}

fn push_hklm_value(ops: &mut Vec<Op>, subkey: &str, name: &str) {
    if registry::value_exists(HKEY_LOCAL_MACHINE, subkey, name) {
        ops.push(Op::Value(
            format!(r"\Registry\Machine\{subkey}"),
            name.to_owned(),
        ));
    }
}

fn push_hku_key(ops: &mut Vec<Op>, subkey: &str) {
    if registry::key_exists(HKEY_USERS, subkey) {
        ops.push(Op::Key(format!(r"\Registry\User\{subkey}")));
    }
}

fn push_hku_value(ops: &mut Vec<Op>, subkey: &str, name: &str) {
    if registry::value_exists(HKEY_USERS, subkey, name) {
        ops.push(Op::Value(
            format!(r"\Registry\User\{subkey}"),
            name.to_owned(),
        ));
    }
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
}

fn push_existing_path(ops: &mut Vec<Op>, path: &str) {
    let target = Path::new(path);
    if fs::symlink_metadata(target).is_ok() {
        collect_path(ops, target);
    }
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
}

fn push_task_removal(ops: &mut Vec<Op>, tree_subkey: &str, tasks_dir: &str) {
    let root = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mut ids = Vec::new();
    collect_taskcache_ids(&root, tree_subkey, &mut ids);
    for id in ids {
        let task_key =
            format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Schedule\TaskCache\Tasks\{id}");
        push_hklm_key(ops, &task_key);
    }
    push_hklm_key(ops, tree_subkey);
    push_existing_path(ops, tasks_dir);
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
        let matched = (do_ai && targets::matches_ai_name(&name))
            || (do_defender && targets::matches_defender_app_name(&name));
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
}

fn push_appx_store_removal(ops: &mut Vec<Op>, do_defender: bool, do_ai: bool) {
    let store_subkey = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore";
    let Ok(store) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(store_subkey) else {
        return;
    };
    walk_appx_store(ops, &store, "", do_defender, do_ai);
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
}

fn collect_event_logs(ops: &mut Vec<Op>, predicate: impl Fn(&str) -> bool) {
    let log_dir = r"C:\Windows\System32\winevt\Logs";
    let Ok(entries) = fs::read_dir(log_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".evtx") && predicate(&lower) {
            collect_path(ops, &entry.path());
        }
    }
}

fn collect_app_repository_data(ops: &mut Vec<Op>, predicate: impl Fn(&str) -> bool) {
    let repo = r"C:\ProgramData\Microsoft\Windows\AppRepository";
    if let Ok(entries) = fs::read_dir(repo) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.to_ascii_lowercase().ends_with(".xml") {
                continue;
            }
            let stem = name.trim_end_matches(".xml").trim_end_matches(".XML");
            if predicate(stem) {
                collect_path(ops, &entry.path());
            }
        }
    }
    scan_dir(
        ops,
        r"C:\ProgramData\Microsoft\Windows\AppRepository\Packages",
        predicate,
    );
}

fn push_defender_ops(ops: &mut Vec<Op>, late: &mut Vec<Op>) {
    for service in targets::DEFENDER_SERVICES {
        push_hklm_key(ops, &format!(r"SYSTEM\CurrentControlSet\Services\{service}"));
    }
    for subkey in targets::AMSI_PROVIDER_KEYS {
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
    for target in targets::DEFENDER_IFEO {
        push_hklm_key(
            ops,
            &format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\{target}"),
        );
    }
    for name in registry::user_hive_names() {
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
        targets::matches_defender_app_name(name)
    });
    scan_dir(ops, r"C:\Windows\SystemApps", |name| {
        targets::matches_defender_app_name(name)
    });
    collect_event_logs(ops, |lower| {
        lower.contains("microsoft-windows-windows defender")
    });
    push_existing_path(late, r"C:\ProgramData\Microsoft\Windows Defender");
}

fn collect_profile_data(ops: &mut Vec<Op>, do_defender: bool, do_ai: bool) {
    let predicate = |name: &str| -> bool {
        (do_ai
            && (targets::matches_ai_name(name)
                || name.to_ascii_lowercase().starts_with("coreaiplatform")))
            || (do_defender && targets::matches_defender_app_name(name))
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
}

fn push_ai_ops(ops: &mut Vec<Op>) {
    for service in targets::AI_SERVICES {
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
    if let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Shell\Update\Packages")
    {
        for name in key.enum_keys().flatten() {
            if targets::matches_ai_name(&name) {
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
    for target in crate::ai::discover_ai_exe_names() {
        push_hklm_key(
            ops,
            &format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\{target}"),
        );
    }
    let class_names = ["ms-office-ai", "ms-copilot", "ms-clicktodo"];
    for name in class_names {
        push_hklm_key(ops, &format!(r"SOFTWARE\Classes\{name}"));
    }
    for sid in registry::user_hive_names() {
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
        scan_dir(ops, root, |name| targets::matches_ai_name(name));
    }
    collect_app_repository_data(ops, targets::matches_ai_name);
    collect_event_logs(ops, |lower| {
        lower.contains("microsoft-windows-ai-")
            || lower.contains("microsoft-windows-agentconnector-")
            || lower.contains("microsoft-windows-windowsai")
    });
}

pub(super) fn build(do_defender: bool, do_ai: bool) -> Vec<Op> {
    let mut ops: Vec<Op> = Vec::new();
    let mut late: Vec<Op> = Vec::new();
    if do_ai {
        push_ai_ops(&mut ops);
    }
    if do_defender {
        collect_app_repository_data(&mut ops, targets::matches_defender_app_name);
        push_defender_ops(&mut ops, &mut late);
    }
    if do_defender || do_ai {
        collect_profile_data(&mut ops, do_defender, do_ai);
        push_appx_store_removal(&mut ops, do_defender, do_ai);
    }
    ops.append(&mut late);
    return ops;
}

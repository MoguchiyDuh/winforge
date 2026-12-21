use std::path::Path;
use std::time::Duration;

use crate::sys;

pub const AI_PACKAGE_PATTERNS: &[&str] = &[
    "*Copilot*",
    "MicrosoftWindows.Client.CoreAI",
    "Microsoft.AIFabric.CBS*",
    "MicrosoftWindows.Client.AIX",
    "Microsoft.WritingAssistant",
    "WindowsWorkload.*",
    "aimgr",
];

pub const DEFENDER_APPX_PATTERNS: &[&str] = &["Microsoft.SecHealthUI"];

const RECALL_SCRIPT: &str = r#"$ErrorActionPreference = 'Continue'
$f = Get-WindowsOptionalFeature -Online -FeatureName Recall -ErrorAction SilentlyContinue
if (-not $f) { Write-Output 'RECALL absent' }
elseif ($f.State -eq 'DisabledWithPayloadRemoved') { Write-Output 'RECALL removed' }
else {
    try { Disable-WindowsOptionalFeature -Online -FeatureName Recall -Remove -NoRestart -ErrorAction Stop | Out-Null } catch { Write-Output ('RECALL disable-failed ' + $_.Exception.Message.Split([Environment]::NewLine)[0]) }
    $f2 = Get-WindowsOptionalFeature -Online -FeatureName Recall -ErrorAction SilentlyContinue
    if ($f2) { Write-Output ('RECALL state ' + $f2.State) } else { Write-Output 'RECALL absent' }
}
"#;

pub fn matches_ai_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.contains("copilot") {
        return true;
    }
    if lower.starts_with("microsoftwindows.client.coreai")
        || lower.starts_with("microsoft.aifabric.cbs")
        || lower.starts_with("microsoftwindows.client.aix")
        || lower.starts_with("microsoft.writingassistant")
        || lower.starts_with("windowsworkload.")
    {
        return true;
    }
    return lower == "aimgr" || lower.starts_with("aimgr_");
}

pub fn matches_defender_app_name(name: &str) -> bool {
    return name.to_ascii_lowercase().starts_with("microsoft.sechealthui");
}

pub fn collect_exe_names(path: &Path, names: &mut Vec<String>) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_dir() && !meta.file_type().is_symlink() {
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                collect_exe_names(&entry.path(), names);
            }
        }
    } else if let Some(name) = path.file_name().and_then(|n| n.to_str())
        && name.to_ascii_lowercase().ends_with(".exe")
        && !names.iter().any(|existing| existing.eq_ignore_ascii_case(name))
    {
        names.push(name.to_owned());
    }
    return;
}

pub fn discover_ai_exe_names() -> Vec<String> {
    let mut names: Vec<String> = [
        "ClickToDo.exe",
        "aicontext.exe",
        "CoPilotLibraryBroker.exe",
        "Copilot.exe",
        "Recall.exe",
        "AIXHost.exe",
    ]
    .iter()
    .map(|name| (*name).to_owned())
    .collect();
    for root in [r"C:\Windows\SystemApps", r"C:\Program Files\WindowsApps"] {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if matches_ai_name(&name) {
                collect_exe_names(&entry.path(), &mut names);
            }
        }
    }
    return names;
}

pub fn disable_recall_feature(work_dir: &Path) -> Result<(), String> {
    let script_path = work_dir.join("recall_cleanup.ps1");
    std::fs::write(&script_path, RECALL_SCRIPT)
        .map_err(|err| format!("write Recall cleanup script failed: {err}"))?;
    let script_arg = script_path.to_string_lossy().into_owned();
    let output = sys::run(
        &sys::powershell_exe(),
        &[
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            script_arg.as_str(),
        ],
        Duration::from_secs(900),
    )
    .map_err(|err| format!("run powershell Recall cleanup failed: {err}"))?;
    let _ = std::fs::remove_file(&script_path);
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        if !line.trim().is_empty() {
            sys::log(&format!("[*] {line}"));
        }
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    for line in stderr.lines() {
        if !line.trim().is_empty() {
            sys::log_err(&format!("[-] {line}"));
        }
    }
    if !output.status.success() {
        return Err(format!("Recall cleanup exited with {}", output.status));
    }
    return Ok(());
}

pub fn is_ai_process(name: &str, path: Option<&str>) -> bool {
    let lower_name = name.to_ascii_lowercase();
    let names = [
        "copilot.exe",
        "clicktodo.exe",
        "aicontext.exe",
        "copilotlibrarybroker.exe",
        "aixhost.exe",
        "recall.exe",
    ];
    if names.contains(&lower_name.as_str()) {
        return true;
    }
    if let Some(path) = path {
        let lower_path = path.to_ascii_lowercase();
        if lower_path.contains(r"\systemapps\microsoftwindows.client.coreai_")
            || lower_path.contains(r"\systemapps\microsoft.aifabric.")
            || lower_path.contains(r"\systemapps\microsoftwindows.client.aix_")
            || lower_path.contains(r"\windowsworkload.")
        {
            return true;
        }
        if lower_path.contains(r"\windowsapps\")
            && (lower_path.contains("copilot")
                || lower_path.contains("recall")
                || lower_path.contains("clicktodo")
                || lower_path.contains("writingassistant"))
        {
            return true;
        }
    }
    return false;
}

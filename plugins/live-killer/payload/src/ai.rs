use std::path::Path;
use std::time::Duration;

use live_killer_core::platform as sys;
use live_killer_core::powershell;
use live_killer_core::targets;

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
}

pub fn discover_ai_exe_names() -> Vec<String> {
    let mut names: Vec<String> = targets::AI_IFEO
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    for root in [r"C:\Windows\SystemApps", r"C:\Program Files\WindowsApps"] {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if targets::matches_ai_name(&name) {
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
    let output = powershell::run_file(&script_path, Duration::from_secs(900))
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

use std::path::Path;
use std::time::Duration;

use live_killer_core::platform as sys;
use live_killer_core::powershell;

use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

fn run_powershell(script: &str, exclusion: &Path) -> Result<i32, String> {
    let exclusion_text = exclusion.to_string_lossy().into_owned();
    let output = powershell::run_command(
        script,
        Some(("WF_EXCL_PATH", exclusion_text.as_str())),
        Duration::from_secs(120),
    )
    .map_err(|err| format!("powershell failed: {err}"))?;
    if output.status.success() {
        return Ok(0);
    }
    if output.status.code() == Some(42) {
        return Ok(42);
    }
    let text = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if text.is_empty() {
        return Err(format!(
            "powershell exited with {:?}",
            output.status.code()
        ));
    }
    return Err(text);
}

pub(super) fn add_exclusion(path: &Path) -> Result<bool, String> {
    let script = "$ErrorActionPreference='Stop'; $p=$env:WF_EXCL_PATH; $e=@((Get-MpPreference).ExclusionPath); if ($e -contains $p) { exit 0 }; Add-MpPreference -ExclusionPath $p; exit 42";
    let code = run_powershell(script, path)?;
    return Ok(code == 42);
}

pub(super) fn remove_exclusion(path: &Path) {
    let script = "$ErrorActionPreference='SilentlyContinue'; Remove-MpPreference -ExclusionPath $env:WF_EXCL_PATH -ErrorAction SilentlyContinue";
    let _ = run_powershell(script, path);
}

pub(super) fn exclusion_exists(path: &Path) -> bool {
    let wanted = path.to_string_lossy();
    let wanted = wanted.trim_end_matches('\\');
    let key = match RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows Defender\Exclusions\Paths")
    {
        Ok(key) => key,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return false,
        Err(_) => return true,
    };
    return key
        .enum_values()
        .flatten()
        .any(|(name, _)| name.trim_end_matches('\\').eq_ignore_ascii_case(wanted));
}

pub(super) fn log_exclusion_warning(err: &str) {
    sys::log_err(&format!("[!] Defender exclusion not added: {err}"));
}

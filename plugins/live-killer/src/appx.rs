use std::mem::{size_of, zeroed};
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
use windows_sys::Win32::Security::{
    SecurityImpersonation, TokenPrimary, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessWithTokenW, GetExitCodeProcess, WaitForSingleObject, CREATE_NO_WINDOW,
    PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
};

use crate::sys;

const MAXIMUM_ALLOWED_ACCESS: u32 = 0x0200_0000;
const WAIT_TIMEOUT: u32 = 258;

fn ps_quote(text: &str) -> String {
    return format!("'{}'", text.replace('\'', "''"));
}

fn ti_service_error(err: sys::TiServiceError) -> String {
    return match err {
        sys::TiServiceError::OpenScm(code) => {
            format!("start TrustedInstaller failed: OpenSCManager failed (error {code})")
        }
        sys::TiServiceError::OpenService(code) => format!(
            "start TrustedInstaller failed: OpenService(TrustedInstaller) failed (error {code})"
        ),
        sys::TiServiceError::QueryStatus(code) => {
            format!("QueryServiceStatusEx(TrustedInstaller) failed (error {code})")
        }
        sys::TiServiceError::Stopped {
            win32_exit,
            service_exit,
        } => format!(
            "TrustedInstaller service stopped while starting (win32 exit {win32_exit}, service exit {service_exit})"
        ),
        sys::TiServiceError::Start(code) => format!(
            "start TrustedInstaller failed: StartService(TrustedInstaller) failed (error {code})"
        ),
        sys::TiServiceError::Timeout => String::from("TrustedInstaller process did not appear"),
    };
}

fn ensure_trusted_installer() -> Result<u32, String> {
    return sys::ensure_trusted_installer().map_err(ti_service_error);
}

fn spawn_as_token(pid: u32, command_line: &str, timeout_ms: u32) -> Result<u32, String> {
    let token = match sys::open_process_token(
        pid,
        PROCESS_QUERY_LIMITED_INFORMATION,
        TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY,
    ) {
        Ok(token) => token,
        Err(sys::TokenError::OpenProcess(code)) => {
            return Err(format!("OpenProcess({pid}) failed (error {code})"));
        }
        Err(sys::TokenError::OpenProcessToken(code)) => {
            return Err(format!("OpenProcessToken({pid}) failed (error {code})"));
        }
    };
    let primary = match sys::duplicate_token(
        token.raw(),
        MAXIMUM_ALLOWED_ACCESS,
        SecurityImpersonation,
        TokenPrimary,
    ) {
        Ok(primary) => primary,
        Err(code) => return Err(format!("DuplicateTokenEx failed (error {code})")),
    };
    let mut command: Vec<u16> = command_line.encode_utf16().chain(std::iter::once(0)).collect();
    let mut startup: STARTUPINFOW = unsafe { zeroed() };
    startup.cb = size_of::<STARTUPINFOW>() as u32;
    let mut info: PROCESS_INFORMATION = unsafe { zeroed() };
    let created = unsafe {
        CreateProcessWithTokenW(
            primary.raw(),
            0,
            std::ptr::null(),
            command.as_mut_ptr(),
            CREATE_NO_WINDOW,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut info,
        )
    };
    if created == 0 {
        return Err(format!(
            "CreateProcessWithTokenW failed (error {})",
            unsafe { GetLastError() }
        ));
    }
    let wait = unsafe { WaitForSingleObject(info.hProcess, timeout_ms) };
    let mut exit_code: u32 = 0;
    unsafe {
        GetExitCodeProcess(info.hProcess, &mut exit_code);
        CloseHandle(info.hThread);
        CloseHandle(info.hProcess);
    }
    if wait == WAIT_TIMEOUT {
        return Err(format!(
            "TrustedInstaller worker timed out after {timeout_ms}ms"
        ));
    }
    return Ok(exit_code);
}

fn read_log(path: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_start_matches('\u{feff}').trim();
        if !line.is_empty() {
            lines.push(line.to_owned());
        }
    }
    return lines;
}

pub fn run_ti_powershell(
    work_dir: &Path,
    name: &str,
    body: &str,
    timeout_ms: u32,
) -> Result<Vec<String>, String> {
    let log_path = work_dir.join(format!("{name}.log"));
    let script_path = work_dir.join(format!("{name}.ps1"));
    let _ = std::fs::remove_file(&log_path);
    let script = format!(
        "$log = {}\nSet-Content -LiteralPath $log -Value 'START' -Encoding UTF8\nfunction Write-Log([string]$line) {{ Add-Content -LiteralPath $log -Value $line -Encoding UTF8 }}\ntry {{\n{}\n}} catch {{\n  Write-Log ('FATAL ' + (($_.Exception.Message -replace \"[\\r\\n]+\", ' ')))\n}}\n",
        ps_quote(&log_path.to_string_lossy()),
        body
    );
    std::fs::write(&script_path, script)
        .map_err(|err| format!("write {name} script failed: {err}"))?;
    let ti_pid = match ensure_trusted_installer() {
        Ok(pid) => pid,
        Err(err) => {
            let _ = std::fs::remove_file(&script_path);
            return Err(err);
        }
    };
    let command_line = format!(
        "\"{}\" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\"",
        sys::powershell_exe().display(),
        script_path.to_string_lossy()
    );
    let result = spawn_as_token(ti_pid, &command_line, timeout_ms);
    let lines = read_log(&log_path);
    let _ = std::fs::remove_file(&script_path);
    let _ = std::fs::remove_file(&log_path);
    let exit_code = result?;
    if exit_code != 0 {
        return Err(format!(
            "{name} worker exited with code {exit_code}: {}",
            lines.join(" | ")
        ));
    }
    return Ok(lines);
}

pub fn remove_packages(work_dir: &Path, patterns: &[&str]) -> Result<(), String> {
    if patterns.is_empty() {
        return Ok(());
    }
    let mut quoted = Vec::new();
    for pattern in patterns {
        quoted.push(ps_quote(pattern));
    }
    let body = format!(
        r#"$patterns = @({patterns})
$store = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore'
$users = @('S-1-5-18')
if (Test-Path -LiteralPath $store) {{
  $users += @(Get-ChildItem -LiteralPath $store -ErrorAction SilentlyContinue | Where-Object {{ $_.PSChildName -like 'S-1-5-21*' }} | ForEach-Object {{ [string]$_.PSChildName }})
}}
function Test-MatchName([string]$name) {{
  foreach ($pat in $patterns) {{ if ($name -like $pat) {{ return $true }} }}
  return $false
}}
function Family-Of([string]$full) {{
  $parts = $full -split '_'
  if ($parts.Length -ge 5) {{ return $parts[0] + '_' + $parts[$parts.Length - 1] }}
  return $null
}}
for ($round = 0; $round -lt 3; $round++) {{
  $matched = @()
  foreach ($pkg in @(Get-AppxPackage -AllUsers -ErrorAction SilentlyContinue)) {{
    if (Test-MatchName ([string]$pkg.Name)) {{ $matched += $pkg }}
  }}
  foreach ($appx in $matched) {{
    $full = [string]$appx.PackageFullName
    $family = [string]$appx.PackageFamilyName
    Write-Log ('REMOVE ' + $full)
    try {{ Set-NonRemovableAppsPolicy -Online -PackageFamilyName $family -NonRemovable 0 -ErrorAction SilentlyContinue 2>$null | Out-Null }} catch {{ }}
    if ($family) {{ try {{ New-Item -Path (Join-Path $store ('Deprovisioned\' + $family)) -Force -ErrorAction SilentlyContinue | Out-Null }} catch {{ }} }}
    try {{ Remove-Item -LiteralPath (Join-Path $store ('InboxApplications\' + $full)) -Force -ErrorAction SilentlyContinue }} catch {{ }}
    $sids = @('S-1-5-18') + $users
    foreach ($u in @($appx.PackageUserInformation)) {{
      if ($u -and $u.UserSecurityID -and $u.UserSecurityID.SID) {{ $sids += [string]$u.UserSecurityID.SID }}
    }}
    $sids = @($sids | Where-Object {{ $_ }} | Sort-Object -Unique)
    foreach ($sid in $sids) {{
      try {{ New-Item -Path (Join-Path $store ('EndOfLife\' + $sid + '\' + $full)) -Force -ErrorAction SilentlyContinue | Out-Null }} catch {{ }}
    }}
    foreach ($u in @($appx.PackageUserInformation)) {{
      $sid = $null
      if ($u -and $u.UserSecurityID) {{ $sid = [string]$u.UserSecurityID.SID }}
      if ($sid) {{ try {{ Remove-AppxPackage -Package $full -User $sid -ErrorAction SilentlyContinue 2>$null | Out-Null }} catch {{ }} }}
    }}
    try {{ Remove-AppxPackage -Package $full -AllUsers -ErrorAction SilentlyContinue 2>$null | Out-Null }} catch {{ }}
    try {{ Remove-AppxPackage -Package $full -ErrorAction SilentlyContinue 2>$null | Out-Null }} catch {{ }}
  }}
  foreach ($prov in @(Get-AppxProvisionedPackage -Online -ErrorAction SilentlyContinue)) {{
    if (-not (Test-MatchName ([string]$prov.DisplayName))) {{ continue }}
    $full = [string]$prov.PackageName
    $family = Family-Of $full
    Write-Log ('REMOVE-PROV ' + $full)
    if ($family) {{
      try {{ Set-NonRemovableAppsPolicy -Online -PackageFamilyName $family -NonRemovable 0 -ErrorAction SilentlyContinue 2>$null | Out-Null }} catch {{ }}
      try {{ New-Item -Path (Join-Path $store ('Deprovisioned\' + $family)) -Force -ErrorAction SilentlyContinue | Out-Null }} catch {{ }}
      $sids = @('S-1-5-18') + $users
      foreach ($sid in @($sids | Where-Object {{ $_ }} | Sort-Object -Unique)) {{
        try {{ New-Item -Path (Join-Path $store ('EndOfLife\' + $sid + '\' + $full)) -Force -ErrorAction SilentlyContinue | Out-Null }} catch {{ }}
      }}
    }}
    try {{ Remove-AppxProvisionedPackage -Online -PackageName $full -ErrorAction SilentlyContinue 2>$null | Out-Null }} catch {{ }}
  }}
  Start-Sleep -Milliseconds 400
}}
$remaining = 0
foreach ($pkg in @(Get-AppxPackage -AllUsers -ErrorAction SilentlyContinue)) {{
  if (Test-MatchName ([string]$pkg.Name)) {{ Write-Log ('REMAIN ' + $pkg.PackageFullName); $remaining++ }}
}}
foreach ($prov in @(Get-AppxProvisionedPackage -Online -ErrorAction SilentlyContinue)) {{
  if (Test-MatchName ([string]$prov.DisplayName)) {{ Write-Log ('REMAIN-PROV ' + $prov.PackageName); $remaining++ }}
}}
Write-Log ('APPX-DONE ' + $remaining)
"#,
        patterns = quoted.join(", ")
    );
    let lines = run_ti_powershell(work_dir, "appx_cleanup", &body, 180000)?;
    let mut remaining = None;
    for line in &lines {
        if line == "START" {
            continue;
        }
        if line.starts_with("REMOVE") || line.starts_with("REMAIN") || line.starts_with("FATAL") {
            sys::log(&format!("[*] appx: {line}"));
        }
        if let Some(rest) = line.strip_prefix("APPX-DONE ") {
            remaining = rest.trim().parse::<u32>().ok();
        }
    }
    if !lines.iter().any(|line| line.starts_with("FATAL ")) {
        if remaining == Some(0) {
            return Ok(());
        }
        if let Some(count) = remaining {
            return Err(format!("{count} AppX package entry(ies) remained registered"));
        }
    }
    return Err(format!(
        "AppX cleanup did not complete: {}",
        lines.join(" | ")
    ));
}

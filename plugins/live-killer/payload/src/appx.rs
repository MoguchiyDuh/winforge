use std::path::Path;

use live_killer_core::platform as sys;
use live_killer_core::powershell;

use crate::ti;

pub fn remove_packages(work_dir: &Path, patterns: &[&str]) -> Result<(), String> {
    if patterns.is_empty() {
        return Ok(());
    }
    let mut quoted = Vec::new();
    for pattern in patterns {
        quoted.push(powershell::ps_quote(pattern));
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
    let lines = ti::run_script(work_dir, "appx_cleanup", &body, 180000)?;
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

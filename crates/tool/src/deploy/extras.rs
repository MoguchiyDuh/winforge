use crate::deploy::config::{DeployConfig, WifiConfig};
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
};

use crate::deploy::intl::{resolve_keyboard_value, resolve_locale_value};
use crate::deploy::letters::normalize_volume;
use crate::sys::ps_quote;
use crate::unattend::{Element, document, log_command};

pub const WIFI_PROFILE_RELATIVE: &str = r"ProgramData\winforge\wifi.xml";
pub const WIFI_FOLDER_RELATIVE: &str = r"ProgramData\winforge\wifi";
pub const WIFI_FOLDER_LINES: [&str; 2] = [
    "for %%f in (\"%ProgramData%\\winforge\\wifi\\*.xml\") do netsh wlan add profile filename=\"%%f\" user=all",
    "rd /s /q \"%ProgramData%\\winforge\\wifi\" >nul 2>&1",
];
pub const WIFI_PROFILE_BOOTED: &str = r"%ProgramData%\winforge\wifi.xml";
pub const DEFAULT_SYSTEM_VOLUME: &str = "C:";
pub const FVE_POLICY_PATH: &str = r"HKLM\SOFTWARE\Policies\Microsoft\FVE";
pub const FVE_PIN_POLICY: [(&str, u32); 3] =
    [("UseAdvancedStartup", 1), ("UseTPM", 2), ("UseTPMPIN", 2)];
pub const BITLOCKER_FIRSTBOOT_RELATIVE: &str = r"Windows\Setup\Scripts\winforge-bitlocker.ps1";

const PC_NAME_FORBIDDEN: &str = "{|}~[\\]^':;<=>?@!\"#$%`()+/.,*&";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtraTool {
    Diskpart,
    ManageBde,
    Dism,
    Netsh,
    Reg,
}

impl ExtraTool {
    pub fn name(self) -> &'static str {
        return match self {
            ExtraTool::Diskpart => "diskpart",
            ExtraTool::ManageBde => "manage-bde",
            ExtraTool::Dism => "dism",
            ExtraTool::Netsh => "netsh",
            ExtraTool::Reg => "reg",
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtraCommand {
    pub tool: ExtraTool,
    pub args: Vec<String>,
    pub redirect_stdout: Option<String>,
    pub display_output: bool,
}

impl ExtraCommand {
    pub fn new(tool: ExtraTool, args: Vec<String>) -> ExtraCommand {
        return ExtraCommand {
            tool,
            args,
            redirect_stdout: None,
            display_output: false,
        };
    }

    pub fn with_redirect_stdout(mut self, path: &str) -> ExtraCommand {
        self.redirect_stdout = Some(path.to_owned());
        return self;
    }

    pub fn displayed(mut self) -> ExtraCommand {
        self.display_output = true;
        return self;
    }

    pub fn arg_refs(&self) -> Vec<&str> {
        return self.args.iter().map(String::as_str).collect();
    }

    pub fn render(&self) -> String {
        let mut parts = Vec::with_capacity(self.args.len() + 1);
        parts.push(self.tool.name().to_owned());
        for arg in &self.args {
            let quote = arg.is_empty()
                || arg.chars().any(|ch| {
                    ch.is_whitespace() || ch == '"' || matches!(ch, '&' | '|' | '<' | '>' | '^')
                });
            if quote {
                parts.push(format!("\"{}\"", arg.replace('"', "\\\"")));
            } else {
                parts.push(arg.clone());
            }
        }
        let line = parts.join(" ");
        return match &self.redirect_stdout {
            Some(path) => format!("{line} > \"{}\" 2>&1", path.replace('"', "\\\"")),
            None => line,
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BitLockerProtector {
    Tpm,
    TpmPin(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecoveryKeyExport {
    pub file_path: Option<String>,
    pub show_on_screen: bool,
    pub volume_guid: Option<String>,
    pub volume_label: Option<String>,
}

impl RecoveryKeyExport {
    pub fn usb_file(path: &str) -> RecoveryKeyExport {
        return RecoveryKeyExport {
            file_path: Some(path.to_owned()),
            show_on_screen: false,
            ..RecoveryKeyExport::default()
        };
    }

    pub fn screen() -> RecoveryKeyExport {
        return RecoveryKeyExport {
            file_path: None,
            show_on_screen: true,
            ..RecoveryKeyExport::default()
        };
    }

    pub fn usb_file_and_screen(path: &str) -> RecoveryKeyExport {
        return RecoveryKeyExport {
            file_path: Some(path.to_owned()),
            show_on_screen: true,
            ..RecoveryKeyExport::default()
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitLockerPlan {
    pub preprovision: ExtraCommand,
    pub firstboot_script: String,
    pub recovery_password: String,
    pub saved_key_script: String,
    pub firstboot_lines: Vec<String>,
    pub export: RecoveryKeyExport,
    pub info: Vec<String>,
    pub secrets: Vec<String>,
}

pub fn bitlocker_preprovision_command(volume: &str) -> Result<ExtraCommand, String> {
    let volume = normalize_volume(volume, "BitLocker pre-provision")?;
    return Ok(ExtraCommand::new(
        ExtraTool::ManageBde,
        vec![
            String::from("-on"),
            volume,
            String::from("-usedspaceonly"),
            String::from("-skiphardwaretest"),
        ],
    ));
}

pub fn bitlocker_plan(
    preprovision_volume: &str,
    system_volume: &str,
    protector: &BitLockerProtector,
    export: &RecoveryKeyExport,
) -> Result<BitLockerPlan, String> {
    let preprovision = bitlocker_preprovision_command(preprovision_volume)?;
    let system_volume = normalize_volume(system_volume, "system")?;
    let export_file = validate_recovery_export(export, &system_volume)?;
    let pin = match protector {
        BitLockerProtector::Tpm => None,
        BitLockerProtector::TpmPin(pin) => Some(validate_pin(pin)?),
    };
    let firstboot_script = bitlocker_firstboot_script(
        &system_volume,
        pin.as_deref(),
        "",
        export,
        export_file.as_deref(),
    );
    let recovery_password = new_recovery_password()?;
    let saved_key_script = bitlocker_firstboot_script(
        &system_volume,
        pin.as_deref(),
        &recovery_password,
        export,
        None,
    );
    let firstboot_lines = bitlocker_firstboot_lines();
    let mut secrets = vec![recovery_password.clone()];
    if let Some(pin) = pin {
        secrets.push(pin);
    }
    let normalized_export = RecoveryKeyExport {
        file_path: export_file.clone(),
        show_on_screen: export.show_on_screen,
        volume_guid: export.volume_guid.clone(),
        volume_label: export.volume_label.clone(),
    };
    return Ok(BitLockerPlan {
        preprovision,
        firstboot_script,
        recovery_password,
        saved_key_script,
        firstboot_lines,
        export: normalized_export,
        info: vec![
            String::from(
                "BitLocker is off unless you turn it on. With BitLocker on, winforge prepares it in WinPE, then adds a TPM (or TPM+PIN) protector and a recovery password at first sign-in and turns on protection.",
            ),
            String::from(
                "At first sign-in a checked script turns on BitLocker and logs to ProgramData\\winforge\\logs\\winforge.log. It sets the startup PIN policy, removes old key protectors after adding the new ones, and deletes itself when done.",
            ),
        ],
        secrets,
    });
}

fn validate_recovery_export(
    export: &RecoveryKeyExport,
    system_volume: &str,
) -> Result<Option<String>, String> {
    let file = match export.file_path.as_deref() {
        Some(raw) => Some(normalize_recovery_export_path(raw, system_volume)?),
        None => None,
    };
    if file.is_none() && !export.show_on_screen {
        return Err(String::from(
            "Save the BitLocker recovery password to a file on the USB stick, or show it on screen. There is no Microsoft account backup.",
        ));
    }
    return Ok(file);
}

fn normalize_recovery_export_path(raw: &str, system_volume: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(String::from(
            "Enter a file path for the BitLocker recovery password, or use --bitlocker-screen.",
        ));
    }
    if trimmed.chars().any(|ch| ch.is_control() || ch == '"') {
        return Err(format!(
            "Invalid BitLocker recovery password file path: '{raw}'."
        ));
    }
    let mut text = trimmed.replace('/', "\\");
    if text.starts_with("\\\\") {
        return Err(format!(
            "The BitLocker recovery password file path must be on the USB stick, not a network path: '{raw}'."
        ));
    }
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let path_volume = format!("{}:", &text[..1]);
        if path_volume.eq_ignore_ascii_case(system_volume) {
            return Err(format!(
                "The BitLocker recovery password file must be on the USB stick, not on the encrypted Windows drive {system_volume}: '{raw}'."
            ));
        }
        text = text[2..].to_owned();
    }
    if trimmed.ends_with(['\\', '/']) {
        return Err(format!(
            "The BitLocker recovery password file path must name a file, not a folder: '{raw}'."
        ));
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in text.trim_start_matches('\\').split('\\') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(format!(
                "The BitLocker recovery password file path can't contain '..': '{raw}'."
            ));
        }
        if part
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '<' | '>' | ':' | '|' | '?' | '*'))
        {
            return Err(format!(
                "Invalid BitLocker recovery password file path: '{raw}'."
            ));
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return Err(format!(
            "Enter a file path for the BitLocker recovery password, or use --bitlocker-screen: '{raw}'."
        ));
    }
    return Ok(parts.join("\\"));
}

fn bitlocker_firstboot_lines() -> Vec<String> {
    return vec![
        String::from(
            "if not exist \"%ProgramData%\\winforge\\logs\" mkdir \"%ProgramData%\\winforge\\logs\"",
        ),
        String::from(
            "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"%SystemRoot%\\Setup\\Scripts\\winforge-bitlocker.ps1\"",
        ),
        String::from("if errorlevel 1 set \"WINFORGE_BITLOCKER_FAILED=1\""),
        format!(
            "if defined WINFORGE_BITLOCKER_FAILED {}",
            log_command(
                "ERROR",
                "bitlocker",
                "BitLocker setup failed at first sign-in, turning BitLocker off"
            )
        ),
        String::from(
            "if defined WINFORGE_BITLOCKER_FAILED manage-bde -off %SystemDrive% >>\"%ProgramData%\\winforge\\logs\\winforge.log\" 2>&1",
        ),
        String::from(
            "if defined WINFORGE_BITLOCKER_FAILED echo BitLocker could not be turned on, so this drive is being decrypted and is not protected. See %ProgramData%\\winforge\\logs\\winforge.log>\"%PUBLIC%\\Desktop\\BitLocker is off.txt\"",
        ),
        String::from(
            "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command \"$p = Join-Path $env:SystemRoot 'Setup\\Scripts\\winforge-bitlocker.ps1'; if (Test-Path -LiteralPath $p) { try { $n = (Get-Item -LiteralPath $p).Length; [IO.File]::WriteAllBytes($p, (New-Object byte[] $n)) } catch {}; Remove-Item -LiteralPath $p -Force -ErrorAction SilentlyContinue }\"",
        ),
    ];
}

fn render_placeholders(template: &str, values: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut offset = 0usize;
    while offset < template.len() {
        let tail = &template[offset..];
        if let Some((token, value)) = values.iter().find(|(token, _)| tail.starts_with(token)) {
            out.push_str(value);
            offset += token.len();
            continue;
        }
        let Some(ch) = tail.chars().next() else {
            break;
        };
        out.push(ch);
        offset += ch.len_utf8();
    }
    return out;
}

fn bitlocker_firstboot_script(
    system_volume: &str,
    pin: Option<&str>,
    recovery_password: &str,
    export: &RecoveryKeyExport,
    export_file: Option<&str>,
) -> String {
    let values = [
        ("__WF_VOLUME__", ps_quote(system_volume)),
        ("__WF_PIN__", ps_quote(pin.unwrap_or(""))),
        ("__WF_RECOVERY_PASSWORD__", ps_quote(recovery_password)),
        ("__WF_EXPORT_FILE__", ps_quote(export_file.unwrap_or(""))),
        (
            "__WF_EXPORT_GUID__",
            ps_quote(export.volume_guid.as_deref().unwrap_or("")),
        ),
        (
            "__WF_EXPORT_LABEL__",
            ps_quote(export.volume_label.as_deref().unwrap_or("")),
        ),
        (
            "__WF_SHOW_ON_SCREEN__",
            String::from(if export.show_on_screen {
                "$true"
            } else {
                "$false"
            }),
        ),
    ];
    let script = render_placeholders(BITLOCKER_FIRSTBOOT_TEMPLATE, &values);
    return format!("\u{feff}{}", script.replace('\n', "\r\n"));
}

const BITLOCKER_FIRSTBOOT_TEMPLATE: &str = r#"$ErrorActionPreference = 'Stop'
$Volume = $env:SystemDrive
if (-not $Volume) { $Volume = __WF_VOLUME__ }
$Pin = __WF_PIN__
$RecoveryPassword = __WF_RECOVERY_PASSWORD__
$ExportFile = __WF_EXPORT_FILE__
$ExportVolumeGuid = __WF_EXPORT_GUID__
$ExportVolumeLabel = __WF_EXPORT_LABEL__
$ShowOnScreen = __WF_SHOW_ON_SCREEN__
$ProgramData = $env:ProgramData
if (-not $ProgramData) { $ProgramData = Join-Path $env:SystemDrive 'ProgramData' }
$LogPath = Join-Path $ProgramData 'winforge\logs\winforge.log'
$RetryTask = 'winforge-bitlocker'
$RetryPath = Join-Path $env:SystemRoot 'Setup\Scripts\winforge-bitlocker-retry.ps1'
$Retry = $PSCommandPath -eq $RetryPath

function Write-Log {
    param([string]$Message, [string]$Level = 'INFO')
    try {
        $dir = Split-Path -Parent $LogPath
        if ($dir -and -not (Test-Path -LiteralPath $dir)) {
            New-Item -ItemType Directory -Path $dir -Force | Out-Null
        }
        $line = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ') + ' ' + $Level.PadRight(5) + ' bitlocker: ' + $Message
        Add-Content -LiteralPath $LogPath -Value $line -Encoding UTF8
    } catch {}
}

function Redact {
    param([string]$Text)
    if ($null -eq $Text) { return '' }
    $clean = [string]$Text
    $clean = [regex]::Replace($clean, '\d{6}(?:-\d{6}){7}', '<redacted-recovery-password>')
    if ($Pin) { $clean = $clean.Replace($Pin, '<redacted-pin>') }
    return $clean
}

function Invoke-Bde {
    param([string]$Label, [string[]]$Arguments)
    Write-Log ('step ' + $Label)
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $output = & manage-bde.exe @Arguments 2>&1 | Out-String
    $code = $LASTEXITCODE
    $ErrorActionPreference = $previous
    if ($output -and $output.Trim().Length -gt 0) {
        Write-Log (Redact $output.Trim())
    }
    if ($code -ne 0) {
        throw ($Label + ' failed with exit code ' + $code)
    }
    Write-Log ('ok ' + $Label)
}

function Join-VolumePath {
    param([string]$Root, [string]$RelativePath)
    $base = $Root.Trim()
    if ($base -and -not $base.EndsWith('\')) { $base = $base + '\' }
    return ($base + $RelativePath.TrimStart('\'))
}

function Get-VolumeRoot {
    param($Volume)
    if ($Volume.DriveLetter) {
        $letter = ([string]$Volume.DriveLetter).Trim().TrimEnd('\')
        if ($letter) { return ($letter + '\') }
    }
    if ($Volume.DeviceID) {
        $device = ([string]$Volume.DeviceID).Trim()
        if ($device -and -not $device.EndsWith('\')) { $device = $device + '\' }
        if ($device) { return $device }
    }
    return $null
}

function Test-SystemVolume {
    param($Volume)
    $systemDrive = ([string]$env:SystemDrive).Trim().TrimEnd('\')
    if (-not $systemDrive) { return $false }
    if ($Volume.DriveLetter) {
        $letter = ([string]$Volume.DriveLetter).Trim().TrimEnd('\')
        if ($letter -and $letter.Equals($systemDrive, [System.StringComparison]::OrdinalIgnoreCase)) { return $true }
    }
    return $false
}

function Test-UsbStickVolume {
    param($Volume)
    if (Test-SystemVolume $Volume) { return $false }
    $root = Get-VolumeRoot $Volume
    if (-not $root) { return $false }
    return (Test-Path -LiteralPath (Join-VolumePath $root 'ventoy\winforge\winforge.exe'))
}

function Resolve-ExportPath {
    if (-not $ExportFile) { return $null }
    $relative = $ExportFile.Trim()
    $originalRoot = [System.IO.Path]::GetPathRoot($relative)
    if ($originalRoot -and $relative.StartsWith($originalRoot, [System.StringComparison]::OrdinalIgnoreCase)) {
        $relative = $relative.Substring($originalRoot.Length)
    }
    $relative = $relative.TrimStart('\')
    if (-not $relative) { return $null }
    $volumes = @()
    try {
        $volumes = @(Get-CimInstance -ClassName Win32_Volume -ErrorAction SilentlyContinue)
    } catch {}
    if ($ExportVolumeGuid) {
        $guid = $ExportVolumeGuid.TrimEnd('\')
        foreach ($vol in $volumes) {
            if ($vol.DeviceID -and $vol.DeviceID.TrimEnd('\').Equals($guid, [System.StringComparison]::OrdinalIgnoreCase)) {
                $root = Get-VolumeRoot $vol
                if ($root) { return (Join-VolumePath $root $relative) }
            }
        }
        $direct = Join-VolumePath ($guid + '\') $relative
        $directDir = Split-Path -Parent $direct
        if ($directDir -and (Test-Path -LiteralPath $directDir)) {
            return $direct
        }
    }
    if ($ExportVolumeLabel) {
        foreach ($vol in $volumes) {
            if (Test-SystemVolume $vol) { continue }
            if ($vol.Label -and $vol.Label -eq $ExportVolumeLabel) {
                $root = Get-VolumeRoot $vol
                if ($root) { return (Join-VolumePath $root $relative) }
            }
        }
    }
    foreach ($vol in $volumes) {
        if (Test-UsbStickVolume $vol) {
            $root = Get-VolumeRoot $vol
            if ($root) { return (Join-VolumePath $root $relative) }
        }
    }
    if ([System.IO.Path]::IsPathRooted($ExportFile)) {
        $parent = Split-Path -Parent $ExportFile
        if ($parent -and (Test-Path -LiteralPath $parent)) {
            return $ExportFile
        }
    }
    return $null
}

function Get-ProtectorIds {
    $ids = @()
    $queried = $false
    try {
        $volumeInfo = Get-BitLockerVolume -MountPoint $Volume -ErrorAction Stop
        if ($null -ne $volumeInfo) {
            foreach ($protector in @($volumeInfo.KeyProtector)) {
                $id = [string]$protector.KeyProtectorId
                if ($id) {
                    $id = $id.Trim()
                    if (-not $id.StartsWith('{')) {
                        $id = '{' + $id.Trim('{','}') + '}'
                    }
                    $ids += $id
                }
            }
            $queried = $true
        }
    } catch {}
    if (-not $queried) {
        $previous = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        $raw = & manage-bde.exe -protectors -get $Volume 2>&1 | Out-String
        $ErrorActionPreference = $previous
        foreach ($match in [regex]::Matches($raw, '(?im)^\s*ID:\s*(\{[0-9A-Fa-f-]+\})\s*$')) {
            $ids += $match.Groups[1].Value
        }
    }
    return $ids
}

function Test-ExpectedProtectors {
    param($VolumeInfo)
    $types = @()
    foreach ($protector in @($VolumeInfo.KeyProtector)) {
        if ($null -ne $protector -and $protector.KeyProtectorType) {
            $types += [string]$protector.KeyProtectorType
        }
    }
    if (-not ($types -contains 'RecoveryPassword')) { return $false }
    if ($Pin) { return ($types -contains 'TpmPin') }
    return ($types -contains 'Tpm')
}

function Test-TpmPresent {
    try { return [bool](Get-Tpm).TpmPresent } catch { return $false }
}

function Wait-Tpm {
    $tries = 1
    if ($Retry) { $tries = 36 }
    for ($i = 0; $i -lt $tries; $i++) {
        if ($i -gt 0) { Start-Sleep -Seconds 5 }
        $tpm = Get-Tpm
        if (-not $tpm.TpmPresent) { throw 'this PC has no TPM' }
        if ($tpm.TpmReady -and $tpm.TpmOwned) { return }
    }
    throw 'Windows is not done setting up the TPM'
}

function Register-Retry {
    Copy-Item -LiteralPath $PSCommandPath -Destination $RetryPath -Force
    $action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument ('-NoProfile -NonInteractive -ExecutionPolicy Bypass -File "' + $RetryPath + '"')
    $trigger = New-ScheduledTaskTrigger -AtStartup
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
    Register-ScheduledTask -TaskName $RetryTask -Action $action -Trigger $trigger -Settings $settings -User 'SYSTEM' -RunLevel Highest -Force | Out-Null
}

$exitCode = 0
try {
    if ($Retry) {
        Unregister-ScheduledTask -TaskName $RetryTask -Confirm:$false
        Write-Log 'trying again after the restart'
    }
    if (-not (Test-Path -LiteralPath (Join-Path $env:SystemRoot 'System32\manage-bde.exe'))) {
        throw 'manage-bde.exe is missing'
    }
    $exportPath = Resolve-ExportPath
    if ($ExportFile -and -not $exportPath) {
        throw ('BitLocker recovery export destination not found: ' + $ExportFile)
    }
    if ($exportPath) {
        $systemDrive = ([string]$env:SystemDrive).TrimEnd('\')
        if ($systemDrive) {
            $systemRoot = $systemDrive + '\'
            if ($exportPath.StartsWith($systemRoot, [System.StringComparison]::OrdinalIgnoreCase)) {
                throw ('BitLocker recovery export must be on the USB stick, not on the Windows drive: ' + $ExportFile)
            }
        }
        $exportDir = Split-Path -Parent $exportPath
        if ($exportDir -and -not (Test-Path -LiteralPath $exportDir)) {
            New-Item -ItemType Directory -Path $exportDir -Force | Out-Null
        }
    }
    if ($Pin) {
        $fveKey = 'HKLM:\SOFTWARE\Policies\Microsoft\FVE'
        if (-not (Test-Path -LiteralPath $fveKey)) {
            New-Item -Path $fveKey -Force | Out-Null
        }
        New-ItemProperty -Path $fveKey -Name 'UseAdvancedStartup' -PropertyType DWord -Value 1 -Force | Out-Null
        New-ItemProperty -Path $fveKey -Name 'UseTPM' -PropertyType DWord -Value 2 -Force | Out-Null
        New-ItemProperty -Path $fveKey -Name 'UseTPMPIN' -PropertyType DWord -Value 2 -Force | Out-Null
        Write-Log 'configured FVE TPM+PIN startup policy'
    }
    $oldProtectorIds = @(Get-ProtectorIds)
    if ($oldProtectorIds.Count -gt 0) {
        Write-Log ('existing key protectors: ' + $oldProtectorIds.Count)
    }
    $addArgs = @('-protectors', '-add', $Volume, '-rp')
    if ($RecoveryPassword) { $addArgs += $RecoveryPassword }
    if ($Pin) {
        $addArgs += @('-tpmandpin', $Pin)
    } else {
        $addArgs += '-tpm'
    }
    Wait-Tpm
    Invoke-Bde -Label 'add-key-protector' -Arguments $addArgs
    foreach ($oldId in $oldProtectorIds) {
        if ($oldId) {
            Invoke-Bde -Label ('delete-old-protector ' + $oldId) -Arguments @('-protectors', '-delete', $Volume, '-id', $oldId)
        }
    }
    if ($exportPath) {
        Write-Log 'step export-recovery-password'
        $previous = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        $exportOutput = & manage-bde.exe -protectors -get $Volume -Type RecoveryPassword 2>&1 | Out-String
        $exportCode = $LASTEXITCODE
        $ErrorActionPreference = $previous
        if ($exportCode -ne 0) {
            Write-Log (Redact $exportOutput.Trim())
            throw ('export-recovery-password failed with exit code ' + $exportCode)
        }
        [System.IO.File]::AppendAllText($exportPath, $env:COMPUTERNAME + "`r`n" + $exportOutput, [System.Text.Encoding]::UTF8)
        Write-Log ('ok export-recovery-password -> ' + $exportPath)
    }
    if ($ShowOnScreen) {
        Write-Log 'step show-recovery-password'
        $previous = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        $showOutput = & manage-bde.exe -protectors -get $Volume -Type RecoveryPassword 2>&1 | Out-String
        $showCode = $LASTEXITCODE
        $ErrorActionPreference = $previous
        if ($showCode -ne 0) {
            Write-Log (Redact $showOutput.Trim())
            throw ('show-recovery-password failed with exit code ' + $showCode)
        }
        Write-Host 'BitLocker recovery password:'
        Write-Host $showOutput
        Write-Log 'ok show-recovery-password'
    }
    Invoke-Bde -Label 'enable-protection' -Arguments @('-protectors', '-enable', $Volume)
    Write-Log 'step verify-protection'
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $verifyOutput = & manage-bde.exe -status $Volume -protectionaserrorlevel 2>&1 | Out-String
    $verifyCode = $LASTEXITCODE
    $ErrorActionPreference = $previous
    if ($verifyOutput -and $verifyOutput.Trim().Length -gt 0) {
        Write-Log (Redact $verifyOutput.Trim())
    }
    if ($verifyCode -eq 0) {
        Write-Log 'ok verify-protection'
    } else {
        $volumeInfo = $null
        try {
            $volumeInfo = Get-BitLockerVolume -MountPoint $Volume -ErrorAction Stop
        } catch {}
        $inProgress = $false
        if ($null -ne $volumeInfo) {
            $volumeStatus = [string]$volumeInfo.VolumeStatus
            $protectionStatus = [string]$volumeInfo.ProtectionStatus
            if ($volumeStatus -eq 'EncryptionInProgress' -and $protectionStatus -eq 'Off' -and (Test-ExpectedProtectors $volumeInfo)) {
                $inProgress = $true
            }
        }
        if ($inProgress) {
            Write-Log 'ok verify-protection: encryption in progress, protection Off until conversion completes, expected protectors present'
        } else {
            throw ('verify-protection failed with exit code ' + $verifyCode)
        }
    }
    Write-Log 'complete'
} catch {
    Write-Log ('FAILED ' + (Redact $_.Exception.Message)) 'ERROR'
    $exitCode = 1
    if ($Retry) {
        $ErrorActionPreference = 'Continue'
        Write-Log 'BitLocker setup failed again, turning BitLocker off' 'ERROR'
        & manage-bde.exe -off $Volume 2>&1 | Out-Null
        Set-Content -LiteralPath (Join-Path $env:PUBLIC 'Desktop\BitLocker is off.txt') -Value ('BitLocker could not be turned on, so this drive is being decrypted and is not protected. See ' + $LogPath)
    } elseif (Test-TpmPresent) {
        try {
            Register-Retry
            Write-Log 'winforge tries again after the restart' 'WARN'
            $exitCode = 0
        } catch {
            Write-Log ('could not schedule another try: ' + (Redact $_.Exception.Message)) 'ERROR'
            Remove-Item -LiteralPath $RetryPath -Force -ErrorAction SilentlyContinue
        }
    }
} finally {
    try {
        $selfPath = $PSCommandPath
        if ($selfPath -and (Test-Path -LiteralPath $selfPath)) {
            try {
                $selfLength = (Get-Item -LiteralPath $selfPath).Length
                if ($selfLength -gt 0) {
                    [System.IO.File]::WriteAllBytes($selfPath, (New-Object byte[] $selfLength))
                }
            } catch {
                Write-Log ('scrub-overwrite-failed ' + (Redact $_.Exception.Message)) 'WARN'
            }
            Remove-Item -LiteralPath $selfPath -Force
            Write-Log 'scrubbed firstboot script'
        }
    } catch {
        Write-Log ('scrub-failed ' + (Redact $_.Exception.Message)) 'WARN'
    }
}
exit $exitCode
"#;

fn new_recovery_password() -> Result<String, String> {
    let mut random = [0u8; 16];
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            random.as_mut_ptr(),
            random.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        return Err(format!(
            "Couldn't create a BitLocker recovery key (0x{status:08X})."
        ));
    }
    let groups: Vec<String> = random
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let value = u32::from(u16::from_le_bytes(*pair)) * 11;
            return format!("{value:06}");
        })
        .collect();
    return Ok(groups.join("-"));
}

fn validate_pin(pin: &str) -> Result<String, String> {
    let trimmed = pin.trim();
    if !(6..=20).contains(&trimmed.chars().count())
        || !trimmed.chars().all(|ch| ch.is_ascii_digit())
    {
        return Err(String::from("The BitLocker PIN must be 6 to 20 digits."));
    }
    return Ok(trimmed.to_owned());
}

pub fn validate_recovery_password(password: &str) -> Result<String, String> {
    let trimmed = password.trim();
    let groups = trimmed.split('-').collect::<Vec<&str>>();
    let valid = groups.len() == 8
        && groups.iter().all(|group| {
            group.len() == 6
                && group.chars().all(|ch| ch.is_ascii_digit())
                && group
                    .parse::<u32>()
                    .is_ok_and(|value| value < 720_896 && value % 11 == 0)
        });
    if !valid {
        return Err(String::from(
            "The BitLocker recovery password must be 8 groups of 6 digits separated by dashes. Each group must be divisible by 11 and below 720896.",
        ));
    }
    return Ok(trimmed.to_owned());
}

pub fn validate_recovery_key_path(path: &str) -> Result<String, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.chars().any(|ch| ch.is_control() || ch == '"') {
        return Err(String::from(
            "Enter a valid path to the .bek recovery key file.",
        ));
    }
    return Ok(trimmed.to_owned());
}

pub fn driver_injection_commands(
    image_root: &str,
    driver_paths: &[String],
) -> Result<Vec<ExtraCommand>, String> {
    let image_root = normalize_image_root(image_root, "image")?;
    let mut commands = Vec::with_capacity(driver_paths.len());
    for path in driver_paths {
        let trimmed = path.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            return Err(String::from("The driver path is empty or invalid."));
        }
        let mut args = vec![
            format!("/Image:{image_root}"),
            String::from("/Add-Driver"),
            format!("/Driver:{trimmed}"),
        ];
        if !trimmed.to_ascii_lowercase().ends_with(".inf") {
            args.push(String::from("/Recurse"));
        }
        commands.push(ExtraCommand::new(ExtraTool::Dism, args));
    }
    return Ok(commands);
}

pub fn boot_wim_driver_commands(
    boot_wim: &str,
    mount_dir: &str,
    index: u32,
    driver_paths: &[String],
) -> Result<Vec<ExtraCommand>, String> {
    let boot_wim = boot_wim.trim();
    if boot_wim.is_empty() || boot_wim.chars().any(char::is_control) {
        return Err(String::from("The boot image path is empty or invalid."));
    }
    let mount_dir = mount_dir.trim();
    if mount_dir.is_empty() || mount_dir.chars().any(char::is_control) {
        return Err(String::from("The mount folder is empty or invalid."));
    }
    if index == 0 {
        return Err(String::from("The boot image index must be 1 or more."));
    }
    let mut commands = vec![ExtraCommand::new(
        ExtraTool::Dism,
        vec![
            String::from("/Mount-Image"),
            format!("/ImageFile:{boot_wim}"),
            format!("/Index:{index}"),
            format!("/MountDir:{mount_dir}"),
        ],
    )];
    commands.extend(driver_injection_commands(mount_dir, driver_paths)?);
    commands.push(ExtraCommand::new(
        ExtraTool::Dism,
        vec![
            String::from("/Unmount-Image"),
            format!("/MountDir:{mount_dir}"),
            String::from("/Commit"),
        ],
    ));
    return Ok(commands);
}

fn normalize_image_root(root: &str, label: &str) -> Result<String, String> {
    let trimmed = root.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(format!("The {label} folder path is empty or invalid."));
    }
    if trimmed.ends_with('\\') || trimmed.ends_with('/') {
        return Ok(trimmed.to_owned());
    }
    return Ok(format!("{trimmed}\\"));
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreseedFile {
    pub relative_path: String,
    pub contents: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreseedPlan {
    pub computer_name: Option<String>,
    pub timezone: Option<String>,
    pub files: Vec<PreseedFile>,
    pub firstboot_commands: Vec<ExtraCommand>,
    pub secrets: Vec<String>,
}

impl PreseedPlan {
    pub fn firstboot_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .firstboot_commands
            .iter()
            .map(ExtraCommand::render)
            .collect();
        if self
            .files
            .iter()
            .any(|file| file.relative_path == WIFI_PROFILE_RELATIVE)
        {
            lines.push(format!("del /f /q \"{WIFI_PROFILE_BOOTED}\" >nul 2>&1"));
        }
        return lines;
    }
}

pub fn preseed_plan(config: &DeployConfig) -> Result<PreseedPlan, String> {
    let computer_name = match config.pc_name.as_deref() {
        Some(name) => Some(validate_pc_name(name)?),
        None => None,
    };
    let timezone = match config.timezone.as_deref() {
        Some(timezone) => Some(validate_timezone(timezone)?),
        None => None,
    };
    let mut files = Vec::new();
    let mut firstboot_commands = Vec::new();
    let mut secrets = Vec::new();
    if let Some(wifi) = config.wifi.as_ref() {
        let xml = wifi_profile_xml(wifi)?;
        files.push(PreseedFile {
            relative_path: String::from(WIFI_PROFILE_RELATIVE),
            contents: xml,
        });
        firstboot_commands.extend(wifi_commands(
            WIFI_PROFILE_BOOTED,
            &wifi.ssid.replace('%', "%%"),
        )?);
        if let Some(password) = wifi.password.as_deref()
            && !password.is_empty()
        {
            secrets.push(password.to_owned());
        }
    }
    return Ok(PreseedPlan {
        computer_name,
        timezone,
        files,
        firstboot_commands,
        secrets,
    });
}

fn validate_timezone(timezone: &str) -> Result<String, String> {
    let trimmed = timezone.trim();
    if trimmed.is_empty() || trimmed.chars().any(|ch| ch.is_control() || ch == '"') {
        return Err(String::from("Enter a valid timezone."));
    }
    return Ok(trimmed.to_owned());
}

pub fn wifi_profile_xml(wifi: &WifiConfig) -> Result<String, String> {
    let ssid = wifi.ssid.trim();
    if ssid.is_empty() || ssid.len() > 32 || ssid.chars().any(char::is_control) {
        return Err(String::from(
            "The Wi-Fi name must be 1 to 32 bytes with no control characters.",
        ));
    }
    let password = match wifi.password.as_deref() {
        Some(raw) => {
            if raw.is_empty() || raw.chars().any(char::is_control) {
                return Err(String::from(
                    "The Wi-Fi password is empty or contains invalid characters.",
                ));
            }
            if raw.len() < 8 || raw.len() > 63 || !raw.is_ascii() {
                return Err(String::from(
                    "The Wi-Fi password must be 8 to 63 plain ASCII characters.",
                ));
            }
            Some(raw)
        }
        None => None,
    };
    let (authentication, encryption) = match password {
        Some(_) => ("WPA2PSK", "AES"),
        None => ("open", "none"),
    };
    let auth_encryption = Element::new("authEncryption")
        .child(Element::leaf("authentication", authentication))
        .child(Element::leaf("encryption", encryption))
        .child(Element::leaf("useOneX", "false"));
    let mut security = Element::new("security").child(auth_encryption);
    if let Some(password) = password {
        security.push(
            Element::new("sharedKey")
                .child(Element::leaf("keyType", "passPhrase"))
                .child(Element::leaf("protected", "false"))
                .child(Element::leaf("keyMaterial", password)),
        );
    }
    let profile = Element::new("WLANProfile")
        .attr(
            "xmlns",
            "http://www.microsoft.com/networking/WLAN/profile/v1",
        )
        .child(Element::leaf("name", ssid))
        .child(
            Element::new("SSIDConfig")
                .child(Element::new("SSID").child(Element::leaf("name", ssid))),
        )
        .child(Element::leaf("connectionType", "ESS"))
        .child(Element::leaf("connectionMode", "auto"))
        .child(Element::leaf("autoSwitch", "false"))
        .child(Element::new("MSM").child(security));
    return Ok(document(&profile));
}

pub fn wifi_commands(profile_path: &str, ssid: &str) -> Result<Vec<ExtraCommand>, String> {
    let profile_path = profile_path.trim();
    if profile_path.is_empty() || profile_path.chars().any(char::is_control) {
        return Err(String::from("The Wi-Fi profile path is empty or invalid."));
    }
    let ssid = ssid.trim();
    if ssid.is_empty() || ssid.chars().any(char::is_control) {
        return Err(String::from("The Wi-Fi name is empty or invalid."));
    }
    return Ok(vec![
        ExtraCommand::new(
            ExtraTool::Netsh,
            vec![
                String::from("wlan"),
                String::from("add"),
                String::from("profile"),
                format!("filename={profile_path}"),
                String::from("user=all"),
            ],
        ),
        ExtraCommand::new(
            ExtraTool::Netsh,
            vec![
                String::from("wlan"),
                String::from("connect"),
                format!("name={ssid}"),
            ],
        ),
    ]);
}

fn validate_pc_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(String::from("Enter a computer name."));
    }
    if trimmed.len() > 15 {
        return Err(String::from(
            "The computer name must be 15 characters or fewer.",
        ));
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || PC_NAME_FORBIDDEN.contains(ch))
    {
        return Err(String::from(
            "The computer name can't contain spaces or any of {| }~[\\]^\':;<=>?@!\"#$%`()+/.,*&.",
        ));
    }
    if trimmed.chars().all(|ch| ch.is_ascii_digit()) {
        return Err(String::from("The computer name can't be only digits."));
    }
    return Ok(trimmed.to_owned());
}

pub fn validate_locale(locale: &str) -> Result<String, String> {
    let (tag, _) = resolve_locale_value(locale)?;
    return Ok(tag);
}

pub fn validate_keyboard(keyboard: &str) -> Result<String, String> {
    return resolve_keyboard_value(None, false, keyboard);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deploy::config::DeployConfig;

    const RECOVERY_PASSWORD: &str = "668976-510873-597465-719598-358666-463518-550462-075460";

    fn config(text: &str) -> DeployConfig {
        return toml::from_str::<DeployConfig>(text).expect("test config parses");
    }

    fn minimal_config() -> DeployConfig {
        return config(
            r#"
[disk]
number = 0

[layout]
mode = "whole"

[edition]
index = 1

[credentials]
username = "user"
password = "pass"
"#,
        );
    }

    #[test]
    fn new_recovery_passwords_are_valid_and_differ() {
        let first = new_recovery_password().unwrap();
        let second = new_recovery_password().unwrap();
        assert_eq!(validate_recovery_password(&first).unwrap(), first);
        assert_ne!(first, second);
    }

    #[test]
    fn recovery_password_validation_enforces_group_rules() {
        assert_eq!(
            validate_recovery_password(RECOVERY_PASSWORD).unwrap(),
            RECOVERY_PASSWORD
        );
        assert!(
            validate_recovery_password("000000-000000-000000-000000-000000-000000-000000-000000")
                .is_ok()
        );
        assert!(
            validate_recovery_password("111111-222222-333333-444444-555555-666666-777777-888888")
                .is_err()
        );
        assert!(
            validate_recovery_password("668976-510873-597465-719598-358666-463518-550462-720896")
                .is_err()
        );
        assert!(
            validate_recovery_password("668976-510873-597465-719598-358666-463518-550462-123456")
                .is_err()
        );
        assert!(
            validate_recovery_password("668976-510873-597465-719598-358666-463518-550462-07546")
                .is_err()
        );
        assert!(
            validate_recovery_password("668976-510873-597465-719598-358666-463518-550462-07546a")
                .is_err()
        );
        return;
    }

    #[test]
    fn bitlocker_plan_preprovisions_and_finalizes_with_tpm_and_exports_key() {
        let export = RecoveryKeyExport::usb_file("winforge-bitlocker-recovery.txt");
        let plan = bitlocker_plan("W:", "C:", &BitLockerProtector::Tpm, &export).unwrap();
        assert_eq!(
            plan.preprovision.render(),
            "manage-bde -on W: -usedspaceonly -skiphardwaretest"
        );
        assert_eq!(plan.firstboot_lines.len(), 7);
        assert!(plan.firstboot_lines[0].contains("mkdir"));
        assert!(plan.firstboot_lines[1].contains("powershell.exe"));
        assert!(plan.firstboot_lines[1].contains("winforge-bitlocker.ps1"));
        assert!(plan.firstboot_lines[2].contains("if errorlevel 1"));
        assert!(plan.firstboot_lines[4].contains("manage-bde -off %SystemDrive%"));
        assert!(plan.firstboot_lines[5].contains("BitLocker is off.txt"));
        assert!(
            plan.firstboot_lines[3..6]
                .iter()
                .all(|line| line.starts_with("if defined WINFORGE_BITLOCKER_FAILED "))
        );
        assert!(plan.firstboot_lines[6].contains("WriteAllBytes"));
        assert!(plan.firstboot_lines[6].contains("Remove-Item"));
        let script = &plan.firstboot_script;
        assert!(script.contains("$Volume = $env:SystemDrive"));
        assert!(script.contains("if (-not $Volume) { $Volume = 'C:' }"));
        assert!(script.contains("$Pin = ''"));
        assert!(script.contains(r"$ExportFile = 'winforge-bitlocker-recovery.txt'"));
        assert!(script.contains("$ShowOnScreen = $false"));
        assert!(script.contains("$addArgs = @('-protectors', '-add', $Volume, '-rp')"));
        assert!(script.contains("$addArgs += '-tpm'"));
        assert!(script.contains("elseif (Test-TpmPresent)"));
        assert!(script.contains("New-ScheduledTaskTrigger -AtStartup"));
        let wait = script.rfind("Wait-Tpm").unwrap();
        assert!(
            wait < script
                .find("Invoke-Bde -Label 'add-key-protector'")
                .unwrap()
        );
        assert!(script.contains("'-protectors', '-delete', $Volume, '-id', $oldId"));
        assert!(script.contains("Get-ProtectorIds"));
        assert!(script.contains("Test-ExpectedProtectors"));
        assert!(script.contains("EncryptionInProgress"));
        assert!(script.contains("Get-BitLockerVolume"));
        assert!(script.contains("Get-CimInstance -ClassName Win32_Volume"));
        assert!(script.contains("$LASTEXITCODE"));
        assert!(script.contains("WriteAllBytes($selfPath"));
        assert!(script.contains("scrub-overwrite-failed"));
        assert!(script.contains(r"logs\winforge.log"));
        assert!(script.contains(" bitlocker: "));
        assert_eq!(plan.secrets, std::slice::from_ref(&plan.recovery_password));
        return;
    }

    #[test]
    fn bitlocker_placeholders_are_not_replaced_inside_user_values() {
        let export = RecoveryKeyExport {
            file_path: Some(String::from(
                r"E:\__WF_PIN__\__WF_EXPORT_LABEL__\recovery.txt",
            )),
            show_on_screen: false,
            volume_guid: Some(String::from(r"\\?\Volume{__WF_VOLUME__}\")),
            volume_label: Some(String::from("__WF_SHOW_ON_SCREEN__")),
        };
        let plan = bitlocker_plan(
            "W:",
            "C:",
            &BitLockerProtector::TpmPin(String::from("123456")),
            &export,
        )
        .unwrap();
        let script = &plan.firstboot_script;
        assert!(script.contains(r"$ExportFile = '__WF_PIN__\__WF_EXPORT_LABEL__\recovery.txt'"));
        assert!(script.contains(r"$ExportVolumeGuid = '\\?\Volume{__WF_VOLUME__}\'"));
        assert!(script.contains(r"$ExportVolumeLabel = '__WF_SHOW_ON_SCREEN__'"));
        assert!(script.contains("$ShowOnScreen = $false"));
        assert!(script.contains("$Pin = '123456'"));
        assert!(script.contains("$Volume = $env:SystemDrive"));
        return;
    }

    #[test]
    fn bitlocker_plan_supports_tpm_pin_and_rejects_bad_pin() {
        let export = RecoveryKeyExport::screen();
        let pin = BitLockerProtector::TpmPin(String::from("123456"));
        let plan = bitlocker_plan("W:", r"C:\", &pin, &export).unwrap();
        let script = &plan.firstboot_script;
        assert!(script.contains("$Volume = $env:SystemDrive"));
        assert!(script.contains("$Pin = '123456'"));
        assert!(script.contains("$addArgs += @('-tpmandpin', $Pin)"));
        assert!(script.contains("UseAdvancedStartup"));
        assert!(script.contains("UseTPM"));
        assert!(script.contains("UseTPMPIN"));
        assert!(script.contains("$ShowOnScreen = $true"));
        assert!(script.contains("manage-bde.exe"));
        assert!(plan.secrets.iter().any(|secret| secret == "123456"));
        assert!(
            !plan
                .firstboot_lines
                .iter()
                .any(|line| line.contains("123456"))
        );
        assert!(
            bitlocker_plan(
                "W:",
                "C:",
                &BitLockerProtector::TpmPin(String::from("abc")),
                &export
            )
            .is_err()
        );
        assert!(
            bitlocker_plan(
                "W:",
                "C:",
                &BitLockerProtector::TpmPin(String::from("12345")),
                &export
            )
            .is_err()
        );
        assert!(
            bitlocker_plan(
                "W:",
                "C:",
                &BitLockerProtector::TpmPin(String::from("123456789012345678901")),
                &export
            )
            .is_err()
        );
        return;
    }

    #[test]
    fn bitlocker_firstboot_script_embeds_volume_identity_for_export_resolution() {
        let export = RecoveryKeyExport {
            file_path: Some(String::from(r"E:\recovery.txt")),
            show_on_screen: false,
            volume_guid: Some(String::from(
                r"\\?\Volume{11111111-2222-3333-4444-555555555555}\",
            )),
            volume_label: Some(String::from("Ventoy")),
        };
        let plan = bitlocker_plan("W:", "C:", &BitLockerProtector::Tpm, &export).unwrap();
        let script = &plan.firstboot_script;
        assert!(script.contains(r"$ExportFile = 'recovery.txt'"));
        assert!(
            script.contains(
                r"$ExportVolumeGuid = '\\?\Volume{11111111-2222-3333-4444-555555555555}\'"
            )
        );
        assert!(script.contains("$ExportVolumeLabel = 'Ventoy'"));
        assert!(script.contains("Resolve-ExportPath"));
        assert!(script.contains("Get-VolumeRoot"));
        assert!(script.contains("Test-SystemVolume"));
        assert!(script.contains("Test-UsbStickVolume"));
        assert!(script.contains("DeviceID.TrimEnd"));
        assert!(script.contains("$vol.Label -eq $ExportVolumeLabel"));
        assert!(script.contains("Join-VolumePath $root $relative"));
        assert!(script.contains("$relative.Substring($originalRoot.Length)"));
        assert!(script.contains("return $ExportFile"));
        return;
    }

    #[test]
    fn bitlocker_plan_fails_without_any_recovery_key_export_destination() {
        let none = RecoveryKeyExport::default();
        let err = bitlocker_plan("W:", "C:", &BitLockerProtector::Tpm, &none).unwrap_err();
        assert!(
            err.contains("Save the BitLocker recovery password"),
            "{err}"
        );
        let empty = RecoveryKeyExport::usb_file("  ");
        assert!(bitlocker_plan("W:", "C:", &BitLockerProtector::Tpm, &empty).is_err());
        let relative = RecoveryKeyExport::usb_file(r"recovery.txt");
        let plan = bitlocker_plan("W:", "C:", &BitLockerProtector::Tpm, &relative).unwrap();
        assert!(
            plan.firstboot_script
                .contains(r"$ExportFile = 'recovery.txt'")
        );
        let traversal = RecoveryKeyExport::usb_file(r"..\recovery.txt");
        assert!(bitlocker_plan("W:", "C:", &BitLockerProtector::Tpm, &traversal).is_err());
        let system = RecoveryKeyExport::usb_file(r"C:\recovery.txt");
        let err = bitlocker_plan("W:", "C:", &BitLockerProtector::Tpm, &system).unwrap_err();
        assert!(err.contains("encrypted Windows drive"), "{err}");
        let both = RecoveryKeyExport::usb_file_and_screen(r"E:\recovery.txt");
        let plan = bitlocker_plan("W:", "C:", &BitLockerProtector::Tpm, &both).unwrap();
        assert!(
            plan.firstboot_script
                .contains(r"$ExportFile = 'recovery.txt'")
        );
        assert!(plan.firstboot_script.contains("$ShowOnScreen = $true"));
        let screen_only = RecoveryKeyExport::screen();
        let plan = bitlocker_plan("W:", "C:", &BitLockerProtector::Tpm, &screen_only).unwrap();
        assert!(plan.firstboot_script.contains("$ExportFile = ''"));
        assert!(plan.firstboot_script.contains("$ShowOnScreen = $true"));
        return;
    }

    #[test]
    fn driver_injection_emits_dism_add_driver_commands() {
        let commands = driver_injection_commands(
            "W:",
            &[
                String::from(r"E:\drivers\storage"),
                String::from(r"E:\drivers\net\foo.inf"),
            ],
        )
        .unwrap();
        assert_eq!(
            commands[0].render(),
            r"dism /Image:W:\ /Add-Driver /Driver:E:\drivers\storage /Recurse"
        );
        assert_eq!(
            commands[1].render(),
            r"dism /Image:W:\ /Add-Driver /Driver:E:\drivers\net\foo.inf"
        );
        assert!(
            commands
                .iter()
                .all(|command| command.tool == ExtraTool::Dism)
        );
        assert!(driver_injection_commands("", &[String::from(r"E:\drivers")]).is_err());
        assert!(driver_injection_commands(r"W:\", &[String::new()]).is_err());
        let spare = driver_injection_commands(r"W:\", &[String::from(r"C:\my drivers")]).unwrap();
        assert_eq!(
            spare[0].render(),
            r#"dism /Image:W:\ /Add-Driver "/Driver:C:\my drivers" /Recurse"#
        );
        return;
    }

    #[test]
    fn boot_wim_driver_injection_mounts_adds_and_commits() {
        let commands = boot_wim_driver_commands(
            r"E:\sources\boot.wim",
            r"C:\winforge-mount",
            1,
            &[String::from(r"E:\drivers\storage")],
        )
        .unwrap();
        let rendered = commands
            .iter()
            .map(ExtraCommand::render)
            .collect::<Vec<String>>();
        assert_eq!(
            rendered,
            vec![
                String::from(
                    r"dism /Mount-Image /ImageFile:E:\sources\boot.wim /Index:1 /MountDir:C:\winforge-mount"
                ),
                String::from(
                    r"dism /Image:C:\winforge-mount\ /Add-Driver /Driver:E:\drivers\storage /Recurse"
                ),
                String::from(r"dism /Unmount-Image /MountDir:C:\winforge-mount /Commit"),
            ]
        );
        assert!(boot_wim_driver_commands(r"E:\boot.wim", r"C:\mnt", 0, &[]).is_err());
        assert!(boot_wim_driver_commands("", r"C:\mnt", 1, &[]).is_err());
        return;
    }

    #[test]
    fn preseed_keeps_computer_name_timezone_and_wifi() {
        let config = config(
            r#"
pc_name = "WINFORGE-PC"
locale = "en-US"
keyboard = "0409:00000409"
timezone = "Pacific Standard Time"

[disk]
number = 0

[layout]
mode = "whole"

[edition]
index = 1

[credentials]
username = "user"
password = "pass"

[wifi]
ssid = "HomeNet"
password = "wifi-secret"
"#,
        );
        let plan = preseed_plan(&config).unwrap();
        assert_eq!(plan.computer_name.as_deref(), Some("WINFORGE-PC"));
        assert_eq!(plan.timezone.as_deref(), Some("Pacific Standard Time"));
        assert_eq!(plan.files.len(), 1);
        assert_eq!(plan.files[0].relative_path, WIFI_PROFILE_RELATIVE);
        assert!(
            plan.files[0]
                .contents
                .starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n")
        );
        assert!(plan.files[0].contents.contains(
            "<WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\">"
        ));
        assert!(plan.files[0].contents.contains("<name>HomeNet</name>"));
        assert!(
            plan.files[0]
                .contents
                .contains("<authentication>WPA2PSK</authentication>")
        );
        assert!(
            plan.files[0]
                .contents
                .contains("<encryption>AES</encryption>")
        );
        assert!(
            plan.files[0]
                .contents
                .contains("<keyMaterial>wifi-secret</keyMaterial>")
        );
        let lines = plan.firstboot_lines();
        assert_eq!(
            lines,
            vec![
                String::from(
                    r"netsh wlan add profile filename=%ProgramData%\winforge\wifi.xml user=all"
                ),
                String::from("netsh wlan connect name=HomeNet"),
                String::from(r#"del /f /q "%ProgramData%\winforge\wifi.xml" >nul 2>&1"#),
            ]
        );
        assert_eq!(plan.secrets, vec!["wifi-secret"]);
        return;
    }

    #[test]
    fn preseed_open_wifi_and_escaped_settings_are_generated() {
        let config = config(
            r#"
pc_name = "PC-01"
locale = "de-DE"
timezone = "UTC"

[disk]
number = 0

[layout]
mode = "whole"

[edition]
index = 1

[credentials]
username = "user"
password = "pass"

[wifi]
ssid = "Guest&Net"
"#,
        );
        let plan = preseed_plan(&config).unwrap();
        assert_eq!(plan.computer_name.as_deref(), Some("PC-01"));
        assert_eq!(plan.timezone.as_deref(), Some("UTC"));
        let xml = &plan.files[0].contents;
        assert!(xml.contains("<name>Guest&amp;Net</name>"));
        assert!(xml.contains("<authentication>open</authentication>"));
        assert!(xml.contains("<encryption>none</encryption>"));
        assert!(!xml.contains("<sharedKey>"));
        assert_eq!(
            plan.firstboot_lines(),
            vec![
                String::from(
                    r"netsh wlan add profile filename=%ProgramData%\winforge\wifi.xml user=all"
                ),
                String::from(r#"netsh wlan connect "name=Guest&Net""#),
                String::from(r#"del /f /q "%ProgramData%\winforge\wifi.xml" >nul 2>&1"#),
            ]
        );
        assert!(plan.secrets.is_empty());
        return;
    }

    #[test]
    fn preseed_minimal_config_emits_nothing() {
        let plan = preseed_plan(&minimal_config()).unwrap();
        assert!(plan.computer_name.is_none());
        assert!(plan.timezone.is_none());
        assert!(plan.files.is_empty());
        assert!(plan.firstboot_commands.is_empty());
        assert!(plan.secrets.is_empty());
        return;
    }

    #[test]
    fn locale_and_keyboard_validation_edges() {
        assert_eq!(validate_locale(" en-US ").unwrap(), "en-US");
        assert_eq!(validate_locale("zh-Hans-CN").unwrap(), "zh-Hans-CN");
        assert!(validate_locale("").is_err());
        assert!(validate_locale("   ").is_err());
        assert!(validate_locale("en_US").is_err());
        assert!(validate_locale("en US").is_err());
        assert!(validate_locale("en-US\n").unwrap() == "en-US");
        assert!(validate_locale("<en>").is_err());
        assert!(validate_locale("123").is_err());
        assert!(validate_locale("-").is_err());
        assert!(validate_locale("en").is_err());
        assert!(validate_locale("en-").is_err());
        assert!(validate_locale("en--US").is_err());
        assert!(validate_locale("en-").is_err());
        assert_eq!(
            validate_keyboard(" 0409:00000409 ").unwrap(),
            "0409:00000409"
        );
        assert_eq!(
            validate_keyboard("0409:00000409;0407:00000407").unwrap(),
            "0409:00000409;0407:00000407"
        );
        assert_eq!(validate_keyboard("en-US").unwrap(), "en-US");
        assert_eq!(
            validate_keyboard("en-US;0409:00000409").unwrap(),
            "en-US;0409:00000409"
        );
        assert_eq!(
            validate_keyboard("US;German").unwrap(),
            "0409:00000409;0407:00000407"
        );
        assert_eq!(
            validate_keyboard("US;German;US").unwrap(),
            "0409:00000409;0407:00000407;0409:00000409"
        );
        assert!(validate_keyboard("").is_err());
        assert!(validate_keyboard("0409").is_err());
        assert!(validate_keyboard("0409:").is_err());
        assert!(validate_keyboard(":00000409").is_err());
        assert!(validate_keyboard("0409:00000409;").is_err());
        assert!(validate_keyboard("0409:00000409;;0407:00000407").is_err());
        assert!(validate_keyboard("0409:00 04").is_err());
        assert!(validate_keyboard("0409:0000!").is_err());
        assert!(validate_keyboard(":").is_err());
        assert!(validate_keyboard(";").is_err());
        return;
    }

    #[test]
    fn preseed_rejects_invalid_values() {
        assert!(validate_pc_name("").is_err());
        assert!(validate_pc_name("PC 01").is_err());
        assert!(validate_pc_name("PC/01").is_err());
        assert!(validate_pc_name("123456").is_err());
        assert!(validate_pc_name("THIS-NAME-IS-TOO-LONG").is_err());
        assert_eq!(validate_pc_name("PC-01").unwrap(), "PC-01");
        assert!(validate_timezone("   ").is_err());
        assert!(validate_timezone("UTC\"bad").is_err());
        assert_eq!(validate_timezone(" UTC ").unwrap(), "UTC");
        assert!(
            wifi_profile_xml(&WifiConfig {
                ssid: String::new(),
                password: None,
            })
            .is_err()
        );
        assert!(
            wifi_profile_xml(&WifiConfig {
                ssid: String::from("HomeNet"),
                password: Some(String::from("short")),
            })
            .is_err()
        );
        assert!(wifi_commands("", "HomeNet").is_err());
        assert!(wifi_commands(WIFI_PROFILE_BOOTED, "").is_err());
        return;
    }
}

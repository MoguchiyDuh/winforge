use std::fmt::Write;

use crate::deploy::config::{DeployConfig, WifiConfig, WipeMode};
use crate::tui::deploy::disks::Bus;

pub const CRYPTO_ERASE_VOLUME: &str = "T:";
pub const CRYPTO_ERASE_LABEL: &str = "WINFORGE_WIPE";
pub const WIFI_PROFILE_RELATIVE: &str = r"ProgramData\winforge\wifi.xml";
pub const WIFI_PROFILE_BOOTED: &str = r"C:\ProgramData\winforge\wifi.xml";
pub const DEFAULT_SYSTEM_VOLUME: &str = "C:";

const COMPONENT_ATTRS: &str = "processorArchitecture=\"amd64\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"";
const PC_NAME_FORBIDDEN: &str = "{|}~[\\]^':;<=>?@!\"#$%`()+/.,*&";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtraTool {
    Diskpart,
    ManageBde,
    Dism,
    Netsh,
    Tzutil,
    Reg,
}

impl ExtraTool {
    pub fn name(self) -> &'static str {
        return match self {
            ExtraTool::Diskpart => "diskpart",
            ExtraTool::ManageBde => "manage-bde",
            ExtraTool::Dism => "dism",
            ExtraTool::Netsh => "netsh",
            ExtraTool::Tzutil => "tzutil",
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
        let force_quotes_tz = self.tool == ExtraTool::Tzutil
            && self.args.first().map(String::as_str) == Some("/s");
        for (index, arg) in self.args.iter().enumerate() {
            let quote = (force_quotes_tz && index == 1)
                || arg.is_empty()
                || arg.chars().any(|ch| {
                    ch.is_whitespace()
                        || ch == '"'
                        || matches!(ch, '&' | '|' | '<' | '>' | '^')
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Hdd,
    Ssd,
    Unknown,
}

pub fn classify_media(bus: Bus, model: &str) -> MediaKind {
    let lowered = model.to_ascii_lowercase();
    let looks_ssd = lowered.contains("ssd")
        || lowered.contains("nvme")
        || lowered.contains("solid state")
        || lowered.contains("m.2");
    let looks_hdd = lowered.contains("hdd") || lowered.contains("hard disk") || lowered.contains("hard drive");
    return match bus {
        Bus::Nvme => MediaKind::Ssd,
        Bus::Ata | Bus::Scsi | Bus::Sas => {
            if looks_ssd {
                MediaKind::Ssd
            } else {
                MediaKind::Hdd
            }
        }
        Bus::Sata => {
            if looks_ssd {
                MediaKind::Ssd
            } else if looks_hdd {
                MediaKind::Hdd
            } else {
                MediaKind::Unknown
            }
        }
        Bus::Unknown | Bus::Usb | Bus::Raid | Bus::Virtual | Bus::Other(_) => MediaKind::Unknown,
    };
}

pub fn default_wipe_mode(media: MediaKind) -> WipeMode {
    return match media {
        MediaKind::Ssd => WipeMode::CryptoErase,
        MediaKind::Hdd => WipeMode::ZeroFill,
        MediaKind::Unknown => WipeMode::Quick,
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WipeStep {
    DiskpartScript(String),
    Command(ExtraCommand),
    WaitForEncryption { volume: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WipePlan {
    pub mode: WipeMode,
    pub steps: Vec<WipeStep>,
    pub info: Vec<String>,
    pub secrets: Vec<String>,
}

pub fn wipe_plan(
    disk: u32,
    mode: WipeMode,
    throwaway_recovery_password: Option<&str>,
) -> Result<WipePlan, String> {
    match mode {
        WipeMode::Quick => {
            return Ok(WipePlan {
                mode,
                steps: vec![WipeStep::DiskpartScript(wipe_diskpart_script(disk, "clean"))],
                info: vec![String::from(
                    "quick wipe (diskpart clean) removes the partition table only; data remains recoverable",
                )],
                secrets: Vec::new(),
            });
        }
        WipeMode::ZeroFill => {
            return Ok(WipePlan {
                mode,
                steps: vec![WipeStep::DiskpartScript(wipe_diskpart_script(
                    disk,
                    "clean all",
                ))],
                info: vec![String::from(
                    "zero-fill (diskpart clean all) writes zeros to every addressable sector; correct for HDDs, but on SSDs/NVMe it is slow, adds wear, and misses over-provisioned/spare cells",
                )],
                secrets: Vec::new(),
            });
        }
        WipeMode::CryptoErase => {}
    }
    let key = throwaway_recovery_password
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            String::from(
                "crypto-erase requires a throwaway 48-digit BitLocker recovery password that is discarded after encryption",
            )
        })?;
    let key = validate_recovery_password(key)?;
    let prep = format!(
        "select disk {disk}\r\nclean\r\nconvert gpt\r\ncreate partition primary\r\nformat quick fs=ntfs label=\"{CRYPTO_ERASE_LABEL}\"\r\nassign letter=\"{}\"\r\nexit\r\n",
        CRYPTO_ERASE_VOLUME.trim_end_matches(':')
    );
    let encrypt = ExtraCommand::new(
        ExtraTool::ManageBde,
        vec![
            String::from("-on"),
            CRYPTO_ERASE_VOLUME.to_owned(),
            String::from("-encryptionmethod"),
            String::from("aes256"),
            String::from("-forceencryptiontype"),
            String::from("software"),
            String::from("-recoverypassword"),
            key.clone(),
            String::from("-skiphardwaretest"),
        ],
    );
    let finish = wipe_diskpart_script(disk, "clean");
    return Ok(WipePlan {
        mode,
        steps: vec![
            WipeStep::DiskpartScript(prep),
            WipeStep::Command(encrypt),
            WipeStep::WaitForEncryption {
                volume: String::from(CRYPTO_ERASE_VOLUME),
            },
            WipeStep::DiskpartScript(finish),
        ],
        info: vec![
            String::from(
                "crypto-erase fully encrypts the temporary whole-disk NTFS volume with a throwaway BitLocker key, waits for full-volume encryption, then discards the key and partition table; the wrapped volume key is unrecoverable",
            ),
            String::from(
                "firmware Sanitize / ATA Secure Erase (including over-provisioned cells) is not implemented in WinPE; boot the documented Ventoy Linux live helper (nvme-cli / nwipe) for firmware erase and resume winforge afterwards",
            ),
            String::from(
                "requires manage-bde in WinPE (WinPE-SecureStartup optional component, which depends on WinPE-WMI)",
            ),
        ],
        secrets: vec![key],
    });
}

fn wipe_diskpart_script(disk: u32, clean_command: &str) -> String {
    return format!("select disk {disk}\r\n{clean_command}\r\nexit\r\n");
}

pub fn manage_bde_status_command(volume: &str) -> Result<ExtraCommand, String> {
    let volume = normalize_volume(volume, "BitLocker")?;
    return Ok(ExtraCommand::new(
        ExtraTool::ManageBde,
        vec![String::from("-status"), volume],
    ));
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
}

impl RecoveryKeyExport {
    pub fn usb_file(path: &str) -> RecoveryKeyExport {
        return RecoveryKeyExport {
            file_path: Some(path.to_owned()),
            show_on_screen: false,
        };
    }

    pub fn screen() -> RecoveryKeyExport {
        return RecoveryKeyExport {
            file_path: None,
            show_on_screen: true,
        };
    }

    pub fn usb_file_and_screen(path: &str) -> RecoveryKeyExport {
        return RecoveryKeyExport {
            file_path: Some(path.to_owned()),
            show_on_screen: true,
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitLockerPlan {
    pub preprovision: ExtraCommand,
    pub firstboot: Vec<ExtraCommand>,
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
    let mut add_args = vec![
        String::from("-protectors"),
        String::from("-add"),
        system_volume.clone(),
        String::from("-rp"),
    ];
    if let Some(pin) = &pin {
        add_args.push(String::from("-tpmandpin"));
        add_args.push(pin.clone());
    } else {
        add_args.push(String::from("-tpm"));
    }
    let mut firstboot = vec![ExtraCommand::new(ExtraTool::ManageBde, add_args)];
    firstboot.extend(recovery_export_commands(&system_volume, export, export_file.as_deref()));
    firstboot.push(ExtraCommand::new(
        ExtraTool::ManageBde,
        vec![
            String::from("-protectors"),
            String::from("-enable"),
            system_volume.clone(),
        ],
    ));
    firstboot.push(ExtraCommand::new(
        ExtraTool::ManageBde,
        vec![
            String::from("-status"),
            system_volume.clone(),
            String::from("-protectionaserrorlevel"),
        ],
    ));
    let mut secrets = Vec::new();
    if let Some(pin) = pin {
        secrets.push(pin);
    }
    return Ok(BitLockerPlan {
        preprovision,
        firstboot,
        export: export.clone(),
        info: vec![String::from(
            "default deploy is not encrypted; opt-in BitLocker pre-provisions in WinPE, then adds TPM (or TPM+PIN) and a recovery password at firstboot and enables protection",
        )],
        secrets,
    });
}

fn validate_recovery_export(
    export: &RecoveryKeyExport,
    system_volume: &str,
) -> Result<Option<String>, String> {
    let file = match export.file_path.as_deref() {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(String::from("BitLocker recovery key export file path is empty"));
            }
            if trimmed.chars().any(|ch| ch.is_control() || ch == '"') {
                return Err(format!("invalid BitLocker recovery key export path: '{raw}'"));
            }
            let bytes = trimmed.as_bytes();
            if bytes.len() < 4
                || !bytes[0].is_ascii_alphabetic()
                || bytes[1] != b':'
                || !matches!(bytes[2], b'\\' | b'/')
            {
                return Err(format!(
                    "BitLocker recovery key export path must be an absolute drive path such as E:\\winforge-bitlocker-recovery.txt: '{raw}'"
                ));
            }
            let path_volume = format!("{}:", &trimmed[..1]);
            if path_volume.eq_ignore_ascii_case(system_volume) {
                return Err(format!(
                    "BitLocker recovery key export path must be on the USB drive, not the encrypted system volume {system_volume}: '{raw}'"
                ));
            }
            Some(trimmed.to_owned())
        }
        None => None,
    };
    if file.is_none() && !export.show_on_screen {
        return Err(String::from(
            "BitLocker recovery key export is mandatory: set a file path on the USB and/or show the key on screen (no Microsoft account escrow)",
        ));
    }
    return Ok(file);
}

fn recovery_export_commands(
    system_volume: &str,
    export: &RecoveryKeyExport,
    file: Option<&str>,
) -> Vec<ExtraCommand> {
    let mut commands = Vec::new();
    let base_args = vec![
        String::from("-protectors"),
        String::from("-get"),
        system_volume.to_owned(),
        String::from("-Type"),
        String::from("RecoveryPassword"),
    ];
    if let Some(path) = file {
        commands.push(
            ExtraCommand::new(ExtraTool::ManageBde, base_args.clone()).with_redirect_stdout(path),
        );
    }
    if export.show_on_screen {
        commands.push(ExtraCommand::new(ExtraTool::ManageBde, base_args).displayed());
    }
    return commands;
}

fn validate_pin(pin: &str) -> Result<String, String> {
    let trimmed = pin.trim();
    if !(4..=20).contains(&trimmed.chars().count())
        || !trimmed.chars().all(|ch| ch.is_ascii_digit())
    {
        return Err(String::from(
            "BitLocker TPM PIN must be 4 to 20 numeric digits",
        ));
    }
    return Ok(trimmed.to_owned());
}

pub fn validate_recovery_password(password: &str) -> Result<String, String> {
    let trimmed = password.trim();
    let groups = trimmed.split('-').collect::<Vec<&str>>();
    let valid = groups.len() == 8
        && groups
            .iter()
            .all(|group| group.len() == 6 && group.chars().all(|ch| ch.is_ascii_digit()));
    if !valid {
        return Err(String::from(
            "BitLocker recovery password must be 8 groups of 6 digits separated by dashes",
        ));
    }
    return Ok(trimmed.to_owned());
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnlockCredential {
    RecoveryPassword(String),
    PasswordPrompt,
    RecoveryKeyFile(String),
}

pub fn unlock_old_disk(
    drive: &str,
    credential: Option<UnlockCredential>,
) -> Result<ExtraCommand, String> {
    let drive = normalize_volume(drive, "BitLocker")?;
    let Some(credential) = credential else {
        return Err(format!(
            "disk {drive} is BitLocker-encrypted; a recovery password, recovery key file, or password prompt is required before carry-over"
        ));
    };
    let args = match credential {
        UnlockCredential::RecoveryPassword(password) => {
            let password = validate_recovery_password(&password)?;
            vec![
                String::from("-unlock"),
                drive,
                String::from("-recoverypassword"),
                password,
            ]
        }
        UnlockCredential::PasswordPrompt => {
            vec![String::from("-unlock"), drive, String::from("-password")]
        }
        UnlockCredential::RecoveryKeyFile(path) => {
            let trimmed = path.trim();
            if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                return Err(String::from("BitLocker recovery key file path is invalid"));
            }
            vec![
                String::from("-unlock"),
                drive,
                String::from("-recoverykey"),
                trimmed.to_owned(),
            ]
        }
    };
    return Ok(ExtraCommand::new(ExtraTool::ManageBde, args).displayed());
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
            return Err(String::from("driver path is empty or invalid"));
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
        return Err(String::from("boot image path is empty or invalid"));
    }
    let mount_dir = mount_dir.trim();
    if mount_dir.is_empty() || mount_dir.chars().any(char::is_control) {
        return Err(String::from("mount directory is empty or invalid"));
    }
    if index == 0 {
        return Err(String::from("boot image index must be 1 or greater"));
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
        return Err(format!("{label} root is empty or invalid"));
    }
    if trimmed.ends_with('\\') || trimmed.ends_with('/') {
        return Ok(trimmed.to_owned());
    }
    return Ok(format!("{trimmed}\\"));
}

fn normalize_volume(volume: &str, label: &str) -> Result<String, String> {
    let trimmed = volume.trim().trim_end_matches(['\\', '/']);
    let bytes = trimmed.as_bytes();
    if bytes.len() == 1 && bytes[0].is_ascii_alphabetic() {
        return Ok(format!("{trimmed}:"));
    }
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Ok(trimmed.to_owned());
    }
    return Err(format!("invalid {label} volume: '{volume}'"));
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerComponent {
    pub pass: &'static str,
    pub name: &'static str,
    pub xml: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreseedFile {
    pub relative_path: String,
    pub contents: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreseedPlan {
    pub answer_components: Vec<AnswerComponent>,
    pub files: Vec<PreseedFile>,
    pub firstboot_commands: Vec<ExtraCommand>,
    pub secrets: Vec<String>,
}

impl PreseedPlan {
    pub fn firstboot_lines(&self) -> Vec<String> {
        return self
            .firstboot_commands
            .iter()
            .map(ExtraCommand::render)
            .collect();
    }
}

pub fn preseed_plan(config: &DeployConfig) -> Result<PreseedPlan, String> {
    let mut answer_components = Vec::new();
    let mut files = Vec::new();
    let mut firstboot_commands = Vec::new();
    let mut secrets = Vec::new();
    if let Some(name) = config.pc_name.as_deref() {
        answer_components.push(pc_name_component(name)?);
    }
    if let Some(component) =
        international_component(config.locale.as_deref(), config.keyboard.as_deref(), "specialize")?
    {
        answer_components.push(component);
    }
    if let Some(component) =
        international_component(config.locale.as_deref(), config.keyboard.as_deref(), "oobeSystem")?
    {
        answer_components.push(component);
    }
    if let Some(timezone) = config.timezone.as_deref() {
        firstboot_commands.push(timezone_command(timezone)?);
    }
    if let Some(wifi) = config.wifi.as_ref() {
        let xml = wifi_profile_xml(wifi)?;
        files.push(PreseedFile {
            relative_path: String::from(WIFI_PROFILE_RELATIVE),
            contents: xml,
        });
        firstboot_commands.extend(wifi_commands(WIFI_PROFILE_BOOTED, &wifi.ssid)?);
        if let Some(password) = wifi.password.as_deref()
            && !password.is_empty()
        {
            secrets.push(password.to_owned());
        }
    }
    return Ok(PreseedPlan {
        answer_components,
        files,
        firstboot_commands,
        secrets,
    });
}

pub fn pc_name_component(name: &str) -> Result<AnswerComponent, String> {
    let name = validate_pc_name(name)?;
    let mut xml = String::new();
    let _ = writeln!(
        xml,
        "<component name=\"Microsoft-Windows-Shell-Setup\" {COMPONENT_ATTRS}>"
    );
    let _ = writeln!(xml, "  <ComputerName>{}</ComputerName>", escape_xml(&name));
    let _ = writeln!(xml, "</component>");
    return Ok(AnswerComponent {
        pass: "specialize",
        name: "Microsoft-Windows-Shell-Setup",
        xml,
    });
}

pub fn international_component(
    locale: Option<&str>,
    keyboard: Option<&str>,
    pass: &'static str,
) -> Result<Option<AnswerComponent>, String> {
    let locale = locale.map(validate_locale).transpose()?;
    let keyboard = keyboard.map(validate_keyboard).transpose()?;
    if locale.is_none() && keyboard.is_none() {
        return Ok(None);
    }
    let mut xml = String::new();
    let _ = writeln!(
        xml,
        "<component name=\"Microsoft-Windows-International-Core\" {COMPONENT_ATTRS}>"
    );
    if let Some(keyboard) = &keyboard {
        let _ = writeln!(xml, "  <InputLocale>{}</InputLocale>", escape_xml(keyboard));
    }
    if let Some(locale) = &locale {
        let _ = writeln!(xml, "  <SystemLocale>{}</SystemLocale>", escape_xml(locale));
        let _ = writeln!(xml, "  <UILanguage>{}</UILanguage>", escape_xml(locale));
        let _ = writeln!(xml, "  <UserLocale>{}</UserLocale>", escape_xml(locale));
    }
    let _ = writeln!(xml, "</component>");
    return Ok(Some(AnswerComponent {
        pass,
        name: "Microsoft-Windows-International-Core",
        xml,
    }));
}

pub fn timezone_command(timezone: &str) -> Result<ExtraCommand, String> {
    let trimmed = timezone.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|ch| ch.is_control() || ch == '"')
    {
        return Err(String::from("timezone is empty or invalid"));
    }
    return Ok(ExtraCommand::new(
        ExtraTool::Tzutil,
        vec![String::from("/s"), trimmed.to_owned()],
    ));
}

pub fn wifi_profile_xml(wifi: &WifiConfig) -> Result<String, String> {
    let ssid = wifi.ssid.trim();
    if ssid.is_empty() || ssid.len() > 32 || ssid.chars().any(char::is_control) {
        return Err(String::from(
            "Wi-Fi SSID must be 1 to 32 bytes with no control characters",
        ));
    }
    let password = match wifi.password.as_deref() {
        Some(raw) => {
            if raw.is_empty() || raw.chars().any(char::is_control) {
                return Err(String::from("Wi-Fi password is empty or invalid"));
            }
            if raw.len() < 8 || raw.len() > 63 || !raw.is_ascii() {
                return Err(String::from(
                    "Wi-Fi WPA2 passphrase must be 8 to 63 ASCII characters",
                ));
            }
            Some(raw)
        }
        None => None,
    };
    let mut out = String::new();
    let _ = writeln!(out, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    let _ = writeln!(
        out,
        "<WLANProfile xmlns=\"https://www.microsoft.com/networking/WLAN/profile/v1\">"
    );
    let _ = writeln!(out, "    <name>{}</name>", escape_xml(ssid));
    let _ = writeln!(out, "    <SSIDConfig>");
    let _ = writeln!(out, "        <SSID>");
    let _ = writeln!(out, "            <name>{}</name>", escape_xml(ssid));
    let _ = writeln!(out, "        </SSID>");
    let _ = writeln!(out, "    </SSIDConfig>");
    let _ = writeln!(out, "    <connectionType>ESS</connectionType>");
    let _ = writeln!(out, "    <connectionMode>auto</connectionMode>");
    let _ = writeln!(out, "    <autoSwitch>false</autoSwitch>");
    let _ = writeln!(out, "    <MSM>");
    let _ = writeln!(out, "        <security>");
    let _ = writeln!(out, "            <authEncryption>");
    if password.is_some() {
        let _ = writeln!(
            out,
            "                <authentication>WPA2PSK</authentication>"
        );
        let _ = writeln!(out, "                <encryption>AES</encryption>");
    } else {
        let _ = writeln!(out, "                <authentication>open</authentication>");
        let _ = writeln!(out, "                <encryption>none</encryption>");
    }
    let _ = writeln!(out, "                <useOneX>false</useOneX>");
    let _ = writeln!(out, "            </authEncryption>");
    if let Some(password) = password {
        let _ = writeln!(out, "            <sharedKey>");
        let _ = writeln!(out, "                <keyType>passPhrase</keyType>");
        let _ = writeln!(out, "                <protected>false</protected>");
        let _ = writeln!(
            out,
            "                <keyMaterial>{}</keyMaterial>",
            escape_xml(password)
        );
        let _ = writeln!(out, "            </sharedKey>");
    }
    let _ = writeln!(out, "        </security>");
    let _ = writeln!(out, "    </MSM>");
    let _ = writeln!(out, "</WLANProfile>");
    return Ok(out);
}

pub fn wifi_commands(profile_path: &str, ssid: &str) -> Result<Vec<ExtraCommand>, String> {
    let profile_path = profile_path.trim();
    if profile_path.is_empty() || profile_path.chars().any(char::is_control) {
        return Err(String::from("Wi-Fi profile path is empty or invalid"));
    }
    let ssid = ssid.trim();
    if ssid.is_empty() || ssid.chars().any(char::is_control) {
        return Err(String::from("Wi-Fi SSID is empty or invalid"));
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
        return Err(String::from("computer name is empty"));
    }
    if trimmed.len() > 15 {
        return Err(String::from("computer name must be 15 bytes or fewer"));
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || PC_NAME_FORBIDDEN.contains(ch))
    {
        return Err(String::from(
            "computer name contains whitespace or a forbidden character",
        ));
    }
    if trimmed.chars().all(|ch| ch.is_ascii_digit()) {
        return Err(String::from("computer name cannot contain only digits"));
    }
    return Ok(trimmed.to_owned());
}

fn validate_locale(locale: &str) -> Result<String, String> {
    let trimmed = locale.trim();
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
    {
        return Err(String::from("locale must be a language-region tag such as en-US"));
    }
    return Ok(trimmed.to_owned());
}

fn validate_keyboard(keyboard: &str) -> Result<String, String> {
    let trimmed = keyboard.trim();
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, ':' | '-' | ';'))
    {
        return Err(String::from(
            "keyboard input locale must be an ID such as 0409:00000409",
        ));
    }
    return Ok(trimmed.to_owned());
}

fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    return out;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deploy::config::DeployConfig;

    const RECOVERY_PASSWORD: &str =
        "111111-222222-333333-444444-555555-666666-777777-888888";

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
    fn media_type_steers_default_wipe_mode() {
        assert_eq!(default_wipe_mode(MediaKind::Ssd), WipeMode::CryptoErase);
        assert_eq!(default_wipe_mode(MediaKind::Hdd), WipeMode::ZeroFill);
        assert_eq!(default_wipe_mode(MediaKind::Unknown), WipeMode::Quick);
        assert_eq!(classify_media(Bus::Nvme, "Whatever"), MediaKind::Ssd);
        assert_eq!(
            classify_media(Bus::Sata, "Example SSD"),
            MediaKind::Ssd
        );
        assert_eq!(classify_media(Bus::Sata, "Example HDD"), MediaKind::Hdd);
        assert_eq!(classify_media(Bus::Sata, "Generic Disk"), MediaKind::Unknown);
        assert_eq!(classify_media(Bus::Ata, "Example Hard Disk"), MediaKind::Hdd);
        assert_eq!(classify_media(Bus::Usb, "Flash"), MediaKind::Unknown);
        return;
    }

    #[test]
    fn wipe_plan_generates_quick_and_zero_fill_diskpart_scripts() {
        let quick = wipe_plan(2, WipeMode::Quick, None).unwrap();
        assert_eq!(quick.mode, WipeMode::Quick);
        assert_eq!(
            quick.steps,
            vec![WipeStep::DiskpartScript(String::from(
                "select disk 2\r\nclean\r\nexit\r\n"
            ))]
        );
        assert!(quick.info[0].contains("partition table only"));
        assert!(quick.secrets.is_empty());

        let zero = wipe_plan(3, WipeMode::ZeroFill, None).unwrap();
        assert_eq!(
            zero.steps,
            vec![WipeStep::DiskpartScript(String::from(
                "select disk 3\r\nclean all\r\nexit\r\n"
            ))]
        );
        assert!(zero.info[0].contains("over-provisioned"));
        return;
    }

    #[test]
    fn wipe_plan_crypto_erase_encrypts_full_volume_and_discards_key() {
        let plan = wipe_plan(1, WipeMode::CryptoErase, Some(RECOVERY_PASSWORD)).unwrap();
        assert_eq!(plan.steps.len(), 4);
        let WipeStep::DiskpartScript(prep) = &plan.steps[0] else {
            panic!("expected prep diskpart script");
        };
        assert!(prep.contains("select disk 1"));
        assert!(prep.contains("clean\r\n"));
        assert!(prep.contains("convert gpt"));
        assert!(prep.contains("format quick fs=ntfs label=\"WINFORGE_WIPE\""));
        assert!(prep.contains("assign letter=\"T\""));
        let WipeStep::Command(encrypt) = &plan.steps[1] else {
            panic!("expected manage-bde encrypt command");
        };
        let rendered = encrypt.render();
        assert_eq!(
            rendered,
            "manage-bde -on T: -encryptionmethod aes256 -forceencryptiontype software -recoverypassword 111111-222222-333333-444444-555555-666666-777777-888888 -skiphardwaretest"
        );
        assert!(!rendered.contains("-usedspaceonly"));
        assert_eq!(
            plan.steps[2],
            WipeStep::WaitForEncryption {
                volume: String::from("T:")
            }
        );
        assert_eq!(
            plan.steps[3],
            WipeStep::DiskpartScript(String::from(
                "select disk 1\r\nclean\r\nexit\r\n"
            ))
        );
        assert_eq!(plan.secrets, vec![RECOVERY_PASSWORD]);
        assert!(plan.info.iter().any(|line| line.contains("Ventoy Linux")));
        assert!(plan.info.iter().any(|line| line.contains("nvme-cli")));
        assert!(wipe_plan(1, WipeMode::CryptoErase, None).is_err());
        assert!(wipe_plan(1, WipeMode::CryptoErase, Some("bad-key")).is_err());
        assert_eq!(
            manage_bde_status_command("T:").unwrap().render(),
            "manage-bde -status T:"
        );
        return;
    }

    #[test]
    fn bitlocker_plan_preprovisions_and_finalizes_with_tpm_and_exports_key() {
        let export = RecoveryKeyExport::usb_file(r"E:\winforge-bitlocker-recovery.txt");
        let plan = bitlocker_plan("W:", "C:", &BitLockerProtector::Tpm, &export).unwrap();
        assert_eq!(
            plan.preprovision.render(),
            "manage-bde -on W: -usedspaceonly -skiphardwaretest"
        );
        let rendered = plan
            .firstboot
            .iter()
            .map(ExtraCommand::render)
            .collect::<Vec<String>>();
        assert_eq!(
            rendered,
            vec![
                String::from("manage-bde -protectors -add C: -rp -tpm"),
                String::from(
                    "manage-bde -protectors -get C: -Type RecoveryPassword > \"E:\\winforge-bitlocker-recovery.txt\" 2>&1"
                ),
                String::from("manage-bde -protectors -enable C:"),
                String::from("manage-bde -status C: -protectionaserrorlevel"),
            ]
        );
        assert!(plan.firstboot[1].redirect_stdout.is_some());
        assert!(plan.secrets.is_empty());
        return;
    }

    #[test]
    fn bitlocker_plan_supports_tpm_pin_and_rejects_bad_pin() {
        let export = RecoveryKeyExport::screen();
        let pin = BitLockerProtector::TpmPin(String::from("123456"));
        let plan = bitlocker_plan("W:", r"C:\", &pin, &export).unwrap();
        assert_eq!(
            plan.firstboot[0].render(),
            "manage-bde -protectors -add C: -rp -tpmandpin 123456"
        );
        assert_eq!(plan.secrets, vec!["123456"]);
        assert!(plan.firstboot.iter().any(|command| {
            command.display_output && command.render() == "manage-bde -protectors -get C: -Type RecoveryPassword"
        }));
        assert!(bitlocker_plan(
            "W:",
            "C:",
            &BitLockerProtector::TpmPin(String::from("abc")),
            &export
        )
        .is_err());
        assert!(bitlocker_plan(
            "W:",
            "C:",
            &BitLockerProtector::TpmPin(String::from("123456789012345678901")),
            &export
        )
        .is_err());
        return;
    }

    #[test]
    fn bitlocker_plan_fails_without_any_recovery_key_export_destination() {
        let none = RecoveryKeyExport::default();
        let err = bitlocker_plan("W:", "C:", &BitLockerProtector::Tpm, &none).unwrap_err();
        assert!(err.contains("recovery key export is mandatory"), "{err}");
        let empty = RecoveryKeyExport::usb_file("  ");
        assert!(bitlocker_plan("W:", "C:", &BitLockerProtector::Tpm, &empty).is_err());
        let relative = RecoveryKeyExport::usb_file(r"recovery.txt");
        assert!(bitlocker_plan("W:", "C:", &BitLockerProtector::Tpm, &relative).is_err());
        let system = RecoveryKeyExport::usb_file(r"C:\recovery.txt");
        let err = bitlocker_plan("W:", "C:", &BitLockerProtector::Tpm, &system).unwrap_err();
        assert!(err.contains("system volume"), "{err}");
        let both = RecoveryKeyExport::usb_file_and_screen(r"E:\recovery.txt");
        let plan = bitlocker_plan("W:", "C:", &BitLockerProtector::Tpm, &both).unwrap();
        let exports = plan
            .firstboot
            .iter()
            .filter(|command| command.render().contains("-protectors -get"))
            .count();
        assert_eq!(exports, 2);
        return;
    }

    #[test]
    fn unlock_old_disk_generates_recovery_password_prompt_and_key_commands() {
        let recovery = unlock_old_disk(
            "E",
            Some(UnlockCredential::RecoveryPassword(
                RECOVERY_PASSWORD.to_owned(),
            )),
        )
        .unwrap();
        assert_eq!(
            recovery.render(),
            format!("manage-bde -unlock E: -recoverypassword {RECOVERY_PASSWORD}")
        );
        assert!(recovery.display_output);
        let prompt = unlock_old_disk("e:", Some(UnlockCredential::PasswordPrompt)).unwrap();
        assert_eq!(prompt.render(), "manage-bde -unlock e: -password");
        let key_file = unlock_old_disk(
            "D:",
            Some(UnlockCredential::RecoveryKeyFile(
                r"F:\Backupkeys\recoverykey.bek".to_owned(),
            )),
        )
        .unwrap();
        assert_eq!(
            key_file.render(),
            r"manage-bde -unlock D: -recoverykey F:\Backupkeys\recoverykey.bek"
        );
        let missing = unlock_old_disk("E:", None).unwrap_err();
        assert!(missing.contains("required"), "{missing}");
        assert!(unlock_old_disk("", Some(UnlockCredential::PasswordPrompt)).is_err());
        assert!(unlock_old_disk(
            "E:",
            Some(UnlockCredential::RecoveryPassword(String::from("nope")))
        )
        .is_err());
        assert!(unlock_old_disk(
            "E:",
            Some(UnlockCredential::RecoveryKeyFile(String::new()))
        )
        .is_err());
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
        assert!(commands.iter().all(|command| command.tool == ExtraTool::Dism));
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
    fn preseed_emits_answer_file_components_timezone_and_wifi() {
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
        assert_eq!(plan.answer_components.len(), 3);
        let shell = &plan.answer_components[0];
        assert_eq!(shell.pass, "specialize");
        assert_eq!(shell.name, "Microsoft-Windows-Shell-Setup");
        assert!(shell.xml.contains("<ComputerName>WINFORGE-PC</ComputerName>"));
        assert!(shell.xml.contains("Microsoft-Windows-Shell-Setup"));
        let intl = &plan.answer_components[1];
        assert_eq!(intl.pass, "specialize");
        assert_eq!(intl.name, "Microsoft-Windows-International-Core");
        assert!(intl.xml.contains("<InputLocale>0409:00000409</InputLocale>"));
        assert!(intl.xml.contains("<SystemLocale>en-US</SystemLocale>"));
        assert!(intl.xml.contains("<UILanguage>en-US</UILanguage>"));
        assert!(intl.xml.contains("<UserLocale>en-US</UserLocale>"));
        let oobe_intl = &plan.answer_components[2];
        assert_eq!(oobe_intl.pass, "oobeSystem");
        assert_eq!(oobe_intl.name, "Microsoft-Windows-International-Core");
        assert!(oobe_intl.xml.contains("<InputLocale>0409:00000409</InputLocale>"));
        assert!(oobe_intl.xml.contains("<UserLocale>en-US</UserLocale>"));
        assert_eq!(plan.files.len(), 1);
        assert_eq!(plan.files[0].relative_path, WIFI_PROFILE_RELATIVE);
        assert!(plan.files[0].contents.contains("<name>HomeNet</name>"));
        assert!(plan.files[0].contents.contains("<authentication>WPA2PSK</authentication>"));
        assert!(plan.files[0].contents.contains("<encryption>AES</encryption>"));
        assert!(plan.files[0].contents.contains("<keyMaterial>wifi-secret</keyMaterial>"));
        let lines = plan.firstboot_lines();
        assert_eq!(
            lines,
            vec![
                String::from(r#"tzutil /s "Pacific Standard Time""#),
                String::from(
                    r"netsh wlan add profile filename=C:\ProgramData\winforge\wifi.xml user=all"
                ),
                String::from("netsh wlan connect name=HomeNet"),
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
        let intl = &plan.answer_components[1];
        assert!(!intl.xml.contains("<InputLocale>"));
        assert!(intl.xml.contains("<SystemLocale>de-DE</SystemLocale>"));
        let xml = &plan.files[0].contents;
        assert!(xml.contains("Guest&amp;Net"));
        assert!(xml.contains("<authentication>open</authentication>"));
        assert!(xml.contains("<encryption>none</encryption>"));
        assert!(!xml.contains("<sharedKey>"));
        assert_eq!(plan.firstboot_lines()[0], r#"tzutil /s "UTC""#);
        assert_eq!(
            plan.firstboot_lines()[2],
            r#"netsh wlan connect "name=Guest&Net""#
        );
        assert!(plan.secrets.is_empty());
        return;
    }

    #[test]
    fn preseed_minimal_config_emits_nothing() {
        let plan = preseed_plan(&minimal_config()).unwrap();
        assert!(plan.answer_components.is_empty());
        assert!(plan.files.is_empty());
        assert!(plan.firstboot_commands.is_empty());
        assert!(plan.secrets.is_empty());
        assert!(international_component(None, None, "oobeSystem").unwrap().is_none());
        return;
    }

    #[test]
    fn preseed_rejects_invalid_values() {
        assert!(pc_name_component("").is_err());
        assert!(pc_name_component("PC 01").is_err());
        assert!(pc_name_component("PC/01").is_err());
        assert!(pc_name_component("123456").is_err());
        assert!(pc_name_component("THIS-NAME-IS-TOO-LONG").is_err());
        assert!(pc_name_component("PC-01").is_ok());
        assert!(international_component(Some("en US"), None, "oobeSystem").is_err());
        assert!(international_component(None, Some("0409;bad!"), "oobeSystem").is_err());
        assert!(timezone_command("   ").is_err());
        assert!(timezone_command("UTC\"bad").is_err());
        assert!(wifi_profile_xml(&WifiConfig {
            ssid: String::new(),
            password: None,
        })
        .is_err());
        assert!(wifi_profile_xml(&WifiConfig {
            ssid: String::from("HomeNet"),
            password: Some(String::from("short")),
        })
        .is_err());
        assert!(wifi_commands("", "HomeNet").is_err());
        assert!(wifi_commands(WIFI_PROFILE_BOOTED, "").is_err());
        return;
    }
}

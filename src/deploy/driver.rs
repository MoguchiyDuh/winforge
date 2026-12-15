use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crate::action::Which;
use crate::deploy::carry::{
    BitLockerKey, CarryCommand, CarryFilter, CarryPlan, CarryPlanRequest, CarryRoots, Mechanism,
    MechanismInputs, RobocopyJob, StagingSpace, build_plan, decide_mechanism,
    require_source_unlocked,
};
use crate::deploy::config::{DeployConfig, EncryptionMode, LayoutMode, WipeMode};
use crate::deploy::extras::{
    AnswerComponent, BitLockerProtector, ExtraCommand, ExtraTool, PreseedPlan, RecoveryKeyExport,
    UnlockCredential, WipeStep, bitlocker_plan, classify_media, default_wipe_mode,
    driver_injection_commands, manage_bde_status_command, preseed_plan, unlock_old_disk,
    wipe_plan,
};
use crate::offline::{self, CommandSpec, OfflineHive, OfflineImage, Tool};
use crate::schema::{
    Action, AppxAction, CapabilityOp as SchemaCapabilityOp, FeatureOp as SchemaFeatureOp,
    OfflineAction, Pack, RegType, RegistryAction, RegistryValue, ServiceAction, Stage, Tweak,
    Value,
};
use crate::tui::deploy::detect::FirmwareMode;
use crate::tui::deploy::detect_environment;
use crate::tui::deploy::disks::{Bus, Disk, DiskSource, SystemDisks};
use crate::tui::deploy::layout::{self, PartitionPlan as UiPartitionPlan, Role, GIB, MIB};
use crate::tui::deploy::plan::{
    DeployPlan, InteractionTier, WipeChoice, validate_credentials,
};
use crate::unattend;

pub const IMAGE_ROOT: &str = r"W:\";
pub const WINDOWS_VOLUME: &str = r"W:";
pub const ESP_VOLUME: &str = r"S:";
pub const EXE_DEST: &str = r"C:\ProgramData\winforge\winforge.exe";

const LOG_RELATIVE: &str = r"ProgramData\winforge\deploy.log";
const UNATTEND_RELATIVE: &str = r"Windows\Panther\unattend.xml";
const SETUP_COMPLETE_RELATIVE: &str = r"Windows\Setup\Scripts\SetupComplete.cmd";
const EXE_RELATIVE: &str = r"ProgramData\winforge\winforge.exe";
const LABCONFIG_PATH: &str = r"HKLM\SYSTEM\Setup\LabConfig";
const LABCONFIG_VALUES: [&str; 5] = [
    "BypassTPMCheck",
    "BypassSecureBootCheck",
    "BypassRAMCheck",
    "BypassStorageCheck",
    "BypassCPUCheck",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverOptions {
    pub reboot: bool,
    pub product_key: Option<String>,
    pub usb_answer_files: Vec<PathBuf>,
    pub wipe_mode: Option<WipeMode>,
    pub throwaway_recovery_password: Option<String>,
    pub encryption: EncryptionMode,
    pub bitlocker_export: RecoveryKeyExport,
    pub bitlocker_pin: Option<String>,
    pub driver_paths: Vec<String>,
    pub preseed: Option<PreseedPlan>,
    pub disk_bus: Option<Bus>,
    pub carry_reown: bool,
    pub carry_unlock: Option<BitLockerKey>,
    pub carry_filter: Option<CarryFilter>,
    pub carry_keep_partition_fallback: bool,
}

impl Default for DriverOptions {
    fn default() -> DriverOptions {
        return DriverOptions {
            reboot: false,
            product_key: None,
            usb_answer_files: Vec::new(),
            wipe_mode: None,
            throwaway_recovery_password: None,
            encryption: EncryptionMode::None,
            bitlocker_export: RecoveryKeyExport::default(),
            bitlocker_pin: None,
            driver_paths: Vec::new(),
            preseed: None,
            disk_bus: None,
            carry_reown: false,
            carry_unlock: None,
            carry_filter: None,
            carry_keep_partition_fallback: true,
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarryProbe {
    pub source_root: String,
    pub source_drive: String,
    pub esp_drive: Option<String>,
    pub profiles: Vec<String>,
    pub filtered_bytes: u64,
    pub source_locked: bool,
    pub source_on_target: bool,
    pub source_volume_formatted: bool,
    pub staging: Option<StagingSpace>,
}

struct ResolvedCarry {
    plan: CarryPlan,
    source_root: String,
    source_drive: String,
    esp_drive: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct StagedTweaks {
    pub offline: Vec<Tweak>,
    pub firstboot: Vec<String>,
    pub user: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployReport {
    pub offline_ids: Vec<String>,
    pub firstboot_ids: Vec<String>,
    pub user_ids: Vec<String>,
    pub journal_path: String,
    pub log_path: String,
    pub log: String,
    pub rebooted: bool,
}

pub trait DeployBackend {
    fn check_image(&mut self, path: &Path) -> Result<(), String>;
    fn check_disk(&mut self, number: u32, model: &str, bytes: u64) -> Result<(), String>;
    fn check_uefi(&mut self) -> Result<(), String>;
    fn partition_disk(&mut self, disk: u32, plan: &offline::PartitionPlan) -> Result<(), String>;
    fn apply_image(
        &mut self,
        image_file: &str,
        index: u32,
        apply_root: &str,
    ) -> Result<(), String>;
    fn apply_registry(
        &mut self,
        image: &OfflineImage,
        actions: &[&RegistryAction],
    ) -> Result<(), String>;
    fn apply_services(
        &mut self,
        image: &OfflineImage,
        actions: &[&ServiceAction],
    ) -> Result<(), String>;
    fn apply_appx(
        &mut self,
        image: &OfflineImage,
        actions: &[&AppxAction],
    ) -> Result<Vec<String>, String>;
    fn apply_feature(
        &mut self,
        image: &OfflineImage,
        name: &str,
        op: offline::FeatureOp,
    ) -> Result<(), String>;
    fn apply_capability(
        &mut self,
        image: &OfflineImage,
        name: &str,
        op: offline::CapabilityOp,
    ) -> Result<(), String>;
    fn run_offline_command(
        &mut self,
        image: &OfflineImage,
        spec: &CommandSpec,
    ) -> Result<(), String>;
    fn seed_journal(&mut self, image: &OfflineImage, tweaks: &[Tweak])
    -> Result<String, String>;
    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), String>;
    fn copy_exe(&mut self, dest: &str) -> Result<(), String>;
    fn install_boot_files(&mut self, windows_root: &str, esp: &str) -> Result<(), String>;
    fn setup_winre(
        &mut self,
        recovery_letter: &str,
        windows_root: &str,
    ) -> Result<bool, String>;
    fn scrub_file(&mut self, path: &Path) -> Result<bool, String>;
    fn reboot(&mut self) -> Result<(), String>;
    fn run_diskpart_script(&mut self, script: &str) -> Result<(), String>;
    fn run_extra_command(&mut self, command: &ExtraCommand) -> Result<String, String>;
    fn run_carry_command(&mut self, command: &CarryCommand) -> Result<i32, String>;
    fn path_exists(&mut self, path: &str) -> Result<bool, String>;
    fn detect_carry(&mut self, plan: &DeployPlan) -> Result<Option<CarryProbe>, String>;
}

pub struct RealBackend;

impl DeployBackend for RealBackend {
    fn check_image(&mut self, path: &Path) -> Result<(), String> {
        let meta = fs::metadata(path)
            .map_err(|err| format!("install image is not readable: {}: {err}", path.display()))?;
        if !meta.is_file() {
            return Err(format!(
                "install image is not a file: {}",
                path.display()
            ));
        }
        if meta.len() == 0 {
            return Err(format!("install image is empty: {}", path.display()));
        }
        fs::File::open(path)
            .map_err(|err| format!("install image is not readable: {}: {err}", path.display()))?;
        return Ok(());
    }

    fn check_disk(&mut self, number: u32, model: &str, bytes: u64) -> Result<(), String> {
        let disks = SystemDisks.list()?;
        let Some(disk) = disks.iter().find(|disk| disk.number == number) else {
            return Err(format!("target disk {number} does not exist"));
        };
        if !model.trim().is_empty() && !disk.model.trim().eq_ignore_ascii_case(model.trim()) {
            return Err(format!(
                "target disk {number} is '{}', expected '{model}'",
                disk.model
            ));
        }
        if bytes != 0 && disk.size_bytes != bytes {
            return Err(format!(
                "target disk {number} has {} bytes, expected {bytes} bytes",
                disk.size_bytes
            ));
        }
        return Ok(());
    }

    fn check_uefi(&mut self) -> Result<(), String> {
        let detection = detect_environment();
        return match detection.firmware {
            FirmwareMode::Uefi => Ok(()),
            other => Err(format!(
                "UEFI boot is required; detected firmware mode {}",
                other.label()
            )),
        };
    }

    fn partition_disk(&mut self, disk: u32, plan: &offline::PartitionPlan) -> Result<(), String> {
        return offline::partition_disk(disk, plan, offline::TIMEOUT_DISKPART);
    }

    fn apply_image(
        &mut self,
        image_file: &str,
        index: u32,
        apply_root: &str,
    ) -> Result<(), String> {
        return offline::apply_image(image_file, index, apply_root, offline::TIMEOUT_DISM);
    }

    fn apply_registry(
        &mut self,
        image: &OfflineImage,
        actions: &[&RegistryAction],
    ) -> Result<(), String> {
        return offline::apply_registry_actions(image, actions, offline::TIMEOUT_REG);
    }

    fn apply_services(
        &mut self,
        image: &OfflineImage,
        actions: &[&ServiceAction],
    ) -> Result<(), String> {
        return offline::apply_service_actions(image, actions, offline::TIMEOUT_REG);
    }

    fn apply_appx(
        &mut self,
        image: &OfflineImage,
        actions: &[&AppxAction],
    ) -> Result<Vec<String>, String> {
        let provisioned = offline::query_provisioned_appx(image, offline::TIMEOUT_DISM)?;
        let mut rendered = Vec::new();
        for action in actions {
            let commands = offline::appx_commands(image, action, &provisioned)?;
            for command in &commands {
                offline::execute_command(command, offline::TIMEOUT_DISM)?;
                rendered.push(command.render());
            }
        }
        return Ok(rendered);
    }

    fn apply_feature(
        &mut self,
        image: &OfflineImage,
        name: &str,
        op: offline::FeatureOp,
    ) -> Result<(), String> {
        return offline::apply_feature(image, name, op, offline::TIMEOUT_DISM);
    }

    fn apply_capability(
        &mut self,
        image: &OfflineImage,
        name: &str,
        op: offline::CapabilityOp,
    ) -> Result<(), String> {
        return offline::apply_capability(image, name, op, offline::TIMEOUT_DISM);
    }

    fn run_offline_command(
        &mut self,
        _image: &OfflineImage,
        spec: &CommandSpec,
    ) -> Result<(), String> {
        let timeout = match spec.tool {
            Tool::Reg => offline::TIMEOUT_REG,
            Tool::Dism => offline::TIMEOUT_DISM,
            Tool::Diskpart => offline::TIMEOUT_DISKPART,
            Tool::Bcdboot => offline::TIMEOUT_BCDBOOT,
        };
        return offline::execute_command(spec, timeout);
    }

    fn seed_journal(
        &mut self,
        image: &OfflineImage,
        tweaks: &[Tweak],
    ) -> Result<String, String> {
        return offline::write_seed_journal(image, tweaks, None);
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        let target = Path::new(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
        }
        fs::write(target, data)
            .map_err(|err| format!("cannot write {}: {err}", target.display()))?;
        return Ok(());
    }

    fn copy_exe(&mut self, dest: &str) -> Result<(), String> {
        let source = std::env::current_exe()
            .map_err(|err| format!("cannot locate running winforge exe: {err}"))?;
        let target = Path::new(dest);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
        }
        fs::copy(&source, target)
            .map_err(|err| format!("cannot copy {} to {}: {err}", source.display(), target.display()))?;
        return Ok(());
    }

    fn install_boot_files(&mut self, windows_root: &str, esp: &str) -> Result<(), String> {
        return offline::install_boot_files(windows_root, esp, offline::TIMEOUT_BCDBOOT);
    }

    fn setup_winre(
        &mut self,
        recovery_letter: &str,
        windows_root: &str,
    ) -> Result<bool, String> {
        let plan = offline::winre_setup_plan(recovery_letter, windows_root)?;
        let source = Path::new(&plan.source_wim);
        if !source.is_file() {
            return Ok(false);
        }
        let dest_dir = Path::new(&plan.recovery_dir);
        fs::create_dir_all(dest_dir)
            .map_err(|err| format!("cannot create {}: {err}", dest_dir.display()))?;
        fs::copy(source, &plan.dest_wim).map_err(|err| {
            format!("cannot copy {} to {}: {err}", plan.source_wim, plan.dest_wim)
        })?;
        let program = Path::new(&plan.reagentc_exe);
        let args: Vec<&str> = plan.reagentc_args.iter().map(String::as_str).collect();
        let output = crate::sys::run(program, &args, offline::TIMEOUT_BCDBOOT)?;
        if !output.status.success() {
            return Err(format!(
                "reagentc /setreimage failed: {}",
                crate::sys::output_text(&output)
            ));
        }
        return Ok(true);
    }

    fn scrub_file(&mut self, path: &Path) -> Result<bool, String> {
        return scrub_answer_file(path);
    }

    fn reboot(&mut self) -> Result<(), String> {
        let program = crate::sys::system32("wpeutil.exe");
        let output = crate::sys::run(&program, &["reboot"], Duration::from_secs(60))?;
        if !output.status.success() {
            return Err(format!(
                "wpeutil reboot failed: {}",
                crate::sys::output_text(&output)
            ));
        }
        return Ok(());
    }

    fn run_diskpart_script(&mut self, script: &str) -> Result<(), String> {
        let output = crate::sys::run_diskpart_script(script, offline::TIMEOUT_DISKPART)?;
        if !output.status.success() {
            return Err(format!(
                "diskpart failed: {}",
                crate::sys::output_text(&output)
            ));
        }
        return Ok(());
    }

    fn run_extra_command(&mut self, command: &ExtraCommand) -> Result<String, String> {
        let program = crate::sys::system32(&format!("{}.exe", command.tool.name()));
        let args = command.arg_refs();
        let timeout = match command.tool {
            ExtraTool::Dism => offline::TIMEOUT_DISM,
            ExtraTool::Diskpart => offline::TIMEOUT_DISKPART,
            _ => Duration::from_secs(300),
        };
        let output = crate::sys::run(&program, &args, timeout)?;
        let text = crate::sys::output_text(&output);
        if let Some(path) = command.redirect_stdout.as_deref() {
            let target = Path::new(path);
            if let Some(parent) = target.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)
                    .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
            }
            fs::write(target, text.as_bytes())
                .map_err(|err| format!("cannot write {}: {err}", target.display()))?;
        }
        if command.display_output && !text.trim().is_empty() {
            println!("{text}");
        }
        if !output.status.success() {
            return Err(format!("{} failed: {text}", command.render()));
        }
        return Ok(text);
    }

    fn run_carry_command(&mut self, command: &CarryCommand) -> Result<i32, String> {
        let program = match command.program.to_ascii_lowercase().as_str() {
            "cmd" => crate::sys::cmd_exe(),
            "robocopy" => crate::sys::system32("robocopy.exe"),
            "takeown" => crate::sys::system32("takeown.exe"),
            "icacls" => crate::sys::system32("icacls.exe"),
            "manage-bde" => crate::sys::system32("manage-bde.exe"),
            other => crate::sys::system32(&format!("{other}.exe")),
        };
        let args = command.arg_refs();
        let timeout = match command.program.to_ascii_lowercase().as_str() {
            "robocopy" => Duration::from_secs(6 * 3600),
            _ => Duration::from_secs(300),
        };
        let output = crate::sys::run(&program, &args, timeout)?;
        return Ok(output.status.code().unwrap_or(-1));
    }

    fn path_exists(&mut self, path: &str) -> Result<bool, String> {
        return Ok(Path::new(path).exists());
    }

    fn detect_carry(&mut self, plan: &DeployPlan) -> Result<Option<CarryProbe>, String> {
        return detect_system_carry(plan);
    }
}

pub fn scrub_answer_file(path: &Path) -> Result<bool, String> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(format!("cannot inspect {}: {err}", path.display())),
    };
    let length = usize::try_from(meta.len()).unwrap_or(0);
    fs::write(path, vec![0u8; length])
        .map_err(|err| format!("cannot scrub {}: {err}", path.display()))?;
    fs::remove_file(path).map_err(|err| format!("cannot remove {}: {err}", path.display()))?;
    return Ok(true);
}

pub fn redact_secrets(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_owned();
    for secret in secrets {
        if secret.is_empty() {
            continue;
        }
        out = out.replace(secret, "<redacted>");
    }
    return out;
}

pub fn resolve_tweak_selection(
    packs: &[Pack],
    selection: &crate::deploy::config::TweakSelection,
) -> Result<Vec<String>, String> {
    let mut wanted: BTreeSet<String> = BTreeSet::new();
    for pack_id in &selection.packs {
        let pack = packs
            .iter()
            .find(|pack| &pack.meta.id == pack_id)
            .ok_or_else(|| format!("unknown pack id '{pack_id}' in config tweaks.packs"))?;
        for tweak in &pack.tweak {
            wanted.insert(tweak.id.clone());
        }
    }
    for id in &selection.ids {
        let known = packs
            .iter()
            .flat_map(|pack| pack.tweak.iter())
            .any(|tweak| &tweak.id == id);
        if !known {
            return Err(format!("unknown tweak id '{id}' in config tweaks.ids"));
        }
        wanted.insert(id.clone());
    }
    let mut ordered: Vec<String> = Vec::new();
    for tweak in packs.iter().flat_map(|pack| pack.tweak.iter()) {
        if wanted.remove(&tweak.id) {
            ordered.push(tweak.id.clone());
        }
    }
    return Ok(ordered);
}

pub fn route_tweaks(packs: &[Pack], ids: &[String]) -> Result<StagedTweaks, String> {
    let mut staged = StagedTweaks::default();
    for id in ids {
        let tweak = packs
            .iter()
            .flat_map(|pack| pack.tweak.iter())
            .find(|tweak| &tweak.id == id);
        let Some(tweak) = tweak else {
            return Err(format!("unknown tweak id '{id}'"));
        };
        match tweak.stage {
            Some(Stage::Offline) => staged.offline.push(tweak.clone()),
            Some(Stage::Firstboot) => staged.firstboot.push(id.clone()),
            Some(Stage::User) | None => staged.user.push(id.clone()),
        }
    }
    return Ok(staged);
}

pub fn offline_partition_plan(plan: &UiPartitionPlan) -> Result<offline::PartitionPlan, String> {
    let esp_mb = bytes_to_mb(role_bytes(plan, Role::EfiSystem, "EFI system")?, "EFI system")?;
    let msr_mb = bytes_to_mb(role_bytes(plan, Role::Msr, "MSR")?, "MSR")?;
    let windows_mb = bytes_to_mb(role_bytes(plan, Role::Windows, "Windows")?, "Windows")?;
    let recovery_mb = bytes_to_mb(role_bytes(plan, Role::Recovery, "WinRE recovery")?, "WinRE")?;
    let data_mb = match plan.partition(Role::Data) {
        Some(part) => Some(bytes_to_mb(part.size_bytes, "Data")?),
        None => None,
    };
    let total_mb = plan.disk_bytes / MIB;
    let used_mb = esp_mb + msr_mb + windows_mb + recovery_mb + data_mb.unwrap_or(0);
    return Ok(offline::PartitionPlan {
        esp_mb,
        msr_mb,
        windows_mb,
        recovery_mb,
        data_mb,
        reserved_mb: total_mb.saturating_sub(used_mb),
    });
}

fn role_bytes(plan: &UiPartitionPlan, role: Role, label: &str) -> Result<u64, String> {
    let Some(part) = plan.partition(role) else {
        return Err(format!("partition plan is missing the {label} partition"));
    };
    return Ok(part.size_bytes);
}

fn bytes_to_mb(bytes: u64, label: &str) -> Result<u64, String> {
    if bytes == 0 || !bytes.is_multiple_of(MIB) {
        return Err(format!(
            "{label} partition size {bytes} bytes is not a positive MiB multiple"
        ));
    }
    return Ok(bytes / MIB);
}

pub fn journal_seed_tweaks(offline_tweaks: &[Tweak]) -> Vec<Tweak> {
    let mut seeds = Vec::with_capacity(offline_tweaks.len());
    for tweak in offline_tweaks {
        let mut copy = tweak.clone();
        if !tweak.offline.is_empty() {
            let mut actions = Vec::new();
            for action in &tweak.offline {
                match action {
                    OfflineAction::Registry(act) => actions.push(Action::Registry(act.clone())),
                    OfflineAction::Service(act) => actions.push(Action::Service(act.clone())),
                    OfflineAction::Appx(_)
                    | OfflineAction::Feature(_)
                    | OfflineAction::Capability(_)
                    | OfflineAction::Command(_) => {}
                }
            }
            copy.action = actions;
        }
        seeds.push(copy);
    }
    return seeds;
}

pub fn resolve_product_key(edition_name: &str, product_key: Option<&str>) -> Option<String> {
    if let Some(key) = product_key.map(str::trim).filter(|key| !key.is_empty()) {
        return Some(key.to_owned());
    }
    if let Some(key) = unattend::generic_key(edition_name) {
        return Some(key.to_owned());
    }
    if let Some(key) = unattend::generic_key(strip_edition_index(edition_name)) {
        return Some(key.to_owned());
    }
    return None;
}

fn strip_edition_index(name: &str) -> &str {
    let trimmed = name.trim();
    if let Some(open) = trimmed.rfind(" (index ") && trimmed.ends_with(')') {
        let inside = &trimmed[open + 8..trimmed.len() - 1];
        if !inside.is_empty() && inside.bytes().all(|byte| byte.is_ascii_digit()) {
            return trimmed[..open].trim();
        }
    }
    return trimmed;
}

pub fn usb_answer_candidates(image_path: &Path) -> Vec<PathBuf> {
    let text = image_path.to_string_lossy();
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let root = format!("{}:\\", &text[..1]);
        return vec![
            PathBuf::from(format!("{root}autounattend.xml")),
            PathBuf::from(format!("{root}AutoUnattend.xml")),
        ];
    }
    return Vec::new();
}

pub fn load_config(text: &str) -> Result<DeployConfig, String> {
    return toml::from_str::<DeployConfig>(text)
        .map_err(|err| format!("invalid deploy config: {err}"));
}

pub fn plan_from_config(
    config: &DeployConfig,
    disks: &[Disk],
    image_path: Option<PathBuf>,
    tweak_ids: Vec<String>,
) -> Result<DeployPlan, String> {
    if config.disk.serial.is_some() {
        return Err(String::from(
            "disk.serial cannot be verified from WinPE disk enumeration; select by disk.number or disk.model",
        ));
    }
    let disk = select_config_disk(config, disks)?;
    validate_credentials(
        &config.credentials.username,
        &config.credentials.password,
        &config.credentials.password,
    )?;
    let layout = config_layout(config)?;
    let partition_plan = layout::plan(disk.size_bytes, &layout)?;
    let Some(index) = config.edition.index else {
        return Err(String::from("edition.index is required in deploy config"));
    };
    if index == 0 {
        return Err(String::from("edition.index must be 1 or greater"));
    }
    let edition_name = config
        .edition
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Edition {index}"));
    let mut ids = tweak_ids;
    ids.sort();
    ids.dedup();
    return Ok(DeployPlan {
        tier: InteractionTier::Shell,
        disk_number: disk.number,
        disk_model: disk.model.clone(),
        disk_bytes: disk.size_bytes,
        layout,
        partition_plan,
        image_path,
        edition_index: index,
        edition_name,
        tweak_ids: ids,
        username: config.credentials.username.clone(),
        password: config.credentials.password.clone(),
        wipe_choice: Some(WipeChoice::Wipe),
    });
}

fn select_config_disk<'a>(config: &DeployConfig, disks: &'a [Disk]) -> Result<&'a Disk, String> {
    if disks.is_empty() {
        return Err(String::from("no disks found"));
    }
    if config.disk.number.is_none() && config.disk.model.is_none() {
        if disks.len() == 1 {
            return Ok(&disks[0]);
        }
        return Err(String::from(
            "disk selection is ambiguous: set disk.number or disk.model",
        ));
    }
    let matches = disks
        .iter()
        .filter(|disk| {
            if let Some(number) = config.disk.number
                && disk.number != number
            {
                return false;
            }
            if let Some(model) = config.disk.model.as_deref()
                && !disk.model.trim().eq_ignore_ascii_case(model.trim())
            {
                return false;
            }
            return true;
        })
        .collect::<Vec<&Disk>>();
    return match matches.len() {
        0 => Err(String::from(
            "no disk matches the configured disk selection",
        )),
        1 => Ok(matches[0]),
        _ => Err(String::from(
            "disk selection matches multiple disks; add disk.number or a more specific model",
        )),
    };
}

fn config_layout(config: &DeployConfig) -> Result<layout::Layout, String> {
    return match config.layout.mode {
        LayoutMode::Whole => Ok(layout::Layout::WholeDisk),
        LayoutMode::KeepOtherDisks => Ok(layout::Layout::KeepOtherDisks),
        LayoutMode::Split => {
            let Some(gb) = config.layout.c_size_gb else {
                return Err(String::from(
                    "layout.c_size_gb is required when layout.mode = \"split\"",
                ));
            };
            Ok(layout::Layout::WithData {
                c_bytes: u64::from(gb) * GIB,
            })
        }
        LayoutMode::Advanced => {
            let Some(gb) = config.layout.c_size_gb else {
                return Err(String::from(
                    "layout.c_size_gb is required when layout.mode = \"advanced\"",
                ));
            };
            Ok(layout::Layout::Advanced {
                c_bytes: u64::from(gb) * GIB,
                data: false,
            })
        }
    };
}

pub fn options_from_config(
    config: &DeployConfig,
    disks: &[Disk],
) -> Result<DriverOptions, String> {
    let disk = select_config_disk(config, disks)?;
    let preseed = preseed_plan(config)?;
    return Ok(DriverOptions {
        wipe_mode: Some(config.wipe),
        encryption: config.encryption,
        preseed: Some(preseed),
        disk_bus: Some(disk.bus),
        ..DriverOptions::default()
    });
}

pub fn keep_partition_diskpart_script(disk: u32) -> String {
    return format!("select disk {disk}\r\nexit\r\n");
}

fn effective_wipe_mode(plan: &DeployPlan, options: &DriverOptions) -> WipeMode {
    if let Some(mode) = options.wipe_mode {
        return mode;
    }
    let bus = options.disk_bus.unwrap_or(Bus::Unknown);
    return default_wipe_mode(classify_media(bus, &plan.disk_model));
}

fn normalize_root(root: &str) -> String {
    let trimmed = root.trim_end_matches(['\\', '/']);
    return format!("{trimmed}\\");
}

fn join_drive_root(root: &str, relative: &str) -> String {
    let base = root.trim_end_matches(['\\', '/']);
    let rel = relative.trim_start_matches(['\\', '/']);
    return format!("{base}\\{rel}");
}

fn resolve_carry(
    plan: &DeployPlan,
    options: &DriverOptions,
    probe: &CarryProbe,
) -> Result<ResolvedCarry, String> {
    let source_root = normalize_root(&probe.source_root);
    let filter = match &options.carry_filter {
        Some(filter) => filter.clone(),
        None => CarryFilter::new(&probe.profiles),
    };
    filter.validate()?;
    let inputs = MechanismInputs {
        source_volume_formatted: probe.source_volume_formatted,
        source_on_target: probe.source_on_target,
        filtered_bytes: probe.filtered_bytes,
        staging: probe.staging.clone(),
        allow_keep_partition_fallback: options.carry_keep_partition_fallback,
    };
    let decision = decide_mechanism(&inputs)?;
    let destination_root = match decision.mechanism {
        Mechanism::KeepPartitionMovePrune => join_drive_root(&source_root, "Windows.old"),
        Mechanism::FormatStageRestore => join_drive_root(IMAGE_ROOT, "Windows.old"),
    };
    let staging_root = decision
        .staging
        .as_ref()
        .map(|staging| join_drive_root(&staging.volume, "winforge-carry"));
    require_source_unlocked(
        probe.source_locked,
        options.carry_unlock.as_ref(),
        &probe.source_drive,
    )?;
    if probe.source_locked {
        unlock_old_disk(
            &probe.source_drive,
            map_unlock_credential(options.carry_unlock.as_ref()),
        )?;
    }
    let request = CarryPlanRequest {
        roots: CarryRoots {
            source_root: source_root.clone(),
            destination_root,
            staging_root,
            booted_windows_old_root: String::from(r"C:\Windows.old"),
        },
        filter,
        decision,
        source_drive: probe.source_drive.clone(),
        source_locked: probe.source_locked,
        unlock: options.carry_unlock.clone(),
        account: plan.username.clone(),
        reown: options.carry_reown,
    };
    let carry_plan = build_plan(&request)?;
    return Ok(ResolvedCarry {
        plan: carry_plan,
        source_root,
        source_drive: probe.source_drive.clone(),
        esp_drive: probe.esp_drive.clone(),
    });
}

fn map_unlock_credential(unlock: Option<&BitLockerKey>) -> Option<UnlockCredential> {
    return match unlock {
        Some(BitLockerKey::RecoveryPassword(password)) => {
            Some(UnlockCredential::RecoveryPassword(password.clone()))
        }
        Some(BitLockerKey::RecoveryKeyFile(path)) => {
            Some(UnlockCredential::RecoveryKeyFile(path.clone()))
        }
        None => None,
    };
}

fn run_carry_command_logged(
    backend: &mut dyn DeployBackend,
    command: &CarryCommand,
    log: &mut DeployLog,
) -> Result<(), String> {
    log.push(format!("  {}", command.render()));
    let code = backend.run_carry_command(command)?;
    if command.program.eq_ignore_ascii_case("robocopy") {
        if code >= 8 {
            return Err(format!(
                "robocopy failed with exit code {code}: {}",
                command.render()
            ));
        }
        return Ok(());
    }
    if code != 0 {
        return Err(format!(
            "{} failed with exit code {code}",
            command.render()
        ));
    }
    return Ok(());
}

fn run_carry_commands(
    backend: &mut dyn DeployBackend,
    commands: &[CarryCommand],
    log: &mut DeployLog,
) -> Result<(), String> {
    for command in commands {
        run_carry_command_logged(backend, command, log)?;
    }
    return Ok(());
}

fn run_robocopy_jobs(
    backend: &mut dyn DeployBackend,
    jobs: &[RobocopyJob],
    log: &mut DeployLog,
) -> Result<(), String> {
    for job in jobs {
        if !backend.path_exists(&job.source)? {
            log.push(format!("  source absent, skipped: {}", job.source));
            continue;
        }
        let command = job.command();
        run_carry_command_logged(backend, &command, log)?;
    }
    return Ok(());
}

fn encryption_complete(output: &str) -> bool {
    let lowered = output.to_ascii_lowercase();
    return lowered.contains("fully encrypted")
        || lowered.contains("percentage encrypted: 100")
        || lowered.contains("100.0%");
}

fn wait_for_encryption(
    backend: &mut dyn DeployBackend,
    volume: &str,
    log: &mut DeployLog,
) -> Result<(), String> {
    let command = manage_bde_status_command(volume)?;
    for attempt in 0..720 {
        log.push(format!("  {}", command.render()));
        let output = backend.run_extra_command(&command)?;
        if encryption_complete(&output) {
            log.push(format!("  {volume} fully encrypted"));
            return Ok(());
        }
        if attempt + 1 < 720 {
            thread::sleep(Duration::from_secs(5));
        }
    }
    return Err(format!(
        "BitLocker encryption on {volume} did not finish"
    ));
}

fn component_children(xml: &str) -> Vec<String> {
    let mut children = Vec::new();
    let mut started = false;
    for line in xml.lines() {
        let trimmed = line.trim();
        if !started {
            if trimmed.starts_with("<component") {
                started = true;
            }
            continue;
        }
        if trimmed == "</component>" {
            break;
        }
        if !trimmed.is_empty() {
            children.push(trimmed.to_owned());
        }
    }
    return children;
}

fn indent_component(xml: &str, spaces: usize) -> String {
    let pad = " ".repeat(spaces);
    let mut out = String::new();
    for line in xml.lines() {
        if line.trim().is_empty() {
            continue;
        }
        out.push_str(&pad);
        out.push_str(line);
        out.push('\n');
    }
    return out;
}

fn merge_specialize_components(
    xml: &str,
    components: &[AnswerComponent],
) -> Result<String, String> {
    let mut shell_component: Option<String> = None;
    let mut shell_children: Vec<String> = Vec::new();
    let mut extra_components: Vec<String> = Vec::new();
    for component in components {
        if component.pass != "specialize" {
            continue;
        }
        if component.name == "Microsoft-Windows-Shell-Setup" {
            shell_children.extend(component_children(&component.xml));
            if shell_component.is_none() {
                shell_component = Some(component.xml.clone());
            }
        } else {
            extra_components.push(component.xml.clone());
        }
    }
    if shell_children.is_empty() && extra_components.is_empty() {
        return Ok(xml.to_owned());
    }
    let marker = "  <settings pass=\"specialize\">";
    let mut result = xml.to_owned();
    if let Some(start) = result.find(marker) {
        let after_start = start + marker.len();
        let Some(rel_end) = result[after_start..].find("  </settings>") else {
            return Err(String::from("unattend specialize block is not closed"));
        };
        let end = after_start + rel_end;
        let mut block = result[start..end].to_owned();
        if !shell_children.is_empty() {
            let component_marker = "<component name=\"Microsoft-Windows-Shell-Setup\"";
            if let Some(component_pos) = block.find(component_marker) {
                let Some(close_rel) = block[component_pos..].find("    </component>") else {
                    return Err(String::from(
                        "unattend specialize Shell-Setup component is not closed",
                    ));
                };
                let insert_at = component_pos + close_rel;
                let mut inserted = String::new();
                for child in &shell_children {
                    inserted.push_str("      ");
                    inserted.push_str(child);
                    inserted.push('\n');
                }
                block.insert_str(insert_at, &inserted);
            } else {
                let Some(xml) = shell_component.as_deref() else {
                    return Err(String::from("missing Shell-Setup component"));
                };
                block.push_str(&indent_component(xml, 4));
            }
        }
        for component in &extra_components {
            block.push_str(&indent_component(component, 4));
        }
        result.replace_range(start..end, &block);
        return Ok(result);
    }
    let oobe_marker = "  <settings pass=\"oobeSystem\">";
    let Some(oobe_pos) = result.find(oobe_marker) else {
        return Err(String::from("unattend oobeSystem block is missing"));
    };
    let mut block = format!("{marker}\n");
    if let Some(xml) = shell_component.as_deref() {
        block.push_str(&indent_component(xml, 4));
    }
    for component in &extra_components {
        block.push_str(&indent_component(component, 4));
    }
    block.push_str("  </settings>\n");
    result.insert_str(oobe_pos, &block);
    return Ok(result);
}

fn insert_oobe_components(
    xml: &str,
    components: &[AnswerComponent],
) -> Result<String, String> {
    let oobe: Vec<&AnswerComponent> = components
        .iter()
        .filter(|component| component.pass == "oobeSystem")
        .collect();
    if oobe.is_empty() {
        return Ok(xml.to_owned());
    }
    let marker = "  <settings pass=\"oobeSystem\">";
    let Some(start) = xml.find(marker) else {
        return Err(String::from("unattend oobeSystem block is missing"));
    };
    let after_start = start + marker.len();
    let Some(rel_end) = xml[after_start..].find("  </settings>") else {
        return Err(String::from("unattend oobeSystem block is not closed"));
    };
    let end = after_start + rel_end;
    let mut inserted = String::new();
    for component in &oobe {
        inserted.push_str(&indent_component(&component.xml, 4));
    }
    let mut result = xml.to_owned();
    result.insert_str(end, &inserted);
    return Ok(result);
}

fn insert_setup_lines(script: &str, lines: &[String]) -> String {
    if lines.is_empty() {
        return script.to_owned();
    }
    let mut block = String::new();
    for line in lines {
        block.push_str(line);
        block.push_str("\r\n");
    }
    let scrub_marker = "del /f /q \"%SystemRoot%\\Panther\\unattend.xml\"";
    if let Some(pos) = script.find(scrub_marker) {
        let mut out = String::with_capacity(script.len() + block.len());
        out.push_str(&script[..pos]);
        out.push_str(&block);
        out.push_str(&script[pos..]);
        return out;
    }
    if let Some(pos) = script.rfind("endlocal") {
        let mut out = String::with_capacity(script.len() + block.len());
        out.push_str(&script[..pos]);
        out.push_str(&block);
        out.push_str(&script[pos..]);
        return out;
    }
    return format!("{script}{block}");
}

fn detect_system_carry(plan: &DeployPlan) -> Result<Option<CarryProbe>, String> {
    let disks = SystemDisks.list()?;
    let Some(disk) = disks.iter().find(|disk| disk.number == plan.disk_number) else {
        return Ok(None);
    };
    let Some(windows) = disk.volumes.iter().find(|volume| volume.windows) else {
        return Ok(None);
    };
    let source_drive = windows.drive.trim().to_owned();
    let source_root = format!("{source_drive}\\");
    let profiles = list_profile_dirs(&source_root);
    let filter = CarryFilter::new(&profiles);
    let filtered_bytes = if profiles.is_empty() {
        0
    } else {
        sum_filtered_bytes(&source_root, &filter)
    };
    let esp_drive = disk
        .volumes
        .iter()
        .find(|volume| volume.filesystem.eq_ignore_ascii_case("FAT32"))
        .map(|volume| volume.drive.clone());
    let staging = staging_volume(&disks, plan.disk_number, &source_drive);
    return Ok(Some(CarryProbe {
        source_root,
        source_drive,
        esp_drive,
        profiles,
        filtered_bytes,
        source_locked: false,
        source_on_target: true,
        source_volume_formatted: true,
        staging,
    }));
}

fn list_profile_dirs(source_root: &str) -> Vec<String> {
    let users = format!("{source_root}Users");
    let Ok(entries) = fs::read_dir(Path::new(&users)) else {
        return Vec::new();
    };
    let mut profiles: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let lowered = name.to_ascii_lowercase();
        if matches!(
            lowered.as_str(),
            "public" | "default" | "default user" | "all users" | "wdagutilityaccount"
        ) {
            continue;
        }
        profiles.push(name);
    }
    profiles.sort();
    return profiles;
}

fn sum_filtered_bytes(source_root: &str, filter: &CarryFilter) -> u64 {
    let mut total = 0u64;
    for profile in &filter.profiles {
        let root = Path::new(source_root).join("Users").join(profile);
        let relative = format!("Users\\{profile}");
        total = total.saturating_add(walk_filtered_bytes(&root, &relative, filter));
    }
    return total;
}

fn walk_filtered_bytes(path: &Path, relative: &str, filter: &CarryFilter) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let child_relative = format!("{relative}\\{name}");
        if meta.is_dir() {
            if name.eq_ignore_ascii_case("Windows.old") {
                continue;
            }
            if name.eq_ignore_ascii_case("Local")
                && relative.to_ascii_lowercase().ends_with("\\appdata")
                && filter.local_allowlist.is_empty()
            {
                continue;
            }
            total = total.saturating_add(walk_filtered_bytes(
                &entry.path(),
                &child_relative,
                filter,
            ));
        } else if meta.is_file() && filter.include(&child_relative) {
            total = total.saturating_add(meta.len());
        }
    }
    return total;
}

fn staging_volume(
    disks: &[Disk],
    target_disk: u32,
    source_drive: &str,
) -> Option<StagingSpace> {
    for disk in disks {
        if disk.number == target_disk {
            continue;
        }
        for volume in &disk.volumes {
            if volume.drive.eq_ignore_ascii_case(source_drive) {
                continue;
            }
            let Some(free_bytes) = volume_free_bytes(&volume.drive) else {
                continue;
            };
            return Some(StagingSpace {
                volume: volume.drive.clone(),
                free_bytes,
                formatted_by_layout: false,
            });
        }
    }
    return None;
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDiskFreeSpaceExW(
        directory_name: *const u16,
        free_bytes_available: *mut u64,
        total_bytes: *mut u64,
        total_free_bytes: *mut u64,
    ) -> i32;
}

#[cfg(windows)]
fn volume_free_bytes(volume: &str) -> Option<u64> {
    let root = if volume.ends_with('\\') {
        volume.to_owned()
    } else {
        format!("{volume}\\")
    };
    let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
    let mut available = 0u64;
    let mut total = 0u64;
    let mut free = 0u64;
    let ok = unsafe {
        GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free)
    };
    if ok == 0 {
        return None;
    }
    return Some(free);
}

#[cfg(not(windows))]
fn volume_free_bytes(_volume: &str) -> Option<u64> {
    return None;
}

pub fn execute(
    plan: &DeployPlan,
    options: &DriverOptions,
    backend: &mut dyn DeployBackend,
) -> Result<DeployReport, String> {
    let packs = crate::catalog::all_packs();
    return execute_with_packs(plan, &packs, options, backend);
}

pub fn execute_with_packs(
    plan: &DeployPlan,
    packs: &[Pack],
    options: &DriverOptions,
    backend: &mut dyn DeployBackend,
) -> Result<DeployReport, String> {
    let preseed = options.preseed.clone();
    let mut secrets = vec![plan.password.clone()];
    if let Some(key) = options.product_key.as_deref().map(str::trim)
        && !key.is_empty()
    {
        secrets.push(key.to_owned());
    }
    if let Some(preseed) = &preseed {
        secrets.extend(preseed.secrets.iter().cloned());
    }
    if let Some(password) = options.throwaway_recovery_password.as_deref()
        && !password.trim().is_empty()
    {
        secrets.push(password.trim().to_owned());
    }
    if let Some(pin) = options.bitlocker_pin.as_deref()
        && !pin.trim().is_empty()
    {
        secrets.push(pin.trim().to_owned());
    }
    if let Some(BitLockerKey::RecoveryPassword(password)) = &options.carry_unlock
        && !password.trim().is_empty()
    {
        secrets.push(password.trim().to_owned());
    }
    let mut failures: Vec<String> = Vec::new();
    let mut apply_root = String::from(IMAGE_ROOT);
    let mut windows_volume = String::from(WINDOWS_VOLUME);
    let mut esp_volume = String::from(ESP_VOLUME);
    let mut carry_resolved: Option<ResolvedCarry> = None;
    if matches!(plan.wipe_choice, Some(WipeChoice::Preserve)) {
        match backend.detect_carry(plan) {
            Ok(Some(probe)) => match resolve_carry(plan, options, &probe) {
                Ok(resolved) => {
                    if resolved.plan.mechanism == Mechanism::KeepPartitionMovePrune {
                        apply_root = resolved.source_root.clone();
                        windows_volume = resolved.source_drive.clone();
                        esp_volume = resolved
                            .esp_drive
                            .clone()
                            .unwrap_or_else(|| String::from(ESP_VOLUME));
                    }
                    carry_resolved = Some(resolved);
                }
                Err(err) => failures.push(err),
            },
            Ok(None) => failures.push(String::from(
                "preserve requested but no existing Windows install was detected on the target disk",
            )),
            Err(err) => failures.push(format!("carry detection failed: {err}")),
        }
    }
    let wipe_plan_opt = if matches!(plan.wipe_choice, Some(WipeChoice::Wipe)) {
        let mode = effective_wipe_mode(plan, options);
        match wipe_plan(
            plan.disk_number,
            mode,
            options.throwaway_recovery_password.as_deref(),
        ) {
            Ok(wipe) => {
                secrets.extend(wipe.secrets.iter().cloned());
                Some(wipe)
            }
            Err(err) => {
                failures.push(err);
                None
            }
        }
    } else {
        None
    };
    let bitlocker_plan_opt = match options.encryption {
        EncryptionMode::None => None,
        EncryptionMode::BitLocker => {
            let protector = match options
                .bitlocker_pin
                .as_deref()
                .map(str::trim)
                .filter(|pin| !pin.is_empty())
            {
                Some(pin) => BitLockerProtector::TpmPin(pin.to_owned()),
                None => BitLockerProtector::Tpm,
            };
            match bitlocker_plan(
                &windows_volume,
                crate::deploy::extras::DEFAULT_SYSTEM_VOLUME,
                &protector,
                &options.bitlocker_export,
            ) {
                Ok(bitlocker) => {
                    secrets.extend(bitlocker.secrets.iter().cloned());
                    Some(bitlocker)
                }
                Err(err) => {
                    failures.push(format!("bitlocker: {err}"));
                    None
                }
            }
        }
    };
    let driver_commands = if options.driver_paths.is_empty() {
        Vec::new()
    } else {
        match driver_injection_commands(&apply_root, &options.driver_paths) {
            Ok(commands) => commands,
            Err(err) => {
                failures.push(format!("driver injection: {err}"));
                Vec::new()
            }
        }
    };
    let log_path = format!("{apply_root}{LOG_RELATIVE}");
    let mut log = DeployLog::new(log_path.clone(), secrets);
    log.push(format!(
        "winforge deploy start: disk {} '{}' ({} bytes), edition {} '{}', image {}",
        plan.disk_number,
        plan.disk_model,
        plan.disk_bytes,
        plan.edition_index,
        plan.edition_name,
        plan.image_path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| String::from("<none>"))
    ));
    let image_path = plan.image_path.as_ref();
    match image_path {
        Some(path) => {
            log.push(format!("precheck: install image readable: {}", path.display()));
            if let Err(err) = backend.check_image(path) {
                failures.push(err);
            }
        }
        None => failures.push(String::from("install image is not specified")),
    }
    log.push(format!("precheck: target disk exists: {}", plan.disk_number));
    if let Err(err) = backend.check_disk(plan.disk_number, &plan.disk_model, plan.disk_bytes) {
        failures.push(err);
    }
    log.push(String::from("precheck: UEFI firmware"));
    if let Err(err) = backend.check_uefi() {
        failures.push(err);
    }
    if plan.edition_index == 0 {
        failures.push(String::from("edition index must be 1 or greater"));
    }
    let offline_plan = match offline_partition_plan(&plan.partition_plan) {
        Ok(plan) => Some(plan),
        Err(err) => {
            failures.push(err);
            None
        }
    };
    if let Some(path) = image_path {
        let image_file = path.to_string_lossy().into_owned();
        if let Err(err) = offline::apply_image_command(&image_file, plan.edition_index, &apply_root)
        {
            failures.push(err);
        }
    }
    if let Err(err) = offline::bcdboot_command(&windows_volume, &esp_volume) {
        failures.push(err);
    }
    let staged = match route_tweaks(packs, &plan.tweak_ids) {
        Ok(staged) => Some(staged),
        Err(err) => {
            failures.push(err);
            None
        }
    };
    if !failures.is_empty() {
        for failure in &failures {
            log.push(format!("precheck failed: {failure}"));
        }
        log.flush_best_effort(backend);
        return Err(format!(
            "deploy preconditions failed (nothing was wiped): {}",
            failures.join("; ")
        ));
    }
    let Some(offline_plan) = offline_plan else {
        return Err(String::from("deploy preconditions failed: missing partition plan"));
    };
    let Some(staged) = staged else {
        return Err(String::from("deploy preconditions failed: missing tweak routing"));
    };
    let Some(image_path) = image_path else {
        return Err(String::from("deploy preconditions failed: missing install image"));
    };
    let image_file = image_path.to_string_lossy().into_owned();
    let offline_ids = staged
        .offline
        .iter()
        .map(|tweak| tweak.id.clone())
        .collect::<Vec<String>>();
    log.push(format!(
        "stage route: offline {:?}, firstboot {:?}, user {:?}",
        offline_ids, staged.firstboot, staged.user
    ));
    if let Some(carry) = &carry_resolved {
        log.push(format!(
            "step carry-over: {:?} from {}",
            carry.plan.mechanism, carry.source_root
        ));
        if let Some(warning) = &carry.plan.warning {
            log.push(format!("  warning: {warning}"));
        }
        if let Some(unlock) = &carry.plan.unlock_command
            && let Err(err) = run_carry_command_logged(backend, unlock, &mut log)
        {
            return Err(step_error(&mut log, backend, "unlock old volume failed", err));
        }
        match carry.plan.mechanism {
            Mechanism::KeepPartitionMovePrune => {
                let keep_script = keep_partition_diskpart_script(plan.disk_number);
                log.push(format!(
                    "step keep partition disk {}: no clean/format of source",
                    plan.disk_number
                ));
                for line in keep_script.lines() {
                    log.push(format!("  diskpart> {line}"));
                }
                if let Err(err) = backend.run_diskpart_script(&keep_script) {
                    return Err(step_error(
                        &mut log,
                        backend,
                        "keep partition diskpart failed",
                        err,
                    ));
                }
                log.push(String::from("  carry pre commands"));
                if let Err(err) =
                    run_carry_commands(backend, &carry.plan.pre_commands, &mut log)
                {
                    return Err(step_error(&mut log, backend, "carry pre failed", err));
                }
                log.push(String::from("  carry move jobs"));
                if let Err(err) =
                    run_robocopy_jobs(backend, &carry.plan.carry_out_jobs, &mut log)
                {
                    return Err(step_error(
                        &mut log,
                        backend,
                        "carry move failed",
                        err,
                    ));
                }
                log.push(String::from("  carry prune commands"));
                if let Err(err) =
                    run_carry_commands(backend, &carry.plan.prune_commands, &mut log)
                {
                    return Err(step_error(&mut log, backend, "carry prune failed", err));
                }
                log.flush_best_effort(backend);
            }
            Mechanism::FormatStageRestore => {
                log.push(String::from("  carry staging pre commands"));
                if let Err(err) =
                    run_carry_commands(backend, &carry.plan.pre_commands, &mut log)
                {
                    return Err(step_error(&mut log, backend, "carry pre failed", err));
                }
                log.push(String::from("  carry stage copy jobs"));
                if let Err(err) =
                    run_robocopy_jobs(backend, &carry.plan.carry_out_jobs, &mut log)
                {
                    return Err(step_error(
                        &mut log,
                        backend,
                        "carry staging failed",
                        err,
                    ));
                }
                log.flush_best_effort(backend);
            }
        }
    }
    if let Some(wipe) = &wipe_plan_opt {
        log.push(format!("step wipe disk {} ({:?})", plan.disk_number, wipe.mode));
        for info in &wipe.info {
            log.push(format!("  {}", info));
        }
        for step in &wipe.steps {
            match step {
                WipeStep::DiskpartScript(script) => {
                    log.push(String::from("  wipe diskpart script"));
                    for line in script.lines() {
                        log.push(format!("  diskpart> {line}"));
                    }
                    if let Err(err) = backend.run_diskpart_script(script) {
                        return Err(step_error(&mut log, backend, "wipe diskpart failed", err));
                    }
                }
                WipeStep::Command(command) => {
                    log.push(format!("  wipe command: {}", command.render()));
                    if let Err(err) = backend.run_extra_command(command) {
                        return Err(step_error(&mut log, backend, "wipe command failed", err));
                    }
                }
                WipeStep::WaitForEncryption { volume } => {
                    log.push(format!("  wait for encryption on {volume}"));
                    if let Err(err) = wait_for_encryption(backend, volume, &mut log) {
                        return Err(step_error(
                            &mut log,
                            backend,
                            "wait for encryption failed",
                            err,
                        ));
                    }
                }
            }
        }
        log.flush_best_effort(backend);
    }
    let keep_carry = matches!(
        &carry_resolved,
        Some(resolved) if resolved.plan.mechanism == Mechanism::KeepPartitionMovePrune
    );
    if !keep_carry {
        log.push(format!(
            "step partition disk {}: plan {:?}",
            plan.disk_number, offline_plan
        ));
        let diskpart = offline::diskpart_script(plan.disk_number, &offline_plan);
        for line in diskpart.lines() {
            log.push(format!("  diskpart> {line}"));
        }
        if let Err(err) = backend.partition_disk(plan.disk_number, &offline_plan) {
            return Err(step_error(&mut log, backend, "partition failed", err));
        }
        log.flush_best_effort(backend);
    }
    let apply_command = match offline::apply_image_command(
        &image_file,
        plan.edition_index,
        &apply_root,
    ) {
        Ok(command) => command,
        Err(err) => return Err(step_error(&mut log, backend, "apply image command failed", err)),
    };
    log.push(format!("step apply image: {}", apply_command.render()));
    if let Err(err) = backend.apply_image(&image_file, plan.edition_index, &apply_root) {
        return Err(step_error(&mut log, backend, "apply image failed", err));
    }
    log.flush_best_effort(backend);
    if let Some(carry) = &carry_resolved
        && carry.plan.mechanism == Mechanism::FormatStageRestore
    {
        log.push(String::from("step carry restore to Windows.old"));
        if let Err(err) = run_robocopy_jobs(backend, &carry.plan.restore_jobs, &mut log) {
            return Err(step_error(
                &mut log,
                backend,
                "carry restore failed",
                err,
            ));
        }
        if let Err(err) = run_carry_commands(backend, &carry.plan.post_commands, &mut log) {
            return Err(step_error(&mut log, backend, "carry post failed", err));
        }
        log.flush_best_effort(backend);
    }
    if !driver_commands.is_empty() {
        log.push(format!(
            "step inject drivers: {} path(s)",
            driver_commands.len()
        ));
        for command in &driver_commands {
            log.push(format!("  {}", command.render()));
            if let Err(err) = backend.run_extra_command(command) {
                return Err(step_error(&mut log, backend, "driver injection failed", err));
            }
        }
        log.flush_best_effort(backend);
    }
    let image = match OfflineImage::new(&apply_root) {
        Ok(image) => image,
        Err(err) => return Err(step_error(&mut log, backend, "offline image failed", err)),
    };
    log.push(format!(
        "step offline servicing: {} tweak(s)",
        staged.offline.len()
    ));
    for tweak in &staged.offline {
        log.push(format!("  tweak {}", tweak.id));
        if let Err(err) = apply_offline_tweak(&image, tweak, backend, &mut log) {
            return Err(step_error(&mut log, backend, "offline tweak failed", err));
        }
    }
    let seeds = journal_seed_tweaks(&staged.offline);
    log.push(format!(
        "step seed undo journal: {} tweak(s)",
        seeds.len()
    ));
    let journal_path = match backend.seed_journal(&image, &seeds) {
        Ok(path) => path,
        Err(err) => return Err(step_error(&mut log, backend, "seed journal failed", err)),
    };
    log.push(format!("  journal {journal_path}"));
    log.flush_best_effort(backend);
    log.push(String::from("step answer file and deferred scripts"));
    let key = resolve_product_key(&plan.edition_name, options.product_key.as_deref());
    let key_source = match (&options.product_key, &key) {
        (Some(raw), _) if !raw.trim().is_empty() => "override",
        (_, Some(_)) => "generic",
        (_, None) => "none",
    };
    log.push(format!("  product key: {key_source}"));
    let logon_commands = unattend::user_logon_commands(&staged.user, &[], EXE_DEST);
    log.push(format!(
        "  firstlogon commands: {} ({} user tweak(s))",
        logon_commands.len(),
        staged.user.len()
    ));
    let mut xml = unattend::autounattend_xml(
        &plan.username,
        &plan.password,
        key.as_deref(),
        false,
        true,
        None,
        &logon_commands,
    );
    if let Some(preseed) = &preseed
        && !preseed.answer_components.is_empty()
    {
        match merge_specialize_components(&xml, &preseed.answer_components) {
            Ok(merged) => xml = merged,
            Err(err) => {
                return Err(step_error(
                    &mut log,
                    backend,
                    "merge answer components failed",
                    err,
                ));
            }
        }
        match insert_oobe_components(&xml, &preseed.answer_components) {
            Ok(merged) => xml = merged,
            Err(err) => {
                return Err(step_error(
                    &mut log,
                    backend,
                    "merge oobe components failed",
                    err,
                ));
            }
        }
    }
    let unattend_path = format!("{apply_root}{UNATTEND_RELATIVE}");
    if let Err(err) = backend.write_file(&unattend_path, xml.as_bytes()) {
        return Err(step_error(&mut log, backend, "write unattend failed", err));
    }
    log.push(format!(
        "  wrote {unattend_path} ({} bytes)",
        xml.len()
    ));
    if let Some(preseed) = &preseed {
        for file in &preseed.files {
            let path = format!("{apply_root}{}", file.relative_path);
            if let Err(err) = backend.write_file(&path, file.contents.as_bytes()) {
                return Err(step_error(&mut log, backend, "write preseed file failed", err));
            }
            log.push(format!(
                "  wrote preseed {path} ({} bytes)",
                file.contents.len()
            ));
        }
    }
    let mut setup_lines: Vec<String> = Vec::new();
    if let Some(preseed) = &preseed {
        setup_lines.extend(preseed.firstboot_lines());
    }
    if let Some(bitlocker) = &bitlocker_plan_opt {
        setup_lines.extend(bitlocker.firstboot.iter().map(ExtraCommand::render));
    }
    if let Some(carry) = &carry_resolved
        && let Some(reown) = &carry.plan.firstboot
    {
        setup_lines.extend(reown.render_lines());
    }
    let mut setup_script = unattend::setup_complete_cmd(&staged.firstboot, EXE_DEST, EXE_DEST);
    if !setup_lines.is_empty() {
        setup_script = insert_setup_lines(&setup_script, &setup_lines);
    }
    let setup_path = format!("{apply_root}{SETUP_COMPLETE_RELATIVE}");
    if let Err(err) = backend.write_file(&setup_path, setup_script.as_bytes()) {
        return Err(step_error(
            &mut log,
            backend,
            "write SetupComplete failed",
            err,
        ));
    }
    log.push(format!(
        "  wrote {setup_path} ({} bytes, {} firstboot tweak(s))",
        setup_script.len(),
        staged.firstboot.len()
    ));
    for line in &setup_lines {
        log.push(format!("  setup: {line}"));
    }
    let exe_path = format!("{apply_root}{EXE_RELATIVE}");
    if let Err(err) = backend.copy_exe(&exe_path) {
        return Err(step_error(&mut log, backend, "copy winforge exe failed", err));
    }
    log.push(format!("  copied winforge.exe to {exe_path}"));
    log.push(String::from("  offline LabConfig injection"));
    if let Err(err) = apply_labconfig(&image, backend, &mut log) {
        return Err(step_error(&mut log, backend, "LabConfig injection failed", err));
    }
    log.flush_best_effort(backend);
    let boot_command = match offline::bcdboot_command(&windows_volume, &esp_volume) {
        Ok(command) => command,
        Err(err) => return Err(step_error(&mut log, backend, "bcdboot command failed", err)),
    };
    log.push(format!("step install boot files: {}", boot_command.render()));
    if let Err(err) = backend.install_boot_files(&windows_volume, &esp_volume) {
        return Err(step_error(&mut log, backend, "install boot files failed", err));
    }
    log.flush_best_effort(backend);
    log.push(String::from("step register WinRE recovery"));
    match backend.setup_winre(offline::RECOVERY_LETTER, &windows_volume) {
        Ok(true) => log.push(format!(
            "  WinRE registered to {}:\\Recovery\\WindowsRE",
            offline::RECOVERY_LETTER
        )),
        Ok(false) => log.push(String::from(
            "  winre.wim absent in image; WinRE setup skipped",
        )),
        Err(err) => return Err(step_error(&mut log, backend, "WinRE setup failed", err)),
    }
    log.flush_best_effort(backend);
    if let Some(bitlocker) = &bitlocker_plan_opt {
        log.push(format!(
            "step BitLocker preprovision: {}",
            bitlocker.preprovision.render()
        ));
        for info in &bitlocker.info {
            log.push(format!("  {}", info));
        }
        if let Err(err) = backend.run_extra_command(&bitlocker.preprovision) {
            return Err(step_error(
                &mut log,
                backend,
                "BitLocker preprovision failed",
                err,
            ));
        }
        log.flush_best_effort(backend);
    }
    log.push(String::from("step scrub answer files"));
    let mut scrub_paths = options.usb_answer_files.clone();
    scrub_paths.extend(usb_answer_candidates(image_path));
    scrub_paths.sort();
    scrub_paths.dedup();
    for path in &scrub_paths {
        match backend.scrub_file(path) {
            Ok(existed) => log.push(format!(
                "  scrub {}: {}",
                path.display(),
                if existed { "removed" } else { "absent" }
            )),
            Err(err) => return Err(step_error(&mut log, backend, "scrub answer file failed", err)),
        }
    }
    log.flush_best_effort(backend);
    let rebooted = if options.reboot {
        log.push(String::from("step reboot"));
        if let Err(err) = backend.reboot() {
            return Err(step_error(&mut log, backend, "reboot failed", err));
        }
        true
    } else {
        log.push(String::from("step reboot skipped (disabled)"));
        false
    };
    log.push(String::from("deploy complete"));
    if let Err(err) = log.flush(backend) {
        return Err(step_error(
            &mut log,
            backend,
            "write deploy log failed",
            err,
        ));
    }
    let rendered = log.render();
    return Ok(DeployReport {
        offline_ids,
        firstboot_ids: staged.firstboot,
        user_ids: staged.user,
        journal_path,
        log_path,
        log: rendered,
        rebooted,
    });
}

pub fn run(plan: &DeployPlan, options: &DriverOptions) -> Result<DeployReport, String> {
    return execute(plan, options, &mut RealBackend);
}

fn step_error(
    log: &mut DeployLog,
    backend: &mut dyn DeployBackend,
    context: &str,
    err: String,
) -> String {
    let text = format!("{context}: {err}");
    log.push(format!("failed: {text}"));
    log.flush_best_effort(backend);
    return text;
}

fn apply_offline_tweak(
    image: &OfflineImage,
    tweak: &Tweak,
    backend: &mut dyn DeployBackend,
    log: &mut DeployLog,
) -> Result<(), String> {
    if tweak.offline.is_empty() {
        let mut registry: Vec<&RegistryAction> = Vec::new();
        let mut services: Vec<&ServiceAction> = Vec::new();
        let mut appx: Vec<&AppxAction> = Vec::new();
        for action in &tweak.action {
            match action {
                Action::Registry(act) => registry.push(act),
                Action::Service(act) => services.push(act),
                Action::Appx(act) => appx.push(act),
                Action::Task(_) | Action::File(_) | Action::Command(_) => {}
            }
        }
        apply_registry_batch(image, &registry, backend, log)?;
        apply_service_batch(image, &services, backend, log)?;
        apply_appx_batch(image, &appx, backend, log)?;
        return Ok(());
    }
    for action in &tweak.offline {
        match action {
            OfflineAction::Registry(act) => apply_registry_batch(image, &[act], backend, log)?,
            OfflineAction::Service(act) => apply_service_batch(image, &[act], backend, log)?,
            OfflineAction::Appx(act) => apply_appx_batch(image, &[act], backend, log)?,
            OfflineAction::Feature(act) => {
                let op = map_feature_op(act.apply);
                let command = offline::feature_command(image, &act.name, op)?;
                log.command(&command);
                backend.apply_feature(image, &act.name, op)?;
            }
            OfflineAction::Capability(act) => {
                let op = map_capability_op(act.apply);
                let command = offline::capability_command(image, &act.name, op)?;
                log.command(&command);
                backend.apply_capability(image, &act.name, op)?;
            }
            OfflineAction::Command(act) => {
                for line in act.apply.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let spec = parse_offline_command(trimmed)?;
                    log.command(&spec);
                    backend.run_offline_command(image, &spec)?;
                }
            }
        }
    }
    return Ok(());
}

fn apply_registry_batch(
    image: &OfflineImage,
    actions: &[&RegistryAction],
    backend: &mut dyn DeployBackend,
    log: &mut DeployLog,
) -> Result<(), String> {
    if actions.is_empty() {
        return Ok(());
    }
    let mut hives: BTreeSet<OfflineHive> = BTreeSet::new();
    let mut commands: Vec<CommandSpec> = Vec::new();
    for act in actions {
        let mapped = offline::map_offline_path(&act.path)?;
        hives.insert(mapped.hive);
        commands.extend(offline::registry_commands(act, Which::Apply)?);
    }
    for hive in &hives {
        log.command(&offline::load_hive_command(image, *hive));
    }
    for command in &commands {
        log.command(command);
    }
    for hive in hives.iter().rev() {
        log.command(&offline::unload_hive_command(*hive));
    }
    backend.apply_registry(image, actions)?;
    return Ok(());
}

fn apply_service_batch(
    image: &OfflineImage,
    actions: &[&ServiceAction],
    backend: &mut dyn DeployBackend,
    log: &mut DeployLog,
) -> Result<(), String> {
    if actions.is_empty() {
        return Ok(());
    }
    let mut commands: Vec<CommandSpec> = Vec::new();
    for act in actions {
        commands.extend(offline::service_commands(act, Which::Apply)?);
    }
    if commands.is_empty() {
        return Ok(());
    }
    log.command(&offline::load_hive_command(image, OfflineHive::System));
    for command in &commands {
        log.command(command);
    }
    log.command(&offline::unload_hive_command(OfflineHive::System));
    backend.apply_services(image, actions)?;
    return Ok(());
}

fn apply_appx_batch(
    image: &OfflineImage,
    actions: &[&AppxAction],
    backend: &mut dyn DeployBackend,
    log: &mut DeployLog,
) -> Result<(), String> {
    if actions.is_empty() {
        return Ok(());
    }
    log.command(&offline::get_provisioned_appx_command(image));
    let executed = backend.apply_appx(image, actions)?;
    if executed.is_empty() {
        log.push(String::from("  no matching provisioned packages"));
    }
    for command in executed {
        log.push(format!("  {command}"));
    }
    return Ok(());
}

fn apply_labconfig(
    image: &OfflineImage,
    backend: &mut dyn DeployBackend,
    log: &mut DeployLog,
) -> Result<(), String> {
    let actions = LABCONFIG_VALUES
        .iter()
        .map(|name| RegistryAction {
            os: None,
            build: None,
            path: String::from(LABCONFIG_PATH),
            name: (*name).to_owned(),
            regtype: RegType::Dword,
            apply: Value::Val(RegistryValue::U32(1)),
            reset: None,
            elevation: None,
        })
        .collect::<Vec<RegistryAction>>();
    let refs = actions.iter().collect::<Vec<&RegistryAction>>();
    apply_registry_batch(image, &refs, backend, log)?;
    return Ok(());
}

fn map_feature_op(op: SchemaFeatureOp) -> offline::FeatureOp {
    return match op {
        SchemaFeatureOp::Enable => offline::FeatureOp::Enable,
        SchemaFeatureOp::Disable => offline::FeatureOp::Disable,
        SchemaFeatureOp::Remove => offline::FeatureOp::Remove,
    };
}

fn map_capability_op(op: SchemaCapabilityOp) -> offline::CapabilityOp {
    return match op {
        SchemaCapabilityOp::Add => offline::CapabilityOp::Add,
        SchemaCapabilityOp::Remove => offline::CapabilityOp::Remove,
    };
}

fn parse_offline_command(line: &str) -> Result<CommandSpec, String> {
    let tokens = split_command_line(line);
    let Some(first) = tokens.first() else {
        return Err(String::from("offline command is empty"));
    };
    let tool = match first.trim_matches('"').to_ascii_lowercase().as_str() {
        "reg" | "reg.exe" => Tool::Reg,
        "dism" | "dism.exe" => Tool::Dism,
        other => return Err(format!("unsupported offline command tool '{other}'")),
    };
    return Ok(CommandSpec::new(tool, tokens[1..].to_vec()));
}

fn split_command_line(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut started = false;
    for ch in line.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                started = true;
            }
            ch if ch.is_whitespace() && !in_quotes => {
                if started {
                    tokens.push(current.clone());
                    current.clear();
                    started = false;
                }
            }
            other => {
                current.push(other);
                started = true;
            }
        }
    }
    if started {
        tokens.push(current);
    }
    return tokens;
}

struct DeployLog {
    path: String,
    lines: Vec<String>,
    secrets: Vec<String>,
}

impl DeployLog {
    fn new(path: String, secrets: Vec<String>) -> DeployLog {
        return DeployLog {
            path,
            lines: Vec::new(),
            secrets,
        };
    }

    fn push(&mut self, line: impl Into<String>) {
        let raw = line.into();
        self.lines.push(redact_secrets(&raw, &self.secrets));
    }

    fn command(&mut self, spec: &CommandSpec) {
        self.push(format!("  {}", spec.render()));
    }

    fn render(&self) -> String {
        return format!("{}\r\n", self.lines.join("\r\n"));
    }

    fn flush(&self, backend: &mut dyn DeployBackend) -> Result<(), String> {
        return backend.write_file(&self.path, self.render().as_bytes());
    }

    fn flush_best_effort(&self, backend: &mut dyn DeployBackend) {
        let _ = backend.write_file(&self.path, self.render().as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    const PACK: &str = r#"
meta = { id = "test", title = "Test", description = "test" }

[[tweak]]
id = "off-reg"
name = "Offline reg"
group = "g"
desc = "d"
preset = "min"
stage = "offline"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Old"
regtype = "dword"
apply = 1
reset = 0

[[tweak.offline]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "New"
regtype = "dword"
apply = 2
reset = 1

[[tweak]]
id = "off-svc"
name = "Offline service"
group = "g"
desc = "d"
preset = "min"
stage = "offline"

[[tweak.action]]
type = "service"
name = "WinDefend"
apply = "disabled"
reset = "auto"

[[tweak]]
id = "off-feature"
name = "Offline feature"
group = "g"
desc = "d"
preset = "min"
stage = "offline"
oneway = true

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "FeatureHolder"
regtype = "dword"
apply = 1

[[tweak.offline]]
type = "feature"
name = "Microsoft-Windows-Subsystem-Linux"
apply = "enable"

[[tweak.offline]]
type = "capability"
name = "OpenSSH.Server~~~~0.0.1.0"
apply = "remove"

[[tweak]]
id = "boot-one"
name = "Firstboot"
group = "g"
desc = "d"
preset = "min"
stage = "firstboot"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Boot"
regtype = "dword"
apply = 1

[[tweak]]
id = "user-one"
name = "User"
group = "g"
desc = "d"
preset = "min"
stage = "user"

[[tweak.action]]
type = "registry"
path = 'HKCU\SOFTWARE\Test'
name = "User"
regtype = "dword"
apply = 1
"#;

    fn packs() -> Vec<Pack> {
        return vec![toml::from_str::<Pack>(PACK).expect("test pack parses")];
    }

    fn disk(number: u32, model: &str, bytes: u64) -> Disk {
        use crate::tui::deploy::disks::Bus;
        return Disk {
            number,
            model: model.to_owned(),
            size_bytes: bytes,
            bus: Bus::Nvme,
            removable: false,
            volumes: Vec::new(),
        };
    }

    fn plan() -> DeployPlan {
        let target = disk(1, "Test SSD", 256 * GIB);
        let layout = layout::Layout::WholeDisk;
        let partition_plan = layout::plan(target.size_bytes, &layout).unwrap();
        return DeployPlan {
            tier: InteractionTier::Auto,
            disk_number: target.number,
            disk_model: target.model.clone(),
            disk_bytes: target.size_bytes,
            layout,
            partition_plan,
            image_path: Some(PathBuf::from(r"D:\sources\install.wim")),
            edition_index: 3,
            edition_name: String::from("Windows 11 Pro"),
            tweak_ids: vec![
                String::from("off-reg"),
                String::from("boot-one"),
                String::from("off-svc"),
                String::from("user-one"),
                String::from("off-feature"),
            ],
            username: String::from("alice"),
            password: String::from("hunter2-secret"),
            wipe_choice: Some(WipeChoice::Wipe),
        };
    }

    #[derive(Default)]
    struct FakeBackend {
        calls: Vec<String>,
        files: BTreeMap<String, Vec<u8>>,
        fail_image: Option<String>,
        fail_disk: Option<String>,
        fail_uefi: Option<String>,
        scrubbed: Vec<PathBuf>,
        rebooted: bool,
        journal_tweaks: Vec<String>,
        carry_probe: Option<CarryProbe>,
        absent_sources: std::collections::BTreeSet<String>,
        robocopy_code: i32,
        winre_absent: bool,
    }

    impl FakeBackend {
        fn call(&mut self, entry: String) {
            self.calls.push(entry);
        }

        fn was_called(&self, needle: &str) -> bool {
            return self.calls.iter().any(|call| call.contains(needle));
        }

        fn file_text(&self, path: &str) -> String {
            return String::from_utf8_lossy(
                self.files.get(path).expect("file was written").as_slice(),
            )
            .into_owned();
        }
    }

    impl DeployBackend for FakeBackend {
        fn check_image(&mut self, path: &Path) -> Result<(), String> {
            self.call(format!("check_image {}", path.display()));
            if let Some(message) = &self.fail_image {
                return Err(message.clone());
            }
            return Ok(());
        }

        fn check_disk(&mut self, number: u32, model: &str, _bytes: u64) -> Result<(), String> {
            self.call(format!("check_disk {number} {model}"));
            if let Some(message) = &self.fail_disk {
                return Err(message.clone());
            }
            return Ok(());
        }

        fn check_uefi(&mut self) -> Result<(), String> {
            self.call(String::from("check_uefi"));
            if let Some(message) = &self.fail_uefi {
                return Err(message.clone());
            }
            return Ok(());
        }

        fn partition_disk(
            &mut self,
            disk: u32,
            plan: &offline::PartitionPlan,
        ) -> Result<(), String> {
            self.call(format!("partition_disk {disk} {}", plan.windows_mb));
            return Ok(());
        }

        fn apply_image(
            &mut self,
            image_file: &str,
            index: u32,
            apply_root: &str,
        ) -> Result<(), String> {
            self.call(format!("apply_image {image_file} {index} {apply_root}"));
            return Ok(());
        }

        fn apply_registry(
            &mut self,
            _image: &OfflineImage,
            actions: &[&RegistryAction],
        ) -> Result<(), String> {
            let names = actions
                .iter()
                .map(|act| act.name.clone())
                .collect::<Vec<String>>();
            self.call(format!("apply_registry {}", names.join(",")));
            return Ok(());
        }

        fn apply_services(
            &mut self,
            _image: &OfflineImage,
            actions: &[&ServiceAction],
        ) -> Result<(), String> {
            let names = actions
                .iter()
                .map(|act| act.name.clone())
                .collect::<Vec<String>>();
            self.call(format!("apply_services {}", names.join(",")));
            return Ok(());
        }

        fn apply_appx(
            &mut self,
            image: &OfflineImage,
            actions: &[&AppxAction],
        ) -> Result<Vec<String>, String> {
            let patterns = actions
                .iter()
                .map(|act| act.pattern.clone())
                .collect::<Vec<String>>();
            self.call(format!("apply_appx {}", patterns.join(",")));
            let mut rendered = Vec::new();
            for act in actions {
                let commands = offline::appx_commands(image, act, &[])?;
                rendered.extend(commands.iter().map(CommandSpec::render));
            }
            return Ok(rendered);
        }

        fn apply_feature(
            &mut self,
            _image: &OfflineImage,
            name: &str,
            op: offline::FeatureOp,
        ) -> Result<(), String> {
            self.call(format!("apply_feature {name} {op:?}"));
            return Ok(());
        }

        fn apply_capability(
            &mut self,
            _image: &OfflineImage,
            name: &str,
            op: offline::CapabilityOp,
        ) -> Result<(), String> {
            self.call(format!("apply_capability {name} {op:?}"));
            return Ok(());
        }

        fn run_offline_command(
            &mut self,
            _image: &OfflineImage,
            spec: &CommandSpec,
        ) -> Result<(), String> {
            self.call(format!("run_offline_command {}", spec.render()));
            return Ok(());
        }

        fn seed_journal(
            &mut self,
            image: &OfflineImage,
            tweaks: &[Tweak],
        ) -> Result<String, String> {
            self.journal_tweaks = tweaks.iter().map(|tweak| tweak.id.clone()).collect();
            self.call(format!("seed_journal {}", tweaks.len()));
            return Ok(image.journal_path());
        }

        fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
            self.call(format!("write_file {path}"));
            self.files.insert(path.to_owned(), data.to_vec());
            return Ok(());
        }

        fn copy_exe(&mut self, dest: &str) -> Result<(), String> {
            self.call(format!("copy_exe {dest}"));
            return Ok(());
        }

        fn install_boot_files(&mut self, windows_root: &str, esp: &str) -> Result<(), String> {
            self.call(format!("install_boot_files {windows_root} {esp}"));
            return Ok(());
        }

        fn setup_winre(
            &mut self,
            recovery_letter: &str,
            windows_root: &str,
        ) -> Result<bool, String> {
            self.call(format!("setup_winre {recovery_letter} {windows_root}"));
            return Ok(!self.winre_absent);
        }

        fn scrub_file(&mut self, path: &Path) -> Result<bool, String> {
            self.call(format!("scrub {}", path.display()));
            if !self.scrubbed.iter().any(|existing| existing == path) {
                self.scrubbed.push(path.to_path_buf());
            }
            return Ok(true);
        }

        fn reboot(&mut self) -> Result<(), String> {
            self.rebooted = true;
            self.call(String::from("reboot"));
            return Ok(());
        }

        fn run_diskpart_script(&mut self, script: &str) -> Result<(), String> {
            let lines = script.lines().collect::<Vec<&str>>();
            self.call(format!("run_diskpart_script {}", lines.join(" | ")));
            return Ok(());
        }

        fn run_extra_command(&mut self, command: &ExtraCommand) -> Result<String, String> {
            let rendered = command.render();
            self.call(format!("run_extra_command {rendered}"));
            if rendered.contains("manage-bde -status") {
                return Ok(String::from("Conversion Status: Fully Encrypted"));
            }
            return Ok(String::new());
        }

        fn run_carry_command(&mut self, command: &CarryCommand) -> Result<i32, String> {
            self.call(format!("run_carry_command {}", command.render()));
            if command.program.eq_ignore_ascii_case("robocopy") {
                return Ok(self.robocopy_code);
            }
            return Ok(0);
        }

        fn path_exists(&mut self, path: &str) -> Result<bool, String> {
            return Ok(!self.absent_sources.contains(path));
        }

        fn detect_carry(&mut self, _plan: &DeployPlan) -> Result<Option<CarryProbe>, String> {
            self.call(String::from("detect_carry"));
            return Ok(self.carry_probe.clone());
        }
    }

    fn config_text() -> String {
        return String::from(
            r#"
pc_name = "WINFORGE-PC"
locale = "en-US"
keyboard = "0409:00000409"
timezone = "UTC"
wipe = "zero-fill"
encryption = "none"

[disk]
number = 2
model = "Samsung SSD 980"

[layout]
mode = "split"
c_size_gb = 120

[edition]
index = 6
name = "Windows 11 Pro"

[credentials]
username = "kirill"
password = "secret"
"#,
        );
    }

    #[test]
    fn stage_routing_splits_offline_firstboot_and_user() {
        let ids = vec![
            String::from("user-one"),
            String::from("off-reg"),
            String::from("boot-one"),
            String::from("off-svc"),
        ];
        let staged = route_tweaks(&packs(), &ids).unwrap();
        let offline_ids = staged
            .offline
            .iter()
            .map(|tweak| tweak.id.clone())
            .collect::<Vec<String>>();
        assert_eq!(offline_ids, vec!["off-reg", "off-svc"]);
        assert_eq!(staged.firstboot, vec!["boot-one"]);
        assert_eq!(staged.user, vec!["user-one"]);
        let missing = route_tweaks(&packs(), &[String::from("nope")]).unwrap_err();
        assert!(missing.contains("nope"), "{missing}");
        return;
    }

    #[test]
    fn resolve_tweak_selection_expands_packs_and_ids_in_catalog_order() {
        use crate::deploy::config::TweakSelection;
        let selection = TweakSelection {
            packs: vec![String::from("test")],
            ids: Vec::new(),
        };
        let ids = resolve_tweak_selection(&packs(), &selection).unwrap();
        assert_eq!(
            ids,
            vec!["off-reg", "off-svc", "off-feature", "boot-one", "user-one"]
        );
        let explicit = TweakSelection {
            packs: Vec::new(),
            ids: vec![String::from("user-one"), String::from("off-reg")],
        };
        let ids = resolve_tweak_selection(&packs(), &explicit).unwrap();
        assert_eq!(ids, vec!["off-reg", "user-one"]);
        let merged = TweakSelection {
            packs: vec![String::from("test")],
            ids: vec![String::from("off-reg")],
        };
        let ids = resolve_tweak_selection(&packs(), &merged).unwrap();
        assert_eq!(ids.iter().filter(|id| *id == "off-reg").count(), 1);
        let bad_pack = TweakSelection {
            packs: vec![String::from("ghost")],
            ids: Vec::new(),
        };
        assert!(
            resolve_tweak_selection(&packs(), &bad_pack)
                .unwrap_err()
                .contains("ghost")
        );
        let bad_id = TweakSelection {
            packs: Vec::new(),
            ids: vec![String::from("nope")],
        };
        assert!(
            resolve_tweak_selection(&packs(), &bad_id)
                .unwrap_err()
                .contains("nope")
        );
        return;
    }

    #[test]
    fn untagged_tweak_routes_to_user_stage() {
        let pack = toml::from_str::<Pack>(
            r#"
meta = { id = "test", title = "Test", description = "test" }

[[tweak]]
id = "plain"
name = "Plain"
group = "g"
desc = "d"
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "A"
regtype = "dword"
apply = 1
"#,
        )
        .unwrap();
        let staged = route_tweaks(&[pack], &[String::from("plain")]).unwrap();
        assert!(staged.offline.is_empty());
        assert!(staged.firstboot.is_empty());
        assert_eq!(staged.user, vec!["plain"]);
        return;
    }

    #[test]
    fn from_config_builds_the_same_plan() {
        let config = load_config(&config_text()).unwrap();
        let disks = vec![
            disk(0, "Other", 128 * GIB),
            disk(2, "Samsung SSD 980", 500 * GIB),
        ];
        let plan = plan_from_config(
            &config,
            &disks,
            Some(PathBuf::from(r"D:\sources\install.wim")),
            vec![String::from("b"), String::from("a"), String::from("a")],
        )
        .unwrap();
        assert_eq!(plan.tier, InteractionTier::Shell);
        assert_eq!(plan.disk_number, 2);
        assert_eq!(plan.disk_model, "Samsung SSD 980");
        assert_eq!(plan.disk_bytes, 500 * GIB);
        assert_eq!(plan.edition_index, 6);
        assert_eq!(plan.edition_name, "Windows 11 Pro");
        assert_eq!(plan.username, "kirill");
        assert_eq!(plan.password, "secret");
        assert_eq!(plan.wipe_choice, Some(WipeChoice::Wipe));
        assert_eq!(plan.tweak_ids, vec!["a", "b"]);
        assert_eq!(
            plan.image_path,
            Some(PathBuf::from(r"D:\sources\install.wim"))
        );
        assert_eq!(
            plan.partition_plan.partition(Role::Windows).unwrap().size_bytes,
            120 * GIB
        );
        assert!(plan.partition_plan.partition(Role::Data).is_some());
        return;
    }

    #[test]
    fn from_config_rejects_bad_selection_and_layout() {
        let disks = vec![disk(2, "Samsung SSD 980", 500 * GIB)];
        let wrong = load_config(&config_text().replace("number = 2", "number = 7")).unwrap();
        assert!(
            plan_from_config(&wrong, &disks, None, Vec::new())
                .unwrap_err()
                .contains("no disk matches")
        );
        let bad_model = load_config(&config_text().replace("Samsung SSD 980", "Other")).unwrap();
        assert!(
            plan_from_config(&bad_model, &disks, None, Vec::new())
                .unwrap_err()
                .contains("no disk matches")
        );
        let serial = load_config(&config_text().replace("[disk]\nnumber = 2", "[disk]\nserial = \"ABC\""))
            .unwrap();
        assert!(
            plan_from_config(&serial, &disks, None, Vec::new())
                .unwrap_err()
                .contains("disk.serial")
        );
        let split_missing = load_config(&config_text().replace("c_size_gb = 120\n", "")).unwrap();
        assert!(
            plan_from_config(&split_missing, &disks, None, Vec::new())
                .unwrap_err()
                .contains("c_size_gb")
        );
        return;
    }

    #[test]
    fn synthetic_plan_runs_the_full_step_and_command_sequence() {
        let plan = plan();
        let options = DriverOptions {
            reboot: false,
            product_key: None,
            usb_answer_files: vec![PathBuf::from(r"E:\autounattend.xml")],
            ..DriverOptions::default()
        };
        let mut backend = FakeBackend::default();
        let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
        assert_eq!(
            report.offline_ids,
            vec!["off-reg", "off-svc", "off-feature"]
        );
        assert_eq!(report.firstboot_ids, vec!["boot-one"]);
        assert_eq!(report.user_ids, vec!["user-one"]);
        assert!(!report.rebooted);
        assert!(!backend.rebooted);
        assert_eq!(
            report.journal_path,
            r"W:\ProgramData\winforge\journal.json"
        );
        assert_eq!(backend.journal_tweaks, vec!["off-reg", "off-svc", "off-feature"]);
        let partition = backend
            .calls
            .iter()
            .position(|call| call.starts_with("partition_disk"))
            .expect("partition called");
        let apply = backend
            .calls
            .iter()
            .position(|call| call.starts_with("apply_image"))
            .expect("apply called");
        let boot = backend
            .calls
            .iter()
            .position(|call| call.starts_with("install_boot_files"))
            .expect("boot called");
        let scrub = backend
            .calls
            .iter()
            .position(|call| call.starts_with("scrub"))
            .expect("scrub called");
        let winre = backend
            .calls
            .iter()
            .position(|call| call.starts_with("setup_winre R W:"))
            .expect("winre called");
        assert!(partition < apply && apply < boot && boot < winre && winre < scrub);
        assert!(backend.calls[0].starts_with("check_image"));
        assert!(backend.calls[1].starts_with("check_disk"));
        assert!(backend.calls[2].starts_with("check_uefi"));
        let reg_pos = backend
            .calls
            .iter()
            .position(|call| call == "apply_registry New")
            .expect("offline registry applied");
        assert!(apply < reg_pos && reg_pos < boot);
        assert!(backend.was_called("apply_services WinDefend"));
        assert!(backend.was_called("apply_feature Microsoft-Windows-Subsystem-Linux Enable"));
        assert!(backend.was_called("apply_capability OpenSSH.Server~~~~0.0.1.0 Remove"));
        assert!(backend.was_called("seed_journal 3"));
        assert!(backend.was_called("copy_exe W:\\ProgramData\\winforge\\winforge.exe"));
        assert!(backend.was_called("apply_registry BypassTPMCheck,BypassSecureBootCheck,BypassRAMCheck,BypassStorageCheck,BypassCPUCheck"));
        let unattend = backend.file_text(r"W:\Windows\Panther\unattend.xml");
        assert!(unattend.contains("<Name>alice</Name>"));
        assert!(unattend.contains("<Key>W269N-WFGWX-YVC9B-4J6C9-T83GX</Key>"));
        assert!(unattend.contains("<ProductKey>W269N-WFGWX-YVC9B-4J6C9-T83GX</ProductKey>"));
        assert!(unattend.contains("BypassTPMCheck"));
        assert!(unattend.contains("<FirstLogonCommands>"));
        assert!(unattend.contains("&quot;C:\\ProgramData\\winforge\\winforge.exe&quot; --select user-one --apply --yes"));
        assert!(!unattend.contains("hunter2-secret"));
        let setup = backend.file_text(r"W:\Windows\Setup\Scripts\SetupComplete.cmd");
        assert!(setup.contains("--select boot-one --apply --yes"));
        assert!(setup.contains(r"C:\ProgramData\winforge\winforge.exe"));
        let log = report.log.clone();
        assert!(log.contains("dism /Apply-Image /ImageFile:D:\\sources\\install.wim /Index:3 /ApplyDir:W:\\"));
        assert!(log.contains("create partition efi size=300"));
        assert!(log.contains("bcdboot W:\\Windows /s S: /f UEFI"));
        assert!(log.contains("WinRE registered to R:\\Recovery\\WindowsRE"));
        assert!(log.contains(r"reg add HKLM\WF-SYS\ControlSet001\Services\WinDefend /v Start /t REG_DWORD /d 4 /f"));
        assert!(log.contains(r"reg add HKLM\WF-SYS\Setup\LabConfig /v BypassTPMCheck /t REG_DWORD /d 1 /f"));
        assert!(log.contains("scrub E:\\autounattend.xml: removed"));
        assert!(log.contains("step reboot skipped (disabled)"));
        assert!(!log.contains("hunter2-secret"));
        assert_eq!(backend.file_text(&report.log_path), log);
        assert!(!report.journal_path.is_empty());
        return;
    }

    #[test]
    fn winre_absent_image_skips_setup_without_aborting() {
        let plan = plan();
        let mut backend = FakeBackend {
            winre_absent: true,
            ..FakeBackend::default()
        };
        let report =
            execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap();
        assert!(backend.was_called("setup_winre R W:"));
        assert!(report.log.contains("winre.wim absent in image; WinRE setup skipped"));
        assert!(backend.was_called("scrub"));
        return;
    }

    #[test]
    fn precondition_failures_abort_before_any_wipe() {
        let plan = plan();
        let mut backend = FakeBackend {
            fail_image: Some(String::from("install image is not readable: D:\\sources\\install.wim")),
            fail_uefi: Some(String::from("UEFI boot is required; detected firmware mode BIOS")),
            ..FakeBackend::default()
        };
        let err = execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend)
            .unwrap_err();
        assert!(err.contains("nothing was wiped"), "{err}");
        assert!(err.contains("install image is not readable"), "{err}");
        assert!(err.contains("BIOS"), "{err}");
        assert!(!backend.was_called("partition_disk"));
        assert!(!backend.was_called("apply_image"));
        assert!(backend.was_called("check_image"));
        let log = backend.file_text(r"W:\ProgramData\winforge\deploy.log");
        assert!(log.contains("precheck failed"));
        assert!(log.contains("BIOS"));
        return;
    }

    #[test]
    fn preserve_wipe_choice_aborts_before_partition() {
        let mut plan = plan();
        plan.wipe_choice = Some(WipeChoice::Preserve);
        let mut backend = FakeBackend::default();
        let err = execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend)
            .unwrap_err();
        assert!(err.contains("preserve"), "{err}");
        assert!(!backend.was_called("partition_disk"));
        return;
    }

    #[test]
    fn unknown_tweak_aborts_before_partition() {
        let mut plan = plan();
        plan.tweak_ids.push(String::from("missing-tweak"));
        let mut backend = FakeBackend::default();
        let err = execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend)
            .unwrap_err();
        assert!(err.contains("missing-tweak"), "{err}");
        assert!(!backend.was_called("partition_disk"));
        return;
    }

    #[test]
    fn reboot_gate_runs_only_when_enabled() {
        let plan = plan();
        let mut backend = FakeBackend::default();
        let enabled = DriverOptions {
            reboot: true,
            ..DriverOptions::default()
        };
        let report = execute_with_packs(&plan, &packs(), &enabled, &mut backend).unwrap();
        assert!(report.rebooted);
        assert!(backend.rebooted);
        let reboot = backend
            .calls
            .iter()
            .position(|call| call == "reboot")
            .expect("reboot called");
        let final_log = backend
            .calls
            .iter()
            .rposition(|call| call == "write_file W:\\ProgramData\\winforge\\deploy.log")
            .expect("log written");
        assert!(reboot < final_log);
        assert!(report.log.contains("step reboot"));
        return;
    }

    #[test]
    fn product_key_override_wins_and_generates_from_tui_label() {
        assert_eq!(
            resolve_product_key("Windows 11 Pro", Some("AAAAA-BBBBB-CCCCC-DDDDD-EEEEE")),
            Some(String::from("AAAAA-BBBBB-CCCCC-DDDDD-EEEEE"))
        );
        assert_eq!(
            resolve_product_key("Windows 11 Pro (index 6)", None),
            Some(String::from("W269N-WFGWX-YVC9B-4J6C9-T83GX"))
        );
        assert_eq!(resolve_product_key("Unknown Edition", None), None);
        return;
    }

    #[test]
    fn override_product_key_is_redacted_from_the_log() {
        let plan = plan();
        let options = DriverOptions {
            reboot: false,
            product_key: Some(String::from("AAAAA-BBBBB-CCCCC-DDDDD-EEEEE")),
            usb_answer_files: Vec::new(),
            ..DriverOptions::default()
        };
        let mut backend = FakeBackend::default();
        let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
        assert!(!report.log.contains("AAAAA-BBBBB-CCCCC-DDDDD-EEEEE"));
        assert!(report.log.contains("product key: override"));
        let unattend = backend.file_text(r"W:\Windows\Panther\unattend.xml");
        assert!(unattend.contains("<Key>AAAAA-BBBBB-CCCCC-DDDDD-EEEEE</Key>"));
        return;
    }

    #[test]
    fn offline_actions_override_live_actions_in_the_engine_calls() {
        let plan = plan();
        let mut backend = FakeBackend::default();
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap();
        assert!(backend.was_called("apply_registry New"));
        assert!(!backend.was_called("apply_registry Old"));
        let seeds = journal_seed_tweaks(&route_tweaks(&packs(), &plan.tweak_ids).unwrap().offline);
        assert!(seeds[0].action.iter().any(|action| match action {
            Action::Registry(act) => act.name == "New",
            _ => false,
        }));
        assert_eq!(
            seeds[1].action.iter().filter(|action| matches!(action, Action::Service(_))).count(),
            1
        );
        assert!(seeds[2].action.is_empty());
        return;
    }

    #[test]
    fn appx_action_deprovisions_against_the_image() {
        let pack = toml::from_str::<Pack>(
            r#"
meta = { id = "test", title = "Test", description = "test" }

[[tweak]]
id = "off-appx"
name = "Offline appx"
group = "g"
desc = "d"
preset = "min"
stage = "offline"
oneway = true

[[tweak.action]]
type = "appx"
pattern = "Microsoft.Bing*"
apply = "both"

[[tweak.offline]]
type = "appx"
pattern = "Microsoft.SecHealthUI"
apply = "both"
"#,
        )
        .unwrap();
        let mut plan = plan();
        plan.tweak_ids = vec![String::from("off-appx")];
        let mut backend = FakeBackend::default();
        let report = execute_with_packs(&plan, &[pack], &DriverOptions::default(), &mut backend)
            .unwrap();
        assert!(backend.was_called("apply_appx Microsoft.SecHealthUI"));
        assert!(!backend.was_called("apply_appx Microsoft.Bing*"));
        assert!(report.log.contains(
            r"dism /Image:W:\ /Remove-ProvisionedAppxPackage /PackageName:Microsoft.SecHealthUI"
        ));
        return;
    }

    #[test]
    fn offline_command_actions_execute_reg_and_dism_lines() {
        let pack = toml::from_str::<Pack>(
            r#"
meta = { id = "test", title = "Test", description = "test" }

[[tweak]]
id = "off-cmd"
name = "Offline command"
group = "g"
desc = "d"
preset = "min"
stage = "offline"

[[tweak.action]]
type = "command"
apply = "echo live"
check = "exit 0"

[[tweak.offline]]
type = "command"
apply = "reg add \"HKLM\\SOFTWARE\\Test\" /v X /t REG_DWORD /d 1 /f\ndism.exe /Enable-Feature /FeatureName:X /All"
reset = "reg delete \"HKLM\\SOFTWARE\\Test\" /v X /f"
check = "reg query \"HKLM\\SOFTWARE\\Test\" /v X"
offline_safe = true
"#,
        )
        .unwrap();
        let mut plan = plan();
        plan.tweak_ids = vec![String::from("off-cmd")];
        let mut backend = FakeBackend::default();
        let report = execute_with_packs(&plan, &[pack], &DriverOptions::default(), &mut backend)
            .unwrap();
        assert!(report.log.contains(
            r"reg add HKLM\SOFTWARE\Test /v X /t REG_DWORD /d 1 /f"
        ));
        assert!(report.log.contains(
            "dism /Enable-Feature /FeatureName:X /All"
        ));
        let count = backend
            .calls
            .iter()
            .filter(|call| call.starts_with("run_offline_command"))
            .count();
        assert_eq!(count, 2);
        return;
    }

    #[test]
    fn usb_answer_candidates_derive_volume_root() {
        let candidates = usb_answer_candidates(Path::new(r"D:\sources\install.wim"));
        assert_eq!(
            candidates,
            vec![
                PathBuf::from(r"D:\autounattend.xml"),
                PathBuf::from(r"D:\AutoUnattend.xml")
            ]
        );
        assert!(usb_answer_candidates(Path::new("install.wim")).is_empty());
        return;
    }

    #[test]
    fn scrub_answer_file_overwrites_and_removes_usb_copy() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|diff| diff.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "winforge-usb-unattend-{}-{nanos}.xml",
            std::process::id()
        ));
        std::fs::write(&path, b"<unattend><Value>secret</Value></unattend>").unwrap();
        assert!(scrub_answer_file(&path).unwrap());
        assert!(!path.exists());
        assert!(!scrub_answer_file(&path).unwrap());
        return;
    }

    #[test]
    fn redact_secrets_removes_every_secret() {
        let text = redact_secrets(
            "user alice password hunter2 key AAAAA token hunter2",
            &[String::from("hunter2"), String::from("AAAAA")],
        );
        assert!(!text.contains("hunter2"));
        assert!(!text.contains("AAAAA"));
        assert!(text.contains("alice"));
        assert_eq!(text.matches("<redacted>").count(), 3);
        return;
    }

    #[test]
    fn offline_partition_plan_maps_ui_roles_to_engine_plan() {
        let target = disk(0, "Disk", 256 * GIB);
        let layout = layout::Layout::WithData {
            c_bytes: 100 * GIB,
        };
        let ui_plan = layout::plan(target.size_bytes, &layout).unwrap();
        let mapped = offline_partition_plan(&ui_plan).unwrap();
        assert_eq!(mapped.esp_mb, 300);
        assert_eq!(mapped.msr_mb, 16);
        assert_eq!(mapped.windows_mb, 100 * 1024);
        assert_eq!(mapped.recovery_mb, 1024);
        assert!(mapped.data_mb.unwrap() > 0);
        let broken = UiPartitionPlan {
            disk_bytes: target.size_bytes,
            partitions: Vec::new(),
            unallocated_bytes: 0,
        };
        assert!(offline_partition_plan(&broken).is_err());
        return;
    }

    #[test]
    fn setup_complete_receives_firstboot_ids_and_unattend_receives_user_ids() {
        let plan = plan();
        let mut backend = FakeBackend::default();
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap();
        let xml = backend.file_text(r"W:\Windows\Panther\unattend.xml");
        let setup = backend.file_text(r"W:\Windows\Setup\Scripts\SetupComplete.cmd");
        assert!(!xml.contains("boot-one"));
        assert!(!setup.contains("user-one"));
        assert!(xml.contains("--select user-one --apply --yes"));
        assert!(setup.contains("--select boot-one --apply --yes"));
        assert!(!setup.contains("user-one"));
        assert!(setup.contains(r#"del /f /q "%SystemRoot%\Panther\unattend.xml""#));
        return;
    }

    const RECOVERY_PASSWORD: &str =
        "111111-222222-333333-444444-555555-666666-777777-888888";

    fn carry_probe(
        source_root: &str,
        source_drive: &str,
        formatted: bool,
        staging: Option<StagingSpace>,
    ) -> CarryProbe {
        return CarryProbe {
            source_root: source_root.to_owned(),
            source_drive: source_drive.to_owned(),
            esp_drive: Some(String::from("S:")),
            profiles: vec![String::from("alice")],
            filtered_bytes: GIB,
            source_locked: false,
            source_on_target: true,
            source_volume_formatted: formatted,
            staging,
        };
    }

    fn call_pos(backend: &FakeBackend, needle: &str) -> usize {
        return backend
            .calls
            .iter()
            .position(|call| call.contains(needle))
            .unwrap_or_else(|| panic!("call containing '{needle}' not found in {:?}", backend.calls));
    }

    #[test]
    fn wipe_mode_follows_media_and_runs_before_partition() {
        let mut plan = plan();
        plan.disk_model = String::from("WDC HDD");
        let options = DriverOptions {
            disk_bus: Some(Bus::Sata),
            ..DriverOptions::default()
        };
        let mut backend = FakeBackend::default();
        let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
        let wipe = backend
            .calls
            .iter()
            .position(|call| {
                call == "run_diskpart_script select disk 1 | clean all | exit"
            })
            .expect("zero-fill wipe script called");
        let partition = call_pos(&backend, "partition_disk 1");
        assert!(wipe < partition);
        assert!(report.log.contains("step wipe disk 1 (ZeroFill)"));
        let mut quick_plan = plan.clone();
        quick_plan.disk_model = String::from("Generic Disk");
        let mut quick_backend = FakeBackend::default();
        execute_with_packs(&quick_plan, &packs(), &DriverOptions::default(), &mut quick_backend)
            .unwrap();
        let quick = quick_backend
            .calls
            .iter()
            .position(|call| call == "run_diskpart_script select disk 1 | clean | exit")
            .expect("quick wipe script called");
        let quick_partition = call_pos(&quick_backend, "partition_disk 1");
        assert!(quick < quick_partition);
        return;
    }

    #[test]
    fn crypto_erase_runs_prep_encrypt_poll_and_final_clean_before_partition() {
        let plan = plan();
        let options = DriverOptions {
            disk_bus: Some(Bus::Nvme),
            throwaway_recovery_password: Some(String::from(RECOVERY_PASSWORD)),
            ..DriverOptions::default()
        };
        let mut backend = FakeBackend::default();
        let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
        let prep = backend
            .calls
            .iter()
            .position(|call| {
                call.starts_with("run_diskpart_script") && call.contains("WINFORGE_WIPE")
            })
            .expect("crypto-erase prep diskpart");
        let encrypt = backend
            .calls
            .iter()
            .position(|call| {
                call.contains("run_extra_command manage-bde -on T:")
                    && call.contains("-recoverypassword")
            })
            .expect("crypto-erase encrypt command");
        let status = backend
            .calls
            .iter()
            .position(|call| call.contains("run_extra_command manage-bde -status T:"))
            .expect("crypto-erase status poll");
        let finish = backend
            .calls
            .iter()
            .position(|call| call == "run_diskpart_script select disk 1 | clean | exit")
            .expect("crypto-erase final clean");
        let partition = call_pos(&backend, "partition_disk 1");
        assert!(prep < encrypt && encrypt < status && status < finish && finish < partition);
        assert!(report.log.contains("step wipe disk 1 (CryptoErase)"));
        assert!(!report.log.contains(RECOVERY_PASSWORD));
        assert!(report.log.contains("<redacted>"));
        assert!(!backend.file_text(&report.log_path).contains(RECOVERY_PASSWORD));
        return;
    }

    #[test]
    fn bitlocker_validation_and_mandatory_export_abort_before_wipe() {
        let plan = plan();
        let options = DriverOptions {
            encryption: EncryptionMode::BitLocker,
            ..DriverOptions::default()
        };
        let mut backend = FakeBackend::default();
        let err = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap_err();
        assert!(err.contains("recovery key export is mandatory"), "{err}");
        assert!(!backend.was_called("run_diskpart_script"));
        assert!(!backend.was_called("partition_disk"));
        assert!(!backend.was_called("apply_image"));
        let bad_pin = DriverOptions {
            encryption: EncryptionMode::BitLocker,
            bitlocker_export: RecoveryKeyExport::usb_file(r"E:\recovery.txt"),
            bitlocker_pin: Some(String::from("abc")),
            ..DriverOptions::default()
        };
        let mut pin_backend = FakeBackend::default();
        let err = execute_with_packs(&plan, &packs(), &bad_pin, &mut pin_backend).unwrap_err();
        assert!(err.contains("PIN"), "{err}");
        assert!(!pin_backend.was_called("partition_disk"));
        return;
    }

    #[test]
    fn bitlocker_plan_writes_firstboot_and_preprovisions_after_boot_before_reboot() {
        let plan = plan();
        let options = DriverOptions {
            reboot: true,
            encryption: EncryptionMode::BitLocker,
            bitlocker_export: RecoveryKeyExport::usb_file(r"E:\winforge-bitlocker-recovery.txt"),
            bitlocker_pin: Some(String::from("123456")),
            ..DriverOptions::default()
        };
        let mut backend = FakeBackend::default();
        let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
        let setup = backend.file_text(r"W:\Windows\Setup\Scripts\SetupComplete.cmd");
        assert!(setup.contains("manage-bde -protectors -add C: -rp -tpmandpin 123456"));
        assert!(setup.contains(
            r#"manage-bde -protectors -get C: -Type RecoveryPassword > "E:\winforge-bitlocker-recovery.txt" 2>&1"#
        ));
        assert!(setup.contains("manage-bde -protectors -enable C:"));
        assert!(setup.contains("manage-bde -status C: -protectionaserrorlevel"));
        let boot = call_pos(&backend, "install_boot_files");
        let preprovision = call_pos(
            &backend,
            "run_extra_command manage-bde -on W: -usedspaceonly -skiphardwaretest",
        );
        let reboot = call_pos(&backend, "reboot");
        assert!(boot < preprovision && preprovision < reboot);
        assert!(!report.log.contains("123456"));
        assert!(report.log.contains("<redacted>"));
        return;
    }

    #[test]
    fn preseed_merges_specialize_components_and_appends_firstboot_lines() {
        let config = load_config(
            r#"
pc_name = "WINFORGE-PC"
locale = "en-US"
keyboard = "0409:00000409"
timezone = "UTC"
wipe = "quick"

[disk]
number = 2
model = "Samsung SSD 980"

[layout]
mode = "whole"

[edition]
index = 6
name = "Windows 11 Pro"

[credentials]
username = "kirill"
password = "secret"

[wifi]
ssid = "HomeNet"
password = "wifi-secret"
"#,
        )
        .unwrap();
        let preseed = crate::deploy::extras::preseed_plan(&config).unwrap();
        let plan = plan();
        let options = DriverOptions {
            wipe_mode: Some(WipeMode::Quick),
            preseed: Some(preseed),
            ..DriverOptions::default()
        };
        let mut backend = FakeBackend::default();
        let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
        let xml = backend.file_text(r"W:\Windows\Panther\unattend.xml");
        let specialize_start = xml.find("<settings pass=\"specialize\">").expect("specialize pass");
        let specialize_tail = &xml[specialize_start..];
        let specialize_end = specialize_tail.find("  </settings>").expect("specialize close");
        let specialize = &specialize_tail[..specialize_end];
        assert!(specialize.contains("<ProductKey>W269N-WFGWX-YVC9B-4J6C9-T83GX</ProductKey>"));
        assert!(specialize.contains("<ComputerName>WINFORGE-PC</ComputerName>"));
        assert_eq!(
            specialize.matches("<component name=\"Microsoft-Windows-Shell-Setup\"").count(),
            1
        );
        assert!(specialize.contains("<component name=\"Microsoft-Windows-International-Core\""));
        assert!(specialize.contains("<InputLocale>0409:00000409</InputLocale>"));
        assert!(specialize.contains("<SystemLocale>en-US</SystemLocale>"));
        let oobe_start = xml.find("<settings pass=\"oobeSystem\">").expect("oobeSystem pass");
        let oobe_tail = &xml[oobe_start..];
        let oobe_end = oobe_tail.find("  </settings>").expect("oobeSystem close");
        let oobe = &oobe_tail[..oobe_end];
        assert!(oobe.contains("<component name=\"Microsoft-Windows-International-Core\""));
        assert!(oobe.contains("<InputLocale>0409:00000409</InputLocale>"));
        assert!(oobe.contains("<UserLocale>en-US</UserLocale>"));
        assert!(oobe.contains("<component name=\"Microsoft-Windows-Shell-Setup\""));
        assert_eq!(
            xml.matches("<ComputerName>WINFORGE-PC</ComputerName>").count(),
            1
        );
        let wifi = backend.file_text(r"W:\ProgramData\winforge\wifi.xml");
        assert!(wifi.contains("<name>HomeNet</name>"));
        let setup = backend.file_text(r"W:\Windows\Setup\Scripts\SetupComplete.cmd");
        let tz = setup.find(r#"tzutil /s "UTC""#).expect("timezone line");
        let add = setup
            .find("netsh wlan add profile filename=C:\\ProgramData\\winforge\\wifi.xml user=all")
            .expect("wifi add line");
        let connect = setup
            .find("netsh wlan connect name=HomeNet")
            .expect("wifi connect line");
        let scrub = setup
            .find(r#"del /f /q "%SystemRoot%\Panther\unattend.xml""#)
            .expect("scrub line");
        assert!(tz < scrub && add < scrub && connect < scrub);
        assert!(!report.log.contains("wifi-secret"));
        return;
    }

    #[test]
    fn preseed_creates_specialize_block_without_product_key() {
        let mut plan = plan();
        plan.edition_name = String::from("Unknown Edition");
        let config = load_config(
            r#"
pc_name = "PC-01"
locale = "de-DE"

[disk]
number = 2

[layout]
mode = "whole"

[edition]
index = 1

[credentials]
username = "kirill"
password = "secret"
"#,
        )
        .unwrap();
        let preseed = crate::deploy::extras::preseed_plan(&config).unwrap();
        let options = DriverOptions {
            wipe_mode: Some(WipeMode::Quick),
            preseed: Some(preseed),
            ..DriverOptions::default()
        };
        let mut backend = FakeBackend::default();
        execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
        let xml = backend.file_text(r"W:\Windows\Panther\unattend.xml");
        assert!(!xml.contains("<ProductKey>"));
        assert!(xml.contains("<settings pass=\"specialize\">"));
        assert!(xml.contains("<ComputerName>PC-01</ComputerName>"));
        assert!(xml.contains("<component name=\"Microsoft-Windows-International-Core\""));
        assert!(xml.contains("<UILanguage>de-DE</UILanguage>"));
        return;
    }

    #[test]
    fn driver_injection_runs_after_apply_before_answer_files() {
        let plan = plan();
        let options = DriverOptions {
            wipe_mode: Some(WipeMode::Quick),
            driver_paths: vec![
                String::from(r"E:\drivers\storage"),
                String::from(r"E:\drivers\net\foo.inf"),
            ],
            ..DriverOptions::default()
        };
        let mut backend = FakeBackend::default();
        execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
        let apply = call_pos(&backend, "apply_image");
        let storage = call_pos(
            &backend,
            r"run_extra_command dism /Image:W:\ /Add-Driver /Driver:E:\drivers\storage /Recurse",
        );
        let inf = call_pos(
            &backend,
            r"run_extra_command dism /Image:W:\ /Add-Driver /Driver:E:\drivers\net\foo.inf",
        );
        let answer = call_pos(&backend, "write_file W:\\Windows\\Panther\\unattend.xml");
        let boot = call_pos(&backend, "install_boot_files");
        assert!(apply < storage && storage < inf && inf < answer && answer < boot);
        let mut bad = FakeBackend::default();
        let err = execute_with_packs(
            &plan,
            &packs(),
            &DriverOptions {
                driver_paths: vec![String::new()],
                ..DriverOptions::default()
            },
            &mut bad,
        )
        .unwrap_err();
        assert!(err.contains("driver path"), "{err}");
        assert!(!bad.was_called("partition_disk"));
        return;
    }

    #[test]
    fn carry_keep_partition_moves_prunes_before_apply_without_cleaning_source() {
        let mut plan = plan();
        plan.wipe_choice = Some(WipeChoice::Preserve);
        let mut backend = FakeBackend {
            carry_probe: Some(carry_probe(r"W:\", "W:", false, None)),
            ..FakeBackend::default()
        };
        let options = DriverOptions::default();
        let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
        assert!(!backend.was_called("partition_disk"));
        let keep = backend
            .calls
            .iter()
            .position(|call| call == "run_diskpart_script select disk 1 | exit")
            .expect("keep-partition diskpart path");
        for call in &backend.calls {
            if call.starts_with("run_diskpart_script") {
                assert!(!call.contains("clean"), "{call}");
                assert!(!call.contains("format"), "{call}");
            }
        }
        let pre = call_pos(
            &backend,
            r"run_carry_command cmd /c if exist W:\Windows.old rd /s /q W:\Windows.old",
        );
        let first_move = call_pos(&backend, "run_carry_command robocopy W:\\Users\\alice\\");
        let last_move = backend
            .calls
            .iter()
            .rposition(|call| call.contains("run_carry_command robocopy") && call.contains("/MOVE"))
            .expect("move job");
        let prune = call_pos(
            &backend,
            r"run_carry_command cmd /c if exist W:\Windows rd /s /q W:\Windows",
        );
        let apply = call_pos(&backend, "apply_image D:\\sources\\install.wim 3 W:\\");
        assert!(keep < pre && pre < first_move && first_move <= last_move);
        assert!(last_move < prune && prune < apply);
        let setup = backend.file_text(r"W:\Windows\Setup\Scripts\SetupComplete.cmd");
        assert!(!setup.contains("takeown"));
        assert!(!setup.contains("icacls"));
        assert!(!report.log.contains("step wipe disk"));
        return;
    }

    #[test]
    fn carry_reown_is_opt_in_and_default_off() {
        let mut plan = plan();
        plan.wipe_choice = Some(WipeChoice::Preserve);
        let options = DriverOptions {
            carry_reown: true,
            ..DriverOptions::default()
        };
        let mut backend = FakeBackend {
            carry_probe: Some(carry_probe(r"W:\", "W:", false, None)),
            ..FakeBackend::default()
        };
        execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
        let setup = backend.file_text(r"W:\Windows\Setup\Scripts\SetupComplete.cmd");
        assert!(setup.contains(r"takeown /f C:\Windows.old /r /d y /a"));
        assert!(setup.contains(r"icacls C:\Windows.old /setowner alice /t /c /q"));
        assert!(setup.contains(r"icacls C:\Windows.old /grant alice:(OI)(CI)F /t /c /q"));
        let mut default_backend = FakeBackend {
            carry_probe: Some(carry_probe(r"W:\", "W:", false, None)),
            ..FakeBackend::default()
        };
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut default_backend)
            .unwrap();
        let default_setup = default_backend.file_text(r"W:\Windows\Setup\Scripts\SetupComplete.cmd");
        assert!(!default_setup.contains("takeown"));
        return;
    }

    #[test]
    fn carry_format_stage_restore_unlocks_stages_partitions_applies_then_restores() {
        let mut plan = plan();
        plan.wipe_choice = Some(WipeChoice::Preserve);
        let mut probe = carry_probe(
            r"C:\",
            "C:",
            true,
            Some(StagingSpace {
                volume: String::from("D:"),
                free_bytes: 100 * GIB,
                formatted_by_layout: false,
            }),
        );
        probe.source_locked = true;
        let mut backend = FakeBackend {
            carry_probe: Some(probe),
            ..FakeBackend::default()
        };
        let options = DriverOptions {
            carry_unlock: Some(BitLockerKey::RecoveryPassword(String::from(
                RECOVERY_PASSWORD,
            ))),
            ..DriverOptions::default()
        };
        let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
        let unlock = call_pos(
            &backend,
            "run_carry_command manage-bde -unlock C: -recoverypassword",
        );
        let pre = call_pos(
            &backend,
            r"run_carry_command cmd /c if exist D:\winforge-carry rd /s /q D:\winforge-carry",
        );
        let stage = call_pos(
            &backend,
            "run_carry_command robocopy C:\\Users\\alice\\Desktop D:\\winforge-carry\\Users\\alice\\Desktop",
        );
        let partition = call_pos(&backend, "partition_disk 1");
        let apply = call_pos(&backend, "apply_image D:\\sources\\install.wim 3 W:\\");
        let restore = call_pos(
            &backend,
            "run_carry_command robocopy D:\\winforge-carry\\Users\\alice\\Desktop W:\\Windows.old\\Users\\alice\\Desktop",
        );
        let post = backend.calls.iter().rposition(|call| {
            call.starts_with("run_carry_command cmd /c if exist D:\\winforge-carry rd /s /q")
        }).expect("post cleanup");
        let boot = call_pos(&backend, "install_boot_files");
        assert!(unlock < pre && pre < stage && stage < partition);
        assert!(partition < apply && apply < restore && restore < post && post < boot);
        let stage_call = &backend.calls[stage];
        assert!(!stage_call.contains("/MOVE"), "{stage_call}");
        let restore_call = &backend.calls[restore];
        assert!(restore_call.contains("/MOVE"), "{restore_call}");
        assert!(!report.log.contains(RECOVERY_PASSWORD));
        assert!(report.log.contains("<redacted>"));
        return;
    }

    #[test]
    fn carry_locked_source_without_key_fails_before_any_wipe() {
        let mut plan = plan();
        plan.wipe_choice = Some(WipeChoice::Preserve);
        let mut probe = carry_probe(r"C:\", "C:", false, None);
        probe.source_locked = true;
        let mut backend = FakeBackend {
            carry_probe: Some(probe),
            ..FakeBackend::default()
        };
        let err = execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend)
            .unwrap_err();
        assert!(err.contains("BitLocker"), "{err}");
        assert!(!backend.was_called("run_carry_command"));
        assert!(!backend.was_called("partition_disk"));
        assert!(!backend.was_called("apply_image"));
        return;
    }

    #[test]
    fn carry_missing_profile_and_robocopy_failure_are_errors() {
        let mut plan = plan();
        plan.wipe_choice = Some(WipeChoice::Preserve);
        let mut empty = FakeBackend {
            carry_probe: Some(CarryProbe {
                profiles: Vec::new(),
                ..carry_probe(r"W:\", "W:", false, None)
            }),
            ..FakeBackend::default()
        };
        let err = execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut empty)
            .unwrap_err();
        assert!(err.contains("no profiles"), "{err}");
        assert!(!empty.was_called("partition_disk"));
        let mut failing = FakeBackend {
            carry_probe: Some(carry_probe(r"W:\", "W:", false, None)),
            robocopy_code: 8,
            ..FakeBackend::default()
        };
        let err = execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut failing)
            .unwrap_err();
        assert!(err.contains("robocopy failed with exit code 8"), "{err}");
        assert!(!failing.was_called("apply_image"));
        let mut absent = FakeBackend {
            carry_probe: Some(carry_probe(r"W:\", "W:", false, None)),
            ..FakeBackend::default()
        };
        absent
            .absent_sources
            .insert(String::from(r"W:\Users\alice\Saved Games"));
        let report =
            execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut absent).unwrap();
        assert!(report.log.contains(r"source absent, skipped: W:\Users\alice\Saved Games"));
        assert!(!absent.was_called("robocopy W:\\Users\\alice\\Saved Games"));
        return;
    }

    #[test]
    fn options_from_config_threads_preseed_wipe_encryption_and_bus() {
        let config = load_config(
            r#"
pc_name = "WINFORGE-PC"
locale = "en-US"
keyboard = "0409:00000409"
timezone = "UTC"
wipe = "zero-fill"
encryption = "bitlocker"

[disk]
number = 2

[layout]
mode = "whole"

[edition]
index = 6
name = "Windows 11 Pro"

[credentials]
username = "kirill"
password = "secret"

[wifi]
ssid = "HomeNet"
password = "wifi-secret"
"#,
        )
        .unwrap();
        let disks = vec![disk(2, "Samsung SSD 980", 500 * GIB)];
        let options = options_from_config(&config, &disks).unwrap();
        assert_eq!(options.wipe_mode, Some(WipeMode::ZeroFill));
        assert_eq!(options.encryption, EncryptionMode::BitLocker);
        assert_eq!(options.disk_bus, Some(Bus::Nvme));
        let preseed = options.preseed.expect("preseed threaded");
        assert_eq!(preseed.secrets, vec!["wifi-secret"]);
        assert!(!preseed.answer_components.is_empty());
        assert!(!preseed.files.is_empty());
        return;
    }

}

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::action::Which;
use crate::deploy::config::{DeployConfig, LayoutMode};
use crate::offline::{self, CommandSpec, OfflineHive, OfflineImage, Tool};
use crate::schema::{
    Action, AppxAction, CapabilityOp as SchemaCapabilityOp, FeatureOp as SchemaFeatureOp,
    OfflineAction, Pack, RegType, RegistryAction, RegistryValue, ServiceAction, Stage, Tweak,
    Value,
};
use crate::tui::deploy::detect::FirmwareMode;
use crate::tui::deploy::detect_environment;
use crate::tui::deploy::disks::{Disk, DiskSource, SystemDisks};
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
}

impl Default for DriverOptions {
    fn default() -> DriverOptions {
        return DriverOptions {
            reboot: false,
            product_key: None,
            usb_answer_files: Vec::new(),
        };
    }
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
    fn scrub_file(&mut self, path: &Path) -> Result<bool, String>;
    fn reboot(&mut self) -> Result<(), String>;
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
    let mut secrets = vec![plan.password.clone()];
    if let Some(key) = options.product_key.as_deref().map(str::trim)
        && !key.is_empty()
    {
        secrets.push(key.to_owned());
    }
    let log_path = format!("{IMAGE_ROOT}{LOG_RELATIVE}");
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
    let mut failures: Vec<String> = Vec::new();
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
    if matches!(plan.wipe_choice, Some(WipeChoice::Preserve)) {
        failures.push(String::from(
            "preserve/carry-over wipe choice is not supported by this deploy driver yet",
        ));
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
        if let Err(err) = offline::apply_image_command(&image_file, plan.edition_index, IMAGE_ROOT) {
            failures.push(err);
        }
    }
    if let Err(err) = offline::bcdboot_command(WINDOWS_VOLUME, ESP_VOLUME) {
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
    log.push(format!("step partition disk {}: plan {:?}", plan.disk_number, offline_plan));
    let diskpart = offline::diskpart_script(plan.disk_number, &offline_plan);
    for line in diskpart.lines() {
        log.push(format!("  diskpart> {line}"));
    }
    if let Err(err) = backend.partition_disk(plan.disk_number, &offline_plan) {
        return Err(step_error(&mut log, backend, "partition failed", err));
    }
    log.flush_best_effort(backend);
    let apply_command = match offline::apply_image_command(&image_file, plan.edition_index, IMAGE_ROOT) {
        Ok(command) => command,
        Err(err) => return Err(step_error(&mut log, backend, "apply image command failed", err)),
    };
    log.push(format!("step apply image: {}", apply_command.render()));
    if let Err(err) = backend.apply_image(&image_file, plan.edition_index, IMAGE_ROOT) {
        return Err(step_error(&mut log, backend, "apply image failed", err));
    }
    log.flush_best_effort(backend);
    let image = match OfflineImage::new(IMAGE_ROOT) {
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
    let xml = unattend::autounattend_xml(
        &plan.username,
        &plan.password,
        key.as_deref(),
        false,
        true,
        None,
        &logon_commands,
    );
    let unattend_path = format!("{IMAGE_ROOT}{UNATTEND_RELATIVE}");
    if let Err(err) = backend.write_file(&unattend_path, xml.as_bytes()) {
        return Err(step_error(&mut log, backend, "write unattend failed", err));
    }
    log.push(format!(
        "  wrote {unattend_path} ({} bytes)",
        xml.len()
    ));
    let setup_script = unattend::setup_complete_cmd(&staged.firstboot, EXE_DEST, EXE_DEST);
    let setup_path = format!("{IMAGE_ROOT}{SETUP_COMPLETE_RELATIVE}");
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
    let exe_path = format!("{IMAGE_ROOT}{EXE_RELATIVE}");
    if let Err(err) = backend.copy_exe(&exe_path) {
        return Err(step_error(&mut log, backend, "copy winforge exe failed", err));
    }
    log.push(format!("  copied winforge.exe to {exe_path}"));
    log.push(String::from("  offline LabConfig injection"));
    if let Err(err) = apply_labconfig(&image, backend, &mut log) {
        return Err(step_error(&mut log, backend, "LabConfig injection failed", err));
    }
    log.flush_best_effort(backend);
    let boot_command = match offline::bcdboot_command(WINDOWS_VOLUME, ESP_VOLUME) {
        Ok(command) => command,
        Err(err) => return Err(step_error(&mut log, backend, "bcdboot command failed", err)),
    };
    log.push(format!("step install boot files: {}", boot_command.render()));
    if let Err(err) = backend.install_boot_files(WINDOWS_VOLUME, ESP_VOLUME) {
        return Err(step_error(&mut log, backend, "install boot files failed", err));
    }
    log.flush_best_effort(backend);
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
        assert!(partition < apply && apply < boot && boot < scrub);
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
}

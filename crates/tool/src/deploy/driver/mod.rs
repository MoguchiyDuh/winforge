#[cfg(test)]
mod tests;

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::deploy::backend::{DeployBackend, RealBackend};
use crate::deploy::carry::BitLockerKey;
use crate::deploy::config::{EncryptionMode, WipeMode};
use crate::deploy::disks::Bus;
use crate::deploy::extras::{PreseedPlan, RecoveryKeyExport};
use crate::deploy::layout::{MIB, PartitionPlan as UiPartitionPlan, Role};
use crate::deploy::letters::{allocate_runtime_letters, volume_root};
use crate::deploy::plan::DeployPlan;
use crate::deploy::preflight::{drop_bitlocker_without_tpm, preflight};
use crate::deploy::run::{Run, RunLog};
use crate::deploy::steps::{label, plan_steps, run_step};
use crate::offline;
use crate::schema::Pack;

pub const EXE_DEST: &str = r"%ProgramData%\winforge\winforge.exe";

pub(super) const LOG_RELATIVE: &str = r"ProgramData\winforge\logs\winforge.log";
pub(super) const UNATTEND_RELATIVE: &str = r"Windows\Panther\unattend.xml";
pub(super) const EXE_RELATIVE: &str = r"ProgramData\winforge\winforge.exe";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverOptions {
    pub reboot: bool,
    pub usb_answer_files: Vec<PathBuf>,
    pub wipe_mode: Option<WipeMode>,
    pub encryption: EncryptionMode,
    pub bitlocker_export: RecoveryKeyExport,
    pub bitlocker_pin: Option<String>,
    pub driver_paths: Vec<String>,
    pub preseed: Option<PreseedPlan>,
    pub disk_bus: Option<Bus>,
    pub carry_unlock: Option<BitLockerKey>,
}

impl Default for DriverOptions {
    fn default() -> DriverOptions {
        return DriverOptions {
            reboot: false,
            usb_answer_files: Vec::new(),
            wipe_mode: None,
            encryption: EncryptionMode::Auto,
            bitlocker_export: RecoveryKeyExport::default(),
            bitlocker_pin: None,
            driver_paths: Vec::new(),
            preseed: None,
            disk_bus: None,
            carry_unlock: None,
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployReport {
    pub offline_ids: Vec<String>,
    pub logon_ids: Vec<String>,
    pub journal_path: String,
    pub log_path: String,
    pub log: String,
    pub rebooted: bool,
}

pub fn offline_partition_plan(plan: &UiPartitionPlan) -> Result<offline::PartitionPlan, String> {
    let esp_mb = bytes_to_mb(
        role_bytes(plan, Role::EfiSystem, "EFI system")?,
        "EFI system",
    )?;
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
        return Err(format!(
            "The partition plan is missing the {label} partition."
        ));
    };
    return Ok(part.size_bytes);
}

fn bytes_to_mb(bytes: u64, label: &str) -> Result<u64, String> {
    if bytes == 0 || !bytes.is_multiple_of(MIB) {
        return Err(format!(
            "The {label} partition size {bytes} bytes isn't a positive multiple of 1 MiB."
        ));
    }
    return Ok(bytes / MIB);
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

pub(super) fn effective_wipe_mode(plan: &DeployPlan, options: &DriverOptions) -> WipeMode {
    return options.wipe_mode.or(plan.wipe_mode).unwrap_or_default();
}

pub fn wipe_mode_summary(mode: WipeMode) -> &'static str {
    return match mode {
        WipeMode::Fast => {
            "Clears the partition table and disk signatures. Old data may still be recoverable; don't use this to dispose of a disk."
        }
        WipeMode::Secure => {
            "Uses the drive's own erase command, or writes zeros to every sector if it has none."
        }
    };
}

pub fn required_deploy_tools(encryption: EncryptionMode) -> Vec<&'static str> {
    let mut tools = vec!["diskpart", "bcdboot", "dism", "bcdedit"];
    if encryption == EncryptionMode::BitLocker {
        tools.push("manage-bde");
    }
    return tools;
}

pub fn winpe_bitlocker_components() -> [&'static str; 2] {
    return ["WinPE-WMI", "WinPE-SecureStartup"];
}

pub(super) fn manage_bde_missing_message(err: &str) -> String {
    let components = winpe_bitlocker_components();
    return format!(
        "{err} In WinPE, add the optional component {} first, then {}.",
        components[0], components[1]
    );
}

pub(super) fn emit_progress(line: &str) {
    println!("winforge: {}", crate::sys::redact(line));
    let _ = io::stdout().flush();
    return;
}

pub(super) fn emit_percent(percent: u8) {
    let filled = usize::from(percent) / 4;
    print!("\r  [{:<25}] {percent:>3}%", "=".repeat(filled));
    let _ = io::stdout().flush();
    return;
}

pub(super) fn clear_percent() {
    print!("\r{:<40}\r", "");
    let _ = io::stdout().flush();
    return;
}

pub(crate) fn execute(
    plan: &DeployPlan,
    options: &DriverOptions,
    backend: &mut dyn DeployBackend,
) -> Result<DeployReport, String> {
    let packs = crate::catalog::all_packs();
    return execute_with_packs(plan, &packs, options, backend);
}

pub(crate) fn execute_with_packs(
    plan: &DeployPlan,
    packs: &[Pack],
    options: &DriverOptions,
    backend: &mut dyn DeployBackend,
) -> Result<DeployReport, String> {
    let preseed = options.preseed.clone();
    let mut secrets = vec![plan.password.clone()];
    if let Some(preseed) = &preseed {
        secrets.extend(preseed.secrets.iter().cloned());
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
    crate::sys::register_secrets(secrets.iter().map(String::as_str));
    let need_data = plan.partition_plan.partition(Role::Data).is_some();
    let apply_root = allocate_runtime_letters(need_data)
        .map(|letters| volume_root(letters.windows))
        .unwrap_or_default();
    let log = RunLog::new(format!("{apply_root}{LOG_RELATIVE}"));
    let mut run = Run::new(backend, log);
    run.log.info(format!(
        "Starting Windows install: disk {} '{}' ({} bytes), edition {} '{}', image {}",
        plan.disk_number,
        plan.disk_model,
        plan.disk_bytes,
        plan.edition_index,
        plan.edition_name,
        plan.image_path
            .as_ref()
            .map_or_else(|| String::from("none"), |path| path.display().to_string())
    ));
    let options = &*drop_bitlocker_without_tpm(options, &mut run);
    let prepared = preflight(plan, packs, options, &mut run)?;
    let steps = plan_steps(&prepared, options);
    let total = steps.len();
    let mut journal_path = String::new();
    for (index, step) in steps.iter().enumerate() {
        let text = label(step, plan, &prepared);
        run.progress(index + 1, total, &text);
        let prefix = format!("[{}/{total}]", index + 1);
        match run_step(step, plan, options, &prepared, &mut run, &prefix) {
            Ok(output) => {
                if let Some(path) = output.journal_path {
                    journal_path = path;
                }
            }
            Err(err) => return Err(run.fail(err.context, &err.detail)),
        }
    }
    let rebooted = options.reboot;
    if rebooted {
        run.log.command_text(&format!(
            "bcdedit {}",
            crate::unattend::BOOT_WINDOWS_NEXT_ARGS.join(" ")
        ));
        if let Err(err) = run.backend.boot_windows_next() {
            run.log.warn(format!(
                "Couldn't make the PC start Windows next: {err}. If it starts from the USB stick again, unplug the stick and restart."
            ));
        }
    }
    run.log.info(String::from("Install complete."));
    run.log.flush(run.backend);
    if rebooted && let Err(err) = run.backend.reboot() {
        return Err(run.fail("Couldn't restart the PC", &err));
    }
    let rendered = run.log.render();
    let final_log_path = run.log.path();
    return Ok(DeployReport {
        offline_ids: prepared
            .staged
            .offline
            .iter()
            .map(|tweak| tweak.id.clone())
            .collect::<Vec<String>>(),
        logon_ids: prepared.staged.logon.clone(),
        journal_path,
        log_path: final_log_path,
        log: rendered,
        rebooted,
    });
}

pub fn run(plan: &DeployPlan, options: &DriverOptions) -> Result<DeployReport, String> {
    return execute(plan, options, &mut RealBackend);
}

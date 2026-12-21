use std::fs;
use std::path::Path;
use std::time::Duration;

use crate::deploy::backend::DeployBackend;
use crate::deploy::carry::{
    BitLockerKey, CarryCommand, CarryFilter, CarryPlan, CarryPlanRequest, CarryRoots, Mechanism,
    MechanismInputs, RobocopyJob, StagingSpace, build_plan, decide_mechanism,
    require_source_unlocked,
};
use crate::deploy::disks::{Disk, DiskSource, SystemDisks, volume_identity};
use crate::deploy::driver::DriverOptions;
use crate::deploy::run::RunLog;
use crate::deploy::extras::{
    ExtraCommand, ExtraTool, RecoveryKeyExport, UnlockCredential, unlock_old_disk,
};
use crate::deploy::letters::{join_drive_root, normalize_root};
use crate::deploy::plan::DeployPlan;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarryProbe {
    pub(super) source_root: String,
    pub(super) source_drive: String,
    pub(super) esp_drive: Option<String>,
    pub(super) profiles: Vec<String>,
    pub(super) filtered_bytes: u64,
    pub(super) source_locked: bool,
    pub(super) source_on_target: bool,
    pub(super) source_volume_formatted: bool,
    pub(super) staging: Option<StagingSpace>,
}

pub(super) struct ResolvedCarry {
    pub(super) plan: CarryPlan,
    pub(super) source_root: String,
    pub(super) esp_drive: Option<String>,
}

pub(super) fn keep_partition_diskpart_script(disk: u32) -> String {
    return format!("select disk {disk}\r\nexit\r\n");
}

pub(super) fn resolve_carry(
    plan: &DeployPlan,
    options: &DriverOptions,
    probe: &CarryProbe,
    apply_root: &str,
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
        Mechanism::FormatStageRestore => join_drive_root(apply_root, "Windows.old"),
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
            booted_windows_old_root: String::from(r"%SystemDrive%\Windows.old"),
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
        esp_drive: probe.esp_drive.clone(),
    });
}

pub(super) fn export_with_volume_identity(export: &RecoveryKeyExport) -> RecoveryKeyExport {
    let mut export = export.clone();
    if export.file_path.is_none()
        || (export.volume_guid.is_some() && export.volume_label.is_some())
    {
        return export;
    }
    let Some(root) = usb_root_for_running_exe() else {
        return export;
    };
    let (guid, label) = volume_identity(&root);
    if export.volume_guid.is_none() {
        export.volume_guid = guid;
    }
    if export.volume_label.is_none() {
        export.volume_label = label;
    }
    return export;
}

fn usb_root_for_running_exe() -> Option<String> {
    let exe = crate::deploy::backend::running_exe().ok()?;
    if let Some(root) = root_from_stick_exe(&exe) {
        return Some(root);
    }
    if crate::deploy::backend::is_winpe() {
        for letter in b'C'..=b'Z' {
            let root = format!("{}:\\", letter as char);
            let marker = Path::new(&root).join(r"ventoy\winforge\winforge.exe");
            if marker.is_file() {
                return Some(root);
            }
        }
    }
    return volume_root_from_path(&exe);
}

fn root_from_stick_exe(exe: &Path) -> Option<String> {
    let winforge = exe.parent()?;
    let ventoy = winforge.parent()?;
    let root = ventoy.parent()?;
    if !winforge
        .file_name()?
        .to_string_lossy()
        .eq_ignore_ascii_case("winforge")
    {
        return None;
    }
    if !ventoy
        .file_name()?
        .to_string_lossy()
        .eq_ignore_ascii_case("ventoy")
    {
        return None;
    }
    let text = root.to_string_lossy();
    let trimmed = text.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return None;
    }
    return Some(format!("{trimmed}\\"));
}

fn volume_root_from_path(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Some(format!("{}:\\", (bytes[0] as char).to_ascii_uppercase()));
    }
    return None;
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

fn carry_output_lines(output: &str) -> Vec<&str> {
    return output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
}

pub(super) fn log_carry_output(log: &mut RunLog, output: &str) {
    for line in carry_output_lines(output) {
        log.debug(format!("    {line}"));
    }
}

fn carry_output_detail(output: &str) -> String {
    let lines = carry_output_lines(output);
    if lines.is_empty() {
        return String::new();
    }
    let start = lines.len().saturating_sub(20);
    return lines[start..].join(" | ");
}

pub(super) fn carry_failure_message(prefix: &str, output: &str) -> String {
    let detail = carry_output_detail(output);
    if detail.is_empty() {
        return prefix.to_owned();
    }
    return format!("{prefix}: {detail}");
}

pub(super) fn run_carry_command_logged(
    backend: &mut dyn DeployBackend,
    command: &CarryCommand,
    log: &mut RunLog,
) -> Result<(), String> {
    log.command_text(&command.render());
    let result = backend.run_carry_command(command)?;
    log_carry_output(log, &result.output);
    if command.program.eq_ignore_ascii_case("robocopy") {
        if result.code >= 8 {
            return Err(carry_failure_message(
                &format!(
                    "Can't copy your old files. Robocopy failed with exit code {}: {}",
                    result.code,
                    command.render()
                ),
                &result.output,
            ));
        }
        return Ok(());
    }
    if result.code != 0 {
        return Err(carry_failure_message(
            &format!("{} failed with exit code {}.", command.render(), result.code),
            &result.output,
        ));
    }
    return Ok(());
}

pub(super) fn run_carry_commands(
    backend: &mut dyn DeployBackend,
    commands: &[CarryCommand],
    log: &mut RunLog,
) -> Result<(), String> {
    for command in commands {
        run_carry_command_logged(backend, command, log)?;
    }
    return Ok(());
}

pub(super) fn run_robocopy_jobs(
    backend: &mut dyn DeployBackend,
    jobs: &[RobocopyJob],
    log: &mut RunLog,
) -> Result<(), String> {
    for job in jobs {
        if !backend.path_exists(&job.source)? {
            log.info(format!("  Source not found, skipped: {}", job.source));
            continue;
        }
        let command = job.command();
        run_carry_command_logged(backend, &command, log)?;
    }
    return Ok(());
}

pub(super) fn cleanup_bitlocker_preprovision(
    backend: &mut dyn DeployBackend,
    volume: &str,
    log: &mut RunLog,
) -> Result<(), String> {
    let off = ExtraCommand::new(
        ExtraTool::ManageBde,
        vec![String::from("-off"), volume.to_owned()],
    );
    log.command_text(&off.render());
    let output = backend.run_extra_command(&off)?;
    if !output.trim().is_empty() {
        log.debug(format!("  cleanup output: {}", output.trim()));
    }
    return Ok(());
}

pub(super) fn detect_system_carry(plan: &DeployPlan) -> Result<Option<CarryProbe>, String> {
    let disks = SystemDisks.list()?;
    return detect_carry_from_disks(plan, &disks, bde_status_text);
}

fn bde_status_text(drive: &str) -> Result<String, String> {
    let program = crate::sys::system32("manage-bde.exe");
    let output = crate::sys::run(&program, &["-status", drive], Duration::from_secs(60))
        .map_err(|err| format!("Can't start manage-bde -status {drive}: {err}."))?;
    let text = crate::sys::output_text(&output);
    if !output.status.success() {
        return Err(format!(
            "manage-bde -status {drive} failed: {}.",
            text.trim()
        ));
    }
    return Ok(text);
}

fn bde_status_locked(output: &str) -> Result<bool, String> {
    for line in output.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("Lock Status") {
            let lowered = value.trim().to_ascii_lowercase();
            if lowered == "locked" {
                return Ok(true);
            }
            if lowered == "unlocked" {
                return Ok(false);
            }
            return Err(format!(
                "Unrecognized BitLocker lock status: '{}'.",
                value.trim()
            ));
        }
    }
    return Err(String::from(
        "Can't read the BitLocker lock status from manage-bde (unrecognized language or output format).",
    ));
}

fn detect_carry_from_disks(
    plan: &DeployPlan,
    disks: &[Disk],
    mut bde_status: impl FnMut(&str) -> Result<String, String>,
) -> Result<Option<CarryProbe>, String> {
    let Some(disk) = disks.iter().find(|disk| disk.number == plan.disk_number) else {
        return Ok(None);
    };
    let mut source: Option<(String, bool)> = None;
    if let Some(windows) = disk.volumes.iter().find(|volume| volume.windows) {
        source = Some((windows.drive.trim().to_owned(), false));
    } else {
        for volume in &disk.volumes {
            let drive = volume.drive.trim();
            if drive.is_empty() {
                continue;
            }
            let output = bde_status(drive)
                .map_err(|err| format!("Can't check the BitLocker status of {drive}: {err}."))?;
            if bde_status_locked(&output)
                .map_err(|err| format!("Can't check the BitLocker status of {drive}: {err}."))?
            {
                source = Some((drive.to_owned(), true));
                break;
            }
        }
    }
    let Some((source_drive, source_locked)) = source else {
        return Ok(None);
    };
    let source_root = format!("{source_drive}\\");
    let (profiles, filtered_bytes) = if source_locked {
        (Vec::new(), 0)
    } else {
        let profiles = list_profile_dirs(&source_root);
        let filter = CarryFilter::new(&profiles);
        let filtered_bytes = if profiles.is_empty() {
            0
        } else {
            sum_filtered_bytes(&source_root, &filter)
        };
        (profiles, filtered_bytes)
    };
    let esp_drive = disk
        .volumes
        .iter()
        .find(|volume| volume.filesystem.eq_ignore_ascii_case("FAT32"))
        .map(|volume| volume.drive.clone());
    let staging = staging_volume(disks, plan.disk_number, &source_drive);
    return Ok(Some(CarryProbe {
        source_root,
        source_drive,
        esp_drive,
        profiles,
        filtered_bytes,
        source_locked,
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use crate::deploy::layout::{self, GIB};
    use crate::deploy::plan::{InteractionTier, WipeChoice};

    fn disk(number: u32, model: &str, bytes: u64) -> Disk {
        use crate::deploy::disks::Bus;
        return Disk {
            number,
            model: model.to_owned(),
            size_bytes: bytes,
            bus: Bus::Nvme,
            removable: false,
            partitioned: false,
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
            target_os: None,
            target_build: None,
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
            wipe_mode: None,
            locale: None,
            keyboard: None,
        };
    }

    #[test]
    fn detect_carry_marks_locked_volume_without_profiles() {
        let plan = plan();
        let mut target = disk(plan.disk_number, "Disk", plan.disk_bytes);
        target.volumes.push(crate::deploy::disks::Volume {
            drive: String::from("D:"),
            label: String::new(),
            filesystem: String::new(),
            windows: false,
        });
        let disks = vec![target];
        let mut queried: Vec<String> = Vec::new();
        let probe = detect_carry_from_disks(&plan, &disks, |drive| {
            queried.push(drive.to_owned());
            return Ok(String::from(
                "BitLocker Drive Encryption: Volume D:\nLock Status: Locked\n",
            ));
        })
        .unwrap()
        .expect("locked source detected");
        assert_eq!(queried, vec!["D:"]);
        assert_eq!(probe.source_drive, "D:");
        assert_eq!(probe.source_root, r"D:\");
        assert!(probe.source_locked);
        assert!(probe.profiles.is_empty());
        assert_eq!(probe.filtered_bytes, 0);
        assert!(probe.source_on_target);
        let missing = detect_carry_from_disks(&plan, &disks, |_| {
            return Ok(String::from("Lock Status: Unlocked\n"));
        })
        .unwrap();
        assert!(missing.is_none());
        assert_eq!(bde_status_locked("  Lock Status : Locked  "), Ok(true));
        assert_eq!(bde_status_locked("Lock Status: Unlocked"), Ok(false));
        assert!(bde_status_locked("Conversion Status: Fully Encrypted").is_err());
        assert!(bde_status_locked("Sperrstatus: Gesperrt").is_err());
        let localized = detect_carry_from_disks(&plan, &disks, |_| {
            return Ok(String::from("Sperrstatus: Gesperrt\n"));
        })
        .unwrap_err();
        assert!(localized.contains("Can't check the BitLocker status"), "{localized}");
        let failed = detect_carry_from_disks(&plan, &disks, |_| {
            return Err(String::from("manage-bde unavailable"));
        })
        .unwrap_err();
        assert!(failed.contains("manage-bde unavailable"), "{failed}");
        return;
    }
}

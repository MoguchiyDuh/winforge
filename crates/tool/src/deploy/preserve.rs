use std::path::{Path, PathBuf};

use crate::deploy::backend::DeployBackend;
use crate::deploy::carry::CarryCommand;
use crate::deploy::disks::{Disk, DiskSource, SystemDisks, volume_identity};
use crate::deploy::extras::{ExtraCommand, ExtraTool, RecoveryKeyExport};
use crate::deploy::letters::join_drive_root;
use crate::deploy::plan::DeployPlan;
use crate::deploy::run::RunLog;
use crate::deploy::wipe::{Protection, volume_protection};

const UNDO_FREE_BYTES: u64 = 32 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarryProbe {
    pub(super) source_root: String,
    pub(super) source_drive: String,
    pub(super) source_locked: bool,
    pub(super) encrypted: bool,
    pub(super) free_bytes: u64,
}

pub(super) struct ResolvedCarry {
    pub(super) source_root: String,
    pub(super) source_drive: String,
    pub(super) old_root: String,
    pub(super) encrypted: bool,
    pub(super) protected: bool,
    pub(super) prune_first: bool,
}

pub(super) fn resolve_carry(
    probe: &CarryProbe,
    protected: bool,
    old_name: String,
) -> ResolvedCarry {
    return ResolvedCarry {
        source_root: probe.source_root.clone(),
        source_drive: probe.source_drive.clone(),
        old_root: join_drive_root(&probe.source_root, &old_name),
        encrypted: probe.encrypted,
        protected,
        prune_first: probe.free_bytes < UNDO_FREE_BYTES,
    };
}

pub(super) fn export_with_volume_identity(export: &RecoveryKeyExport) -> RecoveryKeyExport {
    let mut export = export.clone();
    if export.file_path.is_none() || (export.volume_guid.is_some() && export.volume_label.is_some())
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

pub(super) fn recovery_file_path(file: &str) -> Result<PathBuf, String> {
    let path = Path::new(file);
    let path = if path.has_root() && file.contains(':') {
        path.to_path_buf()
    } else {
        let root = usb_root_for_running_exe()
            .ok_or_else(|| String::from("The USB stick with winforge wasn't found."))?;
        Path::new(&root).join(file.trim_start_matches(['\\', '/']))
    };
    let ram_disk = std::env::var("SystemDrive").unwrap_or_default();
    if !ram_disk.is_empty()
        && path
            .to_string_lossy()
            .to_ascii_lowercase()
            .starts_with(&ram_disk.to_ascii_lowercase())
    {
        return Err(format!(
            "{} is on the temporary WinPE drive and would be lost at the restart.",
            path.display()
        ));
    }
    return Ok(path);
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
    if result.code != 0 {
        return Err(carry_failure_message(
            &format!(
                "{} failed with exit code {}.",
                command.render(),
                result.code
            ),
            &result.output,
        ));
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
    return detect_carry_from_disks(plan, &disks, volume_protection);
}

fn detect_carry_from_disks(
    plan: &DeployPlan,
    disks: &[Disk],
    mut protection: impl FnMut(&str) -> Result<Protection, String>,
) -> Result<Option<CarryProbe>, String> {
    let Some(disk) = disks.iter().find(|disk| disk.number == plan.disk_number) else {
        return Ok(None);
    };
    let open = disk
        .volumes
        .iter()
        .find(|volume| volume.windows)
        .or_else(|| {
            return disk.volumes.iter().find(|volume| {
                return Path::new(&format!(r"{}\Windows.old", volume.drive)).is_dir();
            });
        });
    let mut source: Option<(String, Protection)> = None;
    for volume in open.map_or(disk.volumes.as_slice(), std::slice::from_ref) {
        let drive = volume.drive.trim();
        if drive.is_empty() {
            continue;
        }
        let state = protection(drive)
            .map_err(|err| format!("Can't check the BitLocker state of {drive}: {err}"))?;
        if open.is_some() || state == Protection::Locked {
            source = Some((drive.to_owned(), state));
            break;
        }
    }
    let Some((source_drive, state)) = source else {
        return Ok(None);
    };
    return Ok(Some(CarryProbe {
        source_root: format!("{source_drive}\\"),
        source_locked: state == Protection::Locked,
        encrypted: state != Protection::None,
        free_bytes: volume_free_bytes(&source_drive).unwrap_or(0),
        source_drive,
    }));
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
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &raw mut available,
            &raw mut total,
            &raw mut free,
        )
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
    use crate::deploy::layout::{self, GIB};
    use crate::deploy::plan::{InteractionTier, WipeChoice};
    use std::path::PathBuf;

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

    fn volume(drive: &str, windows: bool) -> crate::deploy::disks::Volume {
        return crate::deploy::disks::Volume {
            drive: drive.to_owned(),
            label: String::new(),
            filesystem: String::new(),
            windows,
        };
    }

    #[test]
    fn detect_carry_finds_locked_and_encrypted_volumes() {
        let plan = plan();
        let mut target = disk(plan.disk_number, "Disk", plan.disk_bytes);
        target.volumes.push(volume("D:", false));
        let locked =
            detect_carry_from_disks(&plan, &[target.clone()], |_| Ok(Protection::Locked)).unwrap();
        let locked = locked.expect("locked source detected");
        assert_eq!(locked.source_drive, "D:");
        assert_eq!(locked.source_root, r"D:\");
        assert!(locked.source_locked);
        let plain =
            detect_carry_from_disks(&plan, &[target.clone()], |_| Ok(Protection::None)).unwrap();
        assert!(plain.is_none());
        target.volumes.push(volume("E:", true));
        let open = detect_carry_from_disks(&plan, &[target.clone()], |drive| {
            return Ok(if drive == "E:" {
                Protection::Unlocked
            } else {
                Protection::Locked
            });
        })
        .unwrap()
        .expect("windows volume wins over a locked data volume");
        assert_eq!(open.source_drive, "E:");
        assert!(open.encrypted);
        assert!(!open.source_locked);
        let failed = detect_carry_from_disks(&plan, &[target], |_| Err(String::from("no access")))
            .unwrap_err();
        assert!(failed.contains("no access"), "{failed}");
        return;
    }
}

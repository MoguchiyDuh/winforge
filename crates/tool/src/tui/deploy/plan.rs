use crate::deploy::config::WipeMode;
use crate::deploy::disks::{Disk, Volume};
use crate::deploy::layout::{Layout, PartitionPlan, format_size};
use crate::deploy::plan::WipeChoice;

pub const NO_EDITIONS_MESSAGE: &str = "No Windows editions are loaded. Restart winforge with --image <path to install.wim or install.esd>.";
pub const NO_TPM_NOTICE: &str =
    "This PC has no TPM, so BitLocker can't be set up. Windows installs without it.";
pub const WINDOWS_OLD_NOTE: &str = "Windows can delete Windows.old by itself (Disk Cleanup, Storage Sense). Move what you need out of it.";
pub const HOME_NO_BITLOCKER_NOTICE: &str =
    "Windows Home has no BitLocker, so it can't be set up. Windows installs without it.";
pub fn wipe_mode_title(mode: WipeMode) -> &'static str {
    return match mode {
        WipeMode::Fast => "Fast",
        WipeMode::Secure => "Secure",
    };
}

pub fn wipe_mode_detail(mode: WipeMode) -> &'static str {
    return match mode {
        WipeMode::Fast => {
            "Takes seconds. Good for a reinstall. Old data may still be recoverable, so don't use it before selling the disk."
        }
        WipeMode::Secure => {
            "Erases everything for good, for example before selling the disk. Uses the drive's own erase command (seconds to minutes). Drives without one, like most hard drives and USB disks, are overwritten with zeros, which can take hours. Do not power off."
        }
    };
}

pub fn wipe_confirm_lines(
    disk: &Disk,
    layout: &Layout,
    plan: &PartitionPlan,
    wipe_choice: Option<WipeChoice>,
    wipe_mode: Option<WipeMode>,
    locked: &[&str],
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let preserve = wipe_choice == Some(WipeChoice::Preserve);
    lines.push(format!(
        "Disk {}: {} ({}) on {}",
        disk.number,
        disk.model,
        format_size(disk.size_bytes),
        disk.bus.label()
    ));
    let erase = !preserve && !disk.is_empty();
    if disk.is_empty() {
        lines.push(String::from("Existing content: empty."));
    } else if disk.volumes.is_empty() {
        lines.push(format!(
            "Existing content: {}. This disk has partitions but no mounted volume.",
            if preserve { "kept" } else { "erased" }
        ));
    } else {
        lines.push(format!(
            "Existing content: {}.",
            if preserve { "kept" } else { "erased" }
        ));
        for volume in &disk.volumes {
            lines.push(volume_line(volume, locked));
        }
    }
    if preserve {
        lines.push(String::from(
            "Wipe method: Preserve. No wipe is applied. Your files and app data are kept in Windows.old.",
        ));
        lines.push(String::from(
            "The old Windows itself is removed. Other partitions and disks are not touched.",
        ));
        lines.push(String::from(
            "Partitions: kept as they are. Windows goes into the old Windows partition.",
        ));
        lines.push(String::from(WINDOWS_OLD_NOTE));
        return lines;
    }
    if erase {
        let mode = wipe_mode.unwrap_or_default();
        lines.push(String::from(
            "All data on this disk is erased. Other disks are not touched.",
        ));
        lines.push(format!(
            "Wipe method: {} — {}",
            wipe_mode_title(mode),
            wipe_mode_detail(mode)
        ));
    } else {
        lines.push(String::from(
            "The disk is empty. Other disks are not touched.",
        ));
    }
    lines.push(format!("Layout: {}", layout.label()));
    lines.push(String::from("New partition table (GPT):"));
    for part in &plan.partitions {
        let filesystem = part.role.filesystem().unwrap_or("raw");
        lines.push(format!(
            "  {} {} ({})",
            part.role.label(),
            format_size(part.size_bytes),
            filesystem
        ));
    }
    if plan.unallocated_bytes > 0 {
        lines.push(format!(
            "  unallocated {}",
            format_size(plan.unallocated_bytes)
        ));
    }
    return lines;
}

fn volume_line(volume: &Volume, locked: &[&str]) -> String {
    let kind = if locked.contains(&volume.drive.as_str()) {
        "Locked by BitLocker"
    } else if volume.windows {
        "Windows install"
    } else {
        "Data volume"
    };
    let mut text = format!("  {} {}", kind, volume.drive);
    if !volume.label.is_empty() {
        text.push_str(&format!(" '{}'", volume.label));
    }
    if !volume.filesystem.is_empty() {
        text.push_str(&format!(" ({})", volume.filesystem));
    }
    return text;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deploy::disks::Bus;
    use crate::deploy::layout::{self, GIB};
    use crate::deploy::plan::WipeChoice;

    fn disk(volumes: Vec<Volume>) -> Disk {
        return Disk {
            number: 0,
            model: String::from("ACME SSD"),
            size_bytes: 512 * GIB,
            bus: Bus::Nvme,
            removable: false,
            partitioned: !volumes.is_empty(),
            volumes,
        };
    }

    fn windows_volume() -> Volume {
        return Volume {
            drive: String::from("C:"),
            label: String::from("Windows"),
            filesystem: String::from("NTFS"),
            windows: true,
        };
    }

    #[test]
    fn wipe_confirmation_lists_exact_target_and_erased_contents() {
        let mut target = disk(vec![
            windows_volume(),
            Volume {
                drive: String::from("D:"),
                label: String::from("Games"),
                filesystem: String::from("NTFS"),
                windows: false,
            },
        ]);
        target.number = 2;
        let layout = Layout::WholeDisk;
        let partition_plan = layout::plan(target.size_bytes, &layout).unwrap();
        let lines = wipe_confirm_lines(
            &target,
            &layout,
            &partition_plan,
            Some(WipeChoice::Wipe),
            Some(WipeMode::Fast),
            &[],
        );
        let text = lines.join("\n");
        assert!(text.contains("Disk 2"));
        assert!(text.contains("ACME SSD"));
        assert!(text.contains("Windows install C:"));
        assert!(text.contains("Data volume D:"));
        assert!(text.contains("Wipe method: Fast"));
        assert!(text.contains("recoverable"));
        assert!(text.contains("Windows C:"));
        assert!(text.contains("EFI system"));
        assert!(text.contains("MSR"));
        assert!(text.contains("WinRE recovery"));
        assert!(text.contains("Other disks are not touched"));
        assert!(!text.contains("Home edition"));
        assert!(!text.contains("Disk 1"));
    }

    #[test]
    fn wipe_confirmation_defaults_to_fast() {
        let target = disk(vec![windows_volume()]);
        let layout = Layout::WholeDisk;
        let partition_plan = layout::plan(target.size_bytes, &layout).unwrap();
        let text = wipe_confirm_lines(
            &target,
            &layout,
            &partition_plan,
            Some(WipeChoice::Wipe),
            None,
            &[],
        )
        .join("\n");
        assert!(text.contains("Wipe method: Fast"));
    }

    #[test]
    fn preserve_confirmation_says_no_wipe_and_keeps_partitioned_content() {
        let mut target = disk(Vec::new());
        target.partitioned = true;
        let layout = Layout::WholeDisk;
        let partition_plan = layout::plan(target.size_bytes, &layout).unwrap();
        let text = wipe_confirm_lines(
            &target,
            &layout,
            &partition_plan,
            Some(WipeChoice::Preserve),
            None,
            &[],
        )
        .join("\n");
        assert!(text.contains("Existing content: kept."));
        assert!(text.contains("partitions but no mounted volume"));
        assert!(text.contains("Wipe method: Preserve"));
        assert!(text.contains("No wipe is applied"));
        assert!(text.contains("The old Windows itself is removed."));
        assert!(!text.contains("All data on this disk is erased"));
    }
}

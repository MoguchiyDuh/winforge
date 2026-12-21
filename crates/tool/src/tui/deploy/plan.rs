use crate::deploy::config::WipeMode;
use crate::deploy::disks::{Disk, Volume};
use crate::deploy::extras::{classify_media, default_wipe_mode};
use crate::deploy::layout::{Layout, PartitionPlan, format_size};
use crate::deploy::plan::{WipeChoice, is_home_edition};

pub const NO_EDITIONS_MESSAGE: &str =
    "No Windows editions are loaded. Restart winforge with --image <path to install.wim or install.esd>.";
pub const HOME_OOBE_CAVEAT: &str =
    "Windows Home still needs internet access to finish setup.";
pub fn wipe_mode_title(mode: WipeMode) -> &'static str {
    return match mode {
        WipeMode::Quick => "Quick",
        WipeMode::Overwrite => "Overwrite",
        WipeMode::SecureErase => "Secure erase",
    };
}

pub fn wipe_mode_detail(mode: WipeMode) -> &'static str {
    return match mode {
        WipeMode::Quick => {
            "Fast. Removes only the partition table. Old data may still be recoverable, so don't use this to dispose of a disk."
        }
        WipeMode::Overwrite => {
            "Writes zeros to every sector Windows can reach (one pass). Good for hard drives; flash drives may keep data in spare cells. Can take hours."
        }
        WipeMode::SecureErase => {
            "Uses the drive's firmware secure erase on NVMe and ATA drives. Fast if the drive supports crypto erase, slower otherwise. Needs firmware support; unsupported drives are refused and nothing falls back. Do not power off."
        }
    };
}
pub fn wipe_confirm_lines(
    disk: &Disk,
    layout: &Layout,
    plan: &PartitionPlan,
    wipe_choice: Option<WipeChoice>,
    wipe_mode: Option<WipeMode>,
    edition_name: &str,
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
    lines.push(format!("Layout: {}", layout.label()));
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
            lines.push(volume_line(volume));
        }
    }
    if preserve {
        lines.push(String::from(
            "Wipe method: Preserve. No wipe is applied. Your selected old files are kept in Windows.old.",
        ));
    } else {
        let (mode, defaulted) = match wipe_mode {
            Some(mode) => (mode, false),
            None => (
                default_wipe_mode(classify_media(disk.bus, &disk.model)),
                true,
            ),
        };
        lines.push(format!(
            "Wipe method: {}{} — {}",
            wipe_mode_title(mode),
            if defaulted { " (media default)" } else { "" },
            wipe_mode_detail(mode)
        ));
    }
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
    if preserve {
        lines.push(String::from(
            "Only your selected personal files are kept. Other data on this disk is not kept. Other disks are not touched.",
        ));
    } else {
        lines.push(String::from(
            "All data on this disk is erased. Other disks are not touched.",
        ));
    }
    if is_home_edition(edition_name) {
        lines.push(String::from(HOME_OOBE_CAVEAT));
    }
    return lines;
}

fn volume_line(volume: &Volume) -> String {
    let kind = if volume.windows {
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
            Some(WipeMode::Quick),
            "Windows 11 Pro",
        );
        let text = lines.join("\n");
        assert!(text.contains("Disk 2"));
        assert!(text.contains("ACME SSD"));
        assert!(text.contains("Windows install C:"));
        assert!(text.contains("Data volume D:"));
        assert!(text.contains("Wipe method: Quick"));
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
    fn wipe_confirmation_shows_media_default_and_home_caveat() {
        let target = disk(vec![windows_volume()]);
        let layout = Layout::WholeDisk;
        let partition_plan = layout::plan(target.size_bytes, &layout).unwrap();
        let text = wipe_confirm_lines(
            &target,
            &layout,
            &partition_plan,
            Some(WipeChoice::Wipe),
            None,
            "Windows 11 Home (index 1)",
        )
        .join("\n");
        assert!(text.contains("Wipe method: Secure erase"));
        assert!(text.contains("(media default)"));
        assert!(text.contains("firmware"));
        assert!(text.contains("nothing falls back"));
        assert!(text.contains(HOME_OOBE_CAVEAT));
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
            "Windows 11 Pro",
        )
        .join("\n");
        assert!(text.contains("Existing content: kept."));
        assert!(text.contains("partitions but no mounted volume"));
        assert!(text.contains("Wipe method: Preserve"));
        assert!(text.contains("No wipe is applied"));
        assert!(text.contains("Only your selected personal files are kept."));
        assert!(!text.contains("All data on this disk is erased"));
    }
}

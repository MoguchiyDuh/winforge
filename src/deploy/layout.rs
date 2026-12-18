pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;
pub const ESP_BYTES: u64 = 300 * MIB;
pub const MSR_BYTES: u64 = 16 * MIB;
pub const WINRE_BYTES: u64 = 1024 * MIB;
pub const MIN_WINDOWS_BYTES: u64 = 20 * GIB;
pub const MIN_DATA_BYTES: u64 = GIB;
pub const GPT_OVERHEAD_BYTES: u64 = 2 * MIB;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutKind {
    WholeDisk,
    WithData,
    KeepOtherDisks,
    Advanced,
}

impl LayoutKind {
    pub const ALL: [LayoutKind; 4] = [
        LayoutKind::WholeDisk,
        LayoutKind::WithData,
        LayoutKind::KeepOtherDisks,
        LayoutKind::Advanced,
    ];

    pub fn label(self) -> &'static str {
        return match self {
            LayoutKind::WholeDisk => "Whole disk: single C:",
            LayoutKind::WithData => "C: + data D: (set C: size)",
            LayoutKind::KeepOtherDisks => "Keep other disks (single C: on target)",
            LayoutKind::Advanced => "Advanced manual sizes",
        };
    }

    pub fn description(self) -> &'static str {
        return match self {
            LayoutKind::WholeDisk => {
                "UEFI/GPT: ESP 300 MB, MSR 16 MB, Windows C: rest, WinRE 1 GB"
            }
            LayoutKind::WithData => {
                "UEFI/GPT: ESP + MSR + Windows C: chosen size + data D: + WinRE"
            }
            LayoutKind::KeepOtherDisks => {
                "Partition target disk only; other disks stay untouched"
            }
            LayoutKind::Advanced => {
                "Manual C: size; optional D: or leave remainder unallocated"
            }
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    WholeDisk,
    WithData { c_bytes: u64 },
    KeepOtherDisks,
    Advanced { c_bytes: u64, data: bool },
}

impl Layout {
    pub fn label(self) -> String {
        return match self {
            Layout::WholeDisk => String::from("whole disk C:"),
            Layout::WithData { c_bytes } => {
                format!("C: {} + data D:", format_size(c_bytes))
            }
            Layout::KeepOtherDisks => String::from("keep other disks, C: on target"),
            Layout::Advanced { c_bytes, data } => {
                if data {
                    format!("advanced C: {} + D:", format_size(c_bytes))
                } else {
                    format!("advanced C: {}, rest unallocated", format_size(c_bytes))
                }
            }
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    EfiSystem,
    Msr,
    Windows,
    Data,
    Recovery,
}

impl Role {
    pub fn label(self) -> &'static str {
        return match self {
            Role::EfiSystem => "EFI system",
            Role::Msr => "MSR",
            Role::Windows => "Windows C:",
            Role::Data => "Data D:",
            Role::Recovery => "WinRE recovery",
        };
    }

    pub fn filesystem(self) -> Option<&'static str> {
        return match self {
            Role::EfiSystem => Some("FAT32"),
            Role::Msr => None,
            Role::Windows | Role::Data => Some("NTFS"),
            Role::Recovery => Some("NTFS"),
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partition {
    pub role: Role,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionPlan {
    pub disk_bytes: u64,
    pub partitions: Vec<Partition>,
    pub unallocated_bytes: u64,
}

impl PartitionPlan {
    pub fn allocated_bytes(&self) -> u64 {
        return self.partitions.iter().map(|part| part.size_bytes).sum();
    }

    pub fn partition(&self, role: Role) -> Option<&Partition> {
        return self.partitions.iter().find(|part| part.role == role);
    }
}

pub fn default_c_bytes(disk_bytes: u64) -> u64 {
    let usable = align_down(disk_bytes.saturating_sub(GPT_OVERHEAD_BYTES));
    let fixed = ESP_BYTES + MSR_BYTES + WINRE_BYTES;
    let available = usable.saturating_sub(fixed);
    let half = align_down(available / 2);
    if half < MIN_WINDOWS_BYTES {
        return MIN_WINDOWS_BYTES;
    }
    let cap = available.saturating_sub(MIN_DATA_BYTES);
    let aligned_cap = align_down(cap);
    if aligned_cap >= MIN_WINDOWS_BYTES && half > aligned_cap {
        return aligned_cap;
    }
    return half;
}

pub fn plan(disk_bytes: u64, layout: &Layout) -> Result<PartitionPlan, String> {
    let usable = align_down(disk_bytes.saturating_sub(GPT_OVERHEAD_BYTES));
    let fixed = ESP_BYTES + MSR_BYTES + WINRE_BYTES;
    let minimum = fixed + MIN_WINDOWS_BYTES;
    if usable < minimum {
        return Err(format!(
            "This disk is too small. At least {} is needed for Windows.",
            format_size(minimum + GPT_OVERHEAD_BYTES)
        ));
    }
    let (windows_bytes, data_bytes, unallocated) = match *layout {
        Layout::WholeDisk | Layout::KeepOtherDisks => {
            let windows = usable - fixed;
            if windows < MIN_WINDOWS_BYTES {
                return Err(String::from("There isn't enough space for Windows C:."));
            }
            (windows, None, 0)
        }
        Layout::WithData { c_bytes } => {
            validate_c_size(c_bytes)?;
            if fixed + c_bytes > usable {
                return Err(String::from("The C: size doesn't fit on this disk."));
            }
            let remainder = usable - fixed - c_bytes;
            if remainder < MIN_DATA_BYTES {
                return Err(format!(
                    "There isn't enough space for D: after C: (need {}).",
                    format_size(MIN_DATA_BYTES)
                ));
            }
            (c_bytes, Some(remainder), 0)
        }
        Layout::Advanced { c_bytes, data } => {
            validate_c_size(c_bytes)?;
            if fixed + c_bytes > usable {
                return Err(String::from("The C: size doesn't fit on this disk."));
            }
            let remainder = usable - fixed - c_bytes;
            if data {
                if remainder < MIN_DATA_BYTES {
                    return Err(format!(
                        "There isn't enough space for D: after C: (need {}).",
                        format_size(MIN_DATA_BYTES)
                    ));
                }
                (c_bytes, Some(remainder), 0)
            } else {
                (c_bytes, None, remainder)
            }
        }
    };
    let mut partitions = vec![
        Partition {
            role: Role::EfiSystem,
            size_bytes: ESP_BYTES,
        },
        Partition {
            role: Role::Msr,
            size_bytes: MSR_BYTES,
        },
        Partition {
            role: Role::Windows,
            size_bytes: windows_bytes,
        },
    ];
    if let Some(size_bytes) = data_bytes {
        partitions.push(Partition {
            role: Role::Data,
            size_bytes,
        });
    }
    partitions.push(Partition {
        role: Role::Recovery,
        size_bytes: WINRE_BYTES,
    });
    let allocated: u64 = partitions.iter().map(|part| part.size_bytes).sum();
    if allocated + unallocated > usable {
        return Err(String::from("Couldn't build the partition layout."));
    }
    return Ok(PartitionPlan {
        disk_bytes,
        partitions,
        unallocated_bytes: unallocated,
    });
}

fn validate_c_size(c_bytes: u64) -> Result<(), String> {
    if c_bytes < MIN_WINDOWS_BYTES {
        return Err(format!(
            "C: must be at least {}.",
            format_size(MIN_WINDOWS_BYTES)
        ));
    }
    if !c_bytes.is_multiple_of(MIB) {
        return Err(String::from("The C: size must be a whole number of MiB."));
    }
    return Ok(());
}

fn align_down(bytes: u64) -> u64 {
    return bytes / MIB * MIB;
}

pub fn format_size(bytes: u64) -> String {
    if bytes >= GIB {
        let whole = bytes / GIB;
        let remainder = bytes % GIB;
        if remainder == 0 {
            return format!("{whole} GB");
        }
        return format!("{:.1} GB", bytes as f64 / GIB as f64);
    }
    if bytes >= MIB {
        let whole = bytes / MIB;
        let remainder = bytes % MIB;
        if remainder == 0 {
            return format!("{whole} MB");
        }
        return format!("{:.1} MB", bytes as f64 / MIB as f64);
    }
    return format!("{bytes} B");
}

pub fn parse_size(text: &str) -> Result<u64, String> {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return Err(String::from("Enter a size."));
    }
    let split = lower
        .find(|ch: char| !(ch.is_ascii_digit() || ch == '.'))
        .unwrap_or(lower.len());
    let number_text = &lower[..split];
    let unit = lower[split..].trim();
    if number_text.is_empty() {
        return Err(format!("Can't read the size '{text}'. Use a number such as 64 or 64 GB."));
    }
    let value = number_text
        .parse::<f64>()
        .map_err(|_| format!("Can't read the size '{text}'. Use a number such as 64 or 64 GB."))?;
    if !value.is_finite() || value <= 0.0 {
        return Err(format!("Can't read the size '{text}'. Use a number such as 64 or 64 GB."));
    }
    let multiplier = match unit {
        "" | "g" | "gb" | "gib" => GIB,
        "m" | "mb" | "mib" => MIB,
        "t" | "tb" | "tib" => GIB * 1024,
        _ => return Err(format!("Unknown size unit '{unit}'. Use GB, MB or TB.")),
    };
    let bytes = (value * multiplier as f64) as u64;
    let aligned = align_down(bytes);
    if aligned == 0 {
        return Err(String::from("The size is too small."));
    }
    return Ok(aligned);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_disk_plan_creates_expected_partitions() {
        let disk = 500 * GIB;
        let result = plan(disk, &Layout::WholeDisk).expect("plan builds");
        let roles: Vec<Role> = result.partitions.iter().map(|part| part.role).collect();
        assert_eq!(
            roles,
            vec![Role::EfiSystem, Role::Msr, Role::Windows, Role::Recovery]
        );
        assert_eq!(
            result.partition(Role::EfiSystem).unwrap().size_bytes,
            ESP_BYTES
        );
        assert_eq!(result.partition(Role::Msr).unwrap().size_bytes, MSR_BYTES);
        assert_eq!(
            result.partition(Role::Recovery).unwrap().size_bytes,
            WINRE_BYTES
        );
        let windows = result.partition(Role::Windows).unwrap().size_bytes;
        assert!(windows >= MIN_WINDOWS_BYTES);
        assert!(result.allocated_bytes() <= disk - GPT_OVERHEAD_BYTES);
        assert_eq!(result.unallocated_bytes, 0);
        assert_eq!(
            result.partition(Role::EfiSystem).unwrap().role.filesystem(),
            Some("FAT32")
        );
        assert_eq!(result.partition(Role::Msr).unwrap().role.filesystem(), None);
    }

    #[test]
    fn keep_other_disks_matches_whole_disk_plan() {
        let result = plan(256 * GIB, &Layout::WholeDisk).unwrap();
        let kept = plan(256 * GIB, &Layout::KeepOtherDisks).unwrap();
        assert_eq!(result, kept);
    }

    #[test]
    fn tiny_or_missing_disks_are_rejected() {
        assert!(plan(0, &Layout::WholeDisk).is_err());
        assert!(plan(20 * GIB, &Layout::WholeDisk).is_err());
        assert!(plan(MIN_WINDOWS_BYTES, &Layout::WholeDisk).is_err());
    }

    #[test]
    fn data_layout_splits_c_and_d() {
        let disk = 500 * GIB;
        let c_bytes = 200 * GIB;
        let result = plan(disk, &Layout::WithData { c_bytes }).expect("plan builds");
        let roles: Vec<Role> = result.partitions.iter().map(|part| part.role).collect();
        assert_eq!(
            roles,
            vec![
                Role::EfiSystem,
                Role::Msr,
                Role::Windows,
                Role::Data,
                Role::Recovery
            ]
        );
        assert_eq!(result.partition(Role::Windows).unwrap().size_bytes, c_bytes);
        let data = result.partition(Role::Data).unwrap().size_bytes;
        assert!(data >= MIN_DATA_BYTES);
        assert_eq!(result.allocated_bytes(), disk - GPT_OVERHEAD_BYTES);
    }

    #[test]
    fn data_layout_validates_c_and_d_sizes() {
        let disk = 500 * GIB;
        assert!(plan(disk, &Layout::WithData { c_bytes: 10 * GIB }).is_err());
        assert!(plan(disk, &Layout::WithData { c_bytes: 499 * GIB }).is_err());
        assert!(
            plan(
                disk,
                &Layout::WithData {
                    c_bytes: 100 * GIB + 123
                }
            )
            .is_err()
        );
        let ok = plan(disk, &Layout::WithData { c_bytes: 100 * GIB });
        assert!(ok.is_ok());
    }

    #[test]
    fn advanced_without_data_leaves_remainder_unallocated() {
        let disk = 500 * GIB;
        let c_bytes = 120 * GIB;
        let result = plan(
            disk,
            &Layout::Advanced {
                c_bytes,
                data: false,
            },
        )
        .unwrap();
        assert!(result.partition(Role::Data).is_none());
        assert_eq!(result.partition(Role::Windows).unwrap().size_bytes, c_bytes);
        assert!(result.unallocated_bytes > 0);
        assert_eq!(
            result.allocated_bytes() + result.unallocated_bytes,
            disk - GPT_OVERHEAD_BYTES
        );
        let with_data = plan(
            disk,
            &Layout::Advanced {
                c_bytes,
                data: true,
            },
        )
        .unwrap();
        assert!(with_data.partition(Role::Data).is_some());
        assert_eq!(with_data.unallocated_bytes, 0);
    }

    #[test]
    fn sizes_parse_format_and_align() {
        assert_eq!(parse_size("100"), Ok(100 * GIB));
        assert_eq!(parse_size("100 GB"), Ok(100 * GIB));
        assert_eq!(parse_size("512m"), Ok(512 * MIB));
        assert_eq!(parse_size("1.5tb"), Ok(1536 * GIB));
        assert!(parse_size("").is_err());
        assert!(parse_size("0").is_err());
        assert!(parse_size("-5").is_err());
        assert!(parse_size("ten gigs").is_err());
        assert!(parse_size("100 potatoes").is_err());
        assert_eq!(format_size(300 * MIB), "300 MB");
        assert_eq!(format_size(2 * GIB), "2 GB");
        assert_eq!(format_size(GIB + GIB / 2), "1.5 GB");
        assert_eq!(format_size(512), "512 B");
    }

    #[test]
    fn default_c_size_is_sensible() {
        let disk = 500 * GIB;
        let c = default_c_bytes(disk);
        assert_eq!(c % MIB, 0);
        assert!(c >= MIN_WINDOWS_BYTES);
        assert!(plan(disk, &Layout::WithData { c_bytes: c }).is_ok());
        assert_eq!(LayoutKind::ALL.len(), 4);
        assert!(LayoutKind::WholeDisk.label().contains("Whole disk"));
        assert!(
            Layout::Advanced {
                c_bytes: GIB * 30,
                data: true
            }
            .label()
            .contains("D:")
        );
    }
}

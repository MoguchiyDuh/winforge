use super::command::{CommandSpec, Tool};

pub const ESP_SIZE_MB: u64 = 300;
pub const MSR_SIZE_MB: u64 = 16;
pub const RECOVERY_SIZE_MB: u64 = 1024;
pub const WINDOWS_MIN_MB: u64 = 20 * 1024;
pub const DATA_MIN_MB: u64 = 1024;
pub const GPT_RESERVED_MB: u64 = 2;

pub const ESP_LETTER: &str = "S";
pub const WINDOWS_LETTER: &str = "W";
pub const RECOVERY_LETTER: &str = "R";
pub const DATA_LETTER: &str = "D";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    WholeDisk,
    WindowsAndData { windows_mb: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionPlan {
    pub esp_mb: u64,
    pub msr_mb: u64,
    pub windows_mb: u64,
    pub recovery_mb: u64,
    pub data_mb: Option<u64>,
    pub reserved_mb: u64,
}

pub fn disk_size_mb(bytes: u64) -> u64 {
    return bytes / (1024 * 1024);
}

pub fn plan_partitions(
    total_disk_mb: u64,
    layout: Layout,
) -> Result<PartitionPlan, String> {
    let fixed = ESP_SIZE_MB + MSR_SIZE_MB + RECOVERY_SIZE_MB;
    let Some(usable_mb) = total_disk_mb.checked_sub(GPT_RESERVED_MB) else {
        return Err(format!("disk is too small ({total_disk_mb} MB)"));
    };
    if usable_mb < fixed {
        return Err(format!(
            "disk is too small ({total_disk_mb} MB) for the required partitions"
        ));
    }
    let space_after_fixed = usable_mb - fixed;
    let (windows_mb, data_mb) = match layout {
        Layout::WholeDisk => {
            if space_after_fixed < WINDOWS_MIN_MB {
                return Err(format!(
                    "disk is too small for Windows: {space_after_fixed} MB available, {WINDOWS_MIN_MB} MB required"
                ));
            }
            (space_after_fixed, None)
        }
        Layout::WindowsAndData { windows_mb } => {
            if windows_mb < WINDOWS_MIN_MB {
                return Err(format!(
                    "Windows partition is too small: {windows_mb} MB, {WINDOWS_MIN_MB} MB required"
                ));
            }
            if windows_mb > space_after_fixed {
                return Err(format!(
                    "Windows partition ({windows_mb} MB) does not fit: {space_after_fixed} MB available"
                ));
            }
            let data_mb = space_after_fixed - windows_mb;
            if data_mb < DATA_MIN_MB {
                return Err(format!(
                    "data partition is too small: {data_mb} MB, {DATA_MIN_MB} MB required"
                ));
            }
            (windows_mb, Some(data_mb))
        }
    };
    let reserved_mb =
        total_disk_mb - (fixed + windows_mb + data_mb.unwrap_or(0));
    return Ok(PartitionPlan {
        esp_mb: ESP_SIZE_MB,
        msr_mb: MSR_SIZE_MB,
        windows_mb,
        recovery_mb: RECOVERY_SIZE_MB,
        data_mb,
        reserved_mb,
    });
}

pub fn diskpart_script(disk: u32, plan: &PartitionPlan) -> String {
    let mut lines = Vec::new();
    lines.push(format!("select disk {disk}"));
    lines.push(String::from("clean"));
    lines.push(String::from("convert gpt"));
    lines.push(format!("create partition efi size={}", plan.esp_mb));
    lines.push(String::from("format quick fs=fat32 label=\"System\""));
    lines.push(format!("assign letter=\"{ESP_LETTER}\""));
    lines.push(format!("create partition msr size={}", plan.msr_mb));
    lines.push(format!(
        "create partition primary size={}",
        plan.windows_mb
    ));
    lines.push(String::from("format quick fs=ntfs label=\"Windows\""));
    lines.push(format!("assign letter=\"{WINDOWS_LETTER}\""));
    lines.push(format!(
        "create partition primary size={}",
        plan.recovery_mb
    ));
    lines.push(String::from("format quick fs=ntfs label=\"Recovery\""));
    lines.push(format!("assign letter=\"{RECOVERY_LETTER}\""));
    lines.push(String::from(
        "set id=\"de94bba4-06d1-4d40-a16a-bfd50179d6ac\"",
    ));
    lines.push(String::from("gpt attributes=0x8000000000000001"));
    if let Some(data_mb) = plan.data_mb {
        lines.push(format!("create partition primary size={data_mb}"));
        lines.push(String::from("format quick fs=ntfs label=\"Data\""));
        lines.push(format!("assign letter=\"{DATA_LETTER}\""));
    }
    lines.push(String::from("exit"));
    return format!("{}\r\n", lines.join("\r\n"));
}

pub fn bcdboot_command(windows_root: &str, esp: &str) -> Result<CommandSpec, String> {
    let windows_volume = normalize_volume(windows_root, "Windows")?;
    let esp_volume = normalize_volume(esp, "ESP")?;
    return Ok(CommandSpec::new(
        Tool::Bcdboot,
        vec![
            format!("{windows_volume}\\Windows"),
            String::from("/s"),
            esp_volume,
            String::from("/f"),
            String::from("UEFI"),
        ],
    ));
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinreSetup {
    pub recovery_dir: String,
    pub source_wim: String,
    pub dest_wim: String,
    pub reagentc_exe: String,
    pub reagentc_args: Vec<String>,
}

pub fn winre_setup_plan(
    recovery_letter: &str,
    windows_root: &str,
) -> Result<WinreSetup, String> {
    let windows_volume = normalize_volume(windows_root, "Windows")?;
    let recovery = recovery_letter.trim().trim_end_matches([':', '\\', '/']);
    if recovery.len() != 1 || !recovery.as_bytes()[0].is_ascii_alphabetic() {
        return Err(format!("invalid recovery letter: '{recovery_letter}'"));
    }
    let recovery = recovery.to_ascii_uppercase();
    let recovery_dir = format!("{recovery}:\\Recovery\\WindowsRE");
    let dest_wim = format!("{recovery_dir}\\Winre.wim");
    let source_wim = format!("{windows_volume}\\Windows\\System32\\Recovery\\Winre.wim");
    let reagentc_exe = format!("{windows_volume}\\Windows\\System32\\Reagentc.exe");
    let reagentc_args = vec![
        String::from("/setreimage"),
        String::from("/path"),
        recovery_dir.clone(),
        String::from("/target"),
        format!("{windows_volume}\\Windows"),
    ];
    return Ok(WinreSetup {
        recovery_dir,
        source_wim,
        dest_wim,
        reagentc_exe,
        reagentc_args,
    });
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

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn disk_size_mb_floors_bytes() {
        assert_eq!(disk_size_mb(64 * GIB), 65536);
        assert_eq!(disk_size_mb(64 * GIB + 12345), 65536);
        assert_eq!(disk_size_mb(0), 0);
    }

    #[test]
    fn whole_disk_plan_fills_disk_with_fixed_reserve() {
        let plan = plan_partitions(65536, Layout::WholeDisk).unwrap();
        assert_eq!(plan.esp_mb, 300);
        assert_eq!(plan.msr_mb, 16);
        assert_eq!(plan.recovery_mb, 1024);
        assert_eq!(plan.windows_mb, 65536 - 2 - 300 - 16 - 1024);
        assert_eq!(plan.data_mb, None);
        assert_eq!(plan.reserved_mb, 2);
        assert_eq!(
            plan.esp_mb + plan.msr_mb + plan.windows_mb + plan.recovery_mb + plan.reserved_mb,
            65536
        );
    }

    #[test]
    fn windows_plus_data_plan_assigns_remainder_to_data() {
        let plan = plan_partitions(65536, Layout::WindowsAndData { windows_mb: 40000 }).unwrap();
        assert_eq!(plan.windows_mb, 40000);
        assert_eq!(plan.data_mb, Some(65536 - 2 - 300 - 16 - 1024 - 40000));
        assert_eq!(plan.reserved_mb, 2);
        assert_eq!(
            plan.esp_mb
                + plan.msr_mb
                + plan.windows_mb
                + plan.recovery_mb
                + plan.data_mb.unwrap()
                + plan.reserved_mb,
            65536
        );
    }

    #[test]
    fn partition_math_rejects_impossible_layouts() {
        assert!(plan_partitions(0, Layout::WholeDisk).is_err());
        assert!(plan_partitions(1, Layout::WholeDisk).is_err());
        assert!(plan_partitions(1000, Layout::WholeDisk).is_err());
        assert!(plan_partitions(GPT_RESERVED_MB + ESP_SIZE_MB + MSR_SIZE_MB + RECOVERY_SIZE_MB, Layout::WholeDisk).is_err());
        let minimum = GPT_RESERVED_MB + ESP_SIZE_MB + MSR_SIZE_MB + RECOVERY_SIZE_MB + WINDOWS_MIN_MB;
        let plan = plan_partitions(minimum, Layout::WholeDisk).unwrap();
        assert_eq!(plan.windows_mb, WINDOWS_MIN_MB);
        assert!(plan_partitions(minimum - 1, Layout::WholeDisk).is_err());
        assert!(plan_partitions(65536, Layout::WindowsAndData { windows_mb: WINDOWS_MIN_MB - 1 }).is_err());
        assert!(plan_partitions(65536, Layout::WindowsAndData { windows_mb: 65536 }).is_err());
        let tight = 300 + 16 + 1024 + 2 + WINDOWS_MIN_MB + DATA_MIN_MB - 1;
        assert!(plan_partitions(tight, Layout::WindowsAndData { windows_mb: WINDOWS_MIN_MB }).is_err());
        let exact = tight + 1;
        let plan = plan_partitions(exact, Layout::WindowsAndData { windows_mb: WINDOWS_MIN_MB }).unwrap();
        assert_eq!(plan.data_mb, Some(DATA_MIN_MB));
    }

    #[test]
    fn diskpart_script_emits_ms_uefi_gpt_layout() {
        let plan = PartitionPlan {
            esp_mb: 300,
            msr_mb: 16,
            windows_mb: 50000,
            recovery_mb: 1024,
            data_mb: None,
            reserved_mb: 2,
        };
        let script = diskpart_script(2, &plan);
        let expected = "select disk 2\r\n\
clean\r\n\
convert gpt\r\n\
create partition efi size=300\r\n\
format quick fs=fat32 label=\"System\"\r\n\
assign letter=\"S\"\r\n\
create partition msr size=16\r\n\
create partition primary size=50000\r\n\
format quick fs=ntfs label=\"Windows\"\r\n\
assign letter=\"W\"\r\n\
create partition primary size=1024\r\n\
format quick fs=ntfs label=\"Recovery\"\r\n\
assign letter=\"R\"\r\n\
set id=\"de94bba4-06d1-4d40-a16a-bfd50179d6ac\"\r\n\
gpt attributes=0x8000000000000001\r\n\
exit\r\n";
        assert_eq!(script, expected);
    }

    #[test]
    fn diskpart_script_places_data_after_recovery() {
        let plan = PartitionPlan {
            esp_mb: 300,
            msr_mb: 16,
            windows_mb: 40000,
            recovery_mb: 1024,
            data_mb: Some(24194),
            reserved_mb: 2,
        };
        let script = diskpart_script(0, &plan);
        let expected_tail = "gpt attributes=0x8000000000000001\r\n\
create partition primary size=24194\r\n\
format quick fs=ntfs label=\"Data\"\r\n\
assign letter=\"D\"\r\n\
exit\r\n";
        assert!(script.ends_with(expected_tail), "{script}");
        let recovery = script.find("label=\"Recovery\"").unwrap();
        let data = script.find("label=\"Data\"").unwrap();
        assert!(recovery < data);
    }

    #[test]
    fn bcdboot_command_targets_esp_with_uefi() {
        assert_eq!(
            bcdboot_command("W:", "S:").unwrap().render(),
            r"bcdboot W:\Windows /s S: /f UEFI"
        );
        assert_eq!(
            bcdboot_command(r"W:\", r"S:\").unwrap().render(),
            r"bcdboot W:\Windows /s S: /f UEFI"
        );
        assert_eq!(
            bcdboot_command("w", "s").unwrap().render(),
            r"bcdboot w:\Windows /s s: /f UEFI"
        );
        let command = bcdboot_command("W:", "S:").unwrap();
        assert_eq!(command.tool, Tool::Bcdboot);
        assert!(bcdboot_command("", "S:").is_err());
        assert!(bcdboot_command("W:", "WW:").is_err());
        assert!(bcdboot_command("W:", "1:").is_err());
        assert!(bcdboot_command("W:", "").is_err());
    }

    #[test]
    fn winre_setup_plan_uses_image_recovery_wim() {
        let plan = winre_setup_plan("R", "W:").unwrap();
        assert_eq!(plan.recovery_dir, r"R:\Recovery\WindowsRE");
        assert_eq!(plan.dest_wim, r"R:\Recovery\WindowsRE\Winre.wim");
        assert_eq!(
            plan.source_wim,
            r"W:\Windows\System32\Recovery\Winre.wim"
        );
        assert_eq!(plan.reagentc_exe, r"W:\Windows\System32\Reagentc.exe");
        assert_eq!(
            plan.reagentc_args,
            vec![
                "/setreimage".to_owned(),
                "/path".to_owned(),
                r"R:\Recovery\WindowsRE".to_owned(),
                "/target".to_owned(),
                r"W:\Windows".to_owned(),
            ]
        );
    }

    #[test]
    fn winre_setup_plan_normalizes_inputs() {
        let plan = winre_setup_plan("r:", r"W:\").unwrap();
        assert_eq!(plan.recovery_dir, r"R:\Recovery\WindowsRE");
        assert_eq!(plan.reagentc_exe, r"W:\Windows\System32\Reagentc.exe");
    }

    #[test]
    fn winre_setup_plan_rejects_bad_inputs() {
        assert!(winre_setup_plan("", "W:").is_err());
        assert!(winre_setup_plan("RR", "W:").is_err());
        assert!(winre_setup_plan("1", "W:").is_err());
        assert!(winre_setup_plan("R", "").is_err());
    }
}

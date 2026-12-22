use crate::deploy::letters::normalize_volume;
use crate::deploy::wipe::RECOVERY_PARTITION_GUID;

use super::command::{CommandSpec, Tool};

pub const RECOVERY_PARTITION_NUMBER: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeLetters {
    pub esp: char,
    pub windows: char,
    pub recovery: char,
    pub data: Option<char>,
}

impl VolumeLetters {
    pub fn validate(&self) -> Result<(), String> {
        validate_letter(self.esp, "ESP")?;
        validate_letter(self.windows, "Windows")?;
        validate_letter(self.recovery, "Recovery")?;
        if let Some(data) = self.data {
            validate_letter(data, "Data")?;
        }
        let entries = [
            ("ESP", Some(self.esp)),
            ("Windows", Some(self.windows)),
            ("Recovery", Some(self.recovery)),
            ("Data", self.data),
        ];
        for (index, (label, letter)) in entries.iter().enumerate() {
            let Some(letter) = letter else {
                continue;
            };
            let upper = letter.to_ascii_uppercase();
            for (other_label, other) in entries.iter().take(index) {
                let Some(other) = other else {
                    continue;
                };
                if other.to_ascii_uppercase() == upper {
                    return Err(format!(
                        "Drive letter {upper} is used twice: for {other_label} and {label}."
                    ));
                }
            }
        }
        return Ok(());
    }
}

fn validate_letter(letter: char, label: &str) -> Result<(), String> {
    if !letter.is_ascii_alphabetic() {
        return Err(format!("Invalid {label} drive letter: '{letter}'."));
    }
    if letter.eq_ignore_ascii_case(&'X') {
        return Err(format!(
            "Invalid {label} drive letter: X: is reserved for WinPE."
        ));
    }
    return Ok(());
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

pub fn diskpart_script(
    disk: u32,
    plan: &PartitionPlan,
    letters: &VolumeLetters,
) -> Result<String, String> {
    letters.validate()?;
    let esp = letters.esp.to_ascii_uppercase();
    let windows = letters.windows.to_ascii_uppercase();
    let recovery = letters.recovery.to_ascii_uppercase();
    let mut lines = Vec::new();
    lines.push(format!("select disk {disk}"));
    lines.push(String::from("convert gpt"));
    lines.push(format!("create partition efi size={}", plan.esp_mb));
    lines.push(String::from("format quick fs=fat32 label=\"System\""));
    lines.push(format!("assign letter=\"{esp}\""));
    lines.push(format!("create partition msr size={}", plan.msr_mb));
    lines.push(format!("create partition primary size={}", plan.windows_mb));
    lines.push(String::from("format quick fs=ntfs label=\"Windows\""));
    lines.push(format!("assign letter=\"{windows}\""));
    lines.push(format!(
        "create partition primary size={}",
        plan.recovery_mb
    ));
    lines.push(String::from("format quick fs=ntfs label=\"Recovery\""));
    lines.push(format!("assign letter=\"{recovery}\""));
    if let Some(data_mb) = plan.data_mb {
        let Some(data_letter) = letters.data else {
            return Err(String::from("The data partition needs a drive letter"));
        };
        let data = data_letter.to_ascii_uppercase();
        lines.push(format!("create partition primary size={data_mb}"));
        lines.push(String::from("format quick fs=ntfs label=\"Data\""));
        lines.push(format!("assign letter=\"{data}\""));
    }
    lines.push(String::from("exit"));
    return Ok(format!("{}\r\n", lines.join("\r\n")));
}

pub fn hide_recovery_script(disk: u32, recovery_partition: u32, recovery_letter: char) -> String {
    debug_assert!(validate_letter(recovery_letter, "Recovery").is_ok());
    let lines = [
        format!("select disk {disk}"),
        format!("select partition {recovery_partition}"),
        format!("set id=\"{RECOVERY_PARTITION_GUID}\""),
        String::from("gpt attributes=0x8000000000000001"),
        format!(
            "remove letter={} noerr",
            recovery_letter.to_ascii_uppercase()
        ),
        String::from("exit"),
    ];
    return format!("{}\r\n", lines.join("\r\n"));
}

pub fn release_letter_scripts(letters: &[char]) -> Vec<String> {
    let mut seen: Vec<char> = Vec::new();
    for letter in letters {
        let upper = letter.to_ascii_uppercase();
        if validate_letter(upper, "Volume").is_ok() && !seen.contains(&upper) {
            seen.push(upper);
        }
    }
    return seen
        .iter()
        .map(|letter| format!("select volume={letter}\r\nremove letter={letter} noerr\r\nexit\r\n"))
        .collect();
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
    pub setreimage_args: Vec<String>,
}

pub fn winre_setup_plan(
    recovery_letter: &str,
    windows_root: &str,
    esp_letter: &str,
) -> Result<WinreSetup, String> {
    let recovery = drive_letter(recovery_letter, "Recovery")?;
    let windows = drive_letter(windows_root, "Windows")?;
    let esp = drive_letter(esp_letter, "ESP")?;
    if recovery == windows || recovery == esp || windows == esp {
        return Err(format!(
            "The recovery, Windows and ESP volumes need different drive letters: recovery={recovery}, Windows={windows}, ESP={esp}."
        ));
    }
    let recovery_dir = format!("{recovery}:\\Recovery\\WindowsRE");
    let dest_wim = format!("{recovery_dir}\\Winre.wim");
    let source_wim = format!("{windows}:\\Windows\\System32\\Recovery\\Winre.wim");
    let reagentc_exe = format!("{windows}:\\Windows\\System32\\Reagentc.exe");
    let windows_dir = format!("{windows}:\\Windows");
    let setreimage_args = vec![
        String::from("/setreimage"),
        String::from("/path"),
        recovery_dir.clone(),
        String::from("/target"),
        windows_dir,
    ];
    return Ok(WinreSetup {
        recovery_dir,
        source_wim,
        dest_wim,
        reagentc_exe,
        setreimage_args,
    });
}

fn drive_letter(volume: &str, label: &str) -> Result<char, String> {
    let normalized = normalize_volume(volume, label)?;
    let letter = normalized.as_bytes()[0] as char;
    if letter.eq_ignore_ascii_case(&'X') {
        return Err(format!(
            "Invalid {label} drive letter: '{volume}'. X: is reserved for WinPE."
        ));
    }
    return Ok(letter.to_ascii_uppercase());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_letters_validate() {
        let letters = VolumeLetters {
            esp: 's',
            windows: 'w',
            recovery: 'r',
            data: Some('d'),
        };
        assert!(letters.validate().is_ok());
        let no_data = VolumeLetters {
            esp: 'E',
            windows: 'F',
            recovery: 'G',
            data: None,
        };
        assert!(no_data.validate().is_ok());
        assert!(
            VolumeLetters {
                esp: 'X',
                windows: 'W',
                recovery: 'R',
                data: None
            }
            .validate()
            .is_err()
        );
        assert!(
            VolumeLetters {
                esp: 'S',
                windows: 'W',
                recovery: 'R',
                data: Some('X')
            }
            .validate()
            .is_err()
        );
        assert!(
            VolumeLetters {
                esp: '1',
                windows: 'W',
                recovery: 'R',
                data: None
            }
            .validate()
            .is_err()
        );
        assert!(
            VolumeLetters {
                esp: 'S',
                windows: 'S',
                recovery: 'R',
                data: None
            }
            .validate()
            .is_err()
        );
        assert!(
            VolumeLetters {
                esp: 'S',
                windows: 'W',
                recovery: 's',
                data: None
            }
            .validate()
            .is_err()
        );
        assert!(
            VolumeLetters {
                esp: 'S',
                windows: 'W',
                recovery: 'R',
                data: Some('w')
            }
            .validate()
            .is_err()
        );
        assert!(
            VolumeLetters {
                esp: 'S',
                windows: 'W',
                recovery: 'R',
                data: Some('S')
            }
            .validate()
            .is_err()
        );
        return;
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
        let letters = VolumeLetters {
            esp: 'E',
            windows: 'G',
            recovery: 'H',
            data: None,
        };
        let script = diskpart_script(2, &plan, &letters).unwrap();
        let expected = "select disk 2\r\n\
convert gpt\r\n\
create partition efi size=300\r\n\
format quick fs=fat32 label=\"System\"\r\n\
assign letter=\"E\"\r\n\
create partition msr size=16\r\n\
create partition primary size=50000\r\n\
format quick fs=ntfs label=\"Windows\"\r\n\
assign letter=\"G\"\r\n\
create partition primary size=1024\r\n\
format quick fs=ntfs label=\"Recovery\"\r\n\
assign letter=\"H\"\r\n\
exit\r\n";
        assert_eq!(script, expected);
        assert!(!script.to_ascii_lowercase().contains("clean"));
        assert!(!script.contains("set id"));
        assert!(!script.contains("gpt attributes"));
        assert!(!script.contains("remove"));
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
        let letters = VolumeLetters {
            esp: 'E',
            windows: 'G',
            recovery: 'H',
            data: Some('J'),
        };
        let script = diskpart_script(0, &plan, &letters).unwrap();
        let expected_tail = "assign letter=\"H\"\r\n\
create partition primary size=24194\r\n\
format quick fs=ntfs label=\"Data\"\r\n\
assign letter=\"J\"\r\n\
exit\r\n";
        assert!(script.ends_with(expected_tail), "{script}");
        let recovery = script.find("label=\"Recovery\"").unwrap();
        let data = script.find("label=\"Data\"").unwrap();
        assert!(recovery < data);
    }

    #[test]
    fn diskpart_script_requires_data_letter_and_validates_letters() {
        let data_plan = PartitionPlan {
            esp_mb: 300,
            msr_mb: 16,
            windows_mb: 40000,
            recovery_mb: 1024,
            data_mb: Some(24194),
            reserved_mb: 2,
        };
        let no_data = VolumeLetters {
            esp: 'S',
            windows: 'W',
            recovery: 'R',
            data: None,
        };
        assert!(diskpart_script(0, &data_plan, &no_data).is_err());
        let whole_plan = PartitionPlan {
            data_mb: None,
            ..data_plan.clone()
        };
        let with_data = VolumeLetters {
            esp: 'S',
            windows: 'W',
            recovery: 'R',
            data: Some('D'),
        };
        let script = diskpart_script(0, &whole_plan, &with_data).unwrap();
        assert!(!script.contains("label=\"Data\""));
        assert!(!script.contains("assign letter=\"D\""));
        let bad_letters = VolumeLetters {
            esp: 'S',
            windows: 'S',
            recovery: 'R',
            data: None,
        };
        assert!(diskpart_script(0, &whole_plan, &bad_letters).is_err());
    }

    #[test]
    fn hide_recovery_script_sets_type_attributes_and_removes_letter() {
        let script = hide_recovery_script(2, RECOVERY_PARTITION_NUMBER, 'R');
        let expected = "select disk 2\r\n\
select partition 4\r\n\
set id=\"de94bba4-06d1-4d40-a16a-bfd50179d6ac\"\r\n\
gpt attributes=0x8000000000000001\r\n\
remove letter=R noerr\r\n\
exit\r\n";
        assert_eq!(script, expected);
        let set_id = script.find("set id=").unwrap();
        let attributes = script.find("gpt attributes=").unwrap();
        let remove = script.find("remove letter=R noerr\r\n").unwrap();
        assert!(set_id < attributes);
        assert!(attributes < remove);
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
        let plan = winre_setup_plan("R", "W:", "S").unwrap();
        assert_eq!(plan.recovery_dir, r"R:\Recovery\WindowsRE");
        assert_eq!(plan.dest_wim, r"R:\Recovery\WindowsRE\Winre.wim");
        assert_eq!(plan.source_wim, r"W:\Windows\System32\Recovery\Winre.wim");
        assert_eq!(plan.reagentc_exe, r"W:\Windows\System32\Reagentc.exe");
        assert_eq!(
            plan.setreimage_args,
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
        let plan = winre_setup_plan("r:", r"W:\", "s:").unwrap();
        assert_eq!(plan.recovery_dir, r"R:\Recovery\WindowsRE");
        assert_eq!(plan.reagentc_exe, r"W:\Windows\System32\Reagentc.exe");
    }

    #[test]
    fn winre_setup_plan_rejects_bad_inputs() {
        assert!(winre_setup_plan("", "W:", "S").is_err());
        assert!(winre_setup_plan("RR", "W:", "S").is_err());
        assert!(winre_setup_plan("1", "W:", "S").is_err());
        assert!(winre_setup_plan("R", "", "S").is_err());
        assert!(winre_setup_plan("R", "W:", "").is_err());
        assert!(winre_setup_plan("X", "W:", "S").is_err());
        assert!(winre_setup_plan("R", "X:", "S").is_err());
        assert!(winre_setup_plan("R", "W:", "X").is_err());
        assert!(winre_setup_plan("R", "W:", "R").is_err());
        assert!(winre_setup_plan("R", "W:", "W").is_err());
    }
}

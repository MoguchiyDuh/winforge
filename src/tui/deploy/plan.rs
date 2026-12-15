use std::fmt;
use std::path::PathBuf;

use crate::tui::deploy::disks::{Disk, Volume};
use crate::tui::deploy::layout::{Layout, PartitionPlan, format_size};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractionTier {
    Auto,
    Guided,
    Shell,
}

impl InteractionTier {
    pub fn label(self) -> &'static str {
        return match self {
            InteractionTier::Auto => "Auto",
            InteractionTier::Guided => "Guided",
            InteractionTier::Shell => "Shell",
        };
    }

    pub fn next(self) -> InteractionTier {
        return match self {
            InteractionTier::Auto => InteractionTier::Guided,
            InteractionTier::Guided => InteractionTier::Shell,
            InteractionTier::Shell => InteractionTier::Auto,
        };
    }

    pub fn parse(text: &str) -> Option<InteractionTier> {
        return match text.to_ascii_lowercase().as_str() {
            "auto" => Some(InteractionTier::Auto),
            "guided" => Some(InteractionTier::Guided),
            "shell" => Some(InteractionTier::Shell),
            _ => None,
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WipeChoice {
    Wipe,
    Preserve,
}

impl WipeChoice {
    pub fn parse(text: &str) -> Option<WipeChoice> {
        return match text.to_ascii_lowercase().as_str() {
            "wipe" | "clean" => Some(WipeChoice::Wipe),
            "preserve" | "keep" => Some(WipeChoice::Preserve),
            _ => None,
        };
    }
}

pub fn choose_tier(disks: &[Disk], intent: Option<WipeChoice>) -> InteractionTier {
    if disks.len() != 1 {
        return InteractionTier::Guided;
    }
    let disk = &disks[0];
    if !disk.is_candidate() {
        return InteractionTier::Guided;
    }
    let has_content = !disk.is_empty();
    if has_content && intent.is_none() {
        return InteractionTier::Guided;
    }
    return InteractionTier::Auto;
}

pub fn has_existing_content(disk: &Disk) -> bool {
    return !disk.is_empty();
}

pub fn wipe_confirm_lines(disk: &Disk, layout: &Layout, plan: &PartitionPlan) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "disk {}: {} ({}) on {}",
        disk.number,
        disk.model,
        format_size(disk.size_bytes),
        disk.bus.label()
    ));
    lines.push(format!("layout: {}", layout.label()));
    if disk.volumes.is_empty() {
        lines.push(String::from("existing content: empty"));
    } else {
        lines.push(String::from("existing content erased:"));
        for volume in &disk.volumes {
            lines.push(volume_line(volume));
        }
    }
    lines.push(String::from("new partition table (GPT):"));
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
    lines.push(String::from(
        "all data on this disk is erased; other disks are not touched",
    ));
    return lines;
}

fn volume_line(volume: &Volume) -> String {
    let kind = if volume.windows {
        "Windows install"
    } else {
        "data volume"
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

pub fn validate_username(username: &str) -> Result<(), String> {
    if username.is_empty() {
        return Err(String::from("username cannot be empty"));
    }
    if username.trim() != username {
        return Err(String::from("username cannot start or end with spaces"));
    }
    if username.chars().count() > 20 {
        return Err(String::from("username must be 20 characters or fewer"));
    }
    if username.ends_with('.') {
        return Err(String::from("username cannot end with a period"));
    }
    if username.chars().any(|ch| {
        ch.is_control()
            || matches!(
                ch,
                '"' | '/'
                    | '\\'
                    | '['
                    | ']'
                    | ':'
                    | ';'
                    | '|'
                    | '='
                    | ','
                    | '+'
                    | '*'
                    | '?'
                    | '<'
                    | '>'
                    | '@'
            )
    }) {
        return Err(String::from(
            "username cannot contain any of \"/\\[]:;|=,+*?<>@",
        ));
    }
    if username.chars().all(|ch| ch == '.' || ch.is_whitespace()) {
        return Err(String::from("username cannot be only dots or spaces"));
    }
    let upper = username.to_ascii_uppercase();
    if is_reserved_name(&upper) {
        return Err(format!("'{username}' is a reserved Windows device name"));
    }
    return Ok(());
}

fn is_reserved_name(upper: &str) -> bool {
    if matches!(upper, "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$") {
        return true;
    }
    for prefix in ["COM", "LPT"] {
        if let Some(rest) = upper.strip_prefix(prefix)
            && rest.len() == 1
            && rest.as_bytes()[0].is_ascii_digit()
        {
            return true;
        }
    }
    return false;
}

pub fn validate_password(password: &str, confirm: &str) -> Result<(), String> {
    if password.is_empty() {
        return Err(String::from("password cannot be empty"));
    }
    if password.chars().count() > 127 {
        return Err(String::from("password is too long"));
    }
    if password.chars().any(char::is_control) {
        return Err(String::from("password cannot contain control characters"));
    }
    if password != confirm {
        return Err(String::from("passwords do not match"));
    }
    return Ok(());
}

pub fn validate_credentials(username: &str, password: &str, confirm: &str) -> Result<(), String> {
    validate_username(username)?;
    validate_password(password, confirm)?;
    return Ok(());
}

#[derive(Clone, PartialEq, Eq)]
pub struct DeployPlan {
    pub tier: InteractionTier,
    pub disk_number: u32,
    pub disk_model: String,
    pub disk_bytes: u64,
    pub layout: Layout,
    pub partition_plan: PartitionPlan,
    pub image_path: Option<PathBuf>,
    pub edition_index: u32,
    pub edition_name: String,
    pub tweak_ids: Vec<String>,
    pub username: String,
    pub password: String,
    pub wipe_choice: Option<WipeChoice>,
}

impl fmt::Debug for DeployPlan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        return formatter
            .debug_struct("DeployPlan")
            .field("tier", &self.tier)
            .field("disk_number", &self.disk_number)
            .field("disk_model", &self.disk_model)
            .field("disk_bytes", &self.disk_bytes)
            .field("layout", &self.layout)
            .field("partition_plan", &self.partition_plan)
            .field("image_path", &self.image_path)
            .field("edition_index", &self.edition_index)
            .field("edition_name", &self.edition_name)
            .field("tweak_ids", &self.tweak_ids)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("wipe_choice", &self.wipe_choice)
            .finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::deploy::disks::Bus;
    use crate::tui::deploy::layout::{self, GIB};

    fn disk(volumes: Vec<Volume>) -> Disk {
        return Disk {
            number: 0,
            model: String::from("ACME SSD"),
            size_bytes: 512 * GIB,
            bus: Bus::Nvme,
            removable: false,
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
    fn auto_for_single_empty_fixed_disk() {
        let disks = vec![disk(Vec::new())];
        assert_eq!(choose_tier(&disks, None), InteractionTier::Auto);
        assert!(!has_existing_content(&disks[0]));
    }

    #[test]
    fn guided_for_multiple_or_non_candidate_disks() {
        let first = disk(Vec::new());
        let mut second = disk(Vec::new());
        second.number = 1;
        assert_eq!(
            choose_tier(&[first.clone(), second], None),
            InteractionTier::Guided
        );
        let mut usb = disk(Vec::new());
        usb.bus = Bus::Usb;
        assert_eq!(choose_tier(&[usb], None), InteractionTier::Guided);
        assert_eq!(choose_tier(&[], None), InteractionTier::Guided);
    }

    #[test]
    fn existing_install_escalates_unless_intent_is_predeclared() {
        let target = disk(vec![windows_volume()]);
        assert_eq!(
            choose_tier(std::slice::from_ref(&target), None),
            InteractionTier::Guided
        );
        assert_eq!(
            choose_tier(std::slice::from_ref(&target), Some(WipeChoice::Wipe)),
            InteractionTier::Auto
        );
        assert_eq!(
            choose_tier(&[target], Some(WipeChoice::Preserve)),
            InteractionTier::Auto
        );
    }

    #[test]
    fn tier_cycles_and_parses() {
        assert_eq!(InteractionTier::Auto.next(), InteractionTier::Guided);
        assert_eq!(InteractionTier::Guided.next(), InteractionTier::Shell);
        assert_eq!(InteractionTier::Shell.next(), InteractionTier::Auto);
        assert_eq!(
            InteractionTier::parse("guided"),
            Some(InteractionTier::Guided)
        );
        assert_eq!(
            InteractionTier::parse("shell"),
            Some(InteractionTier::Shell)
        );
        assert_eq!(InteractionTier::parse("auto"), Some(InteractionTier::Auto));
        assert_eq!(InteractionTier::parse("other"), None);
        assert_eq!(WipeChoice::parse("wipe"), Some(WipeChoice::Wipe));
        assert_eq!(WipeChoice::parse("preserve"), Some(WipeChoice::Preserve));
        assert_eq!(WipeChoice::parse("x"), None);
    }

    #[test]
    fn username_validation_rejects_bad_names() {
        assert!(validate_username("alice").is_ok());
        assert!(validate_username("Alice Smith").is_ok());
        assert!(validate_username("o'brien").is_ok());
        assert!(validate_username("").is_err());
        assert!(validate_username(" alice").is_err());
        assert!(validate_username("alice.").is_err());
        assert!(validate_username("a".repeat(21).as_str()).is_err());
        assert!(validate_username("bad/name").is_err());
        assert!(validate_username("bad@name").is_err());
        assert!(validate_username("bad+name").is_err());
        assert!(validate_username("bad:name").is_err());
        assert!(validate_username("CON").is_err());
        assert!(validate_username("com1").is_err());
        assert!(validate_username("lpt9").is_err());
        assert!(validate_username("...").is_err());
        assert!(validate_username("ok_name-1.2").is_ok());
    }

    #[test]
    fn password_validation_checks_empty_match_and_control() {
        assert!(validate_password("s3cret!", "s3cret!").is_ok());
        assert!(validate_password("", "").is_err());
        assert!(validate_password("abc", "abd").is_err());
        assert!(validate_password("a\nb", "a\nb").is_err());
        assert!(validate_password(&"x".repeat(128), &"x".repeat(128)).is_err());
        assert!(validate_credentials("alice", "pass", "pass").is_ok());
        assert!(validate_credentials("alice", "pass", "no").is_err());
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
        let lines = wipe_confirm_lines(&target, &layout, &partition_plan);
        let text = lines.join("\n");
        assert!(text.contains("disk 2"));
        assert!(text.contains("ACME SSD"));
        assert!(text.contains("Windows install C:"));
        assert!(text.contains("data volume D:"));
        assert!(text.contains("Windows C:"));
        assert!(text.contains("EFI system"));
        assert!(text.contains("MSR"));
        assert!(text.contains("WinRE recovery"));
        assert!(text.contains("other disks are not touched"));
        assert!(!text.contains("Disk 1"));
    }

    #[test]
    fn plan_debug_redacts_password() {
        let target = disk(Vec::new());
        let layout = Layout::WholeDisk;
        let partition_plan = layout::plan(target.size_bytes, &layout).unwrap();
        let plan = DeployPlan {
            tier: InteractionTier::Auto,
            disk_number: target.number,
            disk_model: target.model.clone(),
            disk_bytes: target.size_bytes,
            layout,
            partition_plan,
            image_path: Some(PathBuf::from(r"D:\sources\install.wim")),
            edition_index: 3,
            edition_name: String::from("Windows 11 Pro"),
            tweak_ids: vec![String::from("telemetry-policy")],
            username: String::from("alice"),
            password: String::from("hunter2"),
            wipe_choice: None,
        };
        let debug = format!("{plan:?}");
        assert!(!debug.contains("hunter2"));
        assert!(debug.contains("<redacted>"));
        assert!(debug.contains("install.wim"));
    }
}

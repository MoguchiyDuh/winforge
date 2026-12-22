use std::fmt;
use std::path::PathBuf;

use crate::deploy::config::WipeMode;
use crate::deploy::disks::Disk;
use crate::deploy::layout::{Layout, PartitionPlan};
use crate::schema::{Build, Os};

pub fn is_home_edition(name: &str) -> bool {
    return name.to_ascii_lowercase().contains("home");
}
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
pub fn validate_username(username: &str) -> Result<(), String> {
    if username.is_empty() {
        return Err(String::from("Enter a username."));
    }
    if username.trim() != username {
        return Err(String::from(
            "The username can't start or end with a space.",
        ));
    }
    if username.chars().count() > 20 {
        return Err(String::from("The username must be 20 characters or fewer."));
    }
    if username.ends_with('.') {
        return Err(String::from("The username can't end with a period."));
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
                    | '%'
            )
    }) {
        return Err(String::from(
            "The username can't contain any of \"/\\[]:;|=,+*?<>@%.",
        ));
    }
    if username.chars().all(|ch| ch == '.' || ch.is_whitespace()) {
        return Err(String::from("The username can't be only dots or spaces."));
    }
    let upper = username.to_ascii_uppercase();
    if upper == "NONE" {
        return Err(String::from(
            "Windows doesn't allow the username 'NONE'. Choose another name.",
        ));
    }
    if is_reserved_name(&upper) {
        return Err(format!(
            "The username '{username}' is a reserved Windows device name. Choose another name."
        ));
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
        return Err(String::from("Enter a password."));
    }
    if password.chars().count() > 127 {
        return Err(String::from(
            "The password must be 127 characters or fewer.",
        ));
    }
    if password.chars().any(char::is_control) {
        return Err(String::from(
            "The password can't contain control characters.",
        ));
    }
    if password != confirm {
        return Err(String::from("The passwords don't match."));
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
    pub target_os: Option<Os>,
    pub target_build: Option<Build>,
    pub tweak_ids: Vec<String>,
    pub username: String,
    pub password: String,
    pub wipe_choice: Option<WipeChoice>,
    pub wipe_mode: Option<WipeMode>,
    pub locale: Option<String>,
    pub keyboard: Option<String>,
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
            .field("target_os", &self.target_os)
            .field("target_build", &self.target_build)
            .field("tweak_ids", &self.tweak_ids)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("wipe_choice", &self.wipe_choice)
            .field("wipe_mode", &self.wipe_mode)
            .field("locale", &self.locale)
            .field("keyboard", &self.keyboard)
            .finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deploy::disks::{Bus, Volume};
    use crate::deploy::layout::{self, GIB};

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
    fn partitioned_unmounted_disk_has_content_but_no_preserve() {
        let mut target = disk(Vec::new());
        target.partitioned = true;
        assert!(has_existing_content(&target));
        assert_eq!(
            choose_tier(std::slice::from_ref(&target), None),
            InteractionTier::Guided
        );
        assert!(!target.has_windows());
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
            target_os: None,
            target_build: None,
            tweak_ids: vec![String::from("telemetry-policy")],
            username: String::from("alice"),
            password: String::from("hunter2"),
            wipe_choice: None,
            wipe_mode: None,
            locale: None,
            keyboard: None,
        };
        let debug = format!("{plan:?}");
        assert!(!debug.contains("hunter2"));
        assert!(debug.contains("<redacted>"));
        assert!(debug.contains("install.wim"));
    }
}

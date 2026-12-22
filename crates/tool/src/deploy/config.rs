use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::deploy::disks::Disk;
use crate::deploy::driver::DriverOptions;
use crate::deploy::extras::{RecoveryKeyExport, preseed_plan};
use crate::deploy::layout::{self, GIB};
use crate::deploy::plan::{
    DeployPlan, InteractionTier, WipeChoice, validate_password, validate_username,
};
use crate::schema::{Build, Os};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeployConfig {
    pub disk: DiskSelection,
    pub layout: Layout,
    #[serde(default)]
    pub edition: Edition,
    pub credentials: Credentials,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pc_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyboard: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wifi: Option<WifiConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wipe: Option<WipeMode>,
    #[serde(default)]
    pub encryption: EncryptionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitlocker: Option<BitLockerConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tweaks: Option<TweakSelection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BitLockerConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export: Option<String>,
    #[serde(default)]
    pub show_on_screen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TweakSelection {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiskSelection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LayoutMode {
    #[default]
    Whole,
    Split,
    KeepOtherDisks,
    Advanced,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    #[serde(default)]
    pub mode: LayoutMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub c_size_gb: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credentials {
    #[serde(default)]
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WifiConfig {
    pub ssid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WipeMode {
    #[default]
    #[serde(alias = "quick")]
    Fast,
    #[serde(
        alias = "overwrite",
        alias = "zero-fill",
        alias = "zero_fill",
        alias = "secure-erase",
        alias = "secure_erase",
        alias = "crypto-erase",
        alias = "crypto_erase"
    )]
    Secure,
}

impl WipeMode {
    pub fn parse(text: &str) -> Option<WipeMode> {
        return match text.to_ascii_lowercase().as_str() {
            "fast" | "quick" => Some(WipeMode::Fast),
            "secure" | "overwrite" | "zero-fill" | "zero_fill" | "secure-erase"
            | "secure_erase" | "crypto-erase" | "crypto_erase" => Some(WipeMode::Secure),
            _ => None,
        };
    }

    pub fn label(self) -> &'static str {
        return match self {
            WipeMode::Fast => "fast",
            WipeMode::Secure => "secure",
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EncryptionMode {
    #[default]
    Auto,
    None,
    #[serde(rename = "bitlocker")]
    BitLocker,
}

pub(crate) fn load_config(text: &str) -> Result<DeployConfig, String> {
    let mut config = toml::from_str::<DeployConfig>(text)
        .map_err(|err| format!("Can't read the deploy config: {err}"))?;
    let (locale, keyboard) =
        crate::deploy::intl::resolve_pair(config.locale.as_deref(), config.keyboard.as_deref())?;
    config.locale = locale;
    config.keyboard = keyboard;
    return Ok(config);
}

pub(crate) fn plan_from_config(
    config: &DeployConfig,
    disks: &[Disk],
    image_path: Option<PathBuf>,
    tweak_ids: Vec<String>,
    target_build: Option<Build>,
) -> Result<DeployPlan, String> {
    if config.disk.serial.is_some() {
        return Err(String::from(
            "disk.serial can't be checked from WinPE. Select the disk with disk.number or disk.model.",
        ));
    }
    let disk = select_config_disk(config, disks)?;
    if !config.credentials.username.is_empty() {
        validate_username(&config.credentials.username)?;
    }
    validate_password(&config.credentials.password, &config.credentials.password)?;
    let layout = config_layout(config)?;
    let partition_plan = layout::plan(disk.size_bytes, &layout)?;
    let Some(index) = config.edition.index else {
        return Err(String::from(
            "edition.index is missing from the deploy config.",
        ));
    };
    if index == 0 {
        return Err(String::from("edition.index must be 1 or more."));
    }
    let edition_name = config
        .edition
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(|| format!("Edition {index}"), str::to_owned);
    let target_os = target_build.map(|build| Os::from_build(build.number));
    let locale = config.locale.clone();
    let keyboard = config.keyboard.clone();
    let mut ids = tweak_ids;
    ids.sort();
    ids.dedup();
    return Ok(DeployPlan {
        tier: InteractionTier::Shell,
        disk_number: disk.number,
        disk_model: disk.model.clone(),
        disk_bytes: disk.size_bytes,
        layout,
        partition_plan,
        image_path,
        edition_index: index,
        edition_name,
        target_os,
        target_build,
        tweak_ids: ids,
        username: config.credentials.username.clone(),
        password: config.credentials.password.clone(),
        wipe_choice: Some(WipeChoice::Wipe),
        wipe_mode: config.wipe,
        locale,
        keyboard,
    });
}

fn select_config_disk<'a>(config: &DeployConfig, disks: &'a [Disk]) -> Result<&'a Disk, String> {
    if disks.is_empty() {
        return Err(String::from(
            "No disks were found. Check that the disk is connected and run winforge again.",
        ));
    }
    if config.disk.number.is_none() && config.disk.model.is_none() {
        let mut internal = disks.iter().filter(|disk| disk.is_candidate());
        let Some(disk) = internal.next() else {
            return Err(String::from(
                "No internal disk was found. USB and removable disks can't be used.",
            ));
        };
        if internal.next().is_none() {
            return Ok(disk);
        }
        return Err(String::from(
            "More than one disk is available. Set disk.number or disk.model in the config.",
        ));
    }
    let matches = disks
        .iter()
        .filter(|disk| {
            if let Some(number) = config.disk.number
                && disk.number != number
            {
                return false;
            }
            if let Some(model) = config.disk.model.as_deref()
                && !disk.model.trim().eq_ignore_ascii_case(model.trim())
            {
                return false;
            }
            return true;
        })
        .collect::<Vec<&Disk>>();
    return match matches.len() {
        0 => Err(String::from(
            "No disk matches disk.number or disk.model in the config.",
        )),
        1 if !matches[0].is_candidate() => Err(format!(
            "Disk {} ({}) is a USB or removable disk and can't be used.",
            matches[0].number,
            matches[0].model.trim()
        )),
        1 => Ok(matches[0]),
        _ => Err(String::from(
            "More than one disk matches. Add disk.number or a more specific disk.model.",
        )),
    };
}

fn config_layout(config: &DeployConfig) -> Result<layout::Layout, String> {
    return match config.layout.mode {
        LayoutMode::Whole => Ok(layout::Layout::WholeDisk),
        LayoutMode::KeepOtherDisks => Ok(layout::Layout::KeepOtherDisks),
        LayoutMode::Split => {
            let Some(gb) = config.layout.c_size_gb else {
                return Err(String::from(
                    "layout.c_size_gb is required when layout.mode is \"split\".",
                ));
            };
            Ok(layout::Layout::WithData {
                c_bytes: u64::from(gb) * GIB,
            })
        }
        LayoutMode::Advanced => {
            let Some(gb) = config.layout.c_size_gb else {
                return Err(String::from(
                    "layout.c_size_gb is required when layout.mode is \"advanced\".",
                ));
            };
            Ok(layout::Layout::Advanced {
                c_bytes: u64::from(gb) * GIB,
                data: false,
            })
        }
    };
}

pub(crate) fn options_from_config(
    config: &DeployConfig,
    disks: &[Disk],
) -> Result<DriverOptions, String> {
    let disk = select_config_disk(config, disks)?;
    let preseed = preseed_plan(config)?;
    let bitlocker = config.bitlocker.clone().unwrap_or_default();
    if config.encryption != EncryptionMode::BitLocker
        && (bitlocker.pin.is_some() || bitlocker.export.is_some() || bitlocker.show_on_screen)
    {
        return Err(String::from(
            "BitLocker settings require encryption = \"bitlocker\" in the config.",
        ));
    }
    return Ok(DriverOptions {
        wipe_mode: config.wipe,
        encryption: config.encryption,
        bitlocker_export: RecoveryKeyExport {
            file_path: bitlocker.export,
            show_on_screen: bitlocker.show_on_screen,
            ..RecoveryKeyExport::default()
        },
        bitlocker_pin: bitlocker.pin,
        preseed: Some(preseed),
        disk_bus: Some(disk.bus),
        ..DriverOptions::default()
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deploy::disks::Bus;
    use crate::deploy::layout::Role;

    const CONFIG: &str = r#"
pc_name = "WINFORGE-PC"
locale = "en-US"
keyboard = "0409:00000409"
timezone = "UTC"
wipe = "zero-fill"
encryption = "bitlocker"

[bitlocker]
pin = "123456"
export = 'winforge-bitlocker-recovery.txt'
show_on_screen = true

[disk]
number = 2
model = "Example SSD"

[layout]
mode = "split"
c_size_gb = 120

[edition]
index = 6
name = "Windows 11 Pro"

[credentials]
username = "alice"
password = "secret"

[wifi]
ssid = "HomeNet"
password = "wifi-secret"
"#;

    #[test]
    fn wipe_modes_accept_the_old_names() {
        for text in ["fast", "Quick"] {
            assert_eq!(WipeMode::parse(text), Some(WipeMode::Fast));
        }
        for text in [
            "secure",
            "Overwrite",
            "zero-fill",
            "zero_fill",
            "secure-erase",
            "secure_erase",
            "crypto-erase",
            "crypto_erase",
        ] {
            assert_eq!(WipeMode::parse(text), Some(WipeMode::Secure), "{text}");
        }
        assert_eq!(WipeMode::parse("clean"), None);
        return;
    }

    #[test]
    fn toml_round_trip() {
        let config = toml::from_str::<DeployConfig>(CONFIG).expect("config must parse");
        assert_eq!(config.disk.number, Some(2));
        assert_eq!(config.disk.model.as_deref(), Some("Example SSD"));
        assert_eq!(config.layout.mode, LayoutMode::Split);
        assert_eq!(config.layout.c_size_gb, Some(120));
        assert_eq!(config.edition.index, Some(6));
        assert_eq!(config.edition.name.as_deref(), Some("Windows 11 Pro"));
        assert_eq!(config.credentials.username, "alice");
        assert_eq!(config.credentials.password, "secret");
        assert_eq!(config.pc_name.as_deref(), Some("WINFORGE-PC"));
        assert_eq!(config.locale.as_deref(), Some("en-US"));
        assert_eq!(config.keyboard.as_deref(), Some("0409:00000409"));
        assert_eq!(config.timezone.as_deref(), Some("UTC"));
        assert_eq!(config.wipe, Some(WipeMode::Secure));
        assert_eq!(config.encryption, EncryptionMode::BitLocker);
        let bitlocker = config.bitlocker.as_ref().expect("bitlocker section");
        assert_eq!(bitlocker.pin.as_deref(), Some("123456"));
        assert_eq!(
            bitlocker.export.as_deref(),
            Some(r"winforge-bitlocker-recovery.txt")
        );
        assert!(bitlocker.show_on_screen);
        let wifi = config.wifi.as_ref().unwrap();
        assert_eq!(wifi.ssid, "HomeNet");
        assert_eq!(wifi.password.as_deref(), Some("wifi-secret"));
        let text = toml::to_string_pretty(&config).expect("config must serialize");
        let again = toml::from_str::<DeployConfig>(&text).expect("serialized config must parse");
        assert_eq!(again, config);
        return;
    }

    #[test]
    fn defaults_and_minimal_config() {
        let text = r#"
[disk]
number = 0

[layout]
mode = "whole"

[edition]
index = 1

[credentials]
username = "user"
password = "pass"
"#;
        let config = toml::from_str::<DeployConfig>(text).expect("minimal config must parse");
        assert_eq!(config.layout.mode, LayoutMode::Whole);
        assert_eq!(config.layout.c_size_gb, None);
        assert_eq!(config.wipe, None);
        assert_eq!(config.encryption, EncryptionMode::Auto);
        assert_eq!(config.pc_name, None);
        assert_eq!(config.wifi, None);
        assert_eq!(config.bitlocker, None);
        let empty_layout = text.replace("mode = \"whole\"", "");
        let config =
            toml::from_str::<DeployConfig>(&empty_layout).expect("default layout must parse");
        assert_eq!(config.layout.mode, LayoutMode::Whole);
        return;
    }

    #[test]
    fn edition_section_may_be_omitted() {
        let text = r#"
[disk]
number = 0

[layout]
mode = "whole"

[credentials]
username = "user"
password = "pass"
"#;
        let config = toml::from_str::<DeployConfig>(text).expect("config without edition parses");
        assert_eq!(config.edition, Edition::default());
        assert_eq!(config.edition.index, None);
        assert_eq!(config.edition.name, None);
        return;
    }

    #[test]
    fn tweaks_selection_parses_and_round_trips() {
        let text = format!(
            "{CONFIG}\n[tweaks]\npacks = [\"privacy\", \"debloat\"]\nids = [\"copilot-remove-app\"]\n"
        );
        let config = toml::from_str::<DeployConfig>(&text).expect("tweaks config parses");
        let tweaks = config.tweaks.as_ref().expect("tweaks present");
        assert_eq!(tweaks.packs, vec!["privacy", "debloat"]);
        assert_eq!(tweaks.ids, vec!["copilot-remove-app"]);
        let again = toml::to_string_pretty(&config).expect("serialize");
        let parsed = toml::from_str::<DeployConfig>(&again).expect("reparse");
        assert_eq!(parsed, config);
        let none = toml::from_str::<DeployConfig>(CONFIG).unwrap();
        assert_eq!(none.tweaks, None);
        let bad = format!("{CONFIG}\n[tweaks]\nbogus = []\n");
        assert!(toml::from_str::<DeployConfig>(&bad).is_err());
        return;
    }

    #[test]
    fn layout_modes_parse() {
        for (raw, mode) in [
            ("whole", LayoutMode::Whole),
            ("split", LayoutMode::Split),
            ("keep-other-disks", LayoutMode::KeepOtherDisks),
            ("advanced", LayoutMode::Advanced),
        ] {
            let text = CONFIG.replace("mode = \"split\"", &format!("mode = \"{raw}\""));
            let config = toml::from_str::<DeployConfig>(&text).unwrap();
            assert_eq!(config.layout.mode, mode, "{raw}");
        }
        let bad = CONFIG.replace("mode = \"split\"", "mode = \"gpt\"");
        assert!(toml::from_str::<DeployConfig>(&bad).is_err());
        return;
    }

    #[test]
    fn unknown_fields_rejected() {
        let top = CONFIG.replace("locale = \"en-US\"", "locale = \"en-US\"\nextra = true");
        assert!(toml::from_str::<DeployConfig>(&top).is_err());
        let nested = CONFIG.replace(
            "[credentials]\nusername = \"alice\"",
            "[credentials]\nusername = \"alice\"\nadmin = true",
        );
        assert!(toml::from_str::<DeployConfig>(&nested).is_err());
        let layout = CONFIG.replace("c_size_gb = 120", "c_size_gb = 120\nd_size_gb = 40");
        assert!(toml::from_str::<DeployConfig>(&layout).is_err());
        return;
    }

    fn disk(number: u32, model: &str, bytes: u64) -> Disk {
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

    fn config_text() -> String {
        return String::from(
            r#"
pc_name = "WINFORGE-PC"
locale = "en-US"
keyboard = "0409:00000409"
timezone = "UTC"
wipe = "zero-fill"
encryption = "none"

[disk]
number = 2
model = "Example SSD"

[layout]
mode = "split"
c_size_gb = 120

[edition]
index = 6
name = "Windows 11 Pro"

[credentials]
username = "alice"
password = "secret"
"#,
        );
    }

    #[test]
    fn from_config_builds_the_same_plan() {
        let config = load_config(&config_text()).unwrap();
        let disks = vec![
            disk(0, "Other", 128 * GIB),
            disk(2, "Example SSD", 500 * GIB),
        ];
        let plan = plan_from_config(
            &config,
            &disks,
            Some(PathBuf::from(r"D:\sources\install.wim")),
            vec![String::from("b"), String::from("a"), String::from("a")],
            Some(Build {
                number: 26300,
                ubr: 9457,
            }),
        )
        .unwrap();
        assert_eq!(plan.tier, InteractionTier::Shell);
        assert_eq!(plan.disk_number, 2);
        assert_eq!(plan.disk_model, "Example SSD");
        assert_eq!(plan.disk_bytes, 500 * GIB);
        assert_eq!(plan.edition_index, 6);
        assert_eq!(plan.edition_name, "Windows 11 Pro");
        assert_eq!(plan.target_os, Some(Os::Win11));
        assert_eq!(
            plan.target_build,
            Some(Build {
                number: 26300,
                ubr: 9457
            })
        );
        assert_eq!(plan.username, "alice");
        assert_eq!(plan.password, "secret");
        assert_eq!(plan.wipe_choice, Some(WipeChoice::Wipe));
        assert_eq!(plan.wipe_mode, Some(WipeMode::Secure));
        assert_eq!(plan.tweak_ids, vec!["a", "b"]);
        assert_eq!(
            plan.image_path,
            Some(PathBuf::from(r"D:\sources\install.wim"))
        );
        assert_eq!(
            plan.partition_plan
                .partition(Role::Windows)
                .unwrap()
                .size_bytes,
            120 * GIB
        );
        assert!(plan.partition_plan.partition(Role::Data).is_some());
        return;
    }

    #[test]
    fn from_config_rejects_bad_selection_and_layout() {
        let disks = vec![disk(2, "Example SSD", 500 * GIB)];
        let wrong = load_config(&config_text().replace("number = 2", "number = 7")).unwrap();
        assert!(
            plan_from_config(&wrong, &disks, None, Vec::new(), None)
                .unwrap_err()
                .contains("No disk matches")
        );
        let bad_model = load_config(&config_text().replace("Example SSD", "Other")).unwrap();
        assert!(
            plan_from_config(&bad_model, &disks, None, Vec::new(), None)
                .unwrap_err()
                .contains("No disk matches")
        );
        let serial =
            load_config(&config_text().replace("[disk]\nnumber = 2", "[disk]\nserial = \"ABC\""))
                .unwrap();
        assert!(
            plan_from_config(&serial, &disks, None, Vec::new(), None)
                .unwrap_err()
                .contains("disk.serial")
        );
        let split_missing = load_config(&config_text().replace("c_size_gb = 120\n", "")).unwrap();
        assert!(
            plan_from_config(&split_missing, &disks, None, Vec::new(), None)
                .unwrap_err()
                .contains("c_size_gb")
        );
        return;
    }

    #[test]
    fn options_from_config_threads_preseed_wipe_encryption_and_bus() {
        let config = load_config(
            r#"
pc_name = "WINFORGE-PC"
locale = "en-US"
keyboard = "0409:00000409"
timezone = "UTC"
wipe = "zero-fill"
encryption = "bitlocker"

[bitlocker]
pin = "123456"
export = 'winforge-bitlocker-recovery.txt'
show_on_screen = true

[disk]
number = 2

[layout]
mode = "whole"

[edition]
index = 6
name = "Windows 11 Pro"

[credentials]
username = "alice"
password = "secret"

[wifi]
ssid = "HomeNet"
password = "wifi-secret"
"#,
        )
        .unwrap();
        let disks = vec![disk(2, "Example SSD", 500 * GIB)];
        let options = options_from_config(&config, &disks).unwrap();
        assert_eq!(options.wipe_mode, Some(WipeMode::Secure));
        assert_eq!(options.encryption, EncryptionMode::BitLocker);
        assert_eq!(options.bitlocker_pin.as_deref(), Some("123456"));
        assert_eq!(
            options.bitlocker_export.file_path.as_deref(),
            Some(r"winforge-bitlocker-recovery.txt")
        );
        assert!(options.bitlocker_export.show_on_screen);
        assert_eq!(options.disk_bus, Some(Bus::Nvme));
        let preseed = options.preseed.expect("preseed threaded");
        assert_eq!(preseed.secrets, vec!["wifi-secret"]);
        assert_eq!(preseed.computer_name.as_deref(), Some("WINFORGE-PC"));
        assert_eq!(preseed.timezone.as_deref(), Some("UTC"));
        assert!(!preseed.files.is_empty());
        let wrong = load_config(
            r#"
encryption = "none"

[bitlocker]
show_on_screen = true

[disk]
number = 2

[layout]
mode = "whole"

[credentials]
username = "alice"
password = "secret"
"#,
        )
        .unwrap();
        let err = options_from_config(&wrong, &disks).unwrap_err();
        assert!(err.contains("require encryption"), "{err}");
        return;
    }
}

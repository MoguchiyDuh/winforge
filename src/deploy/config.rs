use serde::{Deserialize, Serialize};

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
    #[serde(default)]
    pub wipe: WipeMode,
    #[serde(default)]
    pub encryption: EncryptionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tweaks: Option<TweakSelection>,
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
    Quick,
    ZeroFill,
    CryptoErase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EncryptionMode {
    #[default]
    None,
    #[serde(rename = "bitlocker")]
    BitLocker,
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"
pc_name = "WINFORGE-PC"
locale = "en-US"
keyboard = "0409:00000409"
timezone = "UTC"
wipe = "zero-fill"
encryption = "bitlocker"

[disk]
number = 2
model = "Samsung SSD 980"

[layout]
mode = "split"
c_size_gb = 120

[edition]
index = 6
name = "Windows 11 Pro"

[credentials]
username = "kirill"
password = "secret"

[wifi]
ssid = "HomeNet"
password = "wifi-secret"
"#;

    #[test]
    fn toml_round_trip() {
        let config = toml::from_str::<DeployConfig>(CONFIG).expect("config must parse");
        assert_eq!(config.disk.number, Some(2));
        assert_eq!(config.disk.model.as_deref(), Some("Samsung SSD 980"));
        assert_eq!(config.layout.mode, LayoutMode::Split);
        assert_eq!(config.layout.c_size_gb, Some(120));
        assert_eq!(config.edition.index, Some(6));
        assert_eq!(config.edition.name.as_deref(), Some("Windows 11 Pro"));
        assert_eq!(config.credentials.username, "kirill");
        assert_eq!(config.credentials.password, "secret");
        assert_eq!(config.pc_name.as_deref(), Some("WINFORGE-PC"));
        assert_eq!(config.locale.as_deref(), Some("en-US"));
        assert_eq!(config.keyboard.as_deref(), Some("0409:00000409"));
        assert_eq!(config.timezone.as_deref(), Some("UTC"));
        assert_eq!(config.wipe, WipeMode::ZeroFill);
        assert_eq!(config.encryption, EncryptionMode::BitLocker);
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
        assert_eq!(config.wipe, WipeMode::Quick);
        assert_eq!(config.encryption, EncryptionMode::None);
        assert_eq!(config.pc_name, None);
        assert_eq!(config.wifi, None);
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
            "[credentials]\nusername = \"kirill\"",
            "[credentials]\nusername = \"kirill\"\nadmin = true",
        );
        assert!(toml::from_str::<DeployConfig>(&nested).is_err());
        let layout = CONFIG.replace("c_size_gb = 120", "c_size_gb = 120\nd_size_gb = 40");
        assert!(toml::from_str::<DeployConfig>(&layout).is_err());
        return;
    }
}

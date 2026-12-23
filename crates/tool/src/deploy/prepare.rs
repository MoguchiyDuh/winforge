use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use crate::deploy::backend;
use crate::deploy::config::{
    Credentials, DeployConfig, DiskSelection, Edition, EncryptionMode, Layout, LayoutMode,
    WifiConfig,
};
use crate::sys;
use crate::unattend;

pub const STICK_DIR: &str = r"ventoy\winforge";
pub const EXE_REL: &str = r"ventoy\winforge\winforge.exe";
pub const LAUNCH_REL: &str = r"ventoy\winforge\launch.cmd";
pub const UNATTEND_REL: &str = r"ventoy\winforge\autounattend.xml";
pub const CONFIG_REL: &str = r"ventoy\winforge\deploy-config.toml";
pub const DRIVERS_ZIP_REL: &str = r"ventoy\winforge\drivers.zip";
pub const VENTOY_JSON_REL: &str = r"ventoy\ventoy.json";
pub const TEMPLATE_PLUGIN_PATH: &str = "/ventoy/winforge/autounattend.xml";
pub const DRIVERS_PLUGIN_PATH: &str = "/ventoy/winforge/drivers.zip";
pub const DECOY_USER: &str = "winforge";
pub const TZUTIL_ARGS: [&str; 1] = ["/g"];
pub const LOCALE_SCRIPT: &str = "(Get-WinSystemLocale).Name";
pub const KEYBOARD_SCRIPT: &str =
    "(Get-WinUserLanguageList | ForEach-Object { $_.InputMethodTips }) -join ';'";

const ZIP_VERSION: u16 = 20;
const ZIP_UTF8_FLAG: u16 = 0x0800;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IsoMatcher {
    Image(String),
    Parent(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareOptions {
    pub drive: String,
    pub matcher: IsoMatcher,
    pub drivers: Option<PathBuf>,
    pub capture: bool,
    pub scrub: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StickPaths {
    pub root: String,
}

impl StickPaths {
    pub fn new(root: &str) -> StickPaths {
        return StickPaths {
            root: root.to_owned(),
        };
    }

    fn path(&self, relative: &str) -> PathBuf {
        return Path::new(&self.root).join(relative);
    }

    pub fn exe(&self) -> PathBuf {
        return self.path(EXE_REL);
    }

    pub fn launch(&self) -> PathBuf {
        return self.path(LAUNCH_REL);
    }

    pub fn unattend(&self) -> PathBuf {
        return self.path(UNATTEND_REL);
    }

    pub fn config(&self) -> PathBuf {
        return self.path(CONFIG_REL);
    }

    pub fn drivers_zip(&self) -> PathBuf {
        return self.path(DRIVERS_ZIP_REL);
    }

    pub fn ventoy_json(&self) -> PathBuf {
        return self.path(VENTOY_JSON_REL);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StickPayload {
    pub answer_xml: String,
    pub launch_cmd: String,
    pub ventoy_json: String,
    pub drivers_zip: Option<Vec<u8>>,
    pub config_toml: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrepareReport {
    pub lines: Vec<String>,
    pub files: Vec<String>,
    pub wifi_captured: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapturedSnapshot {
    pub pc_name: Option<String>,
    pub locale: Option<String>,
    pub keyboard: Option<String>,
    pub timezone: Option<String>,
    pub wifi: Option<WifiConfig>,
}

pub fn parse_args(args: &[String]) -> Result<PrepareOptions, String> {
    let mut drive: Option<String> = None;
    let mut matcher = IsoMatcher::Parent(String::from("/"));
    let mut drivers: Option<PathBuf> = None;
    let mut capture = false;
    let mut scrub = false;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--iso" => {
                let value = args.get(index + 1).ok_or_else(|| {
                    String::from("--iso needs an ISO file path or folder path on the stick.")
                })?;
                matcher = parse_iso_matcher(value);
                index += 2;
            }
            "--drivers" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| String::from("--drivers needs a folder path."))?;
                drivers = Some(PathBuf::from(value));
                index += 2;
            }
            "--capture" => {
                capture = true;
                index += 1;
            }
            "--scrub" => {
                scrub = true;
                index += 1;
            }
            other if other.starts_with("--") => {
                return Err(format!("Unknown --prepare-usb option '{other}'."));
            }
            other => {
                if drive.is_some() {
                    return Err(format!("Unexpected argument '{other}'."));
                }
                drive = Some(other.to_owned());
                index += 1;
            }
        }
    }
    let Some(drive) = drive else {
        return Err(String::from(
            "--prepare-usb needs the Ventoy USB stick drive letter.",
        ));
    };
    let drive = normalize_drive(&drive)?;
    return Ok(PrepareOptions {
        drive,
        matcher,
        drivers,
        capture,
        scrub,
    });
}

pub fn parse_iso_matcher(value: &str) -> IsoMatcher {
    let trimmed = value.trim().replace('\\', "/");
    let mut path = if trimmed.starts_with('/') {
        trimmed
    } else {
        format!("/{trimmed}")
    };
    let lowered = path.to_ascii_lowercase();
    let is_file = lowered.ends_with(".iso") || lowered.ends_with(".esd") || path.contains('*');
    if is_file {
        return IsoMatcher::Image(path);
    }
    while path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    return IsoMatcher::Parent(path);
}

pub fn normalize_drive(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let mut chars = trimmed.chars();
    let Some(letter) = chars.next() else {
        return Err(String::from("Enter the USB stick drive letter."));
    };
    if !letter.is_ascii_alphabetic() {
        return Err(format!(
            "Invalid drive '{raw}'. Use a drive letter such as D:."
        ));
    }
    for ch in chars {
        if ch != ':' && ch != '\\' && ch != '/' {
            return Err(format!(
                "Invalid drive '{raw}'. Use a drive letter such as D:."
            ));
        }
    }
    if trimmed.len() > 3 {
        return Err(format!(
            "Invalid drive '{raw}'. Use a drive letter such as D:."
        ));
    }
    return Ok(format!("{}:\\", letter.to_ascii_uppercase()));
}

pub fn winpe_launch_command() -> String {
    return format!(
        r##"X:\Windows\System32\cmd.exe /v:on /c "(for %D in (C D E F G H I J K L M N O P Q R S T U V W X Y Z) do @if exist %D:\{EXE_REL} (call %D:\{LAUNCH_REL} %D: & exit /b !errorlevel!))&echo No USB stick found& pause & exit /b 1""##
    );
}

pub fn launch_script() -> String {
    let lines = [
        "@echo off",
        "setlocal EnableExtensions",
        "set \"WF_ROOT=%~1\"",
        "if \"%WF_ROOT:~-1%\"==\"\\\" set \"WF_ROOT=%WF_ROOT:~0,-1%\"",
        "if not defined WF_ROOT for %%D in (C D E F G H I J K L M N O P Q R S T U V W X Y Z) do if exist \"%%D:\\ventoy\\winforge\\winforge.exe\" set \"WF_ROOT=%%D:\"",
        "if not defined WF_ROOT echo [winforge] Can't find the USB stick. Pass its drive letter.",
        "if not defined WF_ROOT pause",
        "if not defined WF_ROOT exit /b 1",
        "if not exist \"%WF_ROOT%\\ventoy\\winforge\\logs\" mkdir \"%WF_ROOT%\\ventoy\\winforge\\logs\"",
        "set \"WF_LOG=%WF_ROOT%\\ventoy\\winforge\\logs\\winforge.log\"",
        "\"%WF_ROOT%\\ventoy\\winforge\\winforge.exe\" --log INFO launcher \"launch root=%WF_ROOT%\"",
        "if not exist \"%WF_ROOT%\\ventoy\\winforge\\winforge.exe\" echo [%date% %time%] ERROR launcher: Can't find %WF_ROOT%\\ventoy\\winforge\\winforge.exe>>\"%WF_LOG%\"",
        "if not exist \"%WF_ROOT%\\ventoy\\winforge\\winforge.exe\" echo [winforge] Can't find %WF_ROOT%\\ventoy\\winforge\\winforge.exe.",
        "if not exist \"%WF_ROOT%\\ventoy\\winforge\\winforge.exe\" pause",
        "if not exist \"%WF_ROOT%\\ventoy\\winforge\\winforge.exe\" exit /b 1",
        "if exist \"X:\\winforge\\drivers\" for /R \"X:\\winforge\\drivers\" %%I in (*.inf) do @drvload \"%%I\" >>\"%WF_LOG%\" 2>&1",
        "set \"WF_CFG=%WF_ROOT%\\ventoy\\winforge\\deploy-config.toml\"",
        "set \"WF_IMG=\"",
        "for %%D in (C D E F G H I J K L M N O P Q R S T U V W X Y Z) do if not defined WF_IMG if exist \"%%D:\\sources\\install.wim\" set \"WF_IMG=%%D:\\sources\\install.wim\"",
        "for %%D in (C D E F G H I J K L M N O P Q R S T U V W X Y Z) do if not defined WF_IMG if exist \"%%D:\\sources\\install.esd\" set \"WF_IMG=%%D:\\sources\\install.esd\"",
        "if not exist \"%WF_CFG%\" goto :winforge_tui",
        "if not defined WF_IMG goto :winforge_tui",
        "\"%WF_ROOT%\\ventoy\\winforge\\winforge.exe\" --log INFO launcher \"mode=config image=%WF_IMG%\"",
        "\"%WF_ROOT%\\ventoy\\winforge\\winforge.exe\" --from-config \"%WF_CFG%\" --image \"%WF_IMG%\"",
        "set \"WF_EXIT=%errorlevel%\"",
        "goto :winforge_done",
        ":winforge_tui",
        "\"%WF_ROOT%\\ventoy\\winforge\\winforge.exe\" --log INFO launcher \"mode=tui\"",
        "\"%WF_ROOT%\\ventoy\\winforge\\winforge.exe\" --winpe",
        "set \"WF_EXIT=%errorlevel%\"",
        ":winforge_done",
        "\"%WF_ROOT%\\ventoy\\winforge\\winforge.exe\" --log INFO launcher \"exit=%WF_EXIT%\"",
        "echo [winforge] winforge exited with code %WF_EXIT%",
        "echo [winforge] Log: %WF_LOG%",
        "pause",
        "exit /b %WF_EXIT%",
    ];
    let mut text = String::new();
    for line in lines {
        text.push_str(line);
        text.push_str("\r\n");
    }
    return text;
}

pub fn decoy_password(pid: u32, nanos: u128) -> String {
    return format!("wf-{pid:08x}-{nanos:032x}");
}

pub fn answer_xml(password: &str) -> String {
    return unattend::setup_answer(DECOY_USER, password, &winpe_launch_command());
}

pub fn ventoy_json(
    existing: Option<&str>,
    matcher: &IsoMatcher,
    inject_drivers: bool,
) -> Result<String, String> {
    let mut root: Map<String, Value> = match existing.map(str::trim).filter(|text| !text.is_empty())
    {
        Some(text) => {
            let parsed = serde_json::from_str::<Value>(text)
                .map_err(|err| format!("Can't read the existing ventoy.json: {err}."))?;
            let Some(object) = parsed.as_object() else {
                return Err(String::from(
                    "The existing ventoy.json must contain a JSON object.",
                ));
            };
            object.clone()
        }
        None => Map::new(),
    };
    let (key, value) = match matcher {
        IsoMatcher::Image(path) => ("image", path.clone()),
        IsoMatcher::Parent(path) => ("parent", path.clone()),
    };
    let mut install_entry = Map::new();
    install_entry.insert(String::from(key), Value::String(value.clone()));
    install_entry.insert(
        String::from("template"),
        Value::String(String::from(TEMPLATE_PLUGIN_PATH)),
    );
    install_entry.insert(String::from("autosel"), Value::from(1));
    let install_entry = Value::Object(install_entry);
    let auto_install = patch_plugin_array(
        root.get("auto_install"),
        "template",
        TEMPLATE_PLUGIN_PATH,
        install_entry,
    )?;
    root.insert(String::from("auto_install"), auto_install);
    if inject_drivers {
        let mut injection_entry = Map::new();
        injection_entry.insert(String::from(key), Value::String(value));
        injection_entry.insert(
            String::from("archive"),
            Value::String(String::from(DRIVERS_PLUGIN_PATH)),
        );
        let injection_entry = Value::Object(injection_entry);
        let injection = patch_plugin_array(
            root.get("injection"),
            "archive",
            DRIVERS_PLUGIN_PATH,
            injection_entry,
        )?;
        root.insert(String::from("injection"), injection);
    }
    let mut text = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|err| format!("Can't write ventoy.json: {err}."))?;
    text.push('\n');
    return Ok(text);
}

fn patch_plugin_array(
    existing: Option<&Value>,
    field: &str,
    needle: &str,
    entry: Value,
) -> Result<Value, String> {
    let mut items: Vec<Value> = match existing {
        Some(Value::Array(list)) => list.clone(),
        Some(_) => {
            return Err(format!(
                "The ventoy.json plugin field '{field}' must be a list."
            ));
        }
        None => Vec::new(),
    };
    items.retain(|item| !entry_references(item, field, needle));
    items.push(entry);
    return Ok(Value::Array(items));
}

fn entry_references(item: &Value, field: &str, needle: &str) -> bool {
    let Some(object) = item.as_object() else {
        return false;
    };
    return match object.get(field) {
        Some(Value::String(text)) => text == needle,
        Some(Value::Array(list)) => list
            .iter()
            .any(|entry| entry.as_str().is_some_and(|text| text == needle)),
        _ => false,
    };
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    return !crc;
}

pub fn collect_driver_files(dir: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let meta = fs::metadata(dir)
        .map_err(|err| format!("Can't read the drivers folder {}: {err}.", dir.display()))?;
    if !meta.is_dir() {
        return Err(format!(
            "The drivers path isn't a folder: {}.",
            dir.display()
        ));
    }
    let mut entries = Vec::new();
    collect_driver_dir(dir, "", &mut entries)?;
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    if entries.is_empty() {
        return Err(format!("The drivers folder {} is empty.", dir.display()));
    }
    return Ok(entries);
}

fn collect_driver_dir(
    base: &Path,
    prefix: &str,
    entries: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), String> {
    let dir = if prefix.is_empty() {
        base.to_path_buf()
    } else {
        base.join(prefix)
    };
    let read = fs::read_dir(&dir).map_err(|err| format!("Can't list {}: {err}.", dir.display()))?;
    let mut names: Vec<String> = Vec::new();
    for item in read {
        let item = item.map_err(|err| format!("Can't list {}: {err}.", dir.display()))?;
        names.push(item.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    for name in names {
        let relative = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let path = base.join(&relative);
        let meta = fs::metadata(&path)
            .map_err(|err| format!("Can't inspect {}: {err}.", path.display()))?;
        if meta.is_dir() {
            collect_driver_dir(base, &relative, entries)?;
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let data =
            fs::read(&path).map_err(|err| format!("Can't read {}: {err}.", path.display()))?;
        entries.push((format!("winforge/drivers/{relative}"), data));
    }
    return Ok(());
}

pub fn zip_store(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let name_bytes = name.as_bytes();
        let crc = crc32(data);
        let size = data.len() as u32;
        push_u32(&mut out, 0x0403_4b50);
        push_u16(&mut out, ZIP_VERSION);
        push_u16(&mut out, ZIP_UTF8_FLAG);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u32(&mut out, crc);
        push_u32(&mut out, size);
        push_u32(&mut out, size);
        push_u16(&mut out, name_bytes.len() as u16);
        push_u16(&mut out, 0);
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        push_u32(&mut central, 0x0201_4b50);
        push_u16(&mut central, ZIP_VERSION);
        push_u16(&mut central, ZIP_VERSION);
        push_u16(&mut central, ZIP_UTF8_FLAG);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u32(&mut central, crc);
        push_u32(&mut central, size);
        push_u32(&mut central, size);
        push_u16(&mut central, name_bytes.len() as u16);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u16(&mut central, 0);
        push_u32(&mut central, 0);
        push_u32(&mut central, offset);
        central.extend_from_slice(name_bytes);
    }
    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    push_u32(&mut out, 0x0605_4b50);
    push_u16(&mut out, 0);
    push_u16(&mut out, 0);
    push_u16(&mut out, entries.len() as u16);
    push_u16(&mut out, entries.len() as u16);
    push_u32(&mut out, central_size);
    push_u32(&mut out, central_offset);
    push_u16(&mut out, 0);
    return out;
}

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub fn netsh_export_args(folder: &str) -> Vec<String> {
    return vec![
        String::from("wlan"),
        String::from("export"),
        String::from("profile"),
        String::from("key=clear"),
        format!("folder={folder}"),
    ];
}

pub fn netsh_interfaces_args() -> Vec<String> {
    return vec![
        String::from("wlan"),
        String::from("show"),
        String::from("interfaces"),
    ];
}

pub fn powershell_args(script: &str) -> Vec<String> {
    return vec![
        String::from("-NoProfile"),
        String::from("-NonInteractive"),
        String::from("-Command"),
        script.to_owned(),
    ];
}

pub fn parse_current_ssid(output: &str) -> Option<String> {
    let mut fallback: Option<String> = None;
    for line in output.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("SSID") {
            if rest.starts_with("BSSID") {
                continue;
            }
            let rest = rest.trim_start();
            let Some(value) = rest.strip_prefix(':') else {
                continue;
            };
            let value = value.trim();
            if !value.is_empty() {
                if trimmed.starts_with("SSID ") && trimmed.len() > "SSID ".len() + 1 {
                    return Some(value.to_owned());
                }
                fallback = Some(value.to_owned());
            }
        }
    }
    return fallback;
}

pub fn parse_wifi_profile_xml(xml: &str) -> Option<WifiConfig> {
    let ssid = ssid_block(xml)
        .and_then(|block| tag_text(block, "name"))
        .or_else(|| tag_text(xml, "name"))?;
    let ssid = xml_unescape(ssid.trim());
    if ssid.is_empty() {
        return None;
    }
    let password = tag_text(xml, "keyMaterial")
        .map(|value| xml_unescape(value.trim()))
        .filter(|value| !value.is_empty());
    let authentication = tag_text(xml, "authentication").unwrap_or_default().trim();
    let personal = matches!(authentication, "WPAPSK" | "WPA2PSK" | "WPA3SAE");
    let readable = tag_text(xml, "protected").is_none_or(|value| value.trim() == "false");
    let open = authentication == "open"
        && tag_text(xml, "encryption").is_some_and(|value| value.trim() == "none");
    let usable = match &password {
        Some(_) => personal && readable,
        None => open,
    };
    if !usable {
        return None;
    }
    return Some(WifiConfig { ssid, password });
}

fn ssid_block(xml: &str) -> Option<&str> {
    let start = xml.find("<SSID>")?;
    let inner = &xml[start + "<SSID>".len()..];
    let end = inner.find("</SSID>")?;
    return Some(&inner[..end]);
}

fn tag_text<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)?;
    let inner = &xml[start + open.len()..];
    let end = inner.find(&close)?;
    return Some(&inner[..end]);
}

fn xml_unescape(text: &str) -> String {
    return text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
}

pub fn choose_wifi(profiles: Vec<WifiConfig>, current_ssid: Option<&str>) -> Option<WifiConfig> {
    if let Some(current) = current_ssid
        && let Some(found) = profiles
            .iter()
            .find(|profile| profile.ssid.eq_ignore_ascii_case(current))
    {
        return Some(found.clone());
    }
    return profiles.into_iter().next();
}

pub fn parse_locale(output: &str) -> Option<String> {
    let value = first_line(output)?;
    if value.contains(char::is_whitespace) || !value.contains('-') {
        return None;
    }
    return Some(value);
}

pub fn parse_keyboard(output: &str) -> Option<String> {
    let value = first_line(output)?;
    let mut entries: Vec<String> = Vec::new();
    for entry in value.split(';') {
        let (lang, layout) = entry.split_once(':')?;
        if lang.is_empty()
            || layout.is_empty()
            || !lang.chars().all(|ch| ch.is_ascii_hexdigit())
            || !layout.chars().all(|ch| ch.is_ascii_hexdigit())
        {
            return None;
        }
        entries.push(format!("{lang}:{layout}"));
    }
    if entries.is_empty() {
        return None;
    }
    return Some(entries.join(";"));
}

pub fn parse_timezone(output: &str) -> Option<String> {
    let value = first_line(output)?;
    if value.contains(char::is_control) {
        return None;
    }
    return Some(value);
}

fn first_line(output: &str) -> Option<String> {
    let line = output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    if line.is_empty() {
        return None;
    }
    return Some(line.to_owned());
}

fn nanos_now() -> u128 {
    return SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|diff| diff.as_nanos())
        .unwrap_or(0);
}

fn display_locale(value: Option<&str>) -> Option<String> {
    let value = clean_option(value)?;
    return Some(crate::deploy::intl::locale_display_name(&value).unwrap_or(value));
}

fn display_keyboard(locale: Option<&str>, value: Option<&str>) -> Option<String> {
    let value = clean_option(value)?;
    let name = crate::deploy::intl::keyboard_display_name(&value).filter(|name| {
        crate::deploy::intl::resolve_pair(locale, Some(name)).is_ok_and(|(_, resolved)| {
            resolved.is_some_and(|resolved| resolved.eq_ignore_ascii_case(&value))
        })
    });
    return Some(name.unwrap_or(value));
}

pub fn build_captured_config(snapshot: &CapturedSnapshot, username: &str) -> DeployConfig {
    let username = if username.trim().is_empty() {
        String::from(DECOY_USER)
    } else {
        username.trim().to_owned()
    };
    return DeployConfig {
        disk: DiskSelection {
            number: None,
            model: None,
            serial: None,
        },
        layout: Layout {
            mode: LayoutMode::Whole,
            c_size_gb: None,
        },
        edition: Edition {
            index: None,
            name: None,
        },
        credentials: Credentials {
            username,
            password: String::new(),
        },
        pc_name: clean_option(snapshot.pc_name.as_deref()),
        locale: display_locale(snapshot.locale.as_deref()),
        keyboard: display_keyboard(snapshot.locale.as_deref(), snapshot.keyboard.as_deref()),
        timezone: clean_option(snapshot.timezone.as_deref()),
        wifi: snapshot.wifi.clone(),
        wipe: None,
        encryption: EncryptionMode::default(),
        bitlocker: None,
        tweaks: None,
    };
}

fn clean_option(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    return Some(value.to_owned());
}

pub fn render_config(config: &DeployConfig) -> Result<String, String> {
    let mut display = config.clone();
    display.locale = display_locale(display.locale.as_deref());
    display.keyboard = display_keyboard(config.locale.as_deref(), config.keyboard.as_deref());
    return toml::to_string_pretty(&display)
        .map_err(|err| format!("Can't write the deploy config: {err}."));
}

pub fn capture_current() -> CapturedSnapshot {
    let mut snapshot = CapturedSnapshot {
        pc_name: env::var("COMPUTERNAME")
            .ok()
            .and_then(|value| clean_option(Some(&value))),
        locale: None,
        keyboard: None,
        timezone: None,
        wifi: None,
    };
    snapshot.locale = run_powershell_text(LOCALE_SCRIPT).and_then(|text| parse_locale(&text));
    snapshot.keyboard = run_powershell_text(KEYBOARD_SCRIPT).and_then(|text| parse_keyboard(&text));
    snapshot.timezone = run_program_text(
        &sys::system32("tzutil.exe"),
        &TZUTIL_ARGS,
        sys::TIMEOUT_PROBE,
    )
    .and_then(|text| parse_timezone(&text));
    snapshot.wifi = capture_wifi();
    return snapshot;
}

fn run_powershell_text(script: &str) -> Option<String> {
    let args = powershell_args(script);
    return run_program_args(&sys::powershell_exe(), &args, sys::TIMEOUT_PROBE);
}

fn run_program_args(program: &Path, args: &[String], timeout: Duration) -> Option<String> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    return run_program_text(program, &refs, timeout);
}

fn run_program_text(program: &Path, args: &[&str], timeout: Duration) -> Option<String> {
    let output = sys::run(program, args, timeout).ok()?;
    if !output.status.success() {
        return None;
    }
    let text = sys::output_text(&output);
    if text.trim().is_empty() {
        return None;
    }
    return Some(text);
}

fn capture_wifi() -> Option<WifiConfig> {
    let current_args = netsh_interfaces_args();
    let current = run_program_args(
        &sys::system32("netsh.exe"),
        &current_args,
        sys::TIMEOUT_PROBE,
    )
    .and_then(|text| parse_current_ssid(&text));
    let nanos = nanos_now();
    let dir = env::temp_dir().join(format!("winforge-wifi-{}-{nanos}", std::process::id()));
    if fs::create_dir_all(&dir).is_err() {
        return None;
    }
    let folder = dir.to_string_lossy().into_owned();
    let export_args = netsh_export_args(&folder);
    let _ = run_program_args(
        &sys::system32("netsh.exe"),
        &export_args,
        sys::TIMEOUT_PROBE,
    );
    let mut profiles: Vec<WifiConfig> = Vec::new();
    if let Ok(read) = fs::read_dir(&dir) {
        let mut paths: Vec<PathBuf> = read
            .filter_map(|item| item.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"))
            })
            .collect();
        paths.sort();
        for path in paths {
            if let Ok(text) = fs::read_to_string(&path)
                && let Some(profile) = parse_wifi_profile_xml(&text)
            {
                profiles.push(profile);
            }
        }
    }
    let _ = fs::remove_dir_all(&dir);
    return choose_wifi(profiles, current.as_deref());
}

pub fn write_prepared_stick(
    paths: &StickPaths,
    source_exe: &Path,
    payload: &StickPayload,
) -> Result<Vec<String>, String> {
    let mut written: Vec<String> = Vec::new();
    let same = match (fs::canonicalize(source_exe), fs::canonicalize(paths.exe())) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    };
    if !same {
        backend::copy_file(source_exe, &paths.exe())?;
    }
    written.push(paths.exe().display().to_string());
    backend::write_file(&paths.launch(), payload.launch_cmd.as_bytes())?;
    written.push(paths.launch().display().to_string());
    backend::write_file(&paths.unattend(), payload.answer_xml.as_bytes())?;
    written.push(paths.unattend().display().to_string());
    if let Some(config) = payload.config_toml.as_deref() {
        backend::write_file(&paths.config(), config.as_bytes())?;
        written.push(paths.config().display().to_string());
    }
    if let Some(zip) = payload.drivers_zip.as_deref() {
        backend::write_file(&paths.drivers_zip(), zip)?;
        written.push(paths.drivers_zip().display().to_string());
    }
    backend::write_file(&paths.ventoy_json(), payload.ventoy_json.as_bytes())?;
    written.push(paths.ventoy_json().display().to_string());
    return Ok(written);
}

pub fn execute(options: &PrepareOptions) -> Result<PrepareReport, String> {
    let paths = StickPaths::new(&options.drive);
    let root = Path::new(&options.drive);
    if !root.exists() {
        return Err(format!(
            "Drive {} was not found. Plug in the USB stick and check the drive letter.",
            options.drive
        ));
    }
    let mut report = PrepareReport::default();
    if options.scrub {
        let removed = backend::scrub_answer_file(&paths.unattend())?;
        report.lines.push(if removed {
            format!(
                "Removed the answer file from the USB stick: {}.",
                paths.unattend().display()
            )
        } else {
            format!(
                "The answer file was already removed from the USB stick: {}.",
                paths.unattend().display()
            )
        });
        report.lines.push(format!(
            "Run winforge --prepare-usb {} without --scrub to create the answer file again.",
            options.drive
        ));
        return Ok(report);
    }
    let source_exe = backend::running_exe()?;
    let existing_json = match fs::read_to_string(paths.ventoy_json()) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => {
            return Err(format!(
                "Can't read {}: {err}.",
                paths.ventoy_json().display()
            ));
        }
    };
    let drivers_zip = match options.drivers.as_deref() {
        Some(dir) => {
            let files = collect_driver_files(dir)?;
            let noun = if files.len() == 1 { "file" } else { "files" };
            report.lines.push(format!(
                "Copied {} driver {noun} from {} into the USB driver pack.",
                files.len(),
                dir.display()
            ));
            Some(zip_store(&files))
        }
        None => None,
    };
    let json = ventoy_json(
        existing_json.as_deref(),
        &options.matcher,
        drivers_zip.is_some(),
    )?;
    let nanos = nanos_now();
    let password = decoy_password(std::process::id(), nanos);
    let config_toml = if options.capture {
        let snapshot = capture_current();
        report.wifi_captured = snapshot.wifi.is_some();
        let username = env::var("USERNAME").unwrap_or_default();
        let config = build_captured_config(&snapshot, &username);
        Some(render_config(&config)?)
    } else {
        None
    };
    let payload = StickPayload {
        answer_xml: answer_xml(&password),
        launch_cmd: launch_script(),
        ventoy_json: json,
        drivers_zip,
        config_toml,
    };
    let written = write_prepared_stick(&paths, &source_exe, &payload)?;
    report.files = written;
    report.lines.push(format!(
        "USB stick {} is ready at {}.",
        options.drive, STICK_DIR
    ));
    for file in &report.files {
        report.lines.push(format!("  Wrote {file}"));
    }
    report.lines.push(String::from(
        "autounattend.xml starts winforge --winpe from the USB stick during Windows setup.",
    ));
    report.lines.push(String::from(
        "The USB stick's answer file uses a temporary placeholder account. You enter your real sign-in details during the install, and they are written only to the installed Windows.",
    ));
    report.lines.push(format!(
        "The install removes the answer file from the installed Windows. Run winforge --prepare-usb {} --scrub to remove the copy on the USB stick too.",
        options.drive
    ));
    if options.capture {
        report.lines.push(String::from(
            "Captured settings are in deploy-config.toml without the account password. Add the account password before installing.",
        ));
        if payload
            .config_toml
            .as_deref()
            .is_some_and(|text| text.contains("[wifi]"))
        {
            report.lines.push(String::from(
                "deploy-config.toml contains the captured Wi-Fi key in plain text. Delete the file after installing.",
            ));
        }
    }
    if payload.drivers_zip.is_some() {
        report.lines.push(String::from(
            "Ventoy copies the drivers to X:\\winforge\\drivers, and drvload loads them before the install starts.",
        ));
    }
    return Ok(report);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        return list.iter().map(|item| (*item).to_owned()).collect();
    }

    #[test]
    fn parse_args_accepts_drive_flags_and_defaults() {
        let options = parse_args(&args(&["E:"])).unwrap();
        assert_eq!(options.drive, r"E:\");
        assert_eq!(options.matcher, IsoMatcher::Parent(String::from("/")));
        assert_eq!(options.drivers, None);
        assert!(!options.capture);
        assert!(!options.scrub);

        let options = parse_args(&args(&[
            "--capture",
            "/dev/sdz",
            "--iso",
            r"\ISO\Windows11.iso",
            "--drivers",
            r"C:\drivers",
        ]));
        let err = options.unwrap_err();
        assert!(err.contains("/dev/sdz"), "{err}");

        let options = parse_args(&args(&[
            "--capture",
            "e",
            "--iso",
            r"\ISO\Windows11.iso",
            "--drivers",
            r"C:\drivers",
        ]))
        .unwrap();
        assert_eq!(options.drive, r"E:\");
        assert_eq!(
            options.matcher,
            IsoMatcher::Image(String::from("/ISO/Windows11.iso"))
        );
        assert_eq!(options.drivers, Some(PathBuf::from(r"C:\drivers")));
        assert!(options.capture);

        let dir = parse_args(&args(&["E:", "--iso", "/ISO/Windows/"])).unwrap();
        assert_eq!(
            dir.matcher,
            IsoMatcher::Parent(String::from("/ISO/Windows"))
        );
        let root = parse_args(&args(&["E:", "--scrub"])).unwrap();
        assert!(root.scrub);
        assert!(parse_args(&args(&[])).unwrap_err().contains("drive"));
        assert!(
            parse_args(&args(&["E:", "--bogus"]))
                .unwrap_err()
                .contains("--bogus")
        );
        assert!(
            parse_args(&args(&["E:", "--iso"]))
                .unwrap_err()
                .contains("--iso")
        );
        assert!(
            parse_args(&args(&["E:", "F:"]))
                .unwrap_err()
                .contains("Unexpected")
        );
    }

    #[test]
    fn drive_letters_normalize_to_roots() {
        assert_eq!(normalize_drive("e").unwrap(), r"E:\");
        assert_eq!(normalize_drive("E:").unwrap(), r"E:\");
        assert_eq!(normalize_drive(r"E:\").unwrap(), r"E:\");
        assert!(normalize_drive("").is_err());
        assert!(normalize_drive("EF").is_err());
        assert!(normalize_drive("1:").is_err());
        assert!(normalize_drive(r"E:\foo").is_err());
    }

    #[test]
    fn stick_layout_maps_every_file_under_the_stick_root() {
        let paths = StickPaths::new(r"E:\");
        assert_eq!(
            paths.exe(),
            PathBuf::from(r"E:\ventoy\winforge\winforge.exe")
        );
        assert_eq!(
            paths.launch(),
            PathBuf::from(r"E:\ventoy\winforge\launch.cmd")
        );
        assert_eq!(
            paths.unattend(),
            PathBuf::from(r"E:\ventoy\winforge\autounattend.xml")
        );
        assert_eq!(
            paths.config(),
            PathBuf::from(r"E:\ventoy\winforge\deploy-config.toml")
        );
        assert_eq!(
            paths.drivers_zip(),
            PathBuf::from(r"E:\ventoy\winforge\drivers.zip")
        );
        assert_eq!(paths.ventoy_json(), PathBuf::from(r"E:\ventoy\ventoy.json"));
        return;
    }

    #[test]
    fn launcher_command_scans_drive_letters_and_runs_winforge() {
        let command = winpe_launch_command();
        assert!(
            command.starts_with(r#"X:\Windows\System32\cmd.exe /v:on /c "(for %D in (C D E F"#)
        );
        assert!(command.contains(r"%D:\ventoy\winforge\winforge.exe"));
        assert!(
            command.contains(r"(call %D:\ventoy\winforge\launch.cmd %D: & exit /b !errorlevel!)")
        );
        assert!(command.contains(" Z)"));
        assert!(command.contains("No USB stick found"));
        assert!(command.len() < 256, "{}", command.len());
        assert!(command.contains("pause & exit /b 1"));
    }

    #[test]
    fn launch_script_scans_loads_drivers_and_passes_winpe() {
        let script = launch_script();
        assert!(script.starts_with("@echo off\r\n"));
        assert!(script.contains("for %%D in (C D E F G H I J K L M N O P Q R S T U V W X Y Z)"));
        assert!(script.contains(r#"if exist "%%D:\ventoy\winforge\winforge.exe""#));
        assert!(script.contains(r#"if exist "X:\winforge\drivers" for /R "X:\winforge\drivers" %%I in (*.inf) do @drvload "%%I""#));
        assert!(script.contains(r#"set "WF_LOG=%WF_ROOT%\ventoy\winforge\logs\winforge.log""#));
        assert!(script.contains(r#"if not exist "%WF_ROOT%\ventoy\winforge\logs" mkdir "%WF_ROOT%\ventoy\winforge\logs""#));
        assert!(script.contains(r#"drvload "%%I" >>"%WF_LOG%" 2>&1"#));
        assert!(script.contains(r#"--log INFO launcher "exit=%WF_EXIT%""#));
        assert!(script.contains(r#""%WF_ROOT%\ventoy\winforge\winforge.exe" --winpe"#));
        assert!(script.contains("exit /b 1"));
        assert!(script.contains("Can't find the USB stick"));
        assert!(script.contains("Can't find %WF_ROOT%\\ventoy\\winforge\\winforge.exe"));
        assert!(script.contains("winforge exited with code %WF_EXIT%"));
        assert!(script.contains("echo [winforge] Log: %WF_LOG%"));
        assert!(!script.contains("launch.log"));
        assert!(script.contains("pause\r\n"));
        assert!(
            !script
                .contains(">>\"%WF_LOG%\" 2>&1\r\n\"%WF_ROOT%\\ventoy\\winforge\\winforge.exe\"")
        );
    }

    #[test]
    fn launch_script_runs_from_config_when_present_else_falls_back_to_tui() {
        let script = launch_script();
        assert!(script.contains(r#"set "WF_CFG=%WF_ROOT%\ventoy\winforge\deploy-config.toml""#));
        assert!(script.contains(
            r#"if exist "%%D:\sources\install.wim" set "WF_IMG=%%D:\sources\install.wim""#
        ));
        assert!(script.contains(
            r#"if exist "%%D:\sources\install.esd" set "WF_IMG=%%D:\sources\install.esd""#
        ));
        assert!(script.contains(r#"if not exist "%WF_CFG%" goto :winforge_tui"#));
        assert!(script.contains(r#"if not defined WF_IMG goto :winforge_tui"#));
        assert!(script.contains(r#""%WF_ROOT%\ventoy\winforge\winforge.exe" --from-config "%WF_CFG%" --image "%WF_IMG%""#));
        assert!(script.contains(r#"set "WF_EXIT=%errorlevel%""#));
        assert!(script.contains("exit /b %WF_EXIT%"));
        assert!(!script.contains("  exit /b %errorlevel%"));
        let from_config = script.find("--from-config").unwrap();
        let fallback = script.rfind("--winpe").unwrap();
        assert!(
            from_config < fallback,
            "from-config branch precedes TUI fallback"
        );
    }

    #[test]
    fn answer_xml_carries_bypass_and_launcher_but_no_user_secret() {
        let xml = answer_xml("decoy-secret-1");
        assert!(xml.contains("<settings pass=\"windowsPE\">"));
        assert!(xml.contains("BypassTPMCheck"));
        assert!(xml.contains("<Path>"));
        assert!(xml.contains("X:\\Windows\\System32\\cmd.exe /v:on /c &quot;(for %D in (C D E F"));
        assert!(xml.contains("&amp; pause &amp; exit /b 1&quot;"), "{xml}");
        assert!(xml.contains("<Name>winforge</Name>"));
        assert!(!xml.contains("<ProductKey>"));
        assert!(!xml.contains("<FirstLogonCommands>"));
        let encoded = xml
            .split("<Value>")
            .nth(1)
            .and_then(|text| text.split("</Value>").next())
            .expect("password value");
        assert_eq!(
            encoded,
            "ZABlAGMAbwB5AC0AcwBlAGMAcgBlAHQALQAxAFAAYQBzAHMAdwBvAHIAZAA="
        );
        assert!(!xml.contains("decoy-secret-1"));
        let orders: Vec<&str> = xml.matches("<Order>").collect();
        assert_eq!(orders.len(), 6);
    }

    #[test]
    fn ventoy_json_adds_auto_install_and_preserves_existing_plugins() {
        let existing = r#"{
  "control": [ { "VTOY_DEFAULT_MENU_MODE": "1" } ],
  "auto_install": [
    { "parent": "/ISO/Linux", "template": "/ventoy/script/unattended.xml" },
    { "image": "/Win11.iso", "template": "/ventoy/winforge/autounattend.xml" }
  ]
}"#;
        let text = ventoy_json(
            Some(existing),
            &IsoMatcher::Parent(String::from("/ISO/Windows")),
            false,
        )
        .unwrap();
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert!(parsed.get("control").is_some());
        let entries = parsed["auto_install"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["parent"], "/ISO/Linux");
        assert_eq!(entries[1]["parent"], "/ISO/Windows");
        assert_eq!(entries[1]["template"], TEMPLATE_PLUGIN_PATH);
        assert_eq!(entries[1]["autosel"], 1);
        assert!(parsed.get("injection").is_none());

        let text = ventoy_json(
            Some(existing),
            &IsoMatcher::Image(String::from("/Win11.iso")),
            true,
        )
        .unwrap();
        let parsed: Value = serde_json::from_str(&text).unwrap();
        let entries = parsed["auto_install"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1]["image"], "/Win11.iso");
        let injection = parsed["injection"].as_array().unwrap();
        assert_eq!(injection.len(), 1);
        assert_eq!(injection[0]["image"], "/Win11.iso");
        assert_eq!(injection[0]["archive"], DRIVERS_PLUGIN_PATH);

        let fresh = ventoy_json(None, &IsoMatcher::Parent(String::from("/")), true).unwrap();
        let parsed: Value = serde_json::from_str(&fresh).unwrap();
        assert_eq!(parsed["auto_install"][0]["parent"], "/");
        assert_eq!(parsed["injection"][0]["parent"], "/");
        assert!(
            ventoy_json(
                Some("not json"),
                &IsoMatcher::Parent(String::from("/")),
                false
            )
            .is_err()
        );
        assert!(ventoy_json(Some("[]"), &IsoMatcher::Parent(String::from("/")), false).is_err());
        assert!(
            ventoy_json(
                Some(r#"{"auto_install": {}}"#),
                &IsoMatcher::Parent(String::from("/")),
                false
            )
            .is_err()
        );
    }

    #[test]
    fn zip_store_writes_stored_entries_with_crc() {
        let files = vec![
            (
                String::from("winforge/drivers/a.inf"),
                b"[Version]\r\n".to_vec(),
            ),
            (
                String::from("winforge/drivers/sub/b.sys"),
                vec![1u8, 2, 3, 4],
            ),
        ];
        let zip = zip_store(&files);
        assert_eq!(&zip[0..4], b"PK\x03\x04");
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert!(zip.windows(22).any(|w| w == b"winforge/drivers/a.inf"));
        assert!(zip.windows(26).any(|w| w == b"winforge/drivers/sub/b.sys"));
        let eocd = zip.len() - 22;
        assert_eq!(&zip[eocd..eocd + 4], b"PK\x05\x06");
        assert_eq!(u16::from_le_bytes([zip[eocd + 10], zip[eocd + 11]]), 2);
        let central = &zip[eocd + 16..eocd + 20];
        let central_offset = u32::from_le_bytes(central.try_into().unwrap()) as usize;
        assert_eq!(&zip[central_offset..central_offset + 4], b"PK\x01\x02");
    }

    #[test]
    fn driver_collection_prefixes_and_sorts_files() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|diff| diff.as_nanos())
            .unwrap_or(0);
        let dir = env::temp_dir().join(format!("winforge-drivers-{}-{nanos}", std::process::id()));
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("z.inf"), b"z").unwrap();
        fs::write(dir.join("a.inf"), b"a").unwrap();
        fs::write(dir.join("sub").join("b.sys"), b"b").unwrap();
        let files = collect_driver_files(&dir).unwrap();
        let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "winforge/drivers/a.inf",
                "winforge/drivers/sub/b.sys",
                "winforge/drivers/z.inf"
            ]
        );
        let zip = zip_store(&files);
        assert!(zip.starts_with(b"PK\x03\x04"));
        let _ = fs::remove_dir_all(&dir);
        assert!(collect_driver_files(&dir).is_err());
        return;
    }

    #[test]
    fn write_prepared_stick_places_every_file_and_preserves_relative_paths() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|diff| diff.as_nanos())
            .unwrap_or(0);
        let base = env::temp_dir().join(format!("winforge-stick-{}-{nanos}", std::process::id()));
        let source = base.join("source").join("winforge.exe");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, b"EXE").unwrap();
        let root = format!("{}\\", base.join("stick").display());
        let paths = StickPaths::new(&root);
        let payload = StickPayload {
            answer_xml: String::from("<unattend/>"),
            launch_cmd: launch_script(),
            ventoy_json: String::from("{}\n"),
            drivers_zip: Some(vec![b'P', b'K']),
            config_toml: Some(String::from("pc_name = \"PC\"\n")),
        };
        let written = write_prepared_stick(&paths, &source, &payload).unwrap();
        assert_eq!(written.len(), 6);
        assert_eq!(fs::read(paths.exe()).unwrap(), b"EXE");
        assert_eq!(fs::read_to_string(paths.launch()).unwrap(), launch_script());
        assert_eq!(fs::read_to_string(paths.unattend()).unwrap(), "<unattend/>");
        assert_eq!(
            fs::read_to_string(paths.config()).unwrap(),
            "pc_name = \"PC\"\n"
        );
        assert_eq!(fs::read(paths.drivers_zip()).unwrap(), vec![b'P', b'K']);
        assert_eq!(fs::read_to_string(paths.ventoy_json()).unwrap(), "{}\n");
        assert_eq!(
            paths.ventoy_json(),
            Path::new(&root).join("ventoy").join("ventoy.json")
        );
        let _ = fs::remove_dir_all(&base);
        return;
    }

    #[test]
    fn capture_command_generation_matches_documented_forms() {
        assert_eq!(
            netsh_export_args(r"C:\wifi"),
            vec!["wlan", "export", "profile", "key=clear", r"folder=C:\wifi"]
        );
        assert_eq!(netsh_interfaces_args(), vec!["wlan", "show", "interfaces"]);
        assert_eq!(TZUTIL_ARGS, ["/g"]);
        assert_eq!(
            powershell_args(LOCALE_SCRIPT),
            vec![
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(Get-WinSystemLocale).Name"
            ]
        );
        assert_eq!(
            powershell_args(KEYBOARD_SCRIPT),
            vec![
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(Get-WinUserLanguageList | ForEach-Object { $_.InputMethodTips }) -join ';'"
            ]
        );
    }

    #[test]
    fn parse_wifi_xml_and_current_ssid_from_fake_netsh_output() {
        let xml = r#"<?xml version="1.0"?>
<WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1">
  <name>Home &amp; Away</name>
  <SSIDConfig>
    <SSID>
      <hex>486F6D6526</hex>
      <name>Home &amp; Away</name>
    </SSID>
  </SSIDConfig>
  <MSM>
    <security>
      <authEncryption>
        <authentication>WPA2PSK</authentication>
        <encryption>AES</encryption>
        <useOneX>false</useOneX>
      </authEncryption>
      <sharedKey>
        <keyType>passPhrase</keyType>
        <protected>false</protected>
        <keyMaterial>wifi&amp;pass</keyMaterial>
      </sharedKey>
    </security>
  </MSM>
</WLANProfile>"#;
        let profile = parse_wifi_profile_xml(xml).unwrap();
        assert_eq!(profile.ssid, "Home & Away");
        assert_eq!(profile.password.as_deref(), Some("wifi&pass"));

        let open = r#"<WLANProfile><SSIDConfig><SSID><name>Cafe</name></SSID></SSIDConfig><MSM><security><authEncryption><authentication>open</authentication><encryption>none</encryption></authEncryption></security></MSM></WLANProfile>"#;
        let profile = parse_wifi_profile_xml(open).unwrap();
        assert_eq!(profile.ssid, "Cafe");
        assert_eq!(profile.password, None);
        assert!(parse_wifi_profile_xml("<WLANProfile></WLANProfile>").is_none());

        let interfaces = "    Name                   : Wi-Fi\n    Description            : Intel\n    State                  : connected\n    SSID                   : Home & Away\n    BSSID                  : 00:11:22\n    Signal                 : 80%\n";
        assert_eq!(
            parse_current_ssid(interfaces).as_deref(),
            Some("Home & Away")
        );
        let disconnected = "    Name                   : Wi-Fi\n    State                  : disconnected\n    BSSID                  : 00:11:22\n";
        assert_eq!(parse_current_ssid(disconnected), None);

        let profiles = vec![
            WifiConfig {
                ssid: String::from("Other"),
                password: Some(String::from("other")),
            },
            WifiConfig {
                ssid: String::from("Home & Away"),
                password: Some(String::from("wifi&pass")),
            },
        ];
        let chosen = choose_wifi(profiles.clone(), Some("home & away")).unwrap();
        assert_eq!(chosen.ssid, "Home & Away");
        let fallback = choose_wifi(profiles, Some("missing")).unwrap();
        assert_eq!(fallback.ssid, "Other");
        assert!(choose_wifi(Vec::new(), Some("x")).is_none());
    }

    #[test]
    fn parse_locale_keyboard_timezone_outputs() {
        assert_eq!(parse_locale("en-US\r\n").as_deref(), Some("en-US"));
        assert_eq!(parse_locale("  de-DE  ").as_deref(), Some("de-DE"));
        assert_eq!(parse_locale("\n"), None);
        assert_eq!(parse_locale("not a locale"), None);
        assert_eq!(
            parse_keyboard("0409:00000409\r\n").as_deref(),
            Some("0409:00000409")
        );
        assert_eq!(
            parse_keyboard("0409:00000409;0407:00000407\r\n").as_deref(),
            Some("0409:00000409;0407:00000407")
        );
        assert_eq!(parse_keyboard("0409"), None);
        assert_eq!(parse_keyboard("0409:00000409;"), None);
        assert_eq!(parse_keyboard("zzzz:00000409"), None);
        assert_eq!(
            parse_timezone("Pacific Standard Time\r\n").as_deref(),
            Some("Pacific Standard Time")
        );
        assert_eq!(parse_timezone("   \n"), None);
    }

    #[test]
    fn captured_snapshot_round_trips_through_deploy_config_toml() {
        let snapshot = CapturedSnapshot {
            pc_name: Some(String::from("TEST-PC")),
            locale: Some(String::from("en-US")),
            keyboard: Some(String::from("0409:00000409")),
            timezone: Some(String::from("UTC")),
            wifi: Some(WifiConfig {
                ssid: String::from("HomeNet"),
                password: Some(String::from("wifi-secret")),
            }),
        };
        let config = build_captured_config(&snapshot, "alice");
        assert_eq!(config.credentials.username, "alice");
        assert_eq!(config.credentials.password, "");
        assert_eq!(config.disk.number, None);
        assert_eq!(config.layout.mode, LayoutMode::Whole);
        assert_eq!(config.edition.index, None);
        assert_eq!(config.pc_name.as_deref(), Some("TEST-PC"));
        assert_eq!(config.locale.as_deref(), Some("English (United States)"));
        assert_eq!(config.keyboard.as_deref(), Some("US"));
        let text = render_config(&config).unwrap();
        assert!(text.contains("locale = \"English (United States)\""));
        assert!(text.contains("keyboard = \"US\""));
        assert!(!text.contains("0409"));
        let again = toml::from_str::<DeployConfig>(&text).unwrap();
        assert_eq!(again, config);
        assert_eq!(again.wifi.as_ref().unwrap().ssid, "HomeNet");
        assert_eq!(again.timezone.as_deref(), Some("UTC"));
        assert!(text.contains("password = \"\""));
        assert!(text.contains("[wifi]"));
        assert!(text.contains("ssid = \"HomeNet\""));
        let loaded = crate::deploy::config::load_config(&text).unwrap();
        assert_eq!(loaded.locale.as_deref(), Some("en-US"));
        assert_eq!(loaded.keyboard.as_deref(), Some("0409:00000409"));
        let mut canonical = config.clone();
        canonical.locale = Some(String::from("en-US"));
        canonical.keyboard = Some(String::from("0409:00000409"));
        assert_eq!(render_config(&canonical).unwrap(), text);
        let unknown = build_captured_config(
            &CapturedSnapshot {
                keyboard: Some(String::from("0409:0000FFFF")),
                ..CapturedSnapshot::default()
            },
            "alice",
        );
        assert_eq!(unknown.keyboard.as_deref(), Some("0409:0000FFFF"));
        let multiple = build_captured_config(
            &CapturedSnapshot {
                keyboard: Some(String::from("0409:00000409;0407:00000407")),
                ..CapturedSnapshot::default()
            },
            "alice",
        );
        assert_eq!(multiple.keyboard.as_deref(), Some("US;German"));
        let multiple_text = render_config(&multiple).unwrap();
        assert!(multiple_text.contains("keyboard = \"US;German\""));
        let loaded = crate::deploy::config::load_config(&multiple_text).unwrap();
        assert_eq!(
            loaded.keyboard.as_deref(),
            Some("0409:00000409;0407:00000407")
        );

        let empty = build_captured_config(&CapturedSnapshot::default(), "  ");
        assert_eq!(empty.credentials.username, "winforge");
        assert_eq!(empty.pc_name, None);
        assert_eq!(empty.wifi, None);
        let text = render_config(&empty).unwrap();
        let parsed = toml::from_str::<DeployConfig>(&text).unwrap();
        assert_eq!(parsed, empty);
        return;
    }

    #[test]
    fn decoy_password_is_derived_from_seed() {
        let first = decoy_password(0x1234, 0xabcd);
        let second = decoy_password(0x1234, 0xabce);
        assert!(first.starts_with("wf-00001234-"));
        assert_ne!(first, second);
        assert!(first.len() > 40);
    }
}

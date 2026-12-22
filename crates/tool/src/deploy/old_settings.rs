use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::{Duration, SystemTime};

use windows_sys::Win32::System::Registry::{HKEY, RegQueryInfoKeyW};
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

use crate::deploy::dpapi::{self, Blob};
use crate::deploy::intl;
use crate::deploy::plan::validate_username;
use crate::sys;

const HIVE_TIMEOUT: Duration = Duration::from_secs(60);
const CONFIG_DIR: &str = r"Windows\System32\config";
const MASTER_KEY_DIR: &str = r"Windows\System32\Microsoft\Protect\S-1-5-18";
const WIFI_DIR: &str = r"ProgramData\Microsoft\Wlansvc\Profiles\Interfaces";
const PROFILE_LIST: &str = r"Microsoft\Windows NT\CurrentVersion\ProfileList";
const LOGON_UI: &str = r"Microsoft\Windows\CurrentVersion\Authentication\LogonUI";

#[derive(Clone, PartialEq, Eq)]
pub struct WifiProfile {
    pub name: String,
    pub xml: String,
    pub password: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Default)]
pub struct OldSettings {
    pub username: Option<String>,
    pub computer_name: Option<String>,
    pub timezone: Option<String>,
    pub locale: Option<String>,
    pub keyboard: Option<String>,
    pub wifi: Vec<WifiProfile>,
    pub warnings: Vec<String>,
}

struct Hive {
    mount: String,
}

impl Hive {
    fn load(name: &str, file: &Path) -> Result<Hive, String> {
        if !file.is_file() {
            return Err(format!("{} is missing", file.display()));
        }
        let mount = format!("WF-OLD-{name}");
        let target = format!(r"HKLM\{mount}");
        let file = file.to_string_lossy();
        let output = sys::run(&sys::reg_exe(), &["load", &target, &file], HIVE_TIMEOUT)?;
        if !output.status.success() {
            return Err(format!(
                "can't load {file}: {}",
                sys::output_text(&output).trim()
            ));
        }
        return Ok(Hive { mount });
    }

    fn open(&self, path: &str) -> Option<RegKey> {
        return RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey(format!(r"{}\{path}", self.mount))
            .ok();
    }

    fn text(&self, path: &str, name: &str) -> Option<String> {
        let value: String = self.open(path)?.get_value(name).ok()?;
        let value = value.split('\0').next()?.trim();
        return Some(value.to_owned()).filter(|value| !value.is_empty());
    }

    fn bytes(&self, path: &str) -> Option<Vec<u8>> {
        return Some(self.open(path)?.get_raw_value("").ok()?.bytes.into_owned());
    }
}

impl Drop for Hive {
    fn drop(&mut self) {
        let target = format!(r"HKLM\{}", self.mount);
        let unloaded = sys::run(&sys::reg_exe(), &["unload", &target], HIVE_TIMEOUT)
            .is_ok_and(|output| output.status.success());
        if !unloaded {
            log::warn!(target: "deploy", "Couldn't unload {target}.");
        }
        return;
    }
}

pub fn read_username(root: &str) -> Option<String> {
    let software = Hive::load(
        "SOFTWARE",
        &Path::new(root).join(CONFIG_DIR).join("SOFTWARE"),
    )
    .ok()?;
    return account(root, &software)?.0;
}

pub fn read(root: &str) -> OldSettings {
    let mut settings = OldSettings::default();
    let config = Path::new(root).join(CONFIG_DIR);
    let mut profile = None;
    match Hive::load("SOFTWARE", &config.join("SOFTWARE")) {
        Ok(software) => {
            if let Some((username, folder)) = account(root, &software) {
                settings.username = username;
                profile = Some(folder);
            }
        }
        Err(err) => settings.warnings.push(format!("Username: {err}.")),
    }
    if let Some(folder) = profile {
        match Hive::load("USER", &folder.join("NTUSER.DAT")) {
            Ok(user) => {
                settings.locale = user
                    .text(r"Control Panel\International", "LocaleName")
                    .filter(|locale| intl::is_locale_tag(locale));
                settings.keyboard = keyboards(&user);
            }
            Err(err) => settings
                .warnings
                .push(format!("Locale and keyboard: {err}.")),
        }
    }
    match Hive::load("SYSTEM", &config.join("SYSTEM")) {
        Ok(system) => {
            let control = control_set(&system);
            settings.computer_name = system.text(
                &format!(r"{control}\Control\ComputerName\ComputerName"),
                "ComputerName",
            );
            settings.timezone = system.text(
                &format!(r"{control}\Control\TimeZoneInformation"),
                "TimeZoneKeyName",
            );
            read_wifi(root, &system, &control, &mut settings);
        }
        Err(err) => settings
            .warnings
            .push(format!("PC name, timezone and Wi-Fi: {err}.")),
    }
    return settings;
}

fn control_set(system: &Hive) -> String {
    let current: u32 = system
        .open("Select")
        .and_then(|key| key.get_value("Current").ok())
        .unwrap_or(1);
    return format!("ControlSet{current:03}");
}

fn account(root: &str, software: &Hive) -> Option<(Option<String>, PathBuf)> {
    let list = software.open(PROFILE_LIST)?;
    let mut profiles: BTreeMap<String, (PathBuf, SystemTime)> = BTreeMap::new();
    for sid in list.enum_keys().flatten() {
        if !sid.starts_with("S-1-5-21-") && !sid.starts_with("S-1-12-1-") {
            continue;
        }
        let Some(path) = software.text(&format!(r"{PROFILE_LIST}\{sid}"), "ProfileImagePath")
        else {
            continue;
        };
        let Some(folder) = path.rsplit('\\').next() else {
            continue;
        };
        let folder = Path::new(root).join("Users").join(folder);
        let Ok(used) =
            fs::metadata(folder.join("NTUSER.DAT")).and_then(|metadata| metadata.modified())
        else {
            continue;
        };
        profiles.insert(sid, (folder, used));
    }
    let last = software
        .text(LOGON_UI, "LastLoggedOnUserSID")
        .filter(|sid| profiles.contains_key(sid))
        .or_else(|| {
            return profiles
                .iter()
                .max_by_key(|(_, (_, used))| *used)
                .map(|(sid, _)| sid.clone());
        })?;
    let (folder, _) = profiles.remove(&last)?;
    let username = folder
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| validate_username(name).is_ok());
    return Some((username, folder));
}

fn keyboards(user: &Hive) -> Option<String> {
    let mut entries: Vec<String> = Vec::new();
    for index in 1..=16 {
        let Some(preload) = user.text(r"Keyboard Layout\Preload", &index.to_string()) else {
            break;
        };
        let layout = user
            .text(r"Keyboard Layout\Substitutes", &preload)
            .unwrap_or_else(|| preload.clone());
        if let Some(entry) = input_locale(&preload, &layout)
            && !entries.contains(&entry)
        {
            entries.push(entry);
        }
    }
    if entries.is_empty() {
        return None;
    }
    return Some(entries.join(";"));
}

fn input_locale(preload: &str, layout: &str) -> Option<String> {
    let language = u32::from_str_radix(preload, 16).ok()? & 0xFFFF;
    let layout = u32::from_str_radix(layout, 16).ok()?;
    if layout >> 28 == 0xD {
        return None;
    }
    return Some(intl::input_locale(language as u16, layout));
}

fn read_wifi(root: &str, system: &Hive, control: &str, settings: &mut OldSettings) {
    let files = wifi_files(root);
    if files.is_empty() {
        return;
    }
    let mut keys: Option<Result<[Vec<u8>; 2], String>> = None;
    for file in files {
        let xml = match fs::read(&file).map(|bytes| decode_xml(&bytes)) {
            Ok(xml) => xml,
            Err(err) => {
                settings
                    .warnings
                    .push(format!("Wi-Fi profile {}: {err}.", file.display()));
                continue;
            }
        };
        let name = tag(&xml, "name").map_or_else(|| file.display().to_string(), unescape);
        if settings.wifi.iter().any(|profile| profile.name == name) {
            continue;
        }
        if tag(&xml, "protected") != Some("true") {
            settings.wifi.push(WifiProfile {
                name,
                xml,
                password: None,
            });
            continue;
        }
        let keys = keys.get_or_insert_with(|| system_keys(root, system, control));
        let opened = keys
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|keys| open_profile(root, keys, &xml));
        match opened {
            Ok((xml, password)) => settings.wifi.push(WifiProfile {
                name,
                xml,
                password: Some(password),
            }),
            Err(err) => settings.warnings.push(format!("Wi-Fi '{name}': {err}.")),
        }
    }
    return;
}

fn wifi_files(root: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = Vec::new();
    let Ok(interfaces) = fs::read_dir(Path::new(root).join(WIFI_DIR)) else {
        return files;
    };
    for interface in interfaces.flatten() {
        let Ok(entries) = fs::read_dir(interface.path()) else {
            continue;
        };
        files.extend(
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "xml")),
        );
    }
    files.sort();
    return files;
}

fn decode_xml(bytes: &[u8]) -> String {
    if let Some(body) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = body
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    return String::from_utf8_lossy(body).into_owned();
}

fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let start = xml.find(&open)? + open.len();
    let length = xml[start..].find(&format!("</{name}>"))?;
    return Some(&xml[start..start + length]);
}

fn unescape(text: &str) -> String {
    return text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
}

fn escape(text: &str) -> String {
    return text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
}

fn system_keys(root: &str, system: &Hive, control: &str) -> Result<[Vec<u8>; 2], String> {
    let mut class_names = String::new();
    for name in ["JD", "Skew1", "GBG", "Data"] {
        let class = system
            .open(&format!(r"{control}\Control\Lsa\{name}"))
            .and_then(|key| class_name(&key))
            .ok_or("the old boot key is unreadable")?;
        class_names.push_str(&class);
    }
    let boot_key = dpapi::boot_key(&class_names).ok_or("the old boot key is invalid")?;
    let security = Hive::load(
        "SECURITY",
        &Path::new(root).join(CONFIG_DIR).join("SECURITY"),
    )?;
    let policy_keys = security
        .bytes(r"Policy\PolEKList")
        .ok_or("the old LSA key is unreadable")?;
    let secret = security
        .bytes(r"Policy\Secrets\DPAPI_SYSTEM\CurrVal")
        .ok_or("the old DPAPI secret is unreadable")?;
    return dpapi::system_keys(&boot_key, &policy_keys, &secret);
}

fn class_name(key: &RegKey) -> Option<String> {
    let mut buffer = [0u16; 64];
    let mut length = buffer.len() as u32;
    let status = unsafe {
        RegQueryInfoKeyW(
            key.raw_handle() as HKEY,
            buffer.as_mut_ptr(),
            &raw mut length,
            ptr::null(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    if status != 0 {
        return None;
    }
    return String::from_utf16(buffer.get(..length as usize)?).ok();
}

fn open_profile(root: &str, keys: &[Vec<u8>], xml: &str) -> Result<(String, String), String> {
    let material = tag(xml, "keyMaterial").ok_or("the saved password is missing")?;
    let bytes = dpapi::hex_bytes(material).ok_or("the saved password isn't readable")?;
    let blob = Blob::parse(&bytes)?;
    let folder = Path::new(root).join(MASTER_KEY_DIR);
    let file = [folder.join("User"), folder]
        .iter()
        .map(|folder| folder.join(&blob.master_key))
        .find_map(|path| fs::read(path).ok())
        .ok_or("its master key is missing")?;
    let plain = blob.decrypt(&dpapi::master_key(&file, keys)?)?;
    let end = plain
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(plain.len());
    let password = String::from_utf8(plain[..end].to_vec())
        .map_err(|_| String::from("the password isn't text"))?;
    let xml = xml
        .replace(
            "<protected>true</protected>",
            "<protected>false</protected>",
        )
        .replace(
            &format!("<keyMaterial>{material}</keyMaterial>"),
            &format!("<keyMaterial>{}</keyMaterial>", escape(&password)),
        );
    return Ok((xml, password));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_locale_uses_substitutes_and_skips_unresolved_variants() {
        assert_eq!(
            input_locale("00000409", "00000409").as_deref(),
            Some("0409:00000409")
        );
        assert_eq!(
            input_locale("d0010409", "00020409").as_deref(),
            Some("0409:00020409")
        );
        assert_eq!(input_locale("d0010409", "d0010409"), None);
        assert_eq!(input_locale("zz", "00000409"), None);
    }
}

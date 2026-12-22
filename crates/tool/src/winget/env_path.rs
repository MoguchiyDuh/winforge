use std::env;
use std::path::Path;

use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};
use winreg::RegKey;
use winreg::RegValue;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_EXPAND_SZ};

const MACHINE_ENV_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
const USER_ENV_KEY: &str = "Environment";
fn registry_path(hive: winreg::HKEY, subkey: &str) -> Option<String> {
    let key = RegKey::predef(hive)
        .open_subkey_with_flags(subkey, KEY_READ)
        .ok()?;
    return key.get_value::<String, _>("Path").ok();
}

pub(super) fn merged_path() -> String {
    let lookup = |name: &str| env::var(name).ok();
    return join_env_paths(
        &[
            registry_path(HKEY_LOCAL_MACHINE, MACHINE_ENV_KEY).unwrap_or_default(),
            registry_path(HKEY_CURRENT_USER, USER_ENV_KEY).unwrap_or_default(),
            env::var("PATH").unwrap_or_default(),
        ],
        &lookup,
    );
}

pub(super) fn join_env_paths(parts: &[String], lookup: &dyn Fn(&str) -> Option<String>) -> String {
    let mut merged: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for part in parts {
        for segment in part.split(';') {
            let segment = segment.trim();
            if segment.is_empty() {
                continue;
            }
            let expanded = expand_percent(segment, lookup);
            let key = path_key(&expanded, lookup);
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            merged.push(expanded);
        }
    }
    return merged.join(";");
}

pub fn expand_percent(text: &str, lookup: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let name = &after[..end];
        if let Some(value) = lookup(name) {
            out.push_str(&value)
        } else {
            out.push('%');
            out.push_str(name);
            out.push('%');
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    return out;
}

fn path_key(segment: &str, lookup: &dyn Fn(&str) -> Option<String>) -> String {
    let expanded = expand_percent(segment.trim(), lookup);
    return expanded.trim().trim_end_matches(['\\', '/']).to_lowercase();
}

pub(super) fn merge_path(
    current: &str,
    entry: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let wanted = path_key(entry, lookup);
    if wanted.is_empty() {
        return None;
    }
    let present = current
        .split(';')
        .any(|segment| !segment.trim().is_empty() && path_key(segment, lookup) == wanted);
    if present {
        return None;
    }
    let trimmed = current.trim().trim_end_matches(';');
    if trimmed.is_empty() {
        return Some(entry.trim().to_string());
    }
    return Some(format!("{};{}", trimmed, entry.trim()));
}

pub(super) fn remove_path(
    current: &str,
    entry: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let wanted = path_key(entry, lookup);
    if wanted.is_empty() {
        return None;
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut changed = false;
    for segment in current.split(';') {
        let trimmed = segment.trim();
        if trimmed.is_empty() {
            continue;
        }
        if path_key(trimmed, lookup) == wanted {
            changed = true;
            continue;
        }
        kept.push(trimmed);
    }
    if !changed {
        return None;
    }
    return Some(kept.join(";"));
}

fn open_user_env(write: bool) -> Result<RegKey, String> {
    let root = RegKey::predef(HKEY_CURRENT_USER);
    let flags = if write {
        KEY_READ | KEY_WRITE
    } else {
        KEY_READ
    };
    return match root.open_subkey_with_flags(USER_ENV_KEY, flags) {
        Ok(key) => Ok(key),
        Err(err) if write && err.kind() == std::io::ErrorKind::NotFound => root
            .create_subkey(USER_ENV_KEY)
            .map(|(key, _)| key)
            .map_err(|err| format!("cannot create HKCU\\Environment: {err}")),
        Err(err) => Err(format!("cannot open HKCU\\Environment: {err}")),
    };
}

fn write_user_path(key: &RegKey, value: &str) -> Result<(), String> {
    let mut bytes: Vec<u8> = value.encode_utf16().flat_map(u16::to_le_bytes).collect();
    bytes.extend_from_slice(&[0, 0]);
    return key
        .set_raw_value(
            "Path",
            &RegValue {
                bytes: bytes.into(),
                vtype: REG_EXPAND_SZ,
            },
        )
        .map_err(|err| format!("cannot write HKCU\\Environment Path: {err}"));
}

pub(super) fn ensure_user_path(entry: &str) -> Result<(), String> {
    let key = open_user_env(true)?;
    let current = key.get_value::<String, _>("Path").unwrap_or_default();
    let lookup = |name: &str| env::var(name).ok();
    let Some(merged) = merge_path(&current, entry, &lookup) else {
        return Ok(());
    };
    write_user_path(&key, &merged)?;
    broadcast_environment();
    return Ok(());
}

pub(super) fn remove_user_path(entry: &str) -> Result<(), String> {
    let key = open_user_env(true)?;
    let current = key.get_value::<String, _>("Path").unwrap_or_default();
    let lookup = |name: &str| env::var(name).ok();
    let Some(reduced) = remove_path(&current, entry, &lookup) else {
        return Ok(());
    };
    write_user_path(&key, &reduced)?;
    broadcast_environment();
    return Ok(());
}

pub(super) fn remove_user_paths_under(prefix: &Path) -> Result<(), String> {
    let key = open_user_env(true)?;
    let current = key.get_value::<String, _>("Path").unwrap_or_default();
    let lookup = |name: &str| env::var(name).ok();
    let base = path_key(&prefix.to_string_lossy(), &lookup).replace('/', "\\");
    if base.is_empty() {
        return Ok(());
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut changed = false;
    for segment in current.split(';') {
        let trimmed = segment.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = path_key(trimmed, &lookup).replace('/', "\\");
        if key == base || key.starts_with(&format!("{base}\\")) {
            changed = true;
            continue;
        }
        kept.push(trimmed);
    }
    if !changed {
        return Ok(());
    }
    write_user_path(&key, &kept.join(";"))?;
    broadcast_environment();
    return Ok(());
}

fn broadcast_environment() {
    let message: Vec<u16> = "Environment\0".encode_utf16().collect();
    let mut result: usize = 0;
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            message.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            5000,
            &raw mut result,
        );
    }
}

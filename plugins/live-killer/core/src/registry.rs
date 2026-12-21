use std::io::ErrorKind;

use winreg::enums::{HKEY_USERS};
use winreg::{HKEY, RegKey};
use windows_sys::Win32::System::Registry::RegDeleteTreeW;
use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE as REG_HKLM;

use crate::platform::wide;

pub fn split_full_path(path: &str) -> Result<(HKEY, String), String> {
    return match shared::registry::split_path(path) {
        Ok((hive, _)) if hive == winreg::enums::HKEY_CLASSES_ROOT => {
            Err(format!("unsupported registry hive in {path}"))
        }
        Ok((hive, rest)) => Ok((hive, rest.to_owned())),
        Err(shared::registry::SplitError::MissingHive) => {
            Err(format!("registry path {path} has no hive separator"))
        }
        Err(shared::registry::SplitError::UnknownHive(_)) => {
            Err(format!("unsupported registry hive in {path}"))
        }
    };
}

pub fn created_paths(path: &str, created: &[String]) -> Vec<String> {
    return shared::registry::created_paths(path, created);
}

pub fn sweep_created(paths: &[String]) -> (usize, Vec<String>) {
    let result = shared::registry::sweep_created(paths);
    return (result.removed.len(), result.errors);
}

pub fn user_hive_names() -> Vec<String> {
    let mut result = Vec::new();
    for name in RegKey::predef(HKEY_USERS).enum_keys().flatten() {
        let lower = name.to_ascii_lowercase();
        if lower == ".default"
            || lower == "s-1-5-18"
            || (lower.starts_with("s-1-5-21-") && !lower.ends_with("_classes"))
        {
            result.push(name);
        }
    }
    return result;
}

pub fn key_exists(hive: HKEY, subkey: &str) -> bool {
    return RegKey::predef(hive).open_subkey(subkey).is_ok();
}

pub fn value_exists(hive: HKEY, subkey: &str, name: &str) -> bool {
    let Ok(key) = RegKey::predef(hive).open_subkey(subkey) else {
        return false;
    };
    return key.get_raw_value(name).is_ok();
}

pub fn read_dword_if_key_exists(path: &str, name: &str) -> Result<Option<u32>, String> {
    let (hive, subkey) = split_full_path(path)?;
    let root = RegKey::predef(hive);
    let key = match root.open_subkey(&subkey) {
        Ok(key) => key,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("cannot open registry key {path}: {err}")),
    };
    return match key.get_value::<u32, _>(name) {
        Ok(value) => Ok(Some(value)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("cannot read registry value {path}\\{name}: {err}")),
    };
}

pub fn delete_tree_hklm(subkey: &str) -> Result<(), u32> {
    let subkey_w = wide(subkey);
    unsafe {
        let status = RegDeleteTreeW(REG_HKLM, subkey_w.as_ptr());
        if status == 0 || status == 2 {
            return Ok(());
        }
        return Err(status);
    }
}

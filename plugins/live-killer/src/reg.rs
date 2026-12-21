use std::borrow::Cow;
use std::io::ErrorKind;

use winreg::enums::*;
use winreg::{HKEY, RegKey, RegValue};

use crate::journal::{self, Entry, Journal, RegistryState};

#[path = "../../../shared/registry.rs"]
mod shared;

pub fn split_full_path(path: &str) -> Result<(HKEY, String), String> {
    return match shared::split_path(path) {
        Ok((hive, _)) if hive == HKEY_CLASSES_ROOT => {
            Err(format!("unsupported registry hive in {path}"))
        }
        Ok((hive, rest)) => Ok((hive, rest.to_owned())),
        Err(shared::SplitError::MissingHive) => {
            Err(format!("registry path {path} has no hive separator"))
        }
        Err(shared::SplitError::UnknownHive(_)) => {
            Err(format!("unsupported registry hive in {path}"))
        }
    };
}

fn capture_registry(path: &str, name: &str) -> Result<RegistryState, String> {
    let (hive, subkey) = split_full_path(path)?;
    let root = RegKey::predef(hive);
    let key = match root.open_subkey_with_flags(&subkey, KEY_QUERY_VALUE) {
        Ok(key) => key,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Ok(RegistryState::Absent {
                key_existed: false,
                created: Vec::new(),
            });
        }
        Err(err) => return Err(format!("cannot open registry key {path}: {err}")),
    };
    return match key.get_raw_value(name) {
        Ok(value) => Ok(RegistryState::Value {
            vtype: value.vtype as u32,
            data: value.bytes.to_vec(),
        }),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(RegistryState::Absent {
            key_existed: true,
            created: Vec::new(),
        }),
        Err(err) => Err(format!("cannot read registry value {path}\\{name}: {err}")),
    };
}

pub fn capture_registry_target(
    journal: &mut Journal,
    path: &str,
    name: &str,
) -> Result<bool, String> {
    let key_id = journal::registry_key(path, name);
    if journal.contains(&key_id) {
        return Ok(false);
    }
    let state = capture_registry(path, name)?;
    return Ok(journal.capture(
        key_id,
        Entry::Registry {
            path: path.to_owned(),
            name: name.to_owned(),
            state,
        },
    ));
}

fn ensure_key(path: &str) -> Result<Vec<String>, String> {
    let (hive, subkey) = split_full_path(path)?;
    let root = RegKey::predef(hive);
    let mut created: Vec<String> = Vec::new();
    let mut walked = String::new();
    for segment in subkey.split('\\').filter(|part| !part.is_empty()) {
        if !walked.is_empty() {
            walked.push('\\');
        }
        walked.push_str(segment);
        match root.open_subkey_with_flags(&walked, KEY_QUERY_VALUE) {
            Ok(_) => continue,
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(format!("cannot open registry key {path}: {err}")),
        }
        if let Err(err) = root.create_subkey(&walked) {
            return Err(format!("cannot create registry key {path}: {err}"));
        }
        created.push(segment.to_owned());
    }
    return Ok(created);
}

fn write_dword_direct(path: &str, name: &str, value: u32) -> Result<(), String> {
    let (hive, subkey) = split_full_path(path)?;
    let root = RegKey::predef(hive);
    let (key, _) = root
        .create_subkey(&subkey)
        .map_err(|err| format!("open/create {path}: {err}"))?;
    key.set_value(name, &value)
        .map_err(|err| format!("write {path}\\{name}: {err}"))?;
    return Ok(());
}

pub fn write_dword_captured(
    journal: &mut Journal,
    path: &str,
    name: &str,
    value: u32,
) -> Result<(), String> {
    let key_id = journal::registry_key(path, name);
    let mut dirty = false;
    if !journal.contains(&key_id) {
        let state = capture_registry(path, name)?;
        let entry = Entry::Registry {
            path: path.to_owned(),
            name: name.to_owned(),
            state,
        };
        dirty |= journal.capture(key_id.clone(), entry);
    }
    let created = ensure_key(path)?;
    dirty |= journal.record_created(&key_id, &created);
    if dirty {
        journal.save()?;
    }
    return write_dword_direct(path, name, value);
}

fn reg_type_from(raw: u32) -> Result<RegType, String> {
    return match raw {
        0 => Ok(REG_NONE),
        1 => Ok(REG_SZ),
        2 => Ok(REG_EXPAND_SZ),
        3 => Ok(REG_BINARY),
        4 => Ok(REG_DWORD),
        5 => Ok(REG_DWORD_BIG_ENDIAN),
        6 => Ok(REG_LINK),
        7 => Ok(REG_MULTI_SZ),
        8 => Ok(REG_RESOURCE_LIST),
        9 => Ok(REG_FULL_RESOURCE_DESCRIPTOR),
        10 => Ok(REG_RESOURCE_REQUIREMENTS_LIST),
        11 => Ok(REG_QWORD),
        other => Err(format!("journal has unknown registry value type {other}")),
    };
}

fn restore_value(path: &str, name: &str, vtype: u32, data: &[u8]) -> Result<(), String> {
    let (hive, subkey) = split_full_path(path)?;
    let root = RegKey::predef(hive);
    let (key, _) = root
        .create_subkey(&subkey)
        .map_err(|err| format!("open/create {path}: {err}"))?;
    let value = RegValue {
        bytes: Cow::Owned(data.to_vec()),
        vtype: reg_type_from(vtype)?,
    };
    key.set_raw_value(name, &value)
        .map_err(|err| format!("restore {path}\\{name}: {err}"))?;
    return Ok(());
}

fn restore_absent(path: &str, name: &str) -> Result<(), String> {
    let (hive, subkey) = split_full_path(path)?;
    let root = RegKey::predef(hive);
    match root.open_subkey_with_flags(&subkey, KEY_QUERY_VALUE | KEY_SET_VALUE) {
        Ok(key) => match key.delete_value(name) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                return Err(format!("cannot delete registry value {path}\\{name}: {err}"));
            }
        },
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            return Err(format!("cannot open registry key {path}: {err}"));
        }
    }
    return Ok(());
}

pub fn created_paths(path: &str, created: &[String]) -> Vec<String> {
    return shared::created_paths(path, created);
}

pub fn sweep_created(paths: &[String]) -> (usize, Vec<String>) {
    let result = shared::sweep_created(paths);
    return (result.removed.len(), result.errors);
}

pub fn restore_registry(path: &str, name: &str, state: &RegistryState) -> Result<(), String> {
    return match state {
        RegistryState::Value { vtype, data } => restore_value(path, name, *vtype, data),
        RegistryState::Absent { .. } => restore_absent(path, name),
    };
}

pub fn delete_registry_key_captured(journal: &mut Journal, path: &str) -> Result<bool, String> {
    let (hive, subkey) = split_full_path(path)?;
    let root = RegKey::predef(hive);
    let key = match root.open_subkey_with_flags(&subkey, KEY_READ) {
        Ok(key) => key,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(format!("cannot open registry key {path}: {err}")),
    };
    let has_children = key.enum_keys().next().is_some() || key.enum_values().next().is_some();
    drop(key);
    if has_children {
        return Err(format!("registry key {path} is not empty"));
    }
    let key_id = journal::registry_path_key(path);
    if !journal.contains(&key_id) {
        journal.capture(
            key_id,
            Entry::RegistryKey {
                path: path.to_owned(),
                existed: true,
            },
        );
        journal.save()?;
    }
    match root.delete_subkey(&subkey) {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(format!("cannot delete registry key {path}: {err}")),
    }
    return Ok(true);
}

pub fn restore_registry_key(path: &str, existed: bool) -> Result<(), String> {
    let (hive, subkey) = split_full_path(path)?;
    let root = RegKey::predef(hive);
    if existed {
        root.create_subkey(&subkey)
            .map_err(|err| format!("cannot recreate registry key {path}: {err}"))?;
        return Ok(());
    }
    return match root.delete_subkey(&subkey) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("cannot delete registry key {path}: {err}")),
    };
}

pub fn write_service_start_direct(name: &str, start: u32) -> Result<(), String> {
    let path = format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{name}");
    let (hive, subkey) = split_full_path(&path)?;
    let root = RegKey::predef(hive);
    let key = root
        .open_subkey_with_flags(&subkey, KEY_SET_VALUE)
        .map_err(|err| format!("cannot open service key {name}: {err}"))?;
    key.set_value("Start", &start)
        .map_err(|err| format!("cannot write Start for {name}: {err}"))?;
    return Ok(());
}

use std::collections::BTreeMap;
use std::io;

use winreg::enums::{
    HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_READ,
};
use winreg::{HKEY, RegKey};

pub enum SplitError<'a> {
    MissingHive,
    UnknownHive(&'a str),
}

pub struct SweepResult {
    pub removed: Vec<String>,
    pub errors: Vec<String>,
}

pub fn split_path(path: &str) -> Result<(HKEY, &str), SplitError<'_>> {
    let Some((head, rest)) = path.split_once('\\') else {
        return Err(SplitError::MissingHive);
    };
    let hive = match head.to_ascii_uppercase().as_str() {
        "HKLM" => HKEY_LOCAL_MACHINE,
        "HKCU" => HKEY_CURRENT_USER,
        "HKU" => HKEY_USERS,
        "HKCR" => HKEY_CLASSES_ROOT,
        _ => return Err(SplitError::UnknownHive(head)),
    };
    return Ok((hive, rest));
}

pub fn created_range<'a>(subkey: &'a str, created: &[String]) -> Option<(usize, Vec<&'a str>)> {
    if created.is_empty() {
        return None;
    }
    let segments: Vec<&str> = subkey.split('\\').filter(|part| !part.is_empty()).collect();
    if segments.len() < created.len() {
        return None;
    }
    let start = segments.len() - created.len();
    for (offset, segment) in created.iter().enumerate() {
        if !segments[start + offset].eq_ignore_ascii_case(segment) {
            return None;
        }
    }
    return Some((start, segments));
}

pub fn created_paths(path: &str, created: &[String]) -> Vec<String> {
    if created.is_empty() {
        return Vec::new();
    }
    let Some((head, subkey)) = path.split_once('\\') else {
        return Vec::new();
    };
    let Some((start, segments)) = created_range(subkey, created) else {
        return Vec::new();
    };
    let mut paths = Vec::with_capacity(created.len());
    for depth in 1..=created.len() {
        paths.push(format!("{head}\\{}", segments[..start + depth].join("\\")));
    }
    return paths;
}

fn key_depth(path: &str) -> usize {
    return path.bytes().filter(|byte| *byte == b'\\').count();
}

pub fn sweep_created(paths: &[String]) -> SweepResult {
    let mut unique: BTreeMap<String, String> = BTreeMap::new();
    for path in paths {
        let key = path.to_lowercase();
        unique.entry(key).or_insert_with(|| path.clone());
    }
    let mut ordered: Vec<String> = unique.into_values().collect();
    ordered.sort_by(|left, right| {
        key_depth(right)
            .cmp(&key_depth(left))
            .then_with(|| right.len().cmp(&left.len()))
            .then_with(|| left.cmp(right))
    });
    let mut removed = Vec::new();
    let mut errors = Vec::new();
    for path in ordered {
        match delete_empty_path(&path) {
            Ok(true) => removed.push(path),
            Ok(false) => {}
            Err(err) => errors.push(err),
        }
    }
    return SweepResult { removed, errors };
}

fn delete_empty_path(path: &str) -> Result<bool, String> {
    let (hive, subkey) = match split_path(path) {
        Ok(parts) => parts,
        Err(SplitError::MissingHive) => {
            return Err(format!("registry path is missing a hive prefix: {path}"));
        }
        Err(SplitError::UnknownHive(head)) => {
            return Err(format!(
                "unknown registry hive prefix: {}",
                head.to_ascii_uppercase()
            ));
        }
    };
    let root = RegKey::predef(hive);
    let key = match root.open_subkey_with_flags(subkey, KEY_READ) {
        Ok(key) => key,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(format!("cannot open registry key {path}: {err}")),
    };
    if key.enum_keys().next().is_some() || key.enum_values().next().is_some() {
        return Ok(false);
    }
    drop(key);
    return match root.delete_subkey(subkey) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("cannot delete registry key {path}: {err}")),
    };
}

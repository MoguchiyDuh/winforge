use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::deploy::carry::{BitLockerKey, bitlocker_unlock_command};
use crate::deploy::disks::{DiskSource, SystemDisks};
use crate::deploy::extras::validate_recovery_password;
use crate::deploy::wipe::{Protection, volume_protection};
use crate::sys;

const KEY_FOLDERS: [&str; 5] = ["", "winforge", r"ventoy\winforge", "BitLocker", "Documents"];
const MAX_KEY_FILE_BYTES: u64 = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);

pub fn find_saved_keys(target_disk: u32) -> Vec<BitLockerKey> {
    let mut keys: Vec<BitLockerKey> = Vec::new();
    let Ok(disks) = SystemDisks.list() else {
        return keys;
    };
    for volume in disks
        .iter()
        .filter(|disk| disk.number != target_disk)
        .flat_map(|disk| &disk.volumes)
    {
        for folder in KEY_FOLDERS {
            let folder = PathBuf::from(format!(r"{}\{folder}", volume.drive));
            for key in keys_in_folder(&folder) {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
    }
    return keys;
}

fn keys_in_folder(folder: &Path) -> Vec<BitLockerKey> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut keys: Vec<BitLockerKey> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let extension = path
            .extension()
            .map(|ext| ext.to_string_lossy().to_ascii_lowercase());
        match extension.as_deref() {
            Some("bek") => keys.push(BitLockerKey::RecoveryKeyFile(
                path.to_string_lossy().into_owned(),
            )),
            Some("txt")
                if entry
                    .metadata()
                    .is_ok_and(|metadata| metadata.len() <= MAX_KEY_FILE_BYTES) =>
            {
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };
                keys.extend(
                    recovery_passwords(&bytes)
                        .into_iter()
                        .map(BitLockerKey::RecoveryPassword),
                );
            }
            _ => {}
        }
    }
    return keys;
}

fn recovery_passwords(bytes: &[u8]) -> Vec<String> {
    let text: String = bytes
        .iter()
        .filter(|byte| **byte != 0)
        .map(|byte| char::from(*byte))
        .collect();
    return text
        .split(|ch: char| !ch.is_ascii_digit() && ch != '-')
        .filter(|word| word.len() == 55)
        .filter_map(|word| validate_recovery_password(word).ok())
        .collect();
}

pub fn unlock(drive: &str, key: &BitLockerKey) -> Result<(), String> {
    if let BitLockerKey::RecoveryPassword(password) = key {
        sys::register_secret(password);
    }
    let command = bitlocker_unlock_command(drive, key)?;
    let output = sys::run(
        &sys::system32("manage-bde.exe"),
        &command.arg_refs(),
        TIMEOUT,
    )?;
    if output.status.success() {
        return Ok(());
    }
    return Err(sys::redact(sys::output_text(&output).trim()));
}

pub fn unlock_with_saved_keys(drive: &str, target_disk: u32) -> bool {
    return find_saved_keys(target_disk)
        .iter()
        .any(|key| unlock(drive, key).is_ok());
}

pub fn write_recovery_key(file: &Path, label: &str, password: &str) -> Result<(), String> {
    let entry = format!("{label}\r\nRecovery key: {password}\r\n\r\n");
    let failure = |err: std::io::Error| format!("Can't write {}: {err}.", file.display());
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder).map_err(failure)?;
    }
    let mut out = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .map_err(failure)?;
    out.write_all(entry.as_bytes()).map_err(failure)?;
    out.sync_all().map_err(failure)?;
    let saved = recovery_passwords(&fs::read(file).map_err(failure)?);
    if !saved.iter().any(|entry| entry == password) {
        return Err(format!("{} doesn't hold the recovery key.", file.display()));
    }
    return Ok(());
}

pub fn is_locked(drive: &str) -> bool {
    return volume_protection(drive).is_ok_and(|state| state == Protection::Locked);
}

pub fn recovery_key_ids(drive: &str) -> Vec<String> {
    let Ok(output) = sys::run(
        &sys::system32("manage-bde.exe"),
        &["-protectors", "-get", drive, "-type", "recoverypassword"],
        TIMEOUT,
    ) else {
        return Vec::new();
    };
    return key_ids(&sys::output_text(&output));
}

fn key_ids(text: &str) -> Vec<String> {
    return text
        .split('{')
        .skip(1)
        .filter_map(|tail| tail.split_once('}'))
        .map(|(id, _)| id.to_owned())
        .filter(|id| id.len() == 36)
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_passwords_are_found_in_utf8_and_utf16_key_files() {
        let password = "668976-510873-597465-719598-358666-463518-550462-075460";
        let text = format!("Recovery Key:\r\n\r\n      {password}\r\n\r\n123456-000000\r\n");
        assert_eq!(recovery_passwords(text.as_bytes()), vec![password]);
        let wide: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(recovery_passwords(&wide), vec![password]);
    }

    #[test]
    fn key_ids_come_from_any_language_output() {
        let text = "Числовой пароль:\r\n  ID: {0E8D4C3B-0000-1111-2222-333344445555}\r\n";
        assert_eq!(key_ids(text), vec!["0E8D4C3B-0000-1111-2222-333344445555"]);
    }
}

use std::collections::BTreeSet;

use crate::deploy::preserve::ResolvedCarry;
use crate::offline::VolumeLetters;

pub(super) fn allocate_volume_letters(
    used: &BTreeSet<char>,
    need_data: bool,
) -> Result<VolumeLetters, String> {
    let mut taken = used.clone();
    let windows = pick_drive_letter('W', &mut taken)?;
    let esp = pick_drive_letter('S', &mut taken)?;
    let recovery = pick_drive_letter('R', &mut taken)?;
    let data = if need_data {
        Some(pick_drive_letter('D', &mut taken)?)
    } else {
        None
    };
    return Ok(VolumeLetters {
        esp,
        windows,
        recovery,
        data,
    });
}

fn pick_drive_letter(preferred: char, taken: &mut BTreeSet<char>) -> Result<char, String> {
    let mut candidates: Vec<char> = vec![preferred];
    for ch in 'C'..='Z' {
        if ch != 'X' && ch != preferred {
            candidates.push(ch);
        }
    }
    for candidate in candidates {
        let upper = candidate.to_ascii_uppercase();
        if upper == 'X' || taken.contains(&upper) {
            continue;
        }
        taken.insert(upper);
        return Ok(upper);
    }
    return Err(String::from("No free drive letter is available for the install volumes."));
}

#[cfg(windows)]
pub(super) fn used_drive_letters() -> BTreeSet<char> {
    let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
    let mut used = BTreeSet::new();
    for bit in 0..26u32 {
        if mask & (1 << bit) != 0 {
            used.insert((b'A' + bit as u8) as char);
        }
    }
    used.insert('X');
    return used;
}

#[cfg(not(windows))]
pub(super) fn used_drive_letters() -> BTreeSet<char> {
    let mut used = BTreeSet::new();
    used.insert('C');
    used.insert('X');
    return used;
}

pub(super) fn allocate_runtime_letters(need_data: bool) -> Result<VolumeLetters, String> {
    let used = used_drive_letters();
    return allocate_volume_letters(&used, need_data);
}

pub(super) fn windows_letter_from_root(root: &str) -> Result<char, String> {
    let trimmed = root.trim().trim_end_matches([':', '\\', '/']);
    let bytes = trimmed.as_bytes();
    if bytes.len() == 1 && bytes[0].is_ascii_alphabetic() {
        return Ok((bytes[0] as char).to_ascii_uppercase());
    }
    return Err(format!("Invalid Windows volume root: '{root}'. Use a drive letter such as C:."));
}

pub(super) fn volume_root(letter: char) -> String {
    return format!("{}:\\", letter.to_ascii_uppercase());
}

pub(super) fn volume_with_colon(letter: char) -> String {
    return format!("{}:", letter.to_ascii_uppercase());
}

pub(crate) fn normalize_volume(volume: &str, label: &str) -> Result<String, String> {
    let trimmed = volume.trim().trim_end_matches(['\\', '/']);
    let bytes = trimmed.as_bytes();
    if bytes.len() == 1 && bytes[0].is_ascii_alphabetic() {
        return Ok(format!("{trimmed}:"));
    }
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Ok(trimmed.to_owned());
    }
    return Err(format!("Invalid {label} drive letter: '{volume}'. Use a drive letter such as E:."));
}

pub(super) fn normalize_root(root: &str) -> String {
    let trimmed = root.trim_end_matches(['\\', '/']);
    return format!("{trimmed}\\");
}

pub(super) fn join_drive_root(root: &str, relative: &str) -> String {
    let base = root.trim_end_matches(['\\', '/']);
    let rel = relative.trim_start_matches(['\\', '/']);
    return format!("{base}\\{rel}");
}

pub(super) fn keep_partition_effective_letters(
    resolved: &ResolvedCarry,
    initial: &VolumeLetters,
) -> Result<(VolumeLetters, Option<char>), String> {
    let windows = windows_letter_from_root(&resolved.source_root)?;
    let esp = match resolved.esp_drive.as_deref() {
        Some(drive) => windows_letter_from_root(drive)?,
        None => initial.esp,
    };
    let esp_assign = if resolved.esp_drive.is_some() {
        None
    } else {
        Some(esp)
    };
    let effective = VolumeLetters {
        esp,
        windows,
        recovery: initial.recovery,
        data: None,
    };
    effective.validate()?;
    return Ok((effective, esp_assign));
}

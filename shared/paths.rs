use std::env;
use std::path::{Path, PathBuf};

const DRIVE_REMOVABLE: u32 = 2;

fn drive_root(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return None;
    }
    return Some(format!("{}:\\", (bytes[0] as char).to_ascii_uppercase()));
}

pub fn is_removable_drive(path: &Path) -> bool {
    let Some(root) = drive_root(path) else {
        return false;
    };
    let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
    let kind = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(wide.as_ptr())
    };
    return kind == DRIVE_REMOVABLE;
}

pub fn is_ventoy_stick_path(exe: &Path) -> bool {
    let Some(winforge) = exe.parent() else {
        return false;
    };
    if !winforge
        .file_name()
        .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("winforge"))
    {
        return false;
    }
    let Some(ventoy) = winforge.parent() else {
        return false;
    };
    return ventoy
        .file_name()
        .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("ventoy"));
}

pub fn system_drive_path(relative: &str) -> PathBuf {
    let base = env::var_os("SystemDrive")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:"));
    return base.join(relative);
}

pub fn program_data_dir() -> PathBuf {
    return env::var_os("ProgramData")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| system_drive_path("ProgramData"));
}

pub fn winforge_dir() -> PathBuf {
    return program_data_dir().join("winforge");
}

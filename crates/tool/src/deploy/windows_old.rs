use std::ffi::c_void;
use std::fs;
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DELETE, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfoEx, OPEN_EXISTING,
    SetFileInformationByHandle,
};

use crate::sys;

const MOVED_DIRS: [&str; 6] = [
    "Windows",
    "Program Files",
    "Program Files (x86)",
    "Program Files (Arm)",
    "ProgramData",
    "Users",
];

const DROPPED: [&str; 59] = [
    r"Windows",
    r"Program Files*\desktop.ini",
    r"Program Files*\Common Files\DESIGNER",
    r"Program Files*\Common Files\Microsoft Shared",
    r"Program Files*\Common Files\Services",
    r"Program Files*\Common Files\SpeechEngines",
    r"Program Files*\Common Files\System",
    r"Program Files*\dotnet",
    r"Program Files*\Hyper-V",
    r"Program Files*\Internet Explorer",
    r"Program Files*\Microsoft Office",
    r"Program Files*\Microsoft Office 15",
    r"Program Files*\Microsoft OneDrive",
    r"Program Files*\Microsoft Update Health Tools",
    r"Program Files*\Microsoft.NET",
    r"Program Files*\Microsoft\Edge*",
    r"Program Files*\Microsoft\Temp",
    r"Program Files*\ModifiableWindowsApps",
    r"Program Files*\MSBuild",
    r"Program Files*\PCHealthCheck",
    r"Program Files*\Reference Assemblies",
    r"Program Files*\RUXIM",
    r"Program Files*\Uninstall Information",
    r"Program Files*\Windows Defender*",
    r"Program Files*\Windows Mail",
    r"Program Files*\Windows Media Player",
    r"Program Files*\Windows Multimedia Platform",
    r"Program Files*\Windows NT",
    r"Program Files*\Windows Photo Viewer",
    r"Program Files*\Windows Portable Devices",
    r"Program Files*\Windows Security",
    r"Program Files*\Windows Sidebar",
    r"Program Files*\WindowsApps",
    r"Program Files*\WindowsPowerShell",
    r"ProgramData\Microsoft\*",
    r"ProgramData\Microsoft\Windows\*",
    r"ProgramData\Microsoft OneDrive",
    r"ProgramData\Package Cache",
    r"ProgramData\Packages",
    r"ProgramData\regid.1991-06.com.microsoft",
    r"ProgramData\SoftwareDistribution",
    r"ProgramData\USOPrivate",
    r"ProgramData\USOShared",
    r"ProgramData\WindowsHolographicDevices",
    r"ProgramData\winforge",
    r"Users\Default",
    r"Users\defaultuser*",
    r"Users\WDAGUtilityAccount",
    r"Users\desktop.ini",
    r"Users\*\AppData\Local\Temp",
    r"Users\*\AppData\Local\CrashDumps",
    r"Users\*\AppData\Local\D3DSCache",
    r"Users\*\AppData\Local\Microsoft\WindowsApps",
    r"Users\*\AppData\Local\Microsoft\Windows\Caches",
    r"Users\*\AppData\Local\Microsoft\Windows\Explorer",
    r"Users\*\AppData\Local\Microsoft\Windows\INetCache",
    r"Users\*\AppData\Local\Microsoft\Windows\WebCache",
    r"Users\*\AppData\Local\Packages\*\AC",
    r"Users\*\AppData\Local\Packages\*\TempState",
];

const KEPT: [&str; 3] = [
    r"ProgramData\Microsoft\Windows",
    r"ProgramData\Microsoft\Windows\Hyper-V",
    r"ProgramData\Microsoft\Windows\Virtual Hard Disks",
];

const LINK_PARENTS: [&str; 7] = [
    r"ProgramData",
    r"Users",
    r"Users\*",
    r"Users\*\Documents",
    r"Users\*\AppData\Local",
    r"Users\*\AppData\Local\Microsoft\Windows",
    r"Users\*\AppData\Roaming\Microsoft\Windows\Start Menu",
];

const ROOT_LEFTOVERS: [&str; 13] = [
    "$GetCurrent",
    "$Recycle.Bin",
    "$SysReset",
    "$WINDOWS.~BT",
    "$Windows.~WS",
    "$WinREAgent",
    "Config.Msi",
    "DumpStack.log",
    "DumpStack.log.tmp",
    "MSOCache",
    "hiberfil.sys",
    "pagefile.sys",
    "swapfile.sys",
];

pub(super) fn free_name(root: &str) -> Result<String, String> {
    let names = std::iter::once(String::from("Windows.old"))
        .chain((0..1000).map(|index| format!("Windows.old.{index:03}")));
    for name in names {
        if !entry_exists(&Path::new(root).join(&name)) {
            return Ok(name);
        }
    }
    return Err(format!("{root} has too many Windows.old folders."));
}

pub(super) fn stash(root: &str, old_root: &str) -> Result<(), String> {
    enable_privileges();
    let legacy_link = Path::new(root).join("Documents and Settings");
    if is_link(&legacy_link) {
        remove_entry(&legacy_link)
            .map_err(|err| format!("Can't remove {}: {err}.", legacy_link.display()))?;
    }
    fs::create_dir(old_root).map_err(|err| format!("Can't create {old_root}: {err}."))?;
    for name in MOVED_DIRS {
        let from = Path::new(root).join(name);
        if !entry_exists(&from) {
            continue;
        }
        if let Err(err) = fs::rename(&from, Path::new(old_root).join(name)) {
            let message = format!("Can't move {} to {old_root}: {err}.", from.display());
            return Err(match unstash(root, old_root) {
                Ok(()) => message,
                Err(undo) => format!("{message} Undoing it failed too: {undo}"),
            });
        }
    }
    return Ok(());
}

pub(super) fn unstash(root: &str, old_root: &str) -> Result<(), String> {
    enable_privileges();
    let mut failures: Vec<String> = Vec::new();
    for name in MOVED_DIRS {
        let from = Path::new(old_root).join(name);
        let to = Path::new(root).join(name);
        if !entry_exists(&from) {
            continue;
        }
        if entry_exists(&to) {
            remove_tree(&to, &mut failures);
        }
        if let Err(err) = fs::rename(&from, &to) {
            failures.push(format!("{}: {err}", from.display()));
        }
    }
    if let Err(err) = fs::remove_dir(old_root) {
        failures.push(format!("{old_root}: {err}"));
    }
    if failures.is_empty() {
        return Ok(());
    }
    return Err(summary(&failures));
}

pub(super) fn prune(root: &str, old_root: &str) -> Result<(), String> {
    enable_privileges();
    let old_root = Path::new(old_root);
    let mut failures: Vec<String> = Vec::new();
    for parent in LINK_PARENTS {
        for folder in matches(old_root, parent) {
            remove_profile_links(&folder, &mut failures);
        }
    }
    let kept: Vec<PathBuf> = KEPT
        .iter()
        .flat_map(|pattern| matches(old_root, pattern))
        .collect();
    for pattern in DROPPED {
        for path in matches(old_root, pattern) {
            if !kept.contains(&path) {
                remove_tree(&path, &mut failures);
            }
        }
    }
    for name in ROOT_LEFTOVERS {
        let path = Path::new(root).join(name);
        if entry_exists(&path) {
            remove_tree(&path, &mut failures);
        }
    }
    for name in MOVED_DIRS {
        let _ = fs::remove_dir(old_root.join(name));
    }
    if failures.is_empty() {
        return Ok(());
    }
    return Err(summary(&failures));
}

fn summary(failures: &[String]) -> String {
    let shown = failures
        .iter()
        .take(5)
        .cloned()
        .collect::<Vec<String>>()
        .join("; ");
    if failures.len() > 5 {
        return format!("{shown}; and {} more", failures.len() - 5);
    }
    return shown;
}

pub(super) fn enable_privileges() {
    for name in ["SeBackupPrivilege", "SeRestorePrivilege"] {
        if !shared::capabilities::enable_privilege(name) {
            log::warn!(target: "deploy", "Couldn't enable {name}.");
        }
    }
    return;
}

fn entry_exists(path: &Path) -> bool {
    return fs::symlink_metadata(path).is_ok();
}

fn is_link(path: &Path) -> bool {
    return fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink());
}

fn matches(root: &Path, pattern: &str) -> Vec<PathBuf> {
    let mut found = vec![root.to_path_buf()];
    for part in pattern.split('\\') {
        found = found
            .iter()
            .filter(|folder| !is_link(folder))
            .filter_map(|folder| fs::read_dir(folder).ok())
            .flat_map(|entries| entries.flatten())
            .filter(|entry| sys::glob_match(part, &entry.file_name().to_string_lossy()))
            .map(|entry| entry.path())
            .collect();
    }
    return found;
}

fn remove_profile_links(folder: &Path, failures: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !is_link(&path) {
            continue;
        }
        let Ok(target) = fs::read_link(&path) else {
            continue;
        };
        if points_into_profiles(&target.to_string_lossy())
            && let Err(err) = remove_entry(&path)
        {
            failures.push(format!("{}: {err}", path.display()));
        }
    }
    return;
}

fn points_into_profiles(target: &str) -> bool {
    let target = target.trim_start_matches(r"\\?\").to_ascii_lowercase();
    return target.get(1..).is_some_and(|rest| {
        return [r":\users", r":\programdata"].iter().any(|prefix| {
            return rest
                .strip_prefix(prefix)
                .is_some_and(|tail| tail.is_empty() || tail.starts_with('\\'));
        });
    });
}

fn remove_tree(path: &Path, failures: &mut Vec<String>) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    if metadata.is_dir() && !metadata.file_type().is_symlink_dir() {
        match fs::read_dir(extended(path)) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    remove_tree(&entry.path(), failures);
                }
            }
            Err(err) => {
                failures.push(format!("{}: {err}", path.display()));
                return;
            }
        }
    }
    if let Err(err) = remove_entry(path)
        && err.kind() != io::ErrorKind::DirectoryNotEmpty
    {
        failures.push(format!("{}: {err}", path.display()));
    }
    return;
}

pub(super) fn extended(path: &Path) -> PathBuf {
    let text = path.as_os_str().to_string_lossy();
    if text.starts_with(r"\\") {
        return path.to_path_buf();
    }
    let mut full = std::ffi::OsString::from(r"\\?\");
    full.push(path.as_os_str());
    return PathBuf::from(full);
}

pub(super) fn extended_wide(path: &Path) -> Vec<u16> {
    return extended(path)
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
}

pub(super) fn remove_entry(path: &Path) -> io::Result<()> {
    let wide = extended_wide(path);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            DELETE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };
    let done = unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfoEx,
            ptr::from_ref(&info).cast::<c_void>(),
            size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    };
    let result = if done == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    };
    unsafe { CloseHandle(handle) };
    return result;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_links_into_the_old_profiles_are_removed() {
        assert!(points_into_profiles(r"C:\Users\alice\AppData\Local"));
        assert!(points_into_profiles(r"\\?\c:\ProgramData"));
        assert!(!points_into_profiles(r"D:\Photos"));
        assert!(!points_into_profiles(r"C:\UsersBackup"));
    }

    #[test]
    fn pattern_matching_expands_wildcards_per_folder() {
        let root = sys::temp_file(&format!("winforge-old-{}", sys::rand_suffix()));
        let local = root.join(r"Users\alice\AppData\Local");
        fs::create_dir_all(local.join("Temp")).unwrap();
        fs::create_dir_all(local.join(r"Google\Chrome")).unwrap();
        assert_eq!(
            matches(&root, r"Users\*\AppData\Local\Temp"),
            vec![local.join("Temp")]
        );
        assert!(matches(&root, r"Program Files*\WindowsApps").is_empty());
        fs::remove_dir_all(&root).unwrap();
    }
}

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use winreg::RegKey;

use windows_sys::Win32::Foundation::{GetLastError, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegLoadKeyW, RegOpenKeyExW,
    RegRestoreKeyW, RegSaveKeyExW, RegSetValueExW, RegUnLoadKeyW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_READ, KEY_WRITE, REG_FORCE_RESTORE, REG_LATEST_FORMAT, REG_OPTION_NON_VOLATILE, REG_SZ,
};

use crate::journal::{self, Entry, IfeoState, Journal, RawValue};
use live_killer_core::platform::{wide, wide_path};

const IFEO_PATH: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options";
const ERROR_FILE_NOT_FOUND: u32 = 2;

struct LoadedHive {
    name: String,
    name_w: Vec<u16>,
    file: PathBuf,
    file_w: Vec<u16>,
}

impl LoadedHive {
    fn load(work_dir: &Path) -> Result<Self, String> {
        let name = format!("WfLiveIFEO{}", std::process::id());
        let name_w = wide(&name);
        let file = work_dir.join(format!("ifeo_{}.hiv", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let file_w = wide_path(&file);
        unsafe {
            let mut stale: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                name_w.as_ptr(),
                0,
                KEY_READ,
                &mut stale,
            ) == ERROR_SUCCESS
            {
                RegCloseKey(stale);
                RegUnLoadKeyW(HKEY_LOCAL_MACHINE, name_w.as_ptr());
            }
            let ifeo_w = wide(IFEO_PATH);
            let mut ifeo: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                ifeo_w.as_ptr(),
                0,
                KEY_READ,
                &mut ifeo,
            ) != ERROR_SUCCESS
            {
                return Err(format!("open IFEO failed (error {})", GetLastError()));
            }
            let saved = RegSaveKeyExW(
                ifeo,
                file_w.as_ptr(),
                std::ptr::null(),
                REG_LATEST_FORMAT,
            );
            RegCloseKey(ifeo);
            if saved != ERROR_SUCCESS {
                return Err(format!("RegSaveKeyEx failed (error {saved})"));
            }
            let loaded = RegLoadKeyW(
                HKEY_LOCAL_MACHINE,
                name_w.as_ptr(),
                file_w.as_ptr(),
            );
            if loaded != ERROR_SUCCESS {
                let _ = std::fs::remove_file(&file);
                return Err(format!("RegLoadKey failed (error {loaded})"));
            }
        }
        return Ok(LoadedHive {
            name,
            name_w,
            file,
            file_w,
        });
    }

    fn finish(&self) -> Result<(), String> {
        unsafe {
            let unloaded = RegUnLoadKeyW(HKEY_LOCAL_MACHINE, self.name_w.as_ptr());
            if unloaded != ERROR_SUCCESS {
                let _ = std::fs::remove_file(&self.file);
                return Err(format!("RegUnLoadKey failed (error {unloaded})"));
            }
            let ifeo_w = wide(IFEO_PATH);
            let mut ifeo_write: HKEY = std::ptr::null_mut();
            let opened = RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                ifeo_w.as_ptr(),
                0,
                KEY_WRITE,
                &mut ifeo_write,
            );
            if opened != ERROR_SUCCESS {
                let _ = std::fs::remove_file(&self.file);
                return Err(format!("open IFEO for restore failed (error {opened})"));
            }
            let restored = RegRestoreKeyW(
                ifeo_write,
                self.file_w.as_ptr(),
                REG_FORCE_RESTORE as u32,
            );
            RegCloseKey(ifeo_write);
            let _ = std::fs::remove_file(&self.file);
            if restored != ERROR_SUCCESS {
                return Err(format!("RegRestoreKey failed (error {restored})"));
            }
            return Ok(());
        }
    }
}

impl Drop for LoadedHive {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

fn with_ifeo_hive<F>(work_dir: &Path, mutate: F) -> Result<(), String>
where
    F: FnOnce(&str) -> Result<(), String>,
{
    let hive = LoadedHive::load(work_dir)?;
    let mutation = mutate(&hive.name);
    let finish = hive.finish();
    return match (mutation, finish) {
        (Err(err), _) => Err(err),
        (Ok(()), Err(err)) => Err(err),
        (Ok(()), Ok(())) => Ok(()),
    };
}

pub fn capture_targets(journal: &mut Journal, targets: &[&str]) -> Result<(), String> {
    let mut changed = false;
    for target in targets {
        let key_id = journal::ifeo_key(target);
        if journal.contains(&key_id) {
            continue;
        }
        let path = format!(r"{IFEO_PATH}\{target}");
        let hklm = RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE);
        let state = match hklm.open_subkey_with_flags(&path, winreg::enums::KEY_QUERY_VALUE) {
            Ok(key) => match key.get_raw_value("Debugger") {
                Ok(raw) => IfeoState {
                    key_existed: true,
                    debugger: Some(RawValue {
                        vtype: raw.vtype as u32,
                        data: raw.bytes.to_vec(),
                    }),
                },
                Err(err) if err.kind() == ErrorKind::NotFound => IfeoState {
                    key_existed: true,
                    debugger: None,
                },
                Err(err) => {
                    return Err(format!("cannot read IFEO Debugger for {target}: {err}"));
                }
            },
            Err(err) if err.kind() == ErrorKind::NotFound => IfeoState {
                key_existed: false,
                debugger: None,
            },
            Err(err) => return Err(format!("cannot open IFEO key {path}: {err}")),
        };
        let entry = Entry::Ifeo {
            target: (*target).to_owned(),
            state,
        };
        changed |= journal.capture(key_id, entry);
    }
    if changed {
        journal.save()?;
    }
    return Ok(());
}

pub fn block_targets(work_dir: &Path, targets: &[&str]) -> Result<(), String> {
    if targets.is_empty() {
        return Ok(());
    }
    return with_ifeo_hive(work_dir, |hive_name| {
        unsafe {
            let debugger = wide("systray.exe");
            let value_name = wide("Debugger");
            let bytes = (debugger.len() - 1) * 2;
            for target in targets {
                let key_path = format!("{hive_name}\\{target}");
                let key_path_w = wide(&key_path);
                let mut key: HKEY = std::ptr::null_mut();
                let created = RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    key_path_w.as_ptr(),
                    0,
                    std::ptr::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_WRITE,
                    std::ptr::null(),
                    &mut key,
                    std::ptr::null_mut(),
                );
                if created != ERROR_SUCCESS {
                    return Err(format!("create {key_path} failed (error {created})"));
                }
                let written = RegSetValueExW(
                    key,
                    value_name.as_ptr(),
                    0,
                    REG_SZ,
                    debugger.as_ptr() as *const u8,
                    bytes as u32,
                );
                RegCloseKey(key);
                if written != ERROR_SUCCESS {
                    return Err(format!("set Debugger for {target} failed (error {written})"));
                }
            }
            return Ok(());
        }
    });
}

pub fn restore_targets(work_dir: &Path, items: &[(String, IfeoState)]) -> Result<(), String> {
    if items.is_empty() {
        return Ok(());
    }
    return with_ifeo_hive(work_dir, |hive_name| {
        unsafe {
            let value_name = wide("Debugger");
            for (target, state) in items {
                let key_path = format!("{hive_name}\\{target}");
                let key_path_w = wide(&key_path);
                match &state.debugger {
                    Some(raw) => {
                        let mut key: HKEY = std::ptr::null_mut();
                        let created = RegCreateKeyExW(
                            HKEY_LOCAL_MACHINE,
                            key_path_w.as_ptr(),
                            0,
                            std::ptr::null(),
                            REG_OPTION_NON_VOLATILE,
                            KEY_WRITE,
                            std::ptr::null(),
                            &mut key,
                            std::ptr::null_mut(),
                        );
                        if created != ERROR_SUCCESS {
                            return Err(format!("create {key_path} failed (error {created})"));
                        }
                        let written = RegSetValueExW(
                            key,
                            value_name.as_ptr(),
                            0,
                            raw.vtype,
                            raw.data.as_ptr(),
                            raw.data.len() as u32,
                        );
                        RegCloseKey(key);
                        if written != ERROR_SUCCESS {
                            return Err(format!(
                                "restore Debugger for {target} failed (error {written})"
                            ));
                        }
                    }
                    None => {
                        let mut key: HKEY = std::ptr::null_mut();
                        let opened = RegOpenKeyExW(
                            HKEY_LOCAL_MACHINE,
                            key_path_w.as_ptr(),
                            0,
                            KEY_WRITE,
                            &mut key,
                        );
                        if opened == ERROR_SUCCESS {
                            let deleted = RegDeleteValueW(key, value_name.as_ptr());
                            RegCloseKey(key);
                            if deleted != ERROR_SUCCESS && deleted != ERROR_FILE_NOT_FOUND {
                                return Err(format!(
                                    "delete Debugger for {target} failed (error {deleted})"
                                ));
                            }
                        } else if opened != ERROR_FILE_NOT_FOUND {
                            return Err(format!("open IFEO {target} failed (error {opened})"));
                        }
                        if !state.key_existed {
                            let removed = RegDeleteKeyW(HKEY_LOCAL_MACHINE, key_path_w.as_ptr());
                            if removed != ERROR_SUCCESS && removed != ERROR_FILE_NOT_FOUND {
                                return Err(format!(
                                    "delete IFEO key {target} failed (error {removed})"
                                ));
                            }
                        }
                    }
                }
            }
            return Ok(());
        }
    });
}



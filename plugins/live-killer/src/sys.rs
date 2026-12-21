use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW,
    MODULEENTRY32W, PROCESSENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Registry::{RegDeleteTreeW, HKEY_LOCAL_MACHINE as REG_HKLM};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE,
};

#[allow(dead_code)]
#[path = "../../../shared/win.rs"]
mod win;
#[allow(unused_imports)]
pub use win::{
    drain, from_wide_nul, is_admin, output_text, powershell_exe, run, run_env, system32, to_wide,
    wait_captured, wide, wide_path,
};
#[allow(dead_code)]
#[path = "../../../shared/service.rs"]
mod service;
#[allow(unused_imports)]
pub use service::{
    load_driver, query_service, query_service_pid, service_start, start_service, stop_service,
    DriverService, ServiceStartError, ServiceStatusInfo,
};
#[allow(dead_code)]
#[path = "../../../shared/privilege.rs"]
mod privilege;
#[allow(unused_imports)]
pub use privilege::enable_privilege;
#[allow(dead_code)]
#[path = "../../../shared/ti.rs"]
mod ti;
#[allow(unused_imports)]
pub use ti::{
    duplicate_token, ensure_trusted_installer, find_trusted_installer_pid, open_process_token,
    OwnedHandle, TiServiceError, TokenError,
};

#[derive(Clone)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
}

pub fn processes() -> Vec<ProcessInfo> {
    let mut result = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
            return result;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                result.push(ProcessInfo {
                    pid: entry.th32ProcessID,
                    name: from_wide_nul(&entry.szExeFile),
                });
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
    }
    return result;
}

pub fn process_has_module(pid: u32, module: &str) -> bool {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
        if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
            return false;
        }
        let mut entry: MODULEENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
        let mut found = false;
        if Module32FirstW(snapshot, &mut entry) != 0 {
            loop {
                if from_wide_nul(&entry.szModule).eq_ignore_ascii_case(module) {
                    found = true;
                    break;
                }
                if Module32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
        return found;
    }
}

pub fn processes_using_modules(modules: &[&str]) -> Vec<ProcessInfo> {
    let mut result = Vec::new();
    for process in processes() {
        if process.pid <= 4 {
            continue;
        }
        let mut matched = false;
        for module in modules {
            if process_has_module(process.pid, module) {
                matched = true;
                break;
            }
        }
        if matched {
            result.push(process);
        }
    }
    return result;
}

pub fn delete_reg_tree_hklm(subkey: &str) -> Result<(), u32> {
    let subkey_w = wide(subkey);
    unsafe {
        let status = RegDeleteTreeW(REG_HKLM, subkey_w.as_ptr());
        if status == 0 || status == 2 {
            return Ok(());
        }
        return Err(status);
    }
}

pub fn pid_alive(pid: u32) -> bool {
    let list = processes();
    return list.iter().any(|p| p.pid == pid);
}

pub fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buffer = vec![0u16; 4096];
        let mut size = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size);
        CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        return Some(String::from_utf16_lossy(&buffer[..size as usize]));
    }
}

pub fn terminate_pid(pid: u32) -> Result<(), String> {
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle.is_null() {
            return Err(format!("OpenProcess({pid}) failed (error {})", GetLastError()));
        }
        let ok = TerminateProcess(handle, 1);
        let error = GetLastError();
        CloseHandle(handle);
        if ok == 0 {
            return Err(format!("TerminateProcess({pid}) failed (error {error})"));
        }
        return Ok(());
    }
}

pub fn delete_file_retry(path: &Path) -> bool {
    for _ in 0..20 {
        if std::fs::remove_file(path).is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    return false;
}

pub fn log(line: &str) {
    println!("{line}");
    if line.starts_with("[!]") {
        log::warn!(target: "live-killer", "{line}");
    } else {
        log::info!(target: "live-killer", "{line}");
    }
    return;
}

pub fn log_err(line: &str) {
    eprintln!("{line}");
    if line.starts_with("[!]") {
        log::warn!(target: "live-killer", "{line}");
    } else {
        log::error!(target: "live-killer", "{line}");
    }
    return;
}

#[allow(unused_imports)]
pub use crate::logger::{init_log, log_dir};

use std::mem::size_of;
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::{
    DuplicateTokenEx, SECURITY_IMPERSONATION_LEVEL, TOKEN_TYPE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, SC_HANDLE, SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
    SERVICE_START, SERVICE_STOPPED,
};
use windows_sys::Win32::System::Threading::{OpenProcess, OpenProcessToken};

#[allow(dead_code)]
#[path = "service.rs"]
mod service;
#[allow(dead_code)]
#[path = "win.rs"]
mod win;

pub struct OwnedHandle(HANDLE);

impl OwnedHandle {
    pub fn new(raw: HANDLE) -> OwnedHandle {
        return OwnedHandle(raw);
    }

    pub fn raw(&self) -> HANDLE {
        return self.0;
    }

    pub fn into_raw(mut self) -> HANDLE {
        let raw = self.0;
        self.0 = ptr::null_mut();
        return raw;
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
        return;
    }
}

struct ServiceHandle(SC_HANDLE);

impl ServiceHandle {
    fn new(raw: SC_HANDLE) -> ServiceHandle {
        return ServiceHandle(raw);
    }

    fn raw(&self) -> SC_HANDLE {
        return self.0;
    }
}

impl Drop for ServiceHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseServiceHandle(self.0);
            }
        }
        return;
    }
}

pub enum TiServiceError {
    OpenScm(u32),
    OpenService(u32),
    QueryStatus(u32),
    Stopped { win32_exit: u32, service_exit: u32 },
    Start(u32),
    Timeout,
}

pub enum TokenError {
    OpenProcess(u32),
    OpenProcessToken(u32),
}

pub fn find_trusted_installer_pid() -> Option<u32> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
        return None;
    }
    let snapshot = OwnedHandle::new(snapshot);
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..PROCESSENTRY32W::default()
    };
    if unsafe { Process32FirstW(snapshot.raw(), &mut entry) } == 0 {
        return None;
    }
    loop {
        let name = win::from_wide_nul(&entry.szExeFile);
        if name.eq_ignore_ascii_case("TrustedInstaller.exe") {
            return Some(entry.th32ProcessID);
        }
        if unsafe { Process32NextW(snapshot.raw(), &mut entry) } == 0 {
            break;
        }
    }
    return None;
}

pub fn ensure_trusted_installer() -> Result<u32, TiServiceError> {
    if let Some(pid) = find_trusted_installer_pid() {
        return Ok(pid);
    }
    let manager = match service::open_scm(SC_MANAGER_CONNECT) {
        Ok(manager) => ServiceHandle::new(manager),
        Err(code) => return Err(TiServiceError::OpenScm(code)),
    };
    let service = match service::open_service(
        manager.raw(),
        "TrustedInstaller",
        SERVICE_QUERY_STATUS | SERVICE_START,
    ) {
        Ok(service) => ServiceHandle::new(service),
        Err(code) => return Err(TiServiceError::OpenService(code)),
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut start_requested = false;
    let mut start_attempts = 0u32;
    loop {
        let status = match service::query_service_status(service.raw()) {
            Ok(status) => status,
            Err(code) => return Err(TiServiceError::QueryStatus(code)),
        };
        if status.dwCurrentState == SERVICE_RUNNING && status.dwProcessId != 0 {
            return Ok(status.dwProcessId);
        }
        if status.dwCurrentState == SERVICE_STOPPED {
            if start_requested || start_attempts >= 3 {
                return Err(TiServiceError::Stopped {
                    win32_exit: status.dwWin32ExitCode,
                    service_exit: status.dwServiceSpecificExitCode,
                });
            }
            start_attempts += 1;
            match service::start_service_handle(service.raw()) {
                Ok(true) => start_requested = true,
                Ok(false) => {}
                Err(code) => return Err(TiServiceError::Start(code)),
            }
        }
        if Instant::now() >= deadline {
            return Err(TiServiceError::Timeout);
        }
        thread::sleep(Duration::from_millis(100));
    }
}

pub fn open_process_token(
    pid: u32,
    process_access: u32,
    token_access: u32,
) -> Result<OwnedHandle, TokenError> {
    let process = unsafe { OpenProcess(process_access, 0, pid) };
    if process.is_null() {
        return Err(TokenError::OpenProcess(unsafe { GetLastError() }));
    }
    let process = OwnedHandle::new(process);
    let mut token = ptr::null_mut();
    if unsafe { OpenProcessToken(process.raw(), token_access, &mut token) } == 0 {
        return Err(TokenError::OpenProcessToken(unsafe { GetLastError() }));
    }
    return Ok(OwnedHandle::new(token));
}

pub fn duplicate_token(
    existing: HANDLE,
    access: u32,
    impersonation_level: SECURITY_IMPERSONATION_LEVEL,
    token_type: TOKEN_TYPE,
) -> Result<OwnedHandle, u32> {
    let mut duplicate = ptr::null_mut();
    if unsafe {
        DuplicateTokenEx(
            existing,
            access,
            ptr::null(),
            impersonation_level,
            token_type,
            &mut duplicate,
        )
    } == 0
    {
        return Err(unsafe { GetLastError() });
    }
    return Ok(OwnedHandle::new(duplicate));
}

use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::{
    ImpersonateLoggedOnUser, RevertToSelf, SecurityImpersonation, TOKEN_ADJUST_PRIVILEGES,
    TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_QUERY, TokenImpersonation,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcessToken, PROCESS_QUERY_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::schema::Elevation;

use shared::capabilities;
use shared::service;
use shared::token::{self, OwnedHandle as KernelHandle};

pub trait ElevationGuard {}

pub trait Elevator: Send + Sync + 'static {
    fn acquire(&self, kind: Elevation) -> Result<Box<dyn ElevationGuard>, String>;
}

#[derive(Default)]
pub struct TrustedInstaller;

impl Elevator for TrustedInstaller {
    fn acquire(&self, kind: Elevation) -> Result<Box<dyn ElevationGuard>, String> {
        return match kind {
            Elevation::TrustedInstaller => acquire_trusted_installer(),
        };
    }
}

struct RevertScope;

impl Drop for RevertScope {
    fn drop(&mut self) {
        unsafe {
            if RevertToSelf() == 0 {
                let code = GetLastError();
                log::error!(target: "elevation", "revert to self failed: {}", error_text(code));
            }
        }
    }
}

struct TrustedInstallerGuard {
    token: HANDLE,
    impersonating: bool,
}

impl ElevationGuard for TrustedInstallerGuard {}

impl Drop for TrustedInstallerGuard {
    fn drop(&mut self) {
        unsafe {
            if self.impersonating {
                if RevertToSelf() == 0 {
                    let code = GetLastError();
                    log::error!(target: "elevation", "revert to self failed: {}", error_text(code));
                }
                self.impersonating = false;
            }
            if !self.token.is_null() {
                CloseHandle(self.token);
                self.token = ptr::null_mut();
            }
        }
    }
}

fn error_text(code: u32) -> String {
    return io::Error::from_raw_os_error(code as i32).to_string();
}

fn last_error_text() -> String {
    let code = unsafe { GetLastError() };
    return error_text(code);
}

fn impersonate(token: HANDLE) -> Result<RevertScope, String> {
    if unsafe { ImpersonateLoggedOnUser(token) } == 0 {
        return Err(format!(
            "ImpersonateLoggedOnUser failed: {}",
            last_error_text()
        ));
    }
    return Ok(RevertScope);
}

fn duplicate_impersonation_token(existing: &KernelHandle) -> Result<KernelHandle, String> {
    let access = TOKEN_QUERY | TOKEN_IMPERSONATE | TOKEN_DUPLICATE | TOKEN_ADJUST_PRIVILEGES;
    return token::duplicate_token(existing, access, SecurityImpersonation, TokenImpersonation)
        .map_err(|code| format!("DuplicateTokenEx failed: {}", error_text(code)));
}

fn find_system_pids() -> Result<Vec<u32>, String> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(format!(
            "CreateToolhelp32Snapshot failed: {}",
            last_error_text()
        ));
    }
    let snapshot = unsafe { KernelHandle::new(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..PROCESSENTRY32W::default()
    };
    if unsafe { Process32FirstW(snapshot.raw(), &raw mut entry) } == 0 {
        return Err(format!("Process32FirstW failed: {}", last_error_text()));
    }
    let mut lsass = 0u32;
    let mut winlogon = 0u32;
    loop {
        let name = crate::sys::from_wide_nul(&entry.szExeFile);
        if lsass == 0 && name.eq_ignore_ascii_case("lsass.exe") {
            lsass = entry.th32ProcessID;
        } else if winlogon == 0 && name.eq_ignore_ascii_case("winlogon.exe") {
            winlogon = entry.th32ProcessID;
        }
        if lsass != 0 && winlogon != 0 {
            break;
        }
        if unsafe { Process32NextW(snapshot.raw(), &raw mut entry) } == 0 {
            break;
        }
    }
    let mut pids = Vec::new();
    if lsass != 0 {
        pids.push(lsass);
    }
    if winlogon != 0 {
        pids.push(winlogon);
    }
    if pids.is_empty() {
        return Err(String::from(
            "no SYSTEM process (lsass.exe or winlogon.exe) found",
        ));
    }
    return Ok(pids);
}

fn open_process_token(pid: u32) -> Result<KernelHandle, String> {
    return token::open_process_token(
        pid,
        PROCESS_QUERY_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
        TOKEN_DUPLICATE | TOKEN_QUERY,
    )
    .map_err(|err| match err {
        token::TokenError::OpenProcess(code) => {
            format!("OpenProcess({pid}) failed: {}", error_text(code))
        }
        token::TokenError::OpenProcessToken(code) => {
            format!("OpenProcessToken({pid}) failed: {}", error_text(code))
        }
    });
}

fn system_token() -> Result<KernelHandle, String> {
    let pids = find_system_pids()?;
    let mut last_error = String::new();
    for pid in pids {
        let token = match open_process_token(pid) {
            Ok(token) => token,
            Err(err) => {
                last_error = err;
                continue;
            }
        };
        let duplicate = match duplicate_impersonation_token(&token) {
            Ok(duplicate) => duplicate,
            Err(err) => {
                last_error = err;
                continue;
            }
        };
        return Ok(duplicate);
    }
    return Err(last_error);
}

fn ti_service_error_text(err: &service::TiServiceError) -> String {
    return match err {
        service::TiServiceError::OpenScm(code) => {
            format!("OpenSCManager failed: {}", error_text(*code))
        }
        service::TiServiceError::OpenService(code) => {
            format!(
                "OpenService(TrustedInstaller) failed: {}",
                error_text(*code)
            )
        }
        service::TiServiceError::QueryStatus(code) => format!(
            "QueryServiceStatusEx(TrustedInstaller) failed: {}",
            error_text(*code)
        ),
        service::TiServiceError::Stopped {
            win32_exit,
            service_exit,
        } => format!(
            "TrustedInstaller service stopped while starting (win32 exit {win32_exit}, service exit {service_exit})"
        ),
        service::TiServiceError::Start(code) => {
            format!(
                "StartService(TrustedInstaller) failed: {}",
                error_text(*code)
            )
        }
        service::TiServiceError::Timeout => {
            String::from("timed out waiting for the TrustedInstaller service")
        }
    };
}

fn open_trusted_installer() -> Result<KernelHandle, String> {
    let pid = service::ensure_trusted_installer().map_err(|err| ti_service_error_text(&err))?;
    return token::open_process_token(
        pid,
        PROCESS_QUERY_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
        TOKEN_DUPLICATE | TOKEN_QUERY,
    )
    .map_err(|err| match err {
        token::TokenError::OpenProcess(code) => format!(
            "OpenProcess(TrustedInstaller, pid {pid}) failed: {}",
            error_text(code)
        ),
        token::TokenError::OpenProcessToken(code) => format!(
            "OpenProcessToken(TrustedInstaller) failed: {}",
            error_text(code)
        ),
    });
}

fn acquire_trusted_installer() -> Result<Box<dyn ElevationGuard>, String> {
    return acquire_inner()
        .map_err(|err| format!("cannot obtain TrustedInstaller elevation: {err}"));
}

fn acquire_inner() -> Result<Box<dyn ElevationGuard>, String> {
    let current = {
        let mut token = ptr::null_mut();
        if unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ADJUST_PRIVILEGES,
                &raw mut token,
            )
        } == 0
        {
            return Err(format!(
                "OpenProcessToken(self) failed: {}",
                last_error_text()
            ));
        }
        unsafe { KernelHandle::new(token) }
    };
    let debug_token = duplicate_impersonation_token(&current)?;
    capabilities::enable_debug_privilege(&debug_token)?;
    let system_token = {
        let _scope = impersonate(debug_token.raw())?;
        system_token()?
    };
    let ti_token = {
        let _scope = impersonate(system_token.raw())?;
        let raw = open_trusted_installer()?;
        duplicate_impersonation_token(&raw)?
    };
    let ti_raw = ti_token.into_raw();
    if unsafe { ImpersonateLoggedOnUser(ti_raw) } == 0 {
        let message = last_error_text();
        unsafe {
            CloseHandle(ti_raw);
        }
        return Err(format!("ImpersonateLoggedOnUser(TI) failed: {message}"));
    }
    return Ok(Box::new(TrustedInstallerGuard {
        token: ti_raw,
        impersonating: true,
    }));
}

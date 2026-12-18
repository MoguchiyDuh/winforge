use std::io;
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_NOT_ALL_ASSIGNED, ERROR_SERVICE_ALREADY_RUNNING, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, LUID, SetLastError,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, DuplicateTokenEx, ImpersonateLoggedOnUser, LUID_AND_ATTRIBUTES,
    LookupPrivilegeValueW, RevertToSelf, SE_DEBUG_NAME, SE_PRIVILEGE_ENABLED,
    SecurityImpersonation, TOKEN_ADJUST_PRIVILEGES, TOKEN_DUPLICATE, TOKEN_IMPERSONATE,
    TOKEN_PRIVILEGES, TOKEN_QUERY, TokenImpersonation,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_HANDLE,
    SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
    SERVICE_START, SERVICE_STATUS_PROCESS, SERVICE_STOPPED, StartServiceW,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

use crate::schema::Elevation;
use crate::sys;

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

struct KernelHandle(HANDLE);

impl KernelHandle {
    fn new(raw: HANDLE) -> KernelHandle {
        return KernelHandle(raw);
    }

    fn raw(&self) -> HANDLE {
        return self.0;
    }

    fn into_raw(mut self) -> HANDLE {
        let raw = self.0;
        self.0 = ptr::null_mut();
        return raw;
    }
}

impl Drop for KernelHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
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
    }
}

struct RevertScope;

impl Drop for RevertScope {
    fn drop(&mut self) {
        unsafe {
            if RevertToSelf() == 0 {
                let code = GetLastError();
                sys::error("elevation", &format!("revert to self failed: {}", error_text(code)));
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
                    sys::error("elevation", &format!("revert to self failed: {}", error_text(code)));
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

fn enable_debug_privilege(token: HANDLE) -> Result<(), String> {
    let mut luid = LUID {
        LowPart: 0,
        HighPart: 0,
    };
    if unsafe { LookupPrivilegeValueW(ptr::null(), SE_DEBUG_NAME, &mut luid) } == 0 {
        return Err(format!(
            "LookupPrivilegeValue(SeDebugPrivilege) failed: {}",
            last_error_text()
        ));
    }
    let privileges = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: luid,
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    unsafe {
        SetLastError(0);
    }
    if unsafe { AdjustTokenPrivileges(token, 0, &privileges, 0, ptr::null_mut(), ptr::null_mut()) }
        == 0
    {
        return Err(format!(
            "AdjustTokenPrivileges(SeDebugPrivilege) failed: {}",
            last_error_text()
        ));
    }
    let code = unsafe { GetLastError() };
    if code == ERROR_NOT_ALL_ASSIGNED {
        return Err(String::from(
            "SeDebugPrivilege is not available in the current token",
        ));
    }
    return Ok(());
}

fn duplicate_impersonation_token(existing: HANDLE) -> Result<KernelHandle, String> {
    let mut duplicate = ptr::null_mut();
    let access = TOKEN_QUERY | TOKEN_IMPERSONATE | TOKEN_DUPLICATE | TOKEN_ADJUST_PRIVILEGES;
    if unsafe {
        DuplicateTokenEx(
            existing,
            access,
            ptr::null(),
            SecurityImpersonation,
            TokenImpersonation,
            &mut duplicate,
        )
    } == 0
    {
        return Err(format!("DuplicateTokenEx failed: {}", last_error_text()));
    }
    return Ok(KernelHandle::new(duplicate));
}

fn find_system_pids() -> Result<Vec<u32>, String> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(format!(
            "CreateToolhelp32Snapshot failed: {}",
            last_error_text()
        ));
    }
    let snapshot = KernelHandle::new(snapshot);
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..PROCESSENTRY32W::default()
    };
    if unsafe { Process32FirstW(snapshot.raw(), &mut entry) } == 0 {
        return Err(format!("Process32FirstW failed: {}", last_error_text()));
    }
    let mut lsass = 0u32;
    let mut winlogon = 0u32;
    loop {
        let name = wide_name(&entry.szExeFile);
        if lsass == 0 && name.eq_ignore_ascii_case("lsass.exe") {
            lsass = entry.th32ProcessID;
        } else if winlogon == 0 && name.eq_ignore_ascii_case("winlogon.exe") {
            winlogon = entry.th32ProcessID;
        }
        if lsass != 0 && winlogon != 0 {
            break;
        }
        if unsafe { Process32NextW(snapshot.raw(), &mut entry) } == 0 {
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

fn wide_name(units: &[u16]) -> String {
    let end = units
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(units.len());
    return String::from_utf16_lossy(&units[..end]);
}

fn open_process_token(pid: u32) -> Result<KernelHandle, String> {
    let process = unsafe {
        OpenProcess(
            PROCESS_QUERY_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if process.is_null() {
        return Err(format!("OpenProcess({pid}) failed: {}", last_error_text()));
    }
    let process = KernelHandle::new(process);
    let mut token = ptr::null_mut();
    if unsafe { OpenProcessToken(process.raw(), TOKEN_DUPLICATE | TOKEN_QUERY, &mut token) } == 0 {
        return Err(format!(
            "OpenProcessToken({pid}) failed: {}",
            last_error_text()
        ));
    }
    return Ok(KernelHandle::new(token));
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
        let duplicate = match duplicate_impersonation_token(token.raw()) {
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

fn query_service(service: SC_HANDLE) -> Result<SERVICE_STATUS_PROCESS, String> {
    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0u32;
    if unsafe {
        QueryServiceStatusEx(
            service,
            SC_STATUS_PROCESS_INFO,
            &mut status as *mut SERVICE_STATUS_PROCESS as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        )
    } == 0
    {
        return Err(format!(
            "QueryServiceStatusEx(TrustedInstaller) failed: {}",
            last_error_text()
        ));
    }
    return Ok(status);
}

fn open_trusted_installer() -> Result<KernelHandle, String> {
    let manager = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT) };
    if manager.is_null() {
        return Err(format!("OpenSCManager failed: {}", last_error_text()));
    }
    let manager = ServiceHandle::new(manager);
    let service = unsafe {
        OpenServiceW(
            manager.raw(),
            windows_sys::w!("TrustedInstaller"),
            SERVICE_QUERY_STATUS | SERVICE_START,
        )
    };
    if service.is_null() {
        return Err(format!(
            "OpenService(TrustedInstaller) failed: {}",
            last_error_text()
        ));
    }
    let service = ServiceHandle::new(service);
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut start_requested = false;
    let mut start_attempts = 0u32;
    let pid = loop {
        let status = query_service(service.raw())?;
        if status.dwCurrentState == SERVICE_RUNNING && status.dwProcessId != 0 {
            break status.dwProcessId;
        }
        if status.dwCurrentState == SERVICE_STOPPED {
            if start_requested || start_attempts >= 3 {
                return Err(format!(
                    "TrustedInstaller service stopped while starting (win32 exit {}, service exit {})",
                    status.dwWin32ExitCode, status.dwServiceSpecificExitCode
                ));
            }
            start_attempts += 1;
            if unsafe { StartServiceW(service.raw(), 0, ptr::null()) } == 0 {
                let code = unsafe { GetLastError() };
                if code != ERROR_SERVICE_ALREADY_RUNNING {
                    return Err(format!(
                        "StartService(TrustedInstaller) failed: {}",
                        error_text(code)
                    ));
                }
            } else {
                start_requested = true;
            }
        }
        if Instant::now() >= deadline {
            return Err(String::from(
                "timed out waiting for the TrustedInstaller service",
            ));
        }
        thread::sleep(Duration::from_millis(100));
    };
    let process = unsafe {
        OpenProcess(
            PROCESS_QUERY_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if process.is_null() {
        return Err(format!(
            "OpenProcess(TrustedInstaller, pid {pid}) failed: {}",
            last_error_text()
        ));
    }
    let process = KernelHandle::new(process);
    let mut token = ptr::null_mut();
    if unsafe { OpenProcessToken(process.raw(), TOKEN_DUPLICATE | TOKEN_QUERY, &mut token) } == 0 {
        return Err(format!(
            "OpenProcessToken(TrustedInstaller) failed: {}",
            last_error_text()
        ));
    }
    return Ok(KernelHandle::new(token));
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
                &mut token,
            )
        } == 0
        {
            return Err(format!(
                "OpenProcessToken(self) failed: {}",
                last_error_text()
            ));
        }
        KernelHandle::new(token)
    };
    let debug_token = duplicate_impersonation_token(current.raw())?;
    enable_debug_privilege(debug_token.raw())?;
    let system_token = {
        let _scope = impersonate(debug_token.raw())?;
        system_token()?
    };
    let ti_token = {
        let _scope = impersonate(system_token.raw())?;
        let raw = open_trusted_installer()?;
        duplicate_impersonation_token(raw.raw())?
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

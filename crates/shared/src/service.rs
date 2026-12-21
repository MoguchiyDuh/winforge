use std::mem::size_of;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

use windows_sys::Win32::Foundation::{
    ERROR_SERVICE_ALREADY_RUNNING, GetLastError, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, ControlService, CreateServiceW, DeleteService, OpenSCManagerW,
    OpenServiceW, QueryServiceStatusEx, StartServiceW, SC_HANDLE, SC_MANAGER_ALL_ACCESS,
    SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_ALL_ACCESS, SERVICE_CONTROL_STOP,
    SERVICE_DEMAND_START, SERVICE_ERROR_NORMAL, SERVICE_KERNEL_DRIVER, SERVICE_QUERY_STATUS,
    SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOP,
    SERVICE_STOPPED,
};

use crate::token::OwnedHandle;
use crate::wide::{from_wide_nul, wide, wide_path};

pub struct ServiceHandle(SC_HANDLE);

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

pub enum TiServiceError {
    OpenScm(u32),
    OpenService(u32),
    QueryStatus(u32),
    Stopped { win32_exit: u32, service_exit: u32 },
    Start(u32),
    Timeout,
}

pub fn find_trusted_installer_pid() -> Option<u32> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
        return None;
    }
    let snapshot = unsafe { OwnedHandle::new(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..PROCESSENTRY32W::default()
    };
    if unsafe { Process32FirstW(snapshot.raw(), &mut entry) } == 0 {
        return None;
    }
    loop {
        let name = from_wide_nul(&entry.szExeFile);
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
    let manager = match open_scm(SC_MANAGER_CONNECT) {
        Ok(manager) => ServiceHandle::new(manager),
        Err(code) => return Err(TiServiceError::OpenScm(code)),
    };
    let service = match open_service(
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
        let status = match query_service_status(service.raw()) {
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
            match start_service_handle(service.raw()) {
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

fn open_scm(access: u32) -> Result<SC_HANDLE, u32> {
    let scm = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), access) };
    if scm.is_null() {
        return Err(unsafe { GetLastError() });
    }
    return Ok(scm);
}

fn open_service(scm: SC_HANDLE, name: &str, access: u32) -> Result<SC_HANDLE, u32> {
    let name_w = wide(name);
    let service = unsafe { OpenServiceW(scm, name_w.as_ptr(), access) };
    if service.is_null() {
        return Err(unsafe { GetLastError() });
    }
    return Ok(service);
}

fn zero_status_process() -> SERVICE_STATUS_PROCESS {
    return unsafe { std::mem::zeroed() };
}

fn query_service_status(service: SC_HANDLE) -> Result<SERVICE_STATUS_PROCESS, u32> {
    let mut status = zero_status_process();
    let mut needed = 0u32;
    let ok = unsafe {
        QueryServiceStatusEx(
            service,
            SC_STATUS_PROCESS_INFO,
            &mut status as *mut SERVICE_STATUS_PROCESS as *mut u8,
            size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(unsafe { GetLastError() });
    }
    return Ok(status);
}

fn start_service_handle(service: SC_HANDLE) -> Result<bool, u32> {
    if unsafe { StartServiceW(service, 0, std::ptr::null()) } != 0 {
        return Ok(true);
    }
    let error = unsafe { GetLastError() };
    if error == ERROR_SERVICE_ALREADY_RUNNING {
        return Ok(false);
    }
    return Err(error);
}

pub fn service_start(name: &str) -> Option<u32> {
    let path = format!(r"SYSTEM\CurrentControlSet\Services\{name}");
    let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(&path).ok()?;
    let value: u32 = key.get_value("Start").ok()?;
    return Some(value);
}

pub struct DriverService {
    pub service: SC_HANDLE,
}

impl DriverService {
    pub fn unload(self) {
        unsafe {
            let mut status: SERVICE_STATUS = std::mem::zeroed();
            ControlService(self.service, SERVICE_CONTROL_STOP, &mut status);
        }
        for _ in 0..20 {
            let status = match query_service_status(self.service) {
                Ok(status) => status,
                Err(_) => break,
            };
            if status.dwCurrentState == SERVICE_STOPPED {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        unsafe {
            DeleteService(self.service);
            CloseServiceHandle(self.service);
        }
        return;
    }
}

pub fn load_driver(service_name: &str, driver_path: &Path) -> Result<DriverService, String> {
    let scm = match open_scm(SC_MANAGER_ALL_ACCESS) {
        Ok(scm) => scm,
        Err(error) => return Err(format!("OpenSCManager failed (error {error})")),
    };
    if let Ok(existing) = open_service(scm, service_name, SERVICE_ALL_ACCESS) {
        unsafe {
            let mut status: SERVICE_STATUS = std::mem::zeroed();
            ControlService(existing, SERVICE_CONTROL_STOP, &mut status);
            DeleteService(existing);
            CloseServiceHandle(existing);
        }
    }
    let service_w = wide(service_name);
    let path_w = wide_path(driver_path);
    let service = unsafe {
        CreateServiceW(
            scm,
            service_w.as_ptr(),
            service_w.as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_KERNEL_DRIVER,
            SERVICE_DEMAND_START,
            SERVICE_ERROR_NORMAL,
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if service.is_null() {
        let error = unsafe { GetLastError() };
        unsafe {
            CloseServiceHandle(scm);
        }
        return Err(format!("CreateService({service_name}) failed (error {error})"));
    }
    if let Err(error) = start_service_handle(service) {
        unsafe {
            DeleteService(service);
            CloseServiceHandle(service);
            CloseServiceHandle(scm);
        }
        return Err(format!("StartService({service_name}) failed (error {error})"));
    }
    unsafe {
        CloseServiceHandle(scm);
    }
    return Ok(DriverService { service });
}

pub fn stop_service(name: &str, wait_ms: u32) -> Result<(), String> {
    let scm = match open_scm(SC_MANAGER_ALL_ACCESS) {
        Ok(scm) => scm,
        Err(error) => return Err(format!("OpenSCManager failed (error {error})")),
    };
    let service = match open_service(scm, name, SERVICE_STOP | SERVICE_QUERY_STATUS) {
        Ok(service) => service,
        Err(error) => {
            unsafe {
                CloseServiceHandle(scm);
            }
            if error == 1060 {
                return Ok(());
            }
            return Err(format!("OpenService({name}) failed (error {error})"));
        }
    };
    let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { ControlService(service, SERVICE_CONTROL_STOP, &mut status) } == 0 {
        let error = unsafe { GetLastError() };
        if error != 1062 && error != 1061 {
            unsafe {
                CloseServiceHandle(service);
                CloseServiceHandle(scm);
            }
            return Err(format!("ControlService({name}) failed (error {error})"));
        }
    }
    let mut waited = 0u32;
    loop {
        if let Ok(proc_status) = query_service_status(service)
            && proc_status.dwCurrentState == SERVICE_STOPPED
        {
            break;
        }
        if waited >= wait_ms {
            break;
        }
        thread::sleep(Duration::from_millis(100));
        waited += 100;
    }
    unsafe {
        CloseServiceHandle(service);
        CloseServiceHandle(scm);
    }
    return Ok(());
}

pub enum ServiceStartError {
    Disabled(String),
    Failed(String),
}

impl ServiceStartError {
    pub fn is_disabled(&self) -> bool {
        return matches!(self, ServiceStartError::Disabled(_));
    }

    pub fn message(&self) -> &str {
        return match self {
            ServiceStartError::Disabled(message) | ServiceStartError::Failed(message) => message,
        };
    }
}

pub fn start_service(name: &str, wait_ms: u32) -> Result<(), ServiceStartError> {
    let scm = match open_scm(SC_MANAGER_ALL_ACCESS) {
        Ok(scm) => scm,
        Err(error) => {
            return Err(ServiceStartError::Failed(format!(
                "OpenSCManager failed (error {error})"
            )));
        }
    };
    let service = match open_service(scm, name, SERVICE_START | SERVICE_QUERY_STATUS) {
        Ok(service) => service,
        Err(error) => {
            unsafe {
                CloseServiceHandle(scm);
            }
            return Err(ServiceStartError::Failed(format!(
                "OpenService({name}) failed (error {error})"
            )));
        }
    };
    if let Err(error) = start_service_handle(service) {
        unsafe {
            CloseServiceHandle(service);
            CloseServiceHandle(scm);
        }
        let message = format!("StartService({name}) failed (error {error})");
        if error == 1058 {
            return Err(ServiceStartError::Disabled(message));
        }
        return Err(ServiceStartError::Failed(message));
    }
    let mut waited = 0u32;
    let mut final_state = 0u32;
    loop {
        if let Ok(status) = query_service_status(service) {
            final_state = status.dwCurrentState;
            if status.dwCurrentState == SERVICE_RUNNING {
                break;
            }
        }
        if waited >= wait_ms {
            break;
        }
        thread::sleep(Duration::from_millis(100));
        waited += 100;
    }
    unsafe {
        CloseServiceHandle(service);
        CloseServiceHandle(scm);
    }
    if final_state != SERVICE_RUNNING {
        return Err(ServiceStartError::Failed(format!(
            "service {name} did not start within {wait_ms}ms (state {final_state})"
        )));
    }
    return Ok(());
}

pub fn query_service_pid(name: &str) -> Option<u32> {
    let info = query_service(name)?;
    if info.pid != 0 {
        return Some(info.pid);
    }
    return None;
}

pub struct ServiceStatusInfo {
    pub state: u32,
    pub pid: u32,
}

pub fn query_service(name: &str) -> Option<ServiceStatusInfo> {
    let scm = match open_scm(SC_MANAGER_CONNECT) {
        Ok(scm) => scm,
        Err(_) => return None,
    };
    let service = match open_service(scm, name, SERVICE_QUERY_STATUS) {
        Ok(service) => service,
        Err(_) => {
            unsafe {
                CloseServiceHandle(scm);
            }
            return None;
        }
    };
    let status = query_service_status(service);
    unsafe {
        CloseServiceHandle(service);
        CloseServiceHandle(scm);
    }
    let status = match status {
        Ok(status) => status,
        Err(_) => return None,
    };
    return Some(ServiceStatusInfo {
        state: status.dwCurrentState,
        pid: status.dwProcessId,
    });
}

use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_NOT_ALL_ASSIGNED, GetLastError, HANDLE, LUID, SetLastError,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::token::OwnedHandle;
use crate::wide;

fn error_text(code: u32) -> String {
    return io::Error::from_raw_os_error(code as i32).to_string();
}

fn last_error_text() -> String {
    let code = unsafe { GetLastError() };
    return error_text(code);
}

pub fn enable_privilege(name: &str) -> bool {
    let name = wide::wide(name);
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &raw mut token,
        ) == 0
        {
            return false;
        }
        let mut luid = LUID {
            LowPart: 0,
            HighPart: 0,
        };
        if LookupPrivilegeValueW(ptr::null(), name.as_ptr(), &raw mut luid) == 0 {
            CloseHandle(token);
            return false;
        }
        let privileges = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        SetLastError(0);
        let adjusted = AdjustTokenPrivileges(
            token,
            0,
            &raw const privileges,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        ) != 0
            && GetLastError() != ERROR_NOT_ALL_ASSIGNED;
        CloseHandle(token);
        return adjusted;
    }
}

pub fn enable_token_privilege(token: &OwnedHandle, name: &str, label: &str) -> Result<(), String> {
    let name = wide::wide(name);
    let mut luid = LUID {
        LowPart: 0,
        HighPart: 0,
    };
    if unsafe { LookupPrivilegeValueW(ptr::null(), name.as_ptr(), &raw mut luid) } == 0 {
        return Err(format!(
            "LookupPrivilegeValue({label}) failed: {}",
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
    if unsafe {
        AdjustTokenPrivileges(
            token.raw(),
            0,
            &raw const privileges,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(format!(
            "AdjustTokenPrivileges({label}) failed: {}",
            last_error_text()
        ));
    }
    let code = unsafe { GetLastError() };
    if code == ERROR_NOT_ALL_ASSIGNED {
        return Err(format!("{label} is not available in the current token"));
    }
    return Ok(());
}

pub fn enable_debug_privilege(token: &OwnedHandle) -> Result<(), String> {
    return enable_token_privilege(token, "SeDebugPrivilege", "SeDebugPrivilege");
}

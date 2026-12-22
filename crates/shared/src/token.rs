use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::{DuplicateTokenEx, SECURITY_IMPERSONATION_LEVEL, TOKEN_TYPE};
use windows_sys::Win32::System::Threading::{OpenProcess, OpenProcessToken};

pub struct OwnedHandle(HANDLE);

impl OwnedHandle {
    pub unsafe fn new(raw: HANDLE) -> OwnedHandle {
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
    }
}

pub enum TokenError {
    OpenProcess(u32),
    OpenProcessToken(u32),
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
    let process = unsafe { OwnedHandle::new(process) };
    let mut token = ptr::null_mut();
    if unsafe { OpenProcessToken(process.raw(), token_access, &raw mut token) } == 0 {
        return Err(TokenError::OpenProcessToken(unsafe { GetLastError() }));
    }
    return Ok(unsafe { OwnedHandle::new(token) });
}

pub fn duplicate_token(
    existing: &OwnedHandle,
    access: u32,
    impersonation_level: SECURITY_IMPERSONATION_LEVEL,
    token_type: TOKEN_TYPE,
) -> Result<OwnedHandle, u32> {
    let mut duplicate = ptr::null_mut();
    if unsafe {
        DuplicateTokenEx(
            existing.raw(),
            access,
            ptr::null(),
            impersonation_level,
            token_type,
            &raw mut duplicate,
        )
    } == 0
    {
        return Err(unsafe { GetLastError() });
    }
    return Ok(unsafe { OwnedHandle::new(duplicate) });
}

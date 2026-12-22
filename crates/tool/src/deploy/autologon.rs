use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows_sys::Win32::Security::Authentication::Identity::{
    LSA_HANDLE, LSA_OBJECT_ATTRIBUTES, LSA_UNICODE_STRING, LsaClose, LsaNtStatusToWinError,
    LsaOpenPolicy, LsaStorePrivateData, POLICY_CREATE_SECRET,
};

pub fn forget_password() -> Result<(), String> {
    let mut name: Vec<u16> = "DefaultPassword".encode_utf16().collect();
    let length = (name.len() * size_of::<u16>()) as u16;
    let name = LSA_UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: name.as_mut_ptr(),
    };
    let attributes = LSA_OBJECT_ATTRIBUTES::default();
    let mut policy = LSA_HANDLE::default();
    let status = unsafe {
        LsaOpenPolicy(
            std::ptr::null(),
            &raw const attributes,
            POLICY_CREATE_SECRET as u32,
            &raw mut policy,
        )
    };
    if status != 0 {
        return Err(failure(unsafe { LsaNtStatusToWinError(status) }));
    }
    let status = unsafe { LsaStorePrivateData(policy, &raw const name, std::ptr::null()) };
    unsafe { LsaClose(policy) };
    let code = unsafe { LsaNtStatusToWinError(status) };
    if status != 0 && code != ERROR_FILE_NOT_FOUND {
        return Err(failure(code));
    }
    return Ok(());
}

fn failure(code: u32) -> String {
    return format!(
        "Couldn't erase the stored sign-in password: {}.",
        std::io::Error::from_raw_os_error(code as i32)
    );
}

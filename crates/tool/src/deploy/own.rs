use std::ffi::c_void;
use std::fs;
use std::io;
use std::os::windows::fs::FileTypeExt;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    SetKernelObjectSecurity,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, WRITE_DAC, WRITE_OWNER,
};

use crate::deploy::windows_old::{enable_privileges, extended_wide};
use crate::sys;

struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    fn parse(sddl: &str) -> io::Result<Descriptor> {
        let wide = shared::wide::wide(sddl);
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        let done = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &raw mut descriptor,
                ptr::null_mut(),
            )
        };
        if done == 0 {
            return Err(io::Error::last_os_error());
        }
        return Ok(Descriptor(descriptor));
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0.cast::<c_void>()) };
        return;
    }
}

struct Access {
    folder: Descriptor,
    file: Descriptor,
}

#[derive(Default)]
struct Tally {
    changed: u64,
    failed: u64,
    first_failure: Option<String>,
}

impl Tally {
    fn fail(&mut self, path: &Path, err: &io::Error) {
        self.failed += 1;
        self.first_failure
            .get_or_insert_with(|| format!("{}: {err}", path.display()));
        return;
    }
}

pub fn take_over(root: &Path) -> Result<u64, String> {
    let sid = sys::current_user_sid()
        .ok_or_else(|| String::from("Couldn't find out which user is signed in."))?;
    let describe = |err: io::Error| format!("Couldn't build the permissions: {err}.");
    let top = Descriptor::parse(&sddl(&sid, "P", "OICI")).map_err(describe)?;
    let access = Access {
        folder: Descriptor::parse(&sddl(&sid, "ARAI", "OICIID")).map_err(describe)?,
        file: Descriptor::parse(&sddl(&sid, "ARAI", "ID")).map_err(describe)?,
    };
    enable_privileges();
    apply(root, &top).map_err(|err| format!("{}: {err}", root.display()))?;
    let mut tally = Tally {
        changed: 1,
        ..Tally::default()
    };
    walk(root, &access, &mut tally);
    if let Some(first) = tally.first_failure {
        return Err(format!(
            "{} of {} items kept their old permissions. First one: {first}",
            tally.failed,
            tally.failed + tally.changed
        ));
    }
    return Ok(tally.changed);
}

fn sddl(sid: &str, control: &str, inherit: &str) -> String {
    return format!(
        "O:{sid}D:{control}(A;{inherit};FA;;;SY)(A;{inherit};FA;;;BA)(A;{inherit};FA;;;{sid})"
    );
}

fn walk(folder: &Path, access: &Access, tally: &mut Tally) {
    let entries = match fs::read_dir(crate::deploy::windows_old::extended(folder)) {
        Ok(entries) => entries,
        Err(err) => {
            tally.fail(folder, &err);
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                tally.fail(folder, &err);
                return;
            }
        };
        let path = entry.path();
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(err) => {
                tally.fail(&path, &err);
                continue;
            }
        };
        let is_folder = kind.is_dir() || kind.is_symlink_dir();
        let descriptor = if is_folder {
            &access.folder
        } else {
            &access.file
        };
        match apply(&path, descriptor) {
            Ok(()) => tally.changed += 1,
            Err(err) => tally.fail(&path, &err),
        }
        if kind.is_dir() {
            walk(&path, access, tally);
        }
    }
    return;
}

fn apply(path: &Path, descriptor: &Descriptor) -> io::Result<()> {
    let wide = extended_wide(path);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            WRITE_DAC | WRITE_OWNER,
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
    let done = unsafe {
        SetKernelObjectSecurity(
            handle,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            descriptor.0,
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

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, GENERIC_READ,
    GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_BEGIN, FILE_SHARE_READ, FILE_SHARE_WRITE, FindFirstVolumeW, FindNextVolumeW,
    FindVolumeClose, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, OPEN_EXISTING, ReadFile,
    SetFilePointerEx,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, FSCTL_UNLOCK_VOLUME,
    IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, IOCTL_DISK_GET_LENGTH_INFO,
};

use crate::deploy::disks::{read_i64, read_u32};

const LOCK_RETRIES: u32 = 5;
const LOCK_RETRY_DELAY: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskGeometry {
    pub bytes_per_sector: u32,
    pub total_bytes: u64,
}

pub fn parse_volume_disk_numbers(data: &[u8]) -> Option<Vec<u32>> {
    let extents = read_u32(data, 0)? as usize;
    if extents == 0 || extents > 128 {
        return None;
    }
    let needed = 8usize.checked_add(extents.checked_mul(24)?)?;
    if data.len() < needed {
        return None;
    }
    let mut disks = Vec::with_capacity(extents);
    for index in 0..extents {
        disks.push(read_u32(data, 8 + index * 24)?);
    }
    return Some(disks);
}

pub fn disk_path(disk: u32) -> String {
    return format!("\\\\.\\PhysicalDrive{disk}");
}

pub fn parse_disk_geometry(data: &[u8]) -> Option<DiskGeometry> {
    if data.len() < 32 {
        return None;
    }
    let bytes_per_sector = read_u32(data, 20)?;
    let size_bytes = read_i64(data, 24)?;
    if size_bytes <= 0 {
        return None;
    }
    return Some(DiskGeometry {
        bytes_per_sector,
        total_bytes: size_bytes as u64,
    });
}

pub fn parse_length_info(data: &[u8]) -> Option<u64> {
    if data.len() < 8 {
        return None;
    }
    let length = read_i64(data, 0)?;
    if length <= 0 {
        return None;
    }
    return Some(length as u64);
}

pub fn validate_geometry(geometry: DiskGeometry) -> Result<(), String> {
    let sector = geometry.bytes_per_sector;
    if !(512..=4096).contains(&sector) || !sector.is_power_of_two() {
        return Err(format!(
            "Invalid disk sector size {sector} bytes. Expected a power of two between 512 and 4096."
        ));
    }
    if geometry.total_bytes == 0 {
        return Err(String::from("The disk size is zero."));
    }
    if !geometry.total_bytes.is_multiple_of(u64::from(sector)) {
        return Err(format!(
            "The disk size {} bytes isn't aligned to a {sector}-byte sector.",
            geometry.total_bytes
        ));
    }
    return Ok(());
}

pub(super) fn win_error(code: u32) -> String {
    let os_error = std::io::Error::from_raw_os_error(code as i32);
    return format!("{os_error} (Windows error {code})");
}

pub(super) struct OwnedHandle(HANDLE);

impl OwnedHandle {
    pub(super) fn open(path: &str, access: u32, share: u32) -> Result<OwnedHandle, String> {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                share,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            let error = unsafe { GetLastError() };
            let mut message = format!("Can't open {path}: {}", win_error(error));
            if error == ERROR_ACCESS_DENIED {
                message.push_str(". Run as administrator and close programs using the disk.");
            }
            return Err(message);
        }
        return Ok(OwnedHandle(handle));
    }

    pub(super) fn raw(&self) -> HANDLE {
        return self.0;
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

pub(super) fn open_physical_disk(disk: u32) -> Result<OwnedHandle, String> {
    let path = disk_path(disk);
    return OwnedHandle::open(
        &path,
        GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
    );
}

pub(super) fn ioctl(
    handle: HANDLE,
    code: u32,
    input: Option<&[u8]>,
    output: Option<&mut [u8]>,
) -> Result<u32, u32> {
    let (input_ptr, input_len) = match input {
        Some(bytes) => (bytes.as_ptr().cast::<c_void>(), bytes.len() as u32),
        None => (ptr::null(), 0),
    };
    let (output_ptr, output_len) = match output {
        Some(bytes) => (bytes.as_mut_ptr().cast::<c_void>(), bytes.len() as u32),
        None => (ptr::null_mut(), 0),
    };
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            code,
            input_ptr,
            input_len,
            output_ptr,
            output_len,
            &raw mut returned,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(unsafe { GetLastError() });
    }
    return Ok(returned);
}

pub(super) fn as_bytes<T>(value: &T) -> &[u8] {
    return unsafe {
        std::slice::from_raw_parts(std::ptr::from_ref::<T>(value).cast::<u8>(), size_of::<T>())
    };
}

pub(super) struct LockedVolume {
    handle: OwnedHandle,
}

impl Drop for LockedVolume {
    fn drop(&mut self) {
        let _ = ioctl(self.handle.raw(), FSCTL_UNLOCK_VOLUME, None, None);
        return;
    }
}

fn volume_guid_paths() -> Result<Vec<String>, String> {
    let mut paths: Vec<String> = Vec::new();
    let mut buffer = [0u16; 1024];
    let handle = unsafe { FindFirstVolumeW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        let error = unsafe { GetLastError() };
        return Err(format!(
            "Can't list the volumes to lock: FindFirstVolumeW failed with {}.",
            win_error(error)
        ));
    }
    loop {
        let end = buffer
            .iter()
            .position(|value| *value == 0)
            .unwrap_or(buffer.len());
        let raw = String::from_utf16_lossy(&buffer[..end]);
        let path = raw.trim_end_matches(['\\', '/']).to_owned();
        if !path.is_empty() && !paths.contains(&path) {
            paths.push(path);
        }
        if paths.len() >= 1024 {
            break;
        }
        buffer.fill(0);
        let ok = unsafe { FindNextVolumeW(handle, buffer.as_mut_ptr(), buffer.len() as u32) };
        if ok == 0 {
            let error = unsafe { GetLastError() };
            if error != 18 {
                unsafe {
                    FindVolumeClose(handle);
                }
                return Err(format!(
                    "Can't list all volumes to lock: FindNextVolumeW failed with {}.",
                    win_error(error)
                ));
            }
            break;
        }
    }
    unsafe {
        FindVolumeClose(handle);
    }
    return Ok(paths);
}

fn volume_disks(volume: &OwnedHandle, path: &str) -> Result<Vec<u32>, String> {
    let mut extents = vec![0u8; 4096];
    let read = match ioctl(
        volume.raw(),
        IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
        None,
        Some(&mut extents),
    ) {
        Ok(read) => read,
        Err(ERROR_INVALID_FUNCTION) => return Ok(Vec::new()),
        Err(code) => {
            return Err(format!(
                "Can't query the disk extents of volume {path}: {}.",
                win_error(code)
            ));
        }
    };
    let slice = &extents[..read.min(extents.len() as u32) as usize];
    return parse_volume_disk_numbers(slice)
        .ok_or_else(|| format!("Volume {path} returned invalid disk extent data."));
}

fn lock_volume(path: &str, mut volume: OwnedHandle) -> Result<OwnedHandle, String> {
    let mut attempt = 0;
    loop {
        let Err(code) = ioctl(volume.raw(), FSCTL_LOCK_VOLUME, None, None) else {
            return Ok(volume);
        };
        if attempt == LOCK_RETRIES {
            return Err(win_error(code));
        }
        attempt += 1;
        let _ = ioctl(volume.raw(), FSCTL_DISMOUNT_VOLUME, None, None);
        drop(volume);
        thread::sleep(LOCK_RETRY_DELAY);
        volume = OwnedHandle::open(
            path,
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
        )?;
    }
}

pub(super) fn lock_target_volumes(
    disk: u32,
    progress: &mut dyn FnMut(&str),
) -> Result<Vec<LockedVolume>, String> {
    let paths = volume_guid_paths()?;
    let mut locks: Vec<LockedVolume> = Vec::new();
    for path in paths {
        let volume = match OwnedHandle::open(
            &path,
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
        ) {
            Ok(volume) => volume,
            Err(open_error) => {
                if let Ok(probe) = OwnedHandle::open(&path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE) {
                    match volume_disks(&probe, &path) {
                        Ok(disks) if disks.contains(&disk) => {
                            return Err(format!(
                                "Can't open volume {path} on disk {disk} for locking: {open_error}. Close programs using the volume and try again."
                            ));
                        }
                        Ok(_) => continue,
                        Err(query_error) => {
                            progress(&format!(
                                "Disk {disk}: warning: skipped volume {path} while locking: {query_error}."
                            ));
                            continue;
                        }
                    }
                } else {
                    progress(&format!(
                        "Disk {disk}: warning: couldn't inspect volume {path} while locking: {open_error}."
                    ));
                    continue;
                }
            }
        };
        let disks = match volume_disks(&volume, &path) {
            Ok(disks) => disks,
            Err(query_error) => {
                progress(&format!(
                    "Disk {disk}: warning: skipped volume {path} while locking: {query_error}."
                ));
                continue;
            }
        };
        if !disks.contains(&disk) {
            continue;
        }
        let volume = lock_volume(&path, volume).map_err(|err| {
            return format!(
                "Can't lock volume {path} on disk {disk}: {err}. Close all programs and files using the volume and try again."
            );
        })?;
        log::info!(target: "deploy", "Disk {disk}: volume {path} is ready to be wiped.");
        if let Err(code) = ioctl(volume.raw(), FSCTL_DISMOUNT_VOLUME, None, None)
            && code != ERROR_NOT_SUPPORTED
            && code != ERROR_INVALID_FUNCTION
        {
            progress(&format!(
                "Disk {disk}: warning: couldn't dismount volume {path} ({}). Continuing with the volume locked.",
                win_error(code)
            ));
        }
        locks.push(LockedVolume { handle: volume });
    }
    return Ok(locks);
}
pub(super) fn query_disk_geometry(handle: HANDLE, disk: u32) -> Result<DiskGeometry, String> {
    let mut geometry_buffer = [0u8; 256];
    let read = ioctl(
        handle,
        IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
        None,
        Some(&mut geometry_buffer),
    )
    .map_err(|code| {
        format!(
            "IOCTL_DISK_GET_DRIVE_GEOMETRY_EX failed on disk {disk}: {}",
            win_error(code)
        )
    })?;
    let mut geometry =
        parse_disk_geometry(&geometry_buffer[..read.min(geometry_buffer.len() as u32) as usize])
            .ok_or_else(|| format!("Can't read the disk geometry for disk {disk}."))?;
    let mut length_buffer = [0u8; 8];
    if let Ok(read) = ioctl(
        handle,
        IOCTL_DISK_GET_LENGTH_INFO,
        None,
        Some(&mut length_buffer),
    ) && let Some(length) =
        parse_length_info(&length_buffer[..read.min(length_buffer.len() as u32) as usize])
    {
        geometry.total_bytes = length;
    }
    validate_geometry(geometry)?;
    return Ok(geometry);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protection {
    None,
    Unlocked,
    Locked,
}

pub fn volume_protection(drive: &str) -> Result<Protection, String> {
    let path = format!(r"\\.\{}", drive.trim_end_matches('\\'));
    let volume = OwnedHandle::open(&path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE)?;
    let mut extents = [0u8; 32];
    ioctl(
        volume.raw(),
        IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
        None,
        Some(&mut extents),
    )
    .map_err(|code| format!("can't locate the volume on its disk: {}", win_error(code)))?;
    let (Some(disk), Some(offset)) = (read_u32(&extents, 8), read_i64(&extents, 16)) else {
        return Err(String::from("can't locate the volume on its disk"));
    };
    let handle = open_physical_disk(disk)?;
    let mut sector = [0u8; 4096];
    let mut read = 0u32;
    let ok = unsafe {
        SetFilePointerEx(handle.raw(), offset, ptr::null_mut(), FILE_BEGIN) != 0
            && ReadFile(
                handle.raw(),
                sector.as_mut_ptr(),
                sector.len() as u32,
                &raw mut read,
                ptr::null_mut(),
            ) != 0
    };
    if !ok {
        let error = unsafe { GetLastError() };
        return Err(format!("can't read its first sector: {}", win_error(error)));
    }
    if !is_bitlocker_sector(&sector) {
        return Ok(Protection::None);
    }
    if std::fs::read_dir(format!(r"{}\", drive.trim_end_matches('\\'))).is_ok() {
        return Ok(Protection::Unlocked);
    }
    return Ok(Protection::Locked);
}

pub(super) fn is_bitlocker_sector(sector: &[u8]) -> bool {
    return sector.get(3..11) == Some(b"-FVE-FS-".as_slice());
}

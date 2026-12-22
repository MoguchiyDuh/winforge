mod ata;
mod device;
mod gpt;
mod nvme;
#[cfg(test)]
mod tests;

use std::ptr;

use windows_sys::Win32::Foundation::{GetLastError, HANDLE};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_BEGIN, FlushFileBuffers, SetFilePointerEx, WriteFile,
};
use windows_sys::Win32::System::Ioctl::{
    IOCTL_DISK_DELETE_DRIVE_LAYOUT, IOCTL_DISK_UPDATE_PROPERTIES,
};

use crate::deploy::config::WipeMode;
use crate::deploy::disks::Bus;
use crate::deploy::wipe::ata::{
    AtaMethod, ata_identify_device, ata_method_label, choose_ata_method, wipe_secure_erase_ata,
};
use crate::deploy::wipe::device::{
    ioctl, lock_target_volumes, open_physical_disk, query_disk_geometry, win_error,
};
use crate::deploy::wipe::nvme::{
    NvmeMethod, choose_nvme_method, nvme_identify_controller, nvme_method_label,
    wipe_secure_erase_nvme,
};

pub use crate::deploy::wipe::device::{Protection, volume_protection};
pub use crate::deploy::wipe::gpt::{
    RECOVERY_PARTITION_GUID, esp_partition_number, recovery_partition_number,
};

const OVERWRITE_CHUNK_BYTES: usize = 4 * 1024 * 1024;
const SIGNATURE_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecureBusHint {
    Nvme,
    Ata,
    Detect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SecureErasePlan {
    Nvme { method: NvmeMethod },
    Ata { method: AtaMethod },
}

pub fn secure_bus_hint(bus: Option<Bus>) -> Result<SecureBusHint, String> {
    return match bus {
        None | Some(Bus::Unknown) => Ok(SecureBusHint::Detect),
        Some(Bus::Nvme) => Ok(SecureBusHint::Nvme),
        Some(Bus::Sata | Bus::Ata) => Ok(SecureBusHint::Ata),
        Some(other) => Err(format!(
            "firmware erase can't be reached over {}",
            other.label()
        )),
    };
}

pub fn progress_percent(done: u64, total: u64) -> u32 {
    if total == 0 {
        return 0;
    }
    let clamped = done.min(total);
    return (u128::from(clamped) * 100 / u128::from(total)) as u32;
}

pub fn fraction_percent(numerator: u16) -> u32 {
    return (u64::from(numerator) * 100 / 65_536) as u32;
}

fn clear_partition_table(
    handle: HANDLE,
    disk: u32,
    delete_prefix: &str,
    update_prefix: &str,
    delete_suffix: &str,
) -> Result<(), String> {
    ioctl(handle, IOCTL_DISK_DELETE_DRIVE_LAYOUT, None, None).map_err(|code| {
        format!(
            "{delete_prefix} disk {disk}: {}{delete_suffix}",
            win_error(code)
        )
    })?;
    ioctl(handle, IOCTL_DISK_UPDATE_PROPERTIES, None, None)
        .map_err(|code| format!("{update_prefix} disk {disk}: {}.", win_error(code)))?;
    return Ok(());
}

fn wipe_fast(disk: u32, progress: &mut dyn FnMut(&str)) -> Result<(), String> {
    let handle = open_physical_disk(disk)?;
    let _locks = lock_target_volumes(disk, progress)?;
    let geometry = query_disk_geometry(handle.raw(), disk)?;
    progress(&format!(
        "Disk {disk}: fast wipe: clearing the partition table and disk signatures."
    ));
    let edge = SIGNATURE_BYTES.min(geometry.total_bytes);
    let sector = geometry.bytes_per_sector;
    for start in [0, geometry.total_bytes - edge] {
        write_zeros(handle.raw(), disk, sector, start, start + edge, &mut |_| {})?;
    }
    clear_partition_table(
        handle.raw(),
        disk,
        "Can't remove the partition table on",
        "Can't update the disk properties for",
        ". Close programs using the disk and make sure its volumes aren't in use.",
    )?;
    progress(&format!(
        "Disk {disk}: fast wipe complete. Old data may still be recoverable."
    ));
    return Ok(());
}

fn wipe_zeros(disk: u32, handle: HANDLE, progress: &mut dyn FnMut(&str)) -> Result<(), String> {
    let geometry = query_disk_geometry(handle, disk)?;
    let total = geometry.total_bytes;
    let mut last_percent = 0u32;
    progress(&format!("Disk {disk}: writing zeros: 0% of {total} bytes"));
    write_zeros(
        handle,
        disk,
        geometry.bytes_per_sector,
        0,
        total,
        &mut |written| {
            let percent = progress_percent(written, total);
            if percent != last_percent {
                last_percent = percent;
                progress(&format!(
                    "Disk {disk}: writing zeros: {percent}% ({written} / {total} bytes)"
                ));
            }
        },
    )?;
    clear_partition_table(
        handle,
        disk,
        "Can't remove the partition table after overwriting",
        "Can't update the disk properties after overwriting",
        ".",
    )?;
    progress(&format!(
        "Disk {disk}: every sector was overwritten with zeros."
    ));
    return Ok(());
}

fn write_zeros(
    handle: HANDLE,
    disk: u32,
    sector: u32,
    start: u64,
    end: u64,
    written: &mut dyn FnMut(u64),
) -> Result<(), String> {
    let sector = sector as usize;
    let zeros = vec![0u8; (OVERWRITE_CHUNK_BYTES / sector) * sector];
    let moved = unsafe { SetFilePointerEx(handle, start as i64, ptr::null_mut(), FILE_BEGIN) };
    if moved == 0 {
        let error = unsafe { GetLastError() };
        return Err(format!(
            "Can't seek to offset {start} on disk {disk}: {}.",
            win_error(error)
        ));
    }
    let mut offset = start;
    while offset < end {
        let request = (end - offset).min(zeros.len() as u64) as u32;
        let mut done = 0u32;
        let ok = unsafe {
            WriteFile(
                handle,
                zeros.as_ptr(),
                request,
                &raw mut done,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            let error = unsafe { GetLastError() };
            return Err(format!(
                "Overwriting disk {disk} failed at offset {offset}: {}.",
                win_error(error)
            ));
        }
        if done == 0 {
            return Err(format!(
                "Overwriting disk {disk} wrote zero bytes at offset {offset}."
            ));
        }
        offset += u64::from(done);
        written(offset);
    }
    if unsafe { FlushFileBuffers(handle) } == 0 {
        let error = unsafe { GetLastError() };
        return Err(format!(
            "Flushing disk {disk} failed: {}.",
            win_error(error)
        ));
    }
    return Ok(());
}

fn probe_secure_erase(
    handle: HANDLE,
    disk: u32,
    bus: Option<Bus>,
) -> Result<SecureErasePlan, String> {
    let hint = secure_bus_hint(bus)?;
    return match hint {
        SecureBusHint::Nvme => {
            let capabilities = nvme_identify_controller(handle)
                .map_err(|error| format!("Disk {disk}: {error}"))?;
            let method = choose_nvme_method(capabilities)?;
            Ok(SecureErasePlan::Nvme { method })
        }
        SecureBusHint::Ata => {
            let capabilities = ata_identify_device(handle, disk)?;
            let method = choose_ata_method(capabilities)?;
            Ok(SecureErasePlan::Ata { method })
        }
        SecureBusHint::Detect => match nvme_identify_controller(handle) {
            Ok(capabilities) => {
                let method = choose_nvme_method(capabilities)?;
                Ok(SecureErasePlan::Nvme { method })
            }
            Err(nvme_error) => match ata_identify_device(handle, disk) {
                Ok(capabilities) => {
                    let method = choose_ata_method(capabilities)?;
                    Ok(SecureErasePlan::Ata { method })
                }
                Err(ata_error) => Err(format!(
                    "neither the NVMe check ({nvme_error}) nor the ATA check ({ata_error}) worked"
                )),
            },
        },
    };
}

fn plan_summary(plan: SecureErasePlan) -> String {
    return match plan {
        SecureErasePlan::Nvme { method } => {
            format!("firmware erase (NVMe {})", nvme_method_label(method))
        }
        SecureErasePlan::Ata { method } => {
            format!("firmware erase (ATA {})", ata_method_label(method))
        }
    };
}

fn zero_fallback(reason: &str) -> String {
    return format!(
        "one full pass of zeros, because {}. This can take hours, and SSDs may keep old data in spare cells",
        reason.trim_end_matches('.')
    );
}

pub fn precheck(disk: u32, mode: WipeMode, bus: Option<Bus>) -> Result<String, String> {
    let handle = open_physical_disk(disk)?;
    if mode == WipeMode::Fast {
        return Ok(String::from("clear the partition table and signatures"));
    }
    return Ok(match probe_secure_erase(handle.raw(), disk, bus) {
        Ok(plan) => plan_summary(plan),
        Err(reason) => zero_fallback(&reason),
    });
}

fn wipe_secure(disk: u32, bus: Option<Bus>, progress: &mut dyn FnMut(&str)) -> Result<(), String> {
    let handle = open_physical_disk(disk)?;
    let plan = probe_secure_erase(handle.raw(), disk, bus);
    let _locks = lock_target_volumes(disk, progress)?;
    let erased = plan.and_then(|plan| {
        return match plan {
            SecureErasePlan::Nvme { method } => {
                wipe_secure_erase_nvme(disk, handle.raw(), method, progress)
            }
            SecureErasePlan::Ata { method } => {
                wipe_secure_erase_ata(disk, handle.raw(), method, progress)
            }
        };
    });
    let Err(reason) = erased else {
        if let Err(code) = ioctl(handle.raw(), IOCTL_DISK_UPDATE_PROPERTIES, None, None) {
            progress(&format!(
                "Disk {disk}: warning: couldn't refresh the disk after erasing it: {}.",
                win_error(code)
            ));
        }
        return Ok(());
    };
    progress(&format!("Disk {disk}: {}.", zero_fallback(&reason)));
    return wipe_zeros(disk, handle.raw(), progress).map_err(|err| {
        return format!("{err} Firmware erase wasn't possible either: {reason}");
    });
}

pub fn execute_wipe(
    disk: u32,
    mode: WipeMode,
    bus: Option<Bus>,
    progress: &mut dyn FnMut(&str),
) -> Result<(), String> {
    return match mode {
        WipeMode::Fast => wipe_fast(disk, progress),
        WipeMode::Secure => wipe_secure(disk, bus, progress),
    };
}

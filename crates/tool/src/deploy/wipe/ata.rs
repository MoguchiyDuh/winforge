use std::mem::size_of;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, HANDLE,
};
use windows_sys::Win32::Storage::IscsiDisc::{
    ATA_FLAGS_48BIT_COMMAND, ATA_FLAGS_DATA_IN, ATA_FLAGS_DRDY_REQUIRED, ATA_PASS_THROUGH_EX,
    IOCTL_ATA_PASS_THROUGH,
};

use crate::deploy::disks::read_u16;
use crate::deploy::wipe::device::{as_bytes, ioctl, win_error};
use crate::deploy::wipe::fraction_percent;

const ATA_SANITIZE_POLL_SECONDS: u64 = 1;
const ATA_SANITIZE_TIMEOUT_SECONDS: u64 = 7 * 24 * 60 * 60;
const ATA_SANITIZE_COMMAND: u8 = 0xB4;
const ATA_IDENTIFY_DEVICE: u8 = 0xEC;
const ATA_SANITIZE_CRYPTO_FEATURE: u16 = 0x0011;
const ATA_SANITIZE_BLOCK_FEATURE: u16 = 0x0012;
const ATA_SANITIZE_OVERWRITE_FEATURE: u16 = 0x0014;
const ATA_SANITIZE_CRYPTO_LBA: u64 = 0x4372_7970;
const ATA_SANITIZE_BLOCK_LBA: u64 = 0x426B_4572;
const ATA_SANITIZE_OVERWRITE_LBA: u64 = 0x4F57_0000_0000;
const ATA_DEVICE_HEAD: u8 = 0xA0;
const ATA_STATUS_ERR: u8 = 0x01;
const ATA_STATUS_DF: u8 = 0x20;
pub(super) const ATA_ERROR_ABORT: u8 = 0x04;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AtaCapabilities {
    pub block_erase_ext: bool,
    pub overwrite_ext: bool,
    pub crypto_scramble_ext: bool,
    pub sanitize_supported: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtaMethod {
    CryptoScramble,
    BlockErase,
    Overwrite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtaTaskFileCommand {
    pub current: [u8; 8],
    pub previous: [u8; 8],
    pub flags: u16,
    pub data_length: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtaSanitizeStatus {
    pub completed: bool,
    pub in_progress: bool,
    pub frozen: bool,
    pub aborted: bool,
    pub reason: u8,
    pub progress: Option<u32>,
}

pub fn parse_ata_identify(data: &[u8]) -> Option<AtaCapabilities> {
    if data.len() < 512 {
        return None;
    }
    let word59 = read_u16(data, 59 * 2)?;
    return Some(AtaCapabilities {
        block_erase_ext: word59 & (1 << 15) != 0,
        overwrite_ext: word59 & (1 << 14) != 0,
        crypto_scramble_ext: word59 & (1 << 13) != 0,
        sanitize_supported: word59 & (1 << 12) != 0,
    });
}

pub fn choose_ata_method(capabilities: AtaCapabilities) -> Result<AtaMethod, String> {
    if !capabilities.sanitize_supported {
        return Err(String::from("this ATA drive doesn't support sanitize"));
    }
    if capabilities.crypto_scramble_ext {
        return Ok(AtaMethod::CryptoScramble);
    }
    if capabilities.block_erase_ext {
        return Ok(AtaMethod::BlockErase);
    }
    if capabilities.overwrite_ext {
        return Ok(AtaMethod::Overwrite);
    }
    return Err(String::from("this ATA drive reports no sanitize method"));
}

pub fn build_ata_identify_command() -> AtaTaskFileCommand {
    let mut current = [0u8; 8];
    current[5] = ATA_DEVICE_HEAD;
    current[6] = ATA_IDENTIFY_DEVICE;
    return AtaTaskFileCommand {
        current,
        previous: [0u8; 8],
        flags: (ATA_FLAGS_DRDY_REQUIRED | ATA_FLAGS_DATA_IN) as u16,
        data_length: 512,
    };
}

fn build_ata_sanitize_task(feature: u16, count: u16, lba: u64) -> AtaTaskFileCommand {
    let mut current = [0u8; 8];
    let mut previous = [0u8; 8];
    current[0] = (feature & 0xFF) as u8;
    previous[0] = (feature >> 8) as u8;
    current[1] = (count & 0xFF) as u8;
    previous[1] = (count >> 8) as u8;
    current[2] = (lba & 0xFF) as u8;
    current[3] = ((lba >> 8) & 0xFF) as u8;
    current[4] = ((lba >> 16) & 0xFF) as u8;
    previous[2] = ((lba >> 24) & 0xFF) as u8;
    previous[3] = ((lba >> 32) & 0xFF) as u8;
    previous[4] = ((lba >> 40) & 0xFF) as u8;
    current[6] = ATA_SANITIZE_COMMAND;
    return AtaTaskFileCommand {
        current,
        previous,
        flags: (ATA_FLAGS_DRDY_REQUIRED | ATA_FLAGS_48BIT_COMMAND) as u16,
        data_length: 0,
    };
}

pub fn build_ata_sanitize_command(method: AtaMethod) -> AtaTaskFileCommand {
    return match method {
        AtaMethod::CryptoScramble => {
            build_ata_sanitize_task(ATA_SANITIZE_CRYPTO_FEATURE, 0, ATA_SANITIZE_CRYPTO_LBA)
        }
        AtaMethod::BlockErase => {
            build_ata_sanitize_task(ATA_SANITIZE_BLOCK_FEATURE, 0, ATA_SANITIZE_BLOCK_LBA)
        }
        AtaMethod::Overwrite => build_ata_sanitize_task(
            ATA_SANITIZE_OVERWRITE_FEATURE,
            1,
            ATA_SANITIZE_OVERWRITE_LBA,
        ),
    };
}

pub fn build_ata_sanitize_status_command(clear_failed: bool) -> AtaTaskFileCommand {
    let count = if clear_failed { 1 } else { 0 };
    return build_ata_sanitize_task(0x0000, count, 0);
}

pub fn parse_ata_sanitize_status(current: &[u8; 8], previous: &[u8; 8]) -> AtaSanitizeStatus {
    let error = current[0];
    let status = current[6];
    let count = u16::from(current[1]) | (u16::from(previous[1]) << 8);
    let aborted = error & ATA_ERROR_ABORT != 0 || status & ATA_STATUS_ERR != 0;
    let completed = count & (1 << 15) != 0;
    let in_progress = count & (1 << 14) != 0;
    let frozen = count & (1 << 13) != 0;
    let raw_progress = u16::from(current[2]) | (u16::from(current[3]) << 8);
    let progress = if in_progress && raw_progress != 0xFFFF {
        Some(fraction_percent(raw_progress))
    } else {
        None
    };
    return AtaSanitizeStatus {
        completed,
        in_progress,
        frozen,
        aborted,
        reason: current[2],
        progress,
    };
}

pub fn ata_sanitize_reason_text(reason: u8) -> &'static str {
    return match reason {
        0 => "The drive didn't report a sanitize error, or the command failed.",
        1 => "The sanitize command was unsuccessful (data may remain on the drive).",
        2 => "Invalid or unsupported sanitize feature.",
        3 => "The drive is sanitize frozen (power-cycle it first).",
        4 => "The freeze lock failed because the antifreeze lock is set.",
        _ => "Unknown sanitize device error.",
    };
}

fn ata_error_detail(code: u32) -> String {
    let mut message = win_error(code);
    if code == ERROR_ACCESS_DENIED {
        message.push_str(
            ". ATA Sanitize needs WinPE on Windows 8 or later and an elevated read/write handle.",
        );
    } else if code == ERROR_NOT_SUPPORTED || code == ERROR_INVALID_FUNCTION {
        message.push_str(
            ". The storage driver rejected ATA pass-through (direct AHCI/SATA connection required, not USB or RAID).",
        );
    }
    return message;
}

#[repr(C)]
struct AtaBuffer {
    apt: ATA_PASS_THROUGH_EX,
    data: [u8; 512],
}

fn issue_ata_command(
    handle: HANDLE,
    command: &AtaTaskFileCommand,
    timeout_seconds: u32,
) -> Result<AtaBuffer, u32> {
    let mut buffer = AtaBuffer {
        apt: ATA_PASS_THROUGH_EX::default(),
        data: [0u8; 512],
    };
    buffer.apt.Length = size_of::<ATA_PASS_THROUGH_EX>() as u16;
    buffer.apt.AtaFlags = command.flags;
    buffer.apt.DataTransferLength = command.data_length;
    buffer.apt.TimeOutValue = timeout_seconds;
    buffer.apt.DataBufferOffset = if command.data_length > 0 {
        std::mem::offset_of!(AtaBuffer, data)
    } else {
        0
    };
    buffer.apt.PreviousTaskFile = command.previous;
    buffer.apt.CurrentTaskFile = command.current;
    let buffer_length = if command.data_length > 0 {
        size_of::<AtaBuffer>()
    } else {
        size_of::<ATA_PASS_THROUGH_EX>()
    } as u32;
    let input = as_bytes(&buffer)[..buffer_length as usize].to_vec();
    let output = unsafe {
        std::slice::from_raw_parts_mut((&raw mut buffer).cast::<u8>(), buffer_length as usize)
    };
    ioctl(handle, IOCTL_ATA_PASS_THROUGH, Some(&input), Some(output))?;
    return Ok(buffer);
}

pub(super) fn ata_identify_device(handle: HANDLE, disk: u32) -> Result<AtaCapabilities, String> {
    let command = build_ata_identify_command();
    let buffer = issue_ata_command(handle, &command, 30).map_err(|code| {
        format!(
            "ATA IDENTIFY DEVICE failed on disk {disk}: {}.",
            ata_error_detail(code)
        )
    })?;
    let status = buffer.apt.CurrentTaskFile[6];
    let error = buffer.apt.CurrentTaskFile[0];
    if status & (ATA_STATUS_ERR | ATA_STATUS_DF) != 0 || error & ATA_ERROR_ABORT != 0 {
        return Err(format!(
            "ATA IDENTIFY DEVICE was rejected by disk {disk} (status 0x{status:02X}, error 0x{error:02X})."
        ));
    }
    let capabilities = parse_ata_identify(&buffer.data)
        .ok_or_else(|| format!("ATA IDENTIFY DEVICE returned too few bytes for disk {disk}."))?;
    return Ok(capabilities);
}

pub(super) fn ata_method_label(method: AtaMethod) -> &'static str {
    return match method {
        AtaMethod::CryptoScramble => "crypto scramble ext",
        AtaMethod::BlockErase => "block erase ext",
        AtaMethod::Overwrite => "overwrite ext",
    };
}

fn ata_method_feature(method: AtaMethod) -> u16 {
    return match method {
        AtaMethod::CryptoScramble => ATA_SANITIZE_CRYPTO_FEATURE,
        AtaMethod::BlockErase => ATA_SANITIZE_BLOCK_FEATURE,
        AtaMethod::Overwrite => ATA_SANITIZE_OVERWRITE_FEATURE,
    };
}

pub(super) fn check_ata_initial_sanitize_status(
    status: &AtaSanitizeStatus,
    disk: u32,
) -> Result<bool, String> {
    if status.frozen {
        return Err(format!(
            "ATA sanitize is frozen on disk {disk}. Power-cycle the drive before trying again."
        ));
    }
    if status.in_progress {
        return Err(format!(
            "An ATA sanitize is already running on disk {disk} ({}%). Wait for it to finish.",
            status.progress.unwrap_or(0)
        ));
    }
    if status.aborted {
        if status.reason == 1 {
            return Ok(true);
        }
        return Err(format!(
            "ATA SANITIZE STATUS was aborted on disk {disk}: {} (reason {}). The drive may be in a failed sanitize state.",
            ata_sanitize_reason_text(status.reason),
            status.reason
        ));
    }
    return Ok(false);
}

pub(super) fn wipe_secure_erase_ata(
    disk: u32,
    handle: HANDLE,
    method: AtaMethod,
    progress: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let status_command = build_ata_sanitize_status_command(false);
    let status_buffer = issue_ata_command(handle, &status_command, 30).map_err(|code| {
        format!(
            "ATA SANITIZE STATUS failed on disk {disk}: {}.",
            ata_error_detail(code)
        )
    })?;
    let initial = parse_ata_sanitize_status(
        &status_buffer.apt.CurrentTaskFile,
        &status_buffer.apt.PreviousTaskFile,
    );
    let retry_failed = check_ata_initial_sanitize_status(&initial, disk)?;
    if retry_failed {
        progress(&format!(
            "Disk {disk}: the previous secure erase on this drive failed. Starting a new one."
        ));
    }
    let label = ata_method_label(method);
    let feature = ata_method_feature(method);
    progress(&format!(
        "Disk {disk}: secure erase: starting ATA SANITIZE {label} (command 0xB4, feature 0x{feature:04X}). Do not power off or restart."
    ));
    let start_command = build_ata_sanitize_command(method);
    let start_buffer = issue_ata_command(handle, &start_command, 120).map_err(|code| {
        format!(
            "ATA SANITIZE {label} failed on disk {disk}: {}.",
            ata_error_detail(code)
        )
    })?;
    let start_status = parse_ata_sanitize_status(
        &start_buffer.apt.CurrentTaskFile,
        &start_buffer.apt.PreviousTaskFile,
    );
    if start_status.aborted {
        return Err(format!(
            "ATA SANITIZE {label} was aborted on disk {disk}: {} (reason {}).",
            ata_sanitize_reason_text(start_status.reason),
            start_status.reason
        ));
    }
    if start_status.frozen {
        return Err(format!(
            "ATA sanitize is frozen on disk {disk}. Power-cycle the drive before trying again."
        ));
    }
    progress(&format!(
        "Disk {disk}: secure erase: ATA SANITIZE {label} started."
    ));
    let started = Instant::now();
    let mut idle_polls = 0u32;
    let mut last_key: Option<i32> = None;
    let mut poll_count = 0u64;
    loop {
        let status_command = build_ata_sanitize_status_command(false);
        let status_buffer = issue_ata_command(handle, &status_command, 30).map_err(|code| {
            format!(
                "ATA SANITIZE STATUS failed on disk {disk}: {}.",
                ata_error_detail(code)
            )
        })?;
        let status = parse_ata_sanitize_status(
            &status_buffer.apt.CurrentTaskFile,
            &status_buffer.apt.PreviousTaskFile,
        );
        if status.aborted {
            return Err(format!(
                "ATA sanitize failed on disk {disk}: {} (reason {}).",
                ata_sanitize_reason_text(status.reason),
                status.reason
            ));
        }
        if status.frozen {
            return Err(format!(
                "ATA sanitize became frozen on disk {disk}. Power-cycle the drive before trying again."
            ));
        }
        if status.completed {
            progress(&format!(
                "Disk {disk}: secure erase complete. ATA sanitize reported completion."
            ));
            return Ok(());
        }
        if status.in_progress {
            idle_polls = 0;
            let key = status.progress.map_or(-1, |value| value as i32);
            if last_key != Some(key) || poll_count.is_multiple_of(10) {
                last_key = Some(key);
                match status.progress {
                    Some(percent) => progress(&format!(
                        "Disk {disk}: secure erase: ATA sanitize {percent}%"
                    )),
                    None => progress(&format!(
                        "Disk {disk}: secure erase: ATA sanitize in progress (percentage not reported)"
                    )),
                }
            }
        } else {
            idle_polls += 1;
            if idle_polls >= 3 {
                return Err(format!(
                    "ATA sanitize on disk {disk} didn't report completion or progress after it started."
                ));
            }
        }
        if started.elapsed() > Duration::from_secs(ATA_SANITIZE_TIMEOUT_SECONDS) {
            return Err(format!(
                "Timed out waiting for ATA sanitize status on disk {disk} after {ATA_SANITIZE_TIMEOUT_SECONDS} seconds. Sanitize may still be running and can't be cancelled. Do not power off."
            ));
        }
        thread::sleep(Duration::from_secs(ATA_SANITIZE_POLL_SECONDS));
        poll_count += 1;
    }
}

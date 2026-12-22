use std::mem::size_of;
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, HANDLE,
};
use windows_sys::Win32::System::Ioctl::{
    IOCTL_STORAGE_PROTOCOL_COMMAND, IOCTL_STORAGE_QUERY_PROPERTY, IOCTL_STORAGE_REINITIALIZE_MEDIA,
    NVMeDataTypeIdentify, NVMeDataTypeLogPage, PropertyStandardQuery, ProtocolTypeNvme,
    STORAGE_PROTOCOL_COMMAND, STORAGE_PROTOCOL_COMMAND_FLAG_ADAPTER_REQUEST,
    STORAGE_PROTOCOL_COMMAND_LENGTH_NVME, STORAGE_PROTOCOL_SPECIFIC_DATA,
    STORAGE_PROTOCOL_SPECIFIC_NVME_ADMIN_COMMAND, STORAGE_PROTOCOL_STATUS_PENDING,
    STORAGE_PROTOCOL_STATUS_SUCCESS, STORAGE_PROTOCOL_STRUCTURE_VERSION,
    STORAGE_REINITIALIZE_MEDIA, STORAGE_REINITIALIZE_MEDIA_0, STORAGE_SANITIZE_METHOD,
    StorageAdapterProtocolSpecificProperty, StorageSanitizeMethodBlockErase,
    StorageSanitizeMethodCryptoErase,
};

use crate::deploy::disks::{read_u16, read_u32};
use crate::deploy::wipe::device::{as_bytes, ioctl, win_error};
use crate::deploy::wipe::fraction_percent;

const NVME_HEADER_BYTES: usize = 8;
const NVME_PROTOCOL_DATA_BYTES: usize = 40;
const NVME_IDENTIFY_BYTES: usize = 4096;
const NVME_LOG_PAGE_BYTES: usize = 512;
const NVME_REINIT_TIMEOUT_SECONDS: u32 = 86_400;
const NVME_SANITIZE_POLL_SECONDS: u64 = 2;
const NVME_SANITIZE_TIMEOUT_SECONDS: u64 = 7 * 24 * 60 * 60;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NvmeCapabilities {
    pub oacs_format_nvm: bool,
    pub fna_crypto_erase: bool,
    pub sanitize_crypto: bool,
    pub sanitize_block: bool,
    pub sanitize_overwrite: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NvmeMethod {
    SanitizeCrypto,
    SanitizeBlock,
    SanitizeOverwrite,
    FormatCrypto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NvmeSanitizeState {
    Idle,
    Sanitized,
    InProgress,
    Failed,
    SanitizedUnexpectedDeallocate,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NvmeSanitizeStatus {
    pub state: NvmeSanitizeState,
    pub percent: Option<u32>,
    pub sans: u8,
}

pub fn parse_nvme_identify(data: &[u8]) -> Option<NvmeCapabilities> {
    if data.len() < NVME_IDENTIFY_BYTES {
        return None;
    }
    let oacs = read_u16(data, 256)?;
    let fna = read_u16(data, 524)?;
    let sanicap = read_u32(data, 328)?;
    return Some(NvmeCapabilities {
        oacs_format_nvm: oacs & (1 << 1) != 0,
        fna_crypto_erase: fna & (1 << 2) != 0,
        sanitize_crypto: sanicap & (1 << 0) != 0,
        sanitize_block: sanicap & (1 << 1) != 0,
        sanitize_overwrite: sanicap & (1 << 2) != 0,
    });
}

pub fn choose_nvme_method(capabilities: NvmeCapabilities) -> Result<NvmeMethod, String> {
    if capabilities.sanitize_crypto {
        return Ok(NvmeMethod::SanitizeCrypto);
    }
    if capabilities.sanitize_block {
        return Ok(NvmeMethod::SanitizeBlock);
    }
    if capabilities.sanitize_overwrite {
        return Ok(NvmeMethod::SanitizeOverwrite);
    }
    if capabilities.oacs_format_nvm && capabilities.fna_crypto_erase {
        return Ok(NvmeMethod::FormatCrypto);
    }
    return Err(String::from(
        "this NVMe drive reports no sanitize or crypto erase support",
    ));
}

pub fn build_nvme_reinit(
    method_code: STORAGE_SANITIZE_METHOD,
    timeout_seconds: u32,
) -> STORAGE_REINITIALIZE_MEDIA {
    let size = size_of::<STORAGE_REINITIALIZE_MEDIA>() as u32;
    return STORAGE_REINITIALIZE_MEDIA {
        Version: size,
        Size: size,
        TimeoutInSeconds: timeout_seconds,
        SanitizeOption: STORAGE_REINITIALIZE_MEDIA_0 {
            _bitfield: ((method_code as u32) & 0x0F) | (1u32 << 4),
        },
    };
}

pub fn build_nvme_protocol_query(
    data_type: u32,
    request_value: u32,
    request_sub_value: u32,
    data_length: u32,
) -> Vec<u8> {
    let total = NVME_HEADER_BYTES + NVME_PROTOCOL_DATA_BYTES + data_length as usize;
    let mut buffer = vec![0u8; total];
    buffer[0..4].copy_from_slice(&StorageAdapterProtocolSpecificProperty.to_le_bytes());
    buffer[4..8].copy_from_slice(&PropertyStandardQuery.to_le_bytes());
    let specific = STORAGE_PROTOCOL_SPECIFIC_DATA {
        ProtocolType: ProtocolTypeNvme,
        DataType: data_type,
        ProtocolDataRequestValue: request_value,
        ProtocolDataRequestSubValue: request_sub_value,
        ProtocolDataOffset: NVME_PROTOCOL_DATA_BYTES as u32,
        ProtocolDataLength: data_length,
        FixedProtocolReturnData: 0,
        ProtocolDataRequestSubValue2: 0,
        ProtocolDataRequestSubValue3: 0,
        ProtocolDataRequestSubValue4: 0,
    };
    unsafe {
        ptr::write_unaligned(
            buffer
                .as_mut_ptr()
                .add(NVME_HEADER_BYTES)
                .cast::<STORAGE_PROTOCOL_SPECIFIC_DATA>(),
            specific,
        );
    }
    return buffer;
}

pub fn build_nvme_sanitize_overwrite_command() -> Vec<u8> {
    let command_offset = std::mem::offset_of!(STORAGE_PROTOCOL_COMMAND, Command);
    let command_length = STORAGE_PROTOCOL_COMMAND_LENGTH_NVME as usize;
    let total = command_offset + command_length;
    let mut buffer = vec![0u8; total];
    let command = STORAGE_PROTOCOL_COMMAND {
        Version: STORAGE_PROTOCOL_STRUCTURE_VERSION,
        Length: size_of::<STORAGE_PROTOCOL_COMMAND>() as u32,
        ProtocolType: ProtocolTypeNvme,
        Flags: STORAGE_PROTOCOL_COMMAND_FLAG_ADAPTER_REQUEST,
        ReturnStatus: 0,
        ErrorCode: 0,
        CommandLength: STORAGE_PROTOCOL_COMMAND_LENGTH_NVME,
        ErrorInfoLength: 0,
        DataToDeviceTransferLength: 0,
        DataFromDeviceTransferLength: 0,
        TimeOutValue: 120,
        ErrorInfoOffset: 0,
        DataToDeviceBufferOffset: 0,
        DataFromDeviceBufferOffset: 0,
        CommandSpecific: STORAGE_PROTOCOL_SPECIFIC_NVME_ADMIN_COMMAND,
        Reserved0: 0,
        FixedProtocolReturnData: 0,
        Reserved1: [0u32; 3],
        Command: [0u8; 1],
    };
    unsafe {
        ptr::write_unaligned(
            buffer.as_mut_ptr().cast::<STORAGE_PROTOCOL_COMMAND>(),
            command,
        );
    }
    let cdw0: u32 = 0x84;
    let cdw10: u32 = 0x03 | (1 << 4);
    let cdw11: u32 = 0;
    buffer[command_offset..command_offset + 4].copy_from_slice(&cdw0.to_le_bytes());
    buffer[command_offset + 4..command_offset + 8].copy_from_slice(&0u32.to_le_bytes());
    buffer[command_offset + 40..command_offset + 44].copy_from_slice(&cdw10.to_le_bytes());
    buffer[command_offset + 44..command_offset + 48].copy_from_slice(&cdw11.to_le_bytes());
    return buffer;
}

pub fn parse_nvme_sanitize_log(data: &[u8]) -> Option<NvmeSanitizeStatus> {
    if data.len() < 4 {
        return None;
    }
    let sprog = read_u16(data, 0)?;
    let sstat = read_u16(data, 2)?;
    let sos = (sstat & 0x07) as u8;
    let sans = if data.len() > 36 { data[36] & 0x0F } else { 0 };
    let state = match sos {
        0 => NvmeSanitizeState::Idle,
        1 => NvmeSanitizeState::Sanitized,
        2 => NvmeSanitizeState::InProgress,
        3 => NvmeSanitizeState::Failed,
        4 => NvmeSanitizeState::SanitizedUnexpectedDeallocate,
        _ => NvmeSanitizeState::Unknown,
    };
    let percent = if sprog == 0xFFFF {
        None
    } else {
        Some(fraction_percent(sprog))
    };
    return Some(NvmeSanitizeStatus {
        state,
        percent,
        sans,
    });
}

fn nvme_error_detail(code: u32) -> String {
    let mut message = win_error(code);
    if code == ERROR_ACCESS_DENIED {
        message.push_str(". Run as administrator and close programs using the disk.");
    } else if code == ERROR_NOT_SUPPORTED || code == ERROR_INVALID_FUNCTION {
        message.push_str(
            ". The NVMe driver or Windows version doesn't support this sanitize command (use WinPE or choose Overwrite).",
        );
    }
    return message;
}

fn nvme_protocol_query(
    handle: HANDLE,
    data_type: u32,
    request_value: u32,
    data_length: u32,
    label: &str,
) -> Result<Vec<u8>, String> {
    let mut buffer = build_nvme_protocol_query(data_type, request_value, 0, data_length);
    let input = buffer.clone();
    ioctl(
        handle,
        IOCTL_STORAGE_QUERY_PROPERTY,
        Some(&input),
        Some(&mut buffer),
    )
    .map_err(|code| format!("{label} query failed: {}.", win_error(code)))?;
    let data_offset = NVME_HEADER_BYTES + NVME_PROTOCOL_DATA_BYTES;
    return Ok(buffer[data_offset..].to_vec());
}

pub(super) fn nvme_identify_controller(handle: HANDLE) -> Result<NvmeCapabilities, String> {
    let data = nvme_protocol_query(
        handle,
        NVMeDataTypeIdentify as u32,
        1,
        NVME_IDENTIFY_BYTES as u32,
        "NVMe Identify Controller",
    )?;
    return parse_nvme_identify(&data)
        .ok_or_else(|| String::from("NVMe Identify Controller response was too short."));
}

fn nvme_query_sanitize_status(handle: HANDLE) -> Result<NvmeSanitizeStatus, String> {
    let data = nvme_protocol_query(
        handle,
        NVMeDataTypeLogPage as u32,
        0x81,
        NVME_LOG_PAGE_BYTES as u32,
        "NVMe Sanitize Status log",
    )?;
    return parse_nvme_sanitize_log(&data)
        .ok_or_else(|| String::from("NVMe Sanitize Status log was too short."));
}

pub(super) fn nvme_method_label(method: NvmeMethod) -> &'static str {
    return match method {
        NvmeMethod::SanitizeCrypto => "sanitize crypto erase",
        NvmeMethod::SanitizeBlock => "sanitize block erase",
        NvmeMethod::SanitizeOverwrite => "sanitize overwrite",
        NvmeMethod::FormatCrypto => "Format NVM crypto erase",
    };
}

pub fn nvme_poll_verdict(state: NvmeSanitizeState, idle_polls: u32) -> Result<bool, &'static str> {
    return match state {
        NvmeSanitizeState::Sanitized | NvmeSanitizeState::SanitizedUnexpectedDeallocate => Ok(true),
        NvmeSanitizeState::InProgress => Ok(false),
        NvmeSanitizeState::Failed => Err("NVMe sanitize failed."),
        NvmeSanitizeState::Unknown => {
            Err("NVMe sanitize status is unknown; can't confirm completion.")
        }
        NvmeSanitizeState::Idle => {
            if idle_polls >= 3 {
                Err("NVMe sanitize didn't start or stopped reporting active/successful status.")
            } else {
                Ok(false)
            }
        }
    };
}

pub(super) fn nvme_status_error(attempt: u32, disk: u32, error: &str) -> Result<(), String> {
    if attempt >= 3 {
        return Err(format!(
            "NVMe sanitize status couldn't be read on disk {disk} after {attempt} attempts: {error}; cannot confirm sanitize completion."
        ));
    }
    return Ok(());
}

fn wait_for_nvme_sanitize(
    handle: HANDLE,
    disk: u32,
    progress: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let started = Instant::now();
    let mut saw_progress = false;
    let mut idle_polls = 0u32;
    let mut query_errors = 0u32;
    let mut last_key: Option<i32> = None;
    let mut poll_count = 0u64;
    loop {
        match nvme_query_sanitize_status(handle) {
            Ok(status) => {
                query_errors = 0;
                if status.sans == 2 || status.sans == 4 {
                    return Err(format!(
                        "NVMe sanitize failed on disk {disk} (SANS={}). Do not power off. Retry sanitize or use a vendor tool.",
                        status.sans
                    ));
                }
                let verdict = nvme_poll_verdict(status.state, idle_polls + 1);
                match status.state {
                    NvmeSanitizeState::Sanitized => {
                        progress(&format!(
                            "Disk {disk}: secure erase complete. NVMe sanitize reported success."
                        ));
                        return Ok(());
                    }
                    NvmeSanitizeState::SanitizedUnexpectedDeallocate => {
                        progress(&format!(
                            "Disk {disk}: secure erase complete. NVMe sanitize reported success with unexpected deallocation."
                        ));
                        return Ok(());
                    }
                    NvmeSanitizeState::InProgress => {
                        saw_progress = true;
                        idle_polls = 0;
                        let key = status.percent.map_or(-1, |value| value as i32);
                        if last_key != Some(key) || poll_count.is_multiple_of(10) {
                            last_key = Some(key);
                            match status.percent {
                                Some(percent) => progress(&format!(
                                    "Disk {disk}: secure erase: NVMe sanitize {percent}%"
                                )),
                                None => progress(&format!(
                                    "Disk {disk}: secure erase: NVMe sanitize in progress (percentage not reported)"
                                )),
                            }
                        }
                    }
                    NvmeSanitizeState::Idle
                    | NvmeSanitizeState::Unknown
                    | NvmeSanitizeState::Failed => {
                        if let Err(message) = verdict {
                            let detail = if status.state == NvmeSanitizeState::Idle && saw_progress
                            {
                                format!(
                                    "{message} after active sanitize progress. Don't assume the disk was erased."
                                )
                            } else {
                                message.to_owned()
                            };
                            return Err(format!("{detail} on disk {disk}."));
                        }
                        idle_polls += 1;
                        if status.state == NvmeSanitizeState::Idle && idle_polls == 1 {
                            progress(&format!(
                                "Disk {disk}: secure erase: waiting for NVMe sanitize to report active status"
                            ));
                        }
                    }
                }
            }
            Err(error) => {
                saw_progress = false;
                query_errors += 1;
                nvme_status_error(query_errors, disk, &error)?;
                progress(&format!(
                    "Disk {disk}: secure erase: NVMe sanitize status unavailable (attempt {query_errors} of 3): {error}. Retrying."
                ));
            }
        }
        if started.elapsed() > Duration::from_secs(NVME_SANITIZE_TIMEOUT_SECONDS) {
            return Err(format!(
                "Timed out waiting for NVMe sanitize status on disk {disk} after {NVME_SANITIZE_TIMEOUT_SECONDS} seconds. Sanitize may still be running and can't be cancelled. Do not power off."
            ));
        }
        thread::sleep(Duration::from_secs(NVME_SANITIZE_POLL_SECONDS));
        poll_count += 1;
    }
}
pub(super) fn wipe_secure_erase_nvme(
    disk: u32,
    handle: HANDLE,
    method: NvmeMethod,
    progress: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let label = nvme_method_label(method);
    progress(&format!(
        "Disk {disk}: secure erase: NVMe {label}. Do not power off or restart."
    ));
    match method {
        NvmeMethod::SanitizeCrypto | NvmeMethod::SanitizeBlock => {
            let method_code = if method == NvmeMethod::SanitizeCrypto {
                StorageSanitizeMethodCryptoErase
            } else {
                StorageSanitizeMethodBlockErase
            };
            let reinit = build_nvme_reinit(method_code, NVME_REINIT_TIMEOUT_SECONDS);
            ioctl(
                handle,
                IOCTL_STORAGE_REINITIALIZE_MEDIA,
                Some(as_bytes(&reinit)),
                None,
            )
            .map_err(|error| {
                format!(
                    "IOCTL_STORAGE_REINITIALIZE_MEDIA (NVMe {label}) failed on disk {disk}: {}.",
                    nvme_error_detail(error)
                )
            })?;
        }
        NvmeMethod::FormatCrypto => {
            ioctl(handle, IOCTL_STORAGE_REINITIALIZE_MEDIA, None, None).map_err(|error| {
                format!(
                    "IOCTL_STORAGE_REINITIALIZE_MEDIA (NVMe {label}) failed on disk {disk}: {}.",
                    nvme_error_detail(error)
                )
            })?;
            progress(&format!(
                "Disk {disk}: secure erase complete. NVMe Format NVM crypto erase command completed."
            ));
            return Ok(());
        }
        NvmeMethod::SanitizeOverwrite => {
            let mut buffer = build_nvme_sanitize_overwrite_command();
            let input = buffer.clone();
            ioctl(
                handle,
                IOCTL_STORAGE_PROTOCOL_COMMAND,
                Some(&input),
                Some(&mut buffer),
            )
            .map_err(|code| {
                format!(
                    "NVMe sanitize overwrite command failed on disk {disk}: {}.",
                    nvme_error_detail(code)
                )
            })?;
            let return_status = read_u32(&buffer, 16).unwrap_or(255);
            if return_status != STORAGE_PROTOCOL_STATUS_SUCCESS
                && return_status != STORAGE_PROTOCOL_STATUS_PENDING
            {
                let error_code = read_u32(&buffer, 20).unwrap_or(0);
                return Err(format!(
                    "NVMe sanitize overwrite command failed on disk {disk}: ReturnStatus={return_status}, ErrorCode=0x{error_code:08X}."
                ));
            }
        }
    }
    return wait_for_nvme_sanitize(handle, disk, progress);
}

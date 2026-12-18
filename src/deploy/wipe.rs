use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, GENERIC_READ,
    GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, FindFirstVolumeW, FindNextVolumeW,
    FindVolumeClose, FlushFileBuffers, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, OPEN_EXISTING,
    WriteFile,
};
use windows_sys::Win32::Storage::IscsiDisc::{
    ATA_FLAGS_48BIT_COMMAND, ATA_FLAGS_DATA_IN, ATA_FLAGS_DRDY_REQUIRED, ATA_PASS_THROUGH_EX,
    IOCTL_ATA_PASS_THROUGH,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    DRIVE_LAYOUT_INFORMATION_EX, FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME, FSCTL_UNLOCK_VOLUME,
    IOCTL_DISK_DELETE_DRIVE_LAYOUT, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX,
    IOCTL_DISK_GET_DRIVE_LAYOUT_EX, IOCTL_DISK_GET_LENGTH_INFO, IOCTL_DISK_UPDATE_PROPERTIES,
    IOCTL_STORAGE_PROTOCOL_COMMAND, IOCTL_STORAGE_QUERY_PROPERTY,
    IOCTL_STORAGE_REINITIALIZE_MEDIA, NVMeDataTypeIdentify, NVMeDataTypeLogPage,
    PARTITION_INFORMATION_EX, PARTITION_INFORMATION_GPT, PARTITION_STYLE_GPT, ProtocolTypeNvme,
    PropertyStandardQuery, STORAGE_PROTOCOL_COMMAND, STORAGE_PROTOCOL_COMMAND_FLAG_ADAPTER_REQUEST,
    STORAGE_PROTOCOL_COMMAND_LENGTH_NVME, STORAGE_PROTOCOL_SPECIFIC_DATA,
    STORAGE_PROTOCOL_SPECIFIC_NVME_ADMIN_COMMAND, STORAGE_PROTOCOL_STATUS_PENDING,
    STORAGE_PROTOCOL_STATUS_SUCCESS, STORAGE_PROTOCOL_STRUCTURE_VERSION,
    STORAGE_REINITIALIZE_MEDIA, STORAGE_REINITIALIZE_MEDIA_0, STORAGE_SANITIZE_METHOD,
    StorageAdapterProtocolSpecificProperty, StorageSanitizeMethodBlockErase,
    StorageSanitizeMethodCryptoErase,
};

use crate::deploy::config::WipeMode;
use crate::deploy::disks::{Bus, read_i64, read_u16, read_u32};

const OVERWRITE_CHUNK_BYTES: usize = 1024 * 1024;
const NVME_HEADER_BYTES: usize = 8;
const NVME_PROTOCOL_DATA_BYTES: usize = 40;
const NVME_IDENTIFY_BYTES: usize = 4096;
const NVME_LOG_PAGE_BYTES: usize = 512;
const NVME_REINIT_TIMEOUT_SECONDS: u32 = 86_400;
const NVME_SANITIZE_POLL_SECONDS: u64 = 2;
const NVME_SANITIZE_TIMEOUT_SECONDS: u64 = 7 * 24 * 60 * 60;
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
const ATA_ERROR_ABORT: u8 = 0x04;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NvmeCapabilities {
    pub oacs_format_nvm: bool,
    pub fna_crypto_erase: bool,
    pub sanitize_crypto: bool,
    pub sanitize_block: bool,
    pub sanitize_overwrite: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AtaCapabilities {
    pub block_erase_ext: bool,
    pub overwrite_ext: bool,
    pub crypto_scramble_ext: bool,
    pub sanitize_supported: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NvmeMethod {
    SanitizeCrypto,
    SanitizeBlock,
    SanitizeOverwrite,
    FormatCrypto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtaMethod {
    CryptoScramble,
    BlockErase,
    Overwrite,
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskGeometry {
    pub bytes_per_sector: u32,
    pub total_bytes: u64,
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
        "Secure erase is not supported by this NVMe device: it reports no crypto erase, block erase or overwrite support, and Format NVM crypto erase is unavailable. Choose Overwrite or use an external Linux nvme-cli tool.",
    ));
}

pub fn choose_ata_method(capabilities: AtaCapabilities) -> Result<AtaMethod, String> {
    if !capabilities.sanitize_supported {
        return Err(String::from(
            "Secure erase is not supported by this ATA device: IDENTIFY DEVICE word 59 bit 12 (Sanitize feature set) is clear. Choose Overwrite or use an external tool.",
        ));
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
    return Err(String::from(
        "Secure erase is not supported by this ATA device: IDENTIFY DEVICE word 59 reports no sanitize method (crypto scramble, block erase and overwrite bits are clear). Choose Overwrite or use an external tool.",
    ));
}

pub fn secure_bus_hint(bus: Option<Bus>) -> Result<SecureBusHint, String> {
    return match bus {
        None => Ok(SecureBusHint::Detect),
        Some(Bus::Nvme) => Ok(SecureBusHint::Nvme),
        Some(Bus::Sata) | Some(Bus::Ata) => Ok(SecureBusHint::Ata),
        Some(Bus::Usb) => Err(String::from(
            "Secure erase is not supported on USB disks or USB bridges. Choose Overwrite or use an external Linux or vendor tool.",
        )),
        Some(Bus::Raid) => Err(String::from(
            "Secure erase is not supported behind RAID or VMD controllers. Choose Overwrite or attach the disk directly.",
        )),
        Some(Bus::Scsi) | Some(Bus::Sas) => Err(String::from(
            "Secure erase is not supported for SCSI/SAS disks by the built-in NVMe/ATA path. Choose Overwrite or use an external tool.",
        )),
        Some(Bus::Virtual) => Err(String::from(
            "Secure erase is not supported on virtual disks. Choose Overwrite.",
        )),
        Some(Bus::Unknown) => Err(String::from(
            "Can't tell whether the disk is NVMe or ATA because its bus type is unknown. Choose Overwrite or check the disk's bus.",
        )),
        Some(Bus::Other(code)) => Err(format!(
            "Secure erase is not supported for disk bus code {code}. Choose Overwrite or use an external tool."
        )),
    };
}

pub fn validate_bus_for_mode(mode: WipeMode, bus: Option<Bus>) -> Result<(), String> {
    if mode == WipeMode::SecureErase {
        let _ = secure_bus_hint(bus)?;
    }
    return Ok(());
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

pub fn parse_gpt_partition_guid(data: &[u8], offset: usize) -> Option<(u32, u16, u16, [u8; 8])> {
    let d1 = read_u32(data, offset)?;
    let d2 = read_u16(data, offset + 4)?;
    let d3 = read_u16(data, offset + 6)?;
    let tail = data.get(offset + 8..offset + 16)?;
    let mut d4 = [0u8; 8];
    d4.copy_from_slice(tail);
    return Some((d1, d2, d3, d4));
}

pub fn guid_matches(data: &[u8], offset: usize, expected: (u32, u16, u16, [u8; 8])) -> bool {
    return parse_gpt_partition_guid(data, offset) == Some(expected);
}

pub const ESP_PARTITION_GUID: (u32, u16, u16, [u8; 8]) = (
    0xC12A_7328,
    0xF81F,
    0x11D2,
    [0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B],
);
pub const RECOVERY_PARTITION_GUID: &str = "de94bba4-06d1-4d40-a16a-bfd50179d6ac";
const RECOVERY_PARTITION_TYPE: (u32, u16, u16, [u8; 8]) = (
    0xDE94_BBA4,
    0x06D1,
    0x4D40,
    [0xA1, 0x6A, 0xBF, 0xD5, 0x01, 0x79, 0xD6, 0xAC],
);

pub fn parse_partition_number_by_guid(
    data: &[u8],
    expected: (u32, u16, u16, [u8; 8]),
) -> Option<u32> {
    let style = read_u32(data, 0)?;
    if style != PARTITION_STYLE_GPT as u32 {
        return None;
    }
    let count = read_u32(data, 4)? as usize;
    if count == 0 || count > 128 {
        return None;
    }
    let header = std::mem::offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionEntry);
    let entry_size = size_of::<PARTITION_INFORMATION_EX>();
    let union_offset = std::mem::offset_of!(PARTITION_INFORMATION_EX, Anonymous);
    let gpt_offset = union_offset + std::mem::offset_of!(PARTITION_INFORMATION_GPT, PartitionType);
    let number_offset = std::mem::offset_of!(PARTITION_INFORMATION_EX, PartitionNumber);
    let mut found: Option<u32> = None;
    for index in 0..count {
        let entry = data.get(header + index * entry_size..header + (index + 1) * entry_size)?;
        let entry_style = read_u32(entry, 0)?;
        if entry_style != PARTITION_STYLE_GPT as u32 {
            continue;
        }
        if !guid_matches(entry, gpt_offset, expected) {
            continue;
        }
        let number = read_u32(entry, number_offset)?;
        if number == 0 {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(number);
    }
    return found;
}

fn partition_number_by_guid(
    disk: u32,
    expected: (u32, u16, u16, [u8; 8]),
) -> Result<Option<u32>, String> {
    let handle = open_physical_disk(disk)?;
    let mut buffer = vec![0u8; 65536];
    let read = ioctl(
        handle.raw(),
        IOCTL_DISK_GET_DRIVE_LAYOUT_EX,
        None,
        Some(&mut buffer),
    )
    .map_err(|code| {
            format!(
                "Can't read the partition layout on disk {disk}: {}.",
                win_error(code)
            )
        })?;
    return Ok(parse_partition_number_by_guid(
        &buffer[..read.min(buffer.len() as u32) as usize],
        expected,
    ));
}

pub fn esp_partition_number(disk: u32) -> Result<Option<u32>, String> {
    return partition_number_by_guid(disk, ESP_PARTITION_GUID);
}

pub fn recovery_partition_number(disk: u32) -> Result<Option<u32>, String> {
    return partition_number_by_guid(disk, RECOVERY_PARTITION_TYPE);
}

pub fn disk_path(disk: u32) -> String {
    return format!("\\\\.\\PhysicalDrive{disk}");
}

pub fn progress_percent(done: u64, total: u64) -> u32 {
    if total == 0 {
        return 0;
    }
    let clamped = done.min(total);
    return ((clamped as u128) * 100 / (total as u128)) as u32;
}

pub fn fraction_percent(numerator: u16) -> u32 {
    return ((numerator as u64) * 100 / 65_536) as u32;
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
    if geometry.total_bytes % sector as u64 != 0 {
        return Err(format!(
            "The disk size {} bytes isn't aligned to a {sector}-byte sector.",
            geometry.total_bytes
        ));
    }
    return Ok(());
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
        AtaMethod::CryptoScramble => build_ata_sanitize_task(
            ATA_SANITIZE_CRYPTO_FEATURE,
            0,
            ATA_SANITIZE_CRYPTO_LBA,
        ),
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
    let count = (current[1] as u16) | ((previous[1] as u16) << 8);
    let aborted = error & ATA_ERROR_ABORT != 0 || status & ATA_STATUS_ERR != 0;
    let completed = count & (1 << 15) != 0;
    let in_progress = count & (1 << 14) != 0;
    let frozen = count & (1 << 13) != 0;
    let raw_progress = (current[2] as u16) | ((current[3] as u16) << 8);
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

pub fn build_nvme_reinit(
    method_code: STORAGE_SANITIZE_METHOD,
    timeout_seconds: u32,
) -> STORAGE_REINITIALIZE_MEDIA {
    let size = size_of::<STORAGE_REINITIALIZE_MEDIA>() as u32;
    let mut reinit = STORAGE_REINITIALIZE_MEDIA::default();
    reinit.Version = size;
    reinit.Size = size;
    reinit.TimeoutInSeconds = timeout_seconds;
    reinit.SanitizeOption = STORAGE_REINITIALIZE_MEDIA_0 {
        _bitfield: ((method_code as u32) & 0x0F) | (1u32 << 4),
    };
    return reinit;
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
            buffer.as_mut_ptr().add(NVME_HEADER_BYTES) as *mut STORAGE_PROTOCOL_SPECIFIC_DATA,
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
            buffer.as_mut_ptr() as *mut STORAGE_PROTOCOL_COMMAND,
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

fn win_error(code: u32) -> String {
    let os_error = std::io::Error::from_raw_os_error(code as i32);
    return format!("{os_error} (Windows error {code})");
}

struct OwnedHandle(HANDLE);

impl OwnedHandle {
    fn open(path: &str, access: u32, share: u32) -> Result<OwnedHandle, String> {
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

    fn raw(&self) -> HANDLE {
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

fn open_physical_disk(disk: u32) -> Result<OwnedHandle, String> {
    let path = disk_path(disk);
    return OwnedHandle::open(
        &path,
        GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
    );
}

fn ioctl(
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
            &mut returned,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(unsafe { GetLastError() });
    }
    return Ok(returned);
}

fn as_bytes<T>(value: &T) -> &[u8] {
    return unsafe {
        std::slice::from_raw_parts((value as *const T).cast::<u8>(), size_of::<T>())
    };
}

struct LockedVolume {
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
        let trim_end = raw.trim_end_matches(['\\', '/']);
        if !trim_end.is_empty() {
            let path = format!("{trim_end}\\");
            if !paths.contains(&path) {
                paths.push(path);
            }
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
    let read = ioctl(
        volume.raw(),
        IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
        None,
        Some(&mut extents),
    )
    .map_err(|code| {
        format!(
            "Can't query the disk extents of volume {path}: {}.",
            win_error(code)
        )
    })?;
    let slice = &extents[..read.min(extents.len() as u32) as usize];
    return parse_volume_disk_numbers(slice)
        .ok_or_else(|| format!("Volume {path} returned invalid disk extent data."));
}

fn lock_target_volumes(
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
                match OwnedHandle::open(&path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE) {
                    Ok(probe) => match volume_disks(&probe, &path) {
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
                    },
                    Err(_) => {
                        progress(&format!(
                            "Disk {disk}: warning: couldn't inspect volume {path} while locking: {open_error}."
                        ));
                        continue;
                    }
                }
            }
        };
        let disks = volume_disks(&volume, &path)?;
        if !disks.contains(&disk) {
            continue;
        }
        if let Err(code) = ioctl(volume.raw(), FSCTL_LOCK_VOLUME, None, None) {
            return Err(format!(
                "Can't lock volume {path} on disk {disk}: {}. Close all programs and files using the volume and try again.",
                win_error(code)
            ));
        }
        progress(&format!("Disk {disk}: locked volume {path}."));
        if let Err(code) = ioctl(volume.raw(), FSCTL_DISMOUNT_VOLUME, None, None) {
            if code != ERROR_NOT_SUPPORTED && code != ERROR_INVALID_FUNCTION {
                progress(&format!(
                    "Disk {disk}: warning: couldn't dismount volume {path} ({}). Continuing with the volume locked.",
                    win_error(code)
                ));
            }
        }
        locks.push(LockedVolume { handle: volume });
    }
    return Ok(locks);
}
fn query_disk_geometry(handle: HANDLE, disk: u32) -> Result<DiskGeometry, String> {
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
    let mut geometry = parse_disk_geometry(&geometry_buffer[..read.min(geometry_buffer.len() as u32) as usize])
        .ok_or_else(|| format!("Can't read the disk geometry for disk {disk}."))?;
    let mut length_buffer = [0u8; 8];
    if let Ok(read) = ioctl(handle, IOCTL_DISK_GET_LENGTH_INFO, None, Some(&mut length_buffer))
        && let Some(length) =
            parse_length_info(&length_buffer[..read.min(length_buffer.len() as u32) as usize])
    {
        geometry.total_bytes = length;
    }
    validate_geometry(geometry)?;
    return Ok(geometry);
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
    ioctl(handle, IOCTL_DISK_UPDATE_PROPERTIES, None, None).map_err(|code| {
        format!("{update_prefix} disk {disk}: {}.", win_error(code))
    })?;
    return Ok(());
}

fn wipe_quick(disk: u32, progress: &mut dyn FnMut(&str)) -> Result<(), String> {
    let handle = open_physical_disk(disk)?;
    progress(&format!(
        "Disk {disk}: quick wipe: removing the partition table and volume metadata…"
    ));
    clear_partition_table(
        handle.raw(),
        disk,
        "Can't remove the partition table on",
        "Can't update the disk properties for",
        ". Close programs using the disk and make sure its volumes aren't in use.",
    )?;
    progress(&format!(
        "Disk {disk}: quick wipe: updating disk properties."
    ));
    progress(&format!(
        "Disk {disk}: quick wipe complete. The partition table is removed; old data may still be recoverable."
    ));
    return Ok(());
}

fn wipe_overwrite(disk: u32, progress: &mut dyn FnMut(&str)) -> Result<(), String> {
    let handle = open_physical_disk(disk)?;
    let _locks = lock_target_volumes(disk, progress)?;
    let geometry = query_disk_geometry(handle.raw(), disk)?;
    let sector = geometry.bytes_per_sector as usize;
    let chunk_size = (OVERWRITE_CHUNK_BYTES / sector) * sector;
    let zeros = vec![0u8; chunk_size];
    let total = geometry.total_bytes;
    let mut written_total = 0u64;
    let mut last_percent = 0u32;
    progress(&format!(
        "Disk {disk}: overwrite 0% (0 / {total} bytes, {sector}-byte sectors)"
    ));
    while written_total < total {
        let remaining = total - written_total;
        let to_write = remaining.min(chunk_size as u64) as usize;
        let mut chunk_offset = 0usize;
        while chunk_offset < to_write {
            let request = to_write - chunk_offset;
            let mut written_now = 0u32;
            let ok = unsafe {
                WriteFile(
                    handle.raw(),
                    zeros[chunk_offset..to_write].as_ptr(),
                    request as u32,
                    &mut written_now,
                    ptr::null_mut(),
                )
            };
            let absolute = written_total + chunk_offset as u64;
            if ok == 0 {
                let error = unsafe { GetLastError() };
                return Err(format!(
                    "Overwriting disk {disk} failed at offset {absolute} after {written_total} bytes: {}.",
                    win_error(error)
                ));
            }
            if written_now == 0 {
                return Err(format!(
                    "Overwriting disk {disk} wrote zero bytes at offset {absolute} after {written_total} bytes."
                ));
            }
            if written_now as usize > request {
                return Err(format!(
                    "Overwriting disk {disk} wrote more bytes than requested at offset {absolute}: {} > {request}.",
                    written_now
                ));
            }
            chunk_offset += written_now as usize;
        }
        written_total += to_write as u64;
        let percent = progress_percent(written_total, total);
        if percent != last_percent || written_total == total {
            last_percent = percent;
            progress(&format!(
                "Disk {disk}: overwrite {percent}% ({written_total} / {total} bytes)"
            ));
        }
    }
    let ok = unsafe { FlushFileBuffers(handle.raw()) };
    if ok == 0 {
        let error = unsafe { GetLastError() };
        return Err(format!(
            "Flushing disk {disk} failed after {written_total} bytes: {}.",
            win_error(error)
        ));
    }
    clear_partition_table(
        handle.raw(),
        disk,
        "Can't remove the partition table after overwriting",
        "Can't update the disk properties after overwriting",
        ".",
    )?;
    progress(&format!(
        "Disk {disk}: overwrite complete. {written_total} bytes written and flushed, and the partition cache cleared."
    ));
    return Ok(());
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

fn nvme_identify_controller(handle: HANDLE) -> Result<NvmeCapabilities, String> {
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
        std::slice::from_raw_parts_mut(
            (&mut buffer as *mut AtaBuffer).cast::<u8>(),
            buffer_length as usize,
        )
    };
    ioctl(handle, IOCTL_ATA_PASS_THROUGH, Some(&input), Some(output))?;
    return Ok(buffer);
}

fn ata_identify_device(handle: HANDLE, disk: u32) -> Result<AtaCapabilities, String> {
    let command = build_ata_identify_command();
    let buffer = issue_ata_command(handle, &command, 30)
        .map_err(|code| format!("ATA IDENTIFY DEVICE failed on disk {disk}: {}.", ata_error_detail(code)))?;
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
                    "Can't tell whether disk {disk} supports NVMe or ATA secure erase: the NVMe check failed ({nvme_error}) and the ATA check failed ({ata_error}). Choose Overwrite or check the disk bus."
                )),
            },
        },
    };
}

pub fn precheck(disk: u32, mode: WipeMode, bus: Option<Bus>) -> Result<(), String> {
    validate_bus_for_mode(mode, bus)?;
    if mode != WipeMode::SecureErase {
        return Ok(());
    }
    let handle = open_physical_disk(disk)?;
    let _ = probe_secure_erase(handle.raw(), disk, bus)?;
    return Ok(());
}

fn nvme_method_label(method: NvmeMethod) -> &'static str {
    return match method {
        NvmeMethod::SanitizeCrypto => "sanitize crypto erase",
        NvmeMethod::SanitizeBlock => "sanitize block erase",
        NvmeMethod::SanitizeOverwrite => "sanitize overwrite",
        NvmeMethod::FormatCrypto => "Format NVM crypto erase",
    };
}

fn ata_method_label(method: AtaMethod) -> &'static str {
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

pub fn nvme_poll_verdict(
    state: NvmeSanitizeState,
    idle_polls: u32,
) -> Result<bool, &'static str> {
    return match state {
        NvmeSanitizeState::Sanitized | NvmeSanitizeState::SanitizedUnexpectedDeallocate => {
            Ok(true)
        }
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

fn nvme_status_error(attempt: u32, disk: u32, error: &str) -> Result<(), String> {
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
                        let key = status.percent.map(|value| value as i32).unwrap_or(-1);
                        if last_key != Some(key) || poll_count % 10 == 0 {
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
                    NvmeSanitizeState::Idle | NvmeSanitizeState::Unknown
                    | NvmeSanitizeState::Failed => {
                        if let Err(message) = verdict {
                            let detail = if status.state == NvmeSanitizeState::Idle && saw_progress {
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
fn wipe_secure_erase_nvme(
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

fn check_ata_initial_sanitize_status(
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

fn wipe_secure_erase_ata(
    disk: u32,
    handle: HANDLE,
    method: AtaMethod,
    progress: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let status_command = build_ata_sanitize_status_command(false);
    let status_buffer = issue_ata_command(handle, &status_command, 30)
        .map_err(|code| format!("ATA SANITIZE STATUS failed on disk {disk}: {}.", ata_error_detail(code)))?;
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
    let start_buffer = issue_ata_command(handle, &start_command, 120)
        .map_err(|code| format!("ATA SANITIZE {label} failed on disk {disk}: {}.", ata_error_detail(code)))?;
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
            let key = status.progress.map(|value| value as i32).unwrap_or(-1);
            if last_key != Some(key) || poll_count % 10 == 0 {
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

fn wipe_secure_erase(
    disk: u32,
    bus: Option<Bus>,
    progress: &mut dyn FnMut(&str),
) -> Result<(), String> {
    validate_bus_for_mode(WipeMode::SecureErase, bus)?;
    let handle = open_physical_disk(disk)?;
    let plan = probe_secure_erase(handle.raw(), disk, bus)?;
    let _locks = lock_target_volumes(disk, progress)?;
    return match plan {
        SecureErasePlan::Nvme { method } => {
            wipe_secure_erase_nvme(disk, handle.raw(), method, progress)
        }
        SecureErasePlan::Ata { method } => {
            wipe_secure_erase_ata(disk, handle.raw(), method, progress)
        }
    };
}

pub fn execute_wipe(
    disk: u32,
    mode: WipeMode,
    bus: Option<Bus>,
    progress: &mut dyn FnMut(&str),
) -> Result<(), String> {
    return match mode {
        WipeMode::Quick => wipe_quick(disk, progress),
        WipeMode::Overwrite => wipe_overwrite(disk, progress),
        WipeMode::SecureErase => wipe_secure_erase(disk, bus, progress),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nvme_caps() -> NvmeCapabilities {
        return NvmeCapabilities::default();
    }

    fn ata_caps() -> AtaCapabilities {
        return AtaCapabilities::default();
    }

    #[test]
    fn nvme_identify_parses_capability_bits() {
        let mut data = vec![0u8; 4096];
        data[256..258].copy_from_slice(&(1u16 << 1).to_le_bytes());
        data[524..526].copy_from_slice(&(1u16 << 2).to_le_bytes());
        data[328..332].copy_from_slice(&((1u32 << 0) | (1u32 << 1) | (1u32 << 2)).to_le_bytes());
        let caps = parse_nvme_identify(&data).expect("identify must parse");
        assert!(caps.oacs_format_nvm);
        assert!(caps.fna_crypto_erase);
        assert!(caps.sanitize_crypto);
        assert!(caps.sanitize_block);
        assert!(caps.sanitize_overwrite);
        let mut other = vec![0u8; 4096];
        other[256..258].copy_from_slice(&(1u16 << 0).to_le_bytes());
        other[524..526].copy_from_slice(&(1u16 << 0).to_le_bytes());
        other[328..332].copy_from_slice(&(1u32 << 3).to_le_bytes());
        let caps = parse_nvme_identify(&other).expect("identify must parse");
        assert!(!caps.oacs_format_nvm);
        assert!(!caps.fna_crypto_erase);
        assert!(!caps.sanitize_crypto);
        assert!(!caps.sanitize_block);
        assert!(!caps.sanitize_overwrite);
        assert!(parse_nvme_identify(&vec![0u8; 4095]).is_none());
        return;
    }

    #[test]
    fn ata_identify_parses_word_59_bits() {
        let mut data = vec![0u8; 512];
        let word = (1u16 << 15)
            | (1u16 << 14)
            | (1u16 << 13)
            | (1u16 << 12)
            | (1u16 << 11)
            | (1u16 << 10);
        data[59 * 2..59 * 2 + 2].copy_from_slice(&word.to_le_bytes());
        let caps = parse_ata_identify(&data).expect("identify must parse");
        assert!(caps.block_erase_ext);
        assert!(caps.overwrite_ext);
        assert!(caps.crypto_scramble_ext);
        assert!(caps.sanitize_supported);
        let empty = vec![0u8; 512];
        let caps = parse_ata_identify(&empty).expect("identify must parse");
        assert!(!caps.block_erase_ext);
        assert!(!caps.overwrite_ext);
        assert!(!caps.crypto_scramble_ext);
        assert!(!caps.sanitize_supported);
        assert!(parse_ata_identify(&vec![0u8; 511]).is_none());
        return;
    }

    #[test]
    fn nvme_method_preference_and_refusal() {
        let mut caps = nvme_caps();
        caps.sanitize_crypto = true;
        caps.sanitize_block = true;
        caps.sanitize_overwrite = true;
        caps.oacs_format_nvm = true;
        caps.fna_crypto_erase = true;
        assert_eq!(choose_nvme_method(caps), Ok(NvmeMethod::SanitizeCrypto));
        caps.sanitize_crypto = false;
        assert_eq!(choose_nvme_method(caps), Ok(NvmeMethod::SanitizeBlock));
        caps.sanitize_block = false;
        assert_eq!(
            choose_nvme_method(caps),
            Ok(NvmeMethod::SanitizeOverwrite)
        );
        caps.sanitize_overwrite = false;
        assert_eq!(choose_nvme_method(caps), Ok(NvmeMethod::FormatCrypto));
        caps.oacs_format_nvm = false;
        let error = choose_nvme_method(caps).expect_err("must refuse");
        assert!(error.contains("not supported"));
        assert!(error.contains("Overwrite"));
        let mut none = nvme_caps();
        none.fna_crypto_erase = true;
        assert!(choose_nvme_method(none).is_err());
        return;
    }

    #[test]
    fn ata_method_preference_and_refusal() {
        let mut caps = ata_caps();
        caps.sanitize_supported = true;
        caps.crypto_scramble_ext = true;
        caps.block_erase_ext = true;
        caps.overwrite_ext = true;
        assert_eq!(choose_ata_method(caps), Ok(AtaMethod::CryptoScramble));
        caps.crypto_scramble_ext = false;
        assert_eq!(choose_ata_method(caps), Ok(AtaMethod::BlockErase));
        caps.block_erase_ext = false;
        assert_eq!(choose_ata_method(caps), Ok(AtaMethod::Overwrite));
        caps.overwrite_ext = false;
        let error = choose_ata_method(caps).expect_err("must refuse");
        assert!(error.contains("not supported"));
        assert!(error.contains("Overwrite"));
        let mut unsupported_feature = ata_caps();
        unsupported_feature.crypto_scramble_ext = true;
        let error = choose_ata_method(unsupported_feature).expect_err("must refuse");
        assert!(error.contains("word 59 bit 12"));
        assert!(choose_ata_method(ata_caps()).is_err());
        return;
    }

    #[test]
    fn secure_bus_hints_refuse_unsupported_devices() {
        assert_eq!(secure_bus_hint(Some(Bus::Nvme)), Ok(SecureBusHint::Nvme));
        assert_eq!(secure_bus_hint(Some(Bus::Sata)), Ok(SecureBusHint::Ata));
        assert_eq!(secure_bus_hint(Some(Bus::Ata)), Ok(SecureBusHint::Ata));
        assert_eq!(secure_bus_hint(None), Ok(SecureBusHint::Detect));
        let usb = secure_bus_hint(Some(Bus::Usb)).expect_err("usb refused");
        assert!(usb.contains("USB"));
        assert!(usb.contains("Overwrite"));
        let raid = secure_bus_hint(Some(Bus::Raid)).expect_err("raid refused");
        assert!(raid.contains("RAID"));
        let unknown = secure_bus_hint(Some(Bus::Unknown)).expect_err("unknown refused");
        assert!(unknown.contains("unknown"));
        assert!(secure_bus_hint(Some(Bus::Virtual)).is_err());
        assert!(secure_bus_hint(Some(Bus::Scsi)).is_err());
        assert!(secure_bus_hint(Some(Bus::Sas)).is_err());
        assert!(secure_bus_hint(Some(Bus::Other(99))).is_err());
        return;
    }

    #[test]
    fn mode_dispatch_errors() {
        assert!(validate_bus_for_mode(WipeMode::Quick, Some(Bus::Usb)).is_ok());
        assert!(validate_bus_for_mode(WipeMode::Overwrite, Some(Bus::Raid)).is_ok());
        assert!(validate_bus_for_mode(WipeMode::Quick, Some(Bus::Unknown)).is_ok());
        assert!(validate_bus_for_mode(WipeMode::SecureErase, Some(Bus::Usb)).is_err());
        assert!(validate_bus_for_mode(WipeMode::SecureErase, Some(Bus::Raid)).is_err());
        assert!(validate_bus_for_mode(WipeMode::SecureErase, Some(Bus::Unknown)).is_err());
        assert!(validate_bus_for_mode(WipeMode::SecureErase, Some(Bus::Nvme)).is_ok());
        assert!(validate_bus_for_mode(WipeMode::SecureErase, Some(Bus::Sata)).is_ok());
        assert!(validate_bus_for_mode(WipeMode::SecureErase, None).is_ok());
        return;
    }

    #[test]
    fn geometry_and_length_parse_and_validate() {
        let mut data = [0u8; 32];
        data[20..24].copy_from_slice(&4096u32.to_le_bytes());
        data[24..32].copy_from_slice(&1_048_576i64.to_le_bytes());
        let geometry = parse_disk_geometry(&data).expect("geometry must parse");
        assert_eq!(geometry.bytes_per_sector, 4096);
        assert_eq!(geometry.total_bytes, 1_048_576);
        assert!(validate_geometry(geometry).is_ok());
        assert!(parse_disk_geometry(&data[..31]).is_none());
        let mut invalid = [0u8; 32];
        invalid[20..24].copy_from_slice(&1000u32.to_le_bytes());
        invalid[24..32].copy_from_slice(&1_048_576i64.to_le_bytes());
        let geometry = parse_disk_geometry(&invalid).expect("geometry must parse");
        assert!(validate_geometry(geometry).is_err());
        let mut unaligned = [0u8; 32];
        unaligned[20..24].copy_from_slice(&512u32.to_le_bytes());
        unaligned[24..32].copy_from_slice(&1000i64.to_le_bytes());
        let geometry = parse_disk_geometry(&unaligned).expect("geometry must parse");
        assert!(validate_geometry(geometry).is_err());
        for sector in [256u32, 0, 8192, 1023, 512, 1024, 2048, 4096] {
            let geometry = DiskGeometry {
                bytes_per_sector: sector,
                total_bytes: (sector as u64) * 4,
            };
            let valid = matches!(sector, 512 | 1024 | 2048 | 4096);
            assert_eq!(validate_geometry(geometry).is_ok(), valid, "{sector}");
        }
        let mut length = [0u8; 8];
        length.copy_from_slice(&4_294_967_296i64.to_le_bytes());
        assert_eq!(parse_length_info(&length), Some(4_294_967_296));
        assert!(parse_length_info(&[0u8; 8]).is_none());
        assert!(parse_length_info(&[0u8; 7]).is_none());
        return;
    }

    #[test]
    fn progress_and_paths() {
        assert_eq!(progress_percent(0, 100), 0);
        assert_eq!(progress_percent(50, 100), 50);
        assert_eq!(progress_percent(100, 100), 100);
        assert_eq!(progress_percent(150, 100), 100);
        assert_eq!(progress_percent(1, 0), 0);
        assert_eq!(fraction_percent(0), 0);
        assert_eq!(fraction_percent(32_768), 50);
        assert_eq!(fraction_percent(65_535), 99);
        assert_eq!(disk_path(0), r"\\.\PhysicalDrive0");
        assert_eq!(disk_path(12), r"\\.\PhysicalDrive12");
        return;
    }

    #[test]
    fn volume_disk_extent_parser() {
        let mut data = [0u8; 32];
        data[0..4].copy_from_slice(&1u32.to_le_bytes());
        data[8..12].copy_from_slice(&7u32.to_le_bytes());
        assert_eq!(parse_volume_disk_numbers(&data), Some(vec![7]));
        let mut multi = vec![0u8; 8 + 3 * 24];
        multi[0..4].copy_from_slice(&3u32.to_le_bytes());
        for (index, disk) in [2u32, 7u32, 1u32].iter().enumerate() {
            let offset = 8 + index * 24;
            multi[offset..offset + 4].copy_from_slice(&disk.to_le_bytes());
        }
        assert_eq!(parse_volume_disk_numbers(&multi), Some(vec![2, 7, 1]));
        assert_eq!(parse_volume_disk_numbers(&multi[..8 + 2 * 24]), None);
        return;
    }

    #[test]
    fn ata_commands_map_48bit_fields() {
        let identify = build_ata_identify_command();
        assert_eq!(identify.current[6], 0xEC);
        assert_eq!(identify.current[5], 0xA0);
        assert_eq!(identify.data_length, 512);
        assert_ne!(identify.flags & ATA_FLAGS_DATA_IN as u16, 0);
        assert_ne!(identify.flags & ATA_FLAGS_DRDY_REQUIRED as u16, 0);
        let crypto = build_ata_sanitize_command(AtaMethod::CryptoScramble);
        assert_eq!(crypto.current[0], 0x11);
        assert_eq!(crypto.previous[0], 0x00);
        assert_eq!(crypto.current[2], 0x70);
        assert_eq!(crypto.current[3], 0x79);
        assert_eq!(crypto.current[4], 0x72);
        assert_eq!(crypto.previous[2], 0x43);
        assert_eq!(crypto.current[6], 0xB4);
        assert_eq!(crypto.current[1], 0);
        assert_eq!(crypto.data_length, 0);
        assert_ne!(crypto.flags & ATA_FLAGS_48BIT_COMMAND as u16, 0);
        assert_ne!(crypto.flags & ATA_FLAGS_DRDY_REQUIRED as u16, 0);
        let block = build_ata_sanitize_command(AtaMethod::BlockErase);
        assert_eq!(block.current[0], 0x12);
        assert_eq!(block.current[2], 0x72);
        assert_eq!(block.current[3], 0x45);
        assert_eq!(block.current[4], 0x6B);
        assert_eq!(block.previous[2], 0x42);
        let overwrite = build_ata_sanitize_command(AtaMethod::Overwrite);
        assert_eq!(overwrite.current[0], 0x14);
        assert_eq!(overwrite.current[1], 1);
        assert_eq!(overwrite.current[2..5], [0, 0, 0]);
        assert_eq!(overwrite.previous[2], 0);
        assert_eq!(overwrite.previous[3], 0x57);
        assert_eq!(overwrite.previous[4], 0x4F);
        let status = build_ata_sanitize_status_command(false);
        assert_eq!(status.current[0], 0);
        assert_eq!(status.current[1], 0);
        assert_eq!(status.current[6], 0xB4);
        let clear = build_ata_sanitize_status_command(true);
        assert_eq!(clear.current[1], 1);
        return;
    }

    #[test]
    fn ata_sanitize_status_parses_bits() {
        let mut current = [0u8; 8];
        let mut previous = [0u8; 8];
        previous[1] = 1 << 7;
        let status = parse_ata_sanitize_status(&current, &previous);
        assert!(status.completed);
        assert!(!status.in_progress);
        assert_eq!(status.progress, None);
        previous[1] = 1 << 6;
        current[2] = 0x00;
        current[3] = 0x80;
        let status = parse_ata_sanitize_status(&current, &previous);
        assert!(status.in_progress);
        assert_eq!(status.progress, Some(50));
        previous[1] = 1 << 5;
        let status = parse_ata_sanitize_status(&current, &previous);
        assert!(status.frozen);
        current[0] = ATA_ERROR_ABORT;
        current[2] = 3;
        let status = parse_ata_sanitize_status(&current, &previous);
        assert!(status.aborted);
        assert_eq!(status.reason, 3);
        assert!(ata_sanitize_reason_text(3).contains("frozen"));
        assert!(ata_sanitize_reason_text(4).contains("antifreeze"));
        assert!(ata_sanitize_reason_text(1).contains("unsuccessful"));
        return;
    }

    #[test]
    fn partition_number_by_guid_parses_gpt_entries() {
        let header = std::mem::offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionEntry);
        let entry_size = size_of::<PARTITION_INFORMATION_EX>();
        let union_offset = std::mem::offset_of!(PARTITION_INFORMATION_EX, Anonymous);
        let gpt_offset = union_offset + std::mem::offset_of!(PARTITION_INFORMATION_GPT, PartitionType);
        let number_offset = std::mem::offset_of!(PARTITION_INFORMATION_EX, PartitionNumber);
        let mut buffer = vec![0u8; header + 3 * entry_size];
        buffer[0..4].copy_from_slice(&(PARTITION_STYLE_GPT as u32).to_le_bytes());
        buffer[4..8].copy_from_slice(&3u32.to_le_bytes());
        for (index, (number, guid)) in [
            (1u32, ESP_PARTITION_GUID),
            (2, (1, 2, 3, [0; 8])),
            (3, RECOVERY_PARTITION_TYPE),
        ]
        .iter()
        .enumerate()
        {
            let base = header + index * entry_size;
            buffer[base..base + 4].copy_from_slice(&(PARTITION_STYLE_GPT as u32).to_le_bytes());
            buffer[base + number_offset..base + number_offset + 4]
                .copy_from_slice(&number.to_le_bytes());
            let g = base + gpt_offset;
            buffer[g..g + 4].copy_from_slice(&guid.0.to_le_bytes());
            buffer[g + 4..g + 6].copy_from_slice(&guid.1.to_le_bytes());
            buffer[g + 6..g + 8].copy_from_slice(&guid.2.to_le_bytes());
            buffer[g + 8..g + 16].copy_from_slice(&guid.3);
        }
        assert_eq!(parse_partition_number_by_guid(&buffer, ESP_PARTITION_GUID), Some(1));
        assert_eq!(
            parse_partition_number_by_guid(&buffer, RECOVERY_PARTITION_TYPE),
            Some(3)
        );
        assert_eq!(parse_partition_number_by_guid(&buffer, (9, 9, 9, [9; 8])), None);
        buffer[0..4].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(parse_partition_number_by_guid(&buffer, ESP_PARTITION_GUID), None);
        let dup = [buffer.clone(), buffer.clone()].concat();
        let mut two = dup.clone();
        two.resize(header + 4 * entry_size, 0);
        let third = header + 2 * entry_size;
        two[third..third + entry_size].copy_from_slice(&buffer[header + 2 * entry_size..header + 3 * entry_size]);
        two[4..8].copy_from_slice(&4u32.to_le_bytes());
        let fourth = header + 3 * entry_size;
        two[fourth..fourth + entry_size].copy_from_slice(&buffer[header + 2 * entry_size..header + 3 * entry_size]);
        two[0..4].copy_from_slice(&(PARTITION_STYLE_GPT as u32).to_le_bytes());
        assert_eq!(parse_partition_number_by_guid(&two, RECOVERY_PARTITION_TYPE), None);
        return;
    }

    #[test]
    fn nvme_wait_verdict_never_treats_idle_unknown_or_errors_as_complete() {
        assert_eq!(nvme_poll_verdict(NvmeSanitizeState::Idle, 1), Ok(false));
        assert_eq!(nvme_poll_verdict(NvmeSanitizeState::Idle, 2), Ok(false));
        assert!(nvme_poll_verdict(NvmeSanitizeState::Idle, 3).is_err());
        assert!(nvme_poll_verdict(NvmeSanitizeState::Unknown, 1).is_err());
        assert!(nvme_poll_verdict(NvmeSanitizeState::Failed, 1).is_err());
        assert_eq!(nvme_poll_verdict(NvmeSanitizeState::InProgress, 1), Ok(false));
        assert_eq!(nvme_poll_verdict(NvmeSanitizeState::Sanitized, 1), Ok(true));
        assert_eq!(
            nvme_poll_verdict(NvmeSanitizeState::SanitizedUnexpectedDeallocate, 1),
            Ok(true)
        );
        assert!(nvme_status_error(1, 0, "io").is_ok());
        assert!(nvme_status_error(2, 0, "io").is_ok());
        let error = nvme_status_error(3, 0, "io").expect_err("query errors must not complete");
        assert!(error.contains("cannot confirm"));
        return;
    }

    #[test]
    fn ata_initial_failed_state_allows_retry_but_frozen_and_other_aborts_fail() {
        let mut status = AtaSanitizeStatus {
            completed: false,
            in_progress: false,
            frozen: false,
            aborted: true,
            reason: 1,
            progress: None,
        };
        assert_eq!(check_ata_initial_sanitize_status(&status, 0), Ok(true));
        status.reason = 3;
        assert!(check_ata_initial_sanitize_status(&status, 0).is_err());
        status.aborted = false;
        status.frozen = true;
        assert!(check_ata_initial_sanitize_status(&status, 0).is_err());
        status.frozen = false;
        status.in_progress = true;
        assert!(check_ata_initial_sanitize_status(&status, 0).is_err());
        return;
    }

    #[test]
    fn nvme_reinit_and_overwrite_command_bits() {
        let crypto = build_nvme_reinit(StorageSanitizeMethodCryptoErase, 3600);
        assert_eq!(
            crypto.Version,
            size_of::<STORAGE_REINITIALIZE_MEDIA>() as u32
        );
        assert_eq!(crypto.Size, crypto.Version);
        assert_eq!(crypto.TimeoutInSeconds, 3600);
        assert_eq!(
            crypto.SanitizeOption._bitfield & 0x0F,
            StorageSanitizeMethodCryptoErase as u32
        );
        assert_ne!(crypto.SanitizeOption._bitfield & (1 << 4), 0);
        let block = build_nvme_reinit(StorageSanitizeMethodBlockErase, 7200);
        assert_eq!(
            block.SanitizeOption._bitfield & 0x0F,
            StorageSanitizeMethodBlockErase as u32
        );
        assert_eq!(block.TimeoutInSeconds, 7200);
        let command = build_nvme_sanitize_overwrite_command();
        let offset = std::mem::offset_of!(STORAGE_PROTOCOL_COMMAND, Command);
        assert_eq!(command.len(), offset + 64);
        assert_eq!(read_u32(&command, 0), Some(STORAGE_PROTOCOL_STRUCTURE_VERSION));
        assert_eq!(
            read_u32(&command, 4),
            Some(size_of::<STORAGE_PROTOCOL_COMMAND>() as u32)
        );
        assert_eq!(read_u32(&command, 8), Some(ProtocolTypeNvme as u32));
        assert_eq!(read_u32(&command, 24), Some(64));
        assert_eq!(
            read_u32(&command, 56),
            Some(STORAGE_PROTOCOL_SPECIFIC_NVME_ADMIN_COMMAND)
        );
        assert_eq!(command[offset], 0x84);
        assert_eq!(read_u32(&command, offset + 4), Some(0));
        assert_eq!(read_u32(&command, offset + 40), Some(0x13));
        assert_eq!(read_u32(&command, offset + 44), Some(0));
        return;
    }

    #[test]
    fn nvme_query_and_sanitize_log_parse() {
        let query = build_nvme_protocol_query(NVMeDataTypeIdentify as u32, 1, 0, 4096);
        assert_eq!(query.len(), 48 + 4096);
        assert_eq!(
            read_u32(&query, 0),
            Some(StorageAdapterProtocolSpecificProperty as u32)
        );
        assert_eq!(read_u32(&query, 4), Some(PropertyStandardQuery as u32));
        assert_eq!(read_u32(&query, 8), Some(ProtocolTypeNvme as u32));
        assert_eq!(read_u32(&query, 12), Some(NVMeDataTypeIdentify as u32));
        assert_eq!(read_u32(&query, 16), Some(1));
        assert_eq!(read_u32(&query, 20), Some(0));
        assert_eq!(read_u32(&query, 24), Some(40));
        assert_eq!(read_u32(&query, 28), Some(4096));
        let mut log = [0u8; 512];
        log[0..2].copy_from_slice(&0x8000u16.to_le_bytes());
        log[2..4].copy_from_slice(&2u16.to_le_bytes());
        log[36] = 1;
        let status = parse_nvme_sanitize_log(&log).expect("log must parse");
        assert_eq!(status.state, NvmeSanitizeState::InProgress);
        assert_eq!(status.percent, Some(50));
        assert_eq!(status.sans, 1);
        log[2..4].copy_from_slice(&1u16.to_le_bytes());
        log[0..2].copy_from_slice(&0xFFFFu16.to_le_bytes());
        let status = parse_nvme_sanitize_log(&log).expect("log must parse");
        assert_eq!(status.state, NvmeSanitizeState::Sanitized);
        assert_eq!(status.percent, None);
        log[2..4].copy_from_slice(&3u16.to_le_bytes());
        let status = parse_nvme_sanitize_log(&log).expect("log must parse");
        assert_eq!(status.state, NvmeSanitizeState::Failed);
        assert!(parse_nvme_sanitize_log(&log[..3]).is_none());
        return;
    }
}

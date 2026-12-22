use std::mem::size_of;

use windows_sys::Win32::Storage::IscsiDisc::{
    ATA_FLAGS_48BIT_COMMAND, ATA_FLAGS_DATA_IN, ATA_FLAGS_DRDY_REQUIRED,
};
use windows_sys::Win32::System::Ioctl::{
    DRIVE_LAYOUT_INFORMATION_EX, NVMeDataTypeIdentify, PARTITION_INFORMATION_EX,
    PARTITION_INFORMATION_GPT, PARTITION_STYLE_GPT, PropertyStandardQuery, ProtocolTypeNvme,
    STORAGE_PROTOCOL_COMMAND, STORAGE_PROTOCOL_SPECIFIC_NVME_ADMIN_COMMAND,
    STORAGE_PROTOCOL_STRUCTURE_VERSION, STORAGE_REINITIALIZE_MEDIA,
    StorageAdapterProtocolSpecificProperty, StorageSanitizeMethodBlockErase,
    StorageSanitizeMethodCryptoErase,
};

use super::*;
use crate::deploy::disks::{Bus, read_u32};
use crate::deploy::wipe::ata::{
    ATA_ERROR_ABORT, AtaCapabilities, AtaSanitizeStatus, ata_sanitize_reason_text,
    build_ata_identify_command, build_ata_sanitize_command, build_ata_sanitize_status_command,
    check_ata_initial_sanitize_status, parse_ata_identify, parse_ata_sanitize_status,
};
use crate::deploy::wipe::device::{
    DiskGeometry, disk_path, parse_disk_geometry, parse_length_info, parse_volume_disk_numbers,
    validate_geometry,
};
use crate::deploy::wipe::gpt::{
    ESP_PARTITION_GUID, RECOVERY_PARTITION_TYPE, parse_partition_number_by_guid,
};
use crate::deploy::wipe::nvme::{
    NvmeCapabilities, NvmeSanitizeState, build_nvme_protocol_query, build_nvme_reinit,
    build_nvme_sanitize_overwrite_command, nvme_poll_verdict, nvme_status_error,
    parse_nvme_identify, parse_nvme_sanitize_log,
};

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
    let word =
        (1u16 << 15) | (1u16 << 14) | (1u16 << 13) | (1u16 << 12) | (1u16 << 11) | (1u16 << 10);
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
    assert_eq!(choose_nvme_method(caps), Ok(NvmeMethod::SanitizeOverwrite));
    caps.sanitize_overwrite = false;
    assert_eq!(choose_nvme_method(caps), Ok(NvmeMethod::FormatCrypto));
    caps.oacs_format_nvm = false;
    let error = choose_nvme_method(caps).expect_err("must refuse");
    assert!(error.contains("reports no"), "{error}");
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
    assert!(error.contains("reports no"), "{error}");
    let mut unsupported_feature = ata_caps();
    unsupported_feature.crypto_scramble_ext = true;
    let error = choose_ata_method(unsupported_feature).expect_err("must refuse");
    assert!(error.contains("support sanitize"));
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
    let raid = secure_bus_hint(Some(Bus::Raid)).expect_err("raid refused");
    assert!(raid.contains("RAID"));
    assert_eq!(
        secure_bus_hint(Some(Bus::Unknown)),
        Ok(SecureBusHint::Detect)
    );
    assert!(secure_bus_hint(Some(Bus::Virtual)).is_err());
    assert!(secure_bus_hint(Some(Bus::Scsi)).is_err());
    assert!(secure_bus_hint(Some(Bus::Sas)).is_err());
    assert!(secure_bus_hint(Some(Bus::Other(99))).is_err());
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
            total_bytes: u64::from(sector) * 4,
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
    assert_eq!(
        parse_partition_number_by_guid(&buffer, ESP_PARTITION_GUID),
        Some(1)
    );
    assert_eq!(
        parse_partition_number_by_guid(&buffer, RECOVERY_PARTITION_TYPE),
        Some(3)
    );
    assert_eq!(
        parse_partition_number_by_guid(&buffer, (9, 9, 9, [9; 8])),
        None
    );
    buffer[0..4].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(
        parse_partition_number_by_guid(&buffer, ESP_PARTITION_GUID),
        None
    );
    let dup = [buffer.clone(), buffer.clone()].concat();
    let mut two = dup.clone();
    two.resize(header + 4 * entry_size, 0);
    let third = header + 2 * entry_size;
    two[third..third + entry_size]
        .copy_from_slice(&buffer[header + 2 * entry_size..header + 3 * entry_size]);
    two[4..8].copy_from_slice(&4u32.to_le_bytes());
    let fourth = header + 3 * entry_size;
    two[fourth..fourth + entry_size]
        .copy_from_slice(&buffer[header + 2 * entry_size..header + 3 * entry_size]);
    two[0..4].copy_from_slice(&(PARTITION_STYLE_GPT as u32).to_le_bytes());
    assert_eq!(
        parse_partition_number_by_guid(&two, RECOVERY_PARTITION_TYPE),
        None
    );
    return;
}

#[test]
fn nvme_wait_verdict_never_treats_idle_unknown_or_errors_as_complete() {
    assert_eq!(nvme_poll_verdict(NvmeSanitizeState::Idle, 1), Ok(false));
    assert_eq!(nvme_poll_verdict(NvmeSanitizeState::Idle, 2), Ok(false));
    assert!(nvme_poll_verdict(NvmeSanitizeState::Idle, 3).is_err());
    assert!(nvme_poll_verdict(NvmeSanitizeState::Unknown, 1).is_err());
    assert!(nvme_poll_verdict(NvmeSanitizeState::Failed, 1).is_err());
    assert_eq!(
        nvme_poll_verdict(NvmeSanitizeState::InProgress, 1),
        Ok(false)
    );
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
    assert_eq!(
        read_u32(&command, 0),
        Some(STORAGE_PROTOCOL_STRUCTURE_VERSION)
    );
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

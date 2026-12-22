use std::mem::size_of;

use windows_sys::Win32::System::Ioctl::{
    DRIVE_LAYOUT_INFORMATION_EX, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, PARTITION_INFORMATION_EX,
    PARTITION_INFORMATION_GPT, PARTITION_STYLE_GPT,
};

use crate::deploy::disks::{read_u16, read_u32};
use crate::deploy::wipe::device::{ioctl, open_physical_disk, win_error};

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
pub(super) const RECOVERY_PARTITION_TYPE: (u32, u16, u16, [u8; 8]) = (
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

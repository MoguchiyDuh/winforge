use std::ffi::c_void;
use std::path::Path;

use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_READ, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bus {
    Unknown,
    Scsi,
    Ata,
    Sata,
    Sas,
    Usb,
    Raid,
    Nvme,
    Virtual,
    Other(u32),
}

impl Bus {
    pub fn from_code(code: u32) -> Bus {
        return match code {
            0 => Bus::Unknown,
            1 => Bus::Scsi,
            3 => Bus::Ata,
            7 => Bus::Usb,
            8 => Bus::Raid,
            10 => Bus::Sas,
            11 => Bus::Sata,
            14..=16 => Bus::Virtual,
            17 => Bus::Nvme,
            other => Bus::Other(other),
        };
    }

    pub fn label(self) -> &'static str {
        return match self {
            Bus::Unknown => "unknown",
            Bus::Scsi => "SCSI",
            Bus::Ata => "ATA",
            Bus::Sata => "SATA",
            Bus::Sas => "SAS",
            Bus::Usb => "USB",
            Bus::Raid => "RAID",
            Bus::Nvme => "NVMe",
            Bus::Virtual => "Virtual",
            Bus::Other(_) => "other",
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    pub drive: String,
    pub label: String,
    pub filesystem: String,
    pub windows: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disk {
    pub number: u32,
    pub model: String,
    pub size_bytes: u64,
    pub bus: Bus,
    pub removable: bool,
    pub partitioned: bool,
    pub volumes: Vec<Volume>,
}

impl Disk {
    pub fn has_windows(&self) -> bool {
        return self.volumes.iter().any(|volume| volume.windows);
    }

    pub fn windows_drive(&self) -> Option<&str> {
        return self
            .volumes
            .iter()
            .find(|volume| volume.windows)
            .map(|volume| volume.drive.as_str());
    }

    pub fn data_volumes(&self) -> Vec<&Volume> {
        return self
            .volumes
            .iter()
            .filter(|volume| !volume.windows)
            .collect();
    }

    pub fn is_empty(&self) -> bool {
        return self.volumes.is_empty() && !self.partitioned;
    }

    pub fn is_candidate(&self) -> bool {
        return !self.removable && self.bus != Bus::Usb;
    }

    pub fn content_label(&self) -> String {
        if self.volumes.is_empty() {
            if self.partitioned {
                return String::from("partitioned (no mounted volume)");
            }
            return String::from("empty");
        }
        let mut parts: Vec<String> = Vec::new();
        for volume in &self.volumes {
            let kind = if volume.windows { "Windows" } else { "data" };
            let mut text = format!("{kind} {}", volume.drive);
            if !volume.label.is_empty() {
                text.push_str(&format!(" ({})", volume.label));
            }
            if !volume.filesystem.is_empty() {
                text.push_str(&format!(" {}", volume.filesystem));
            }
            parts.push(text);
        }
        return parts.join(", ");
    }
}

pub trait DiskSource {
    fn list(&self) -> Result<Vec<Disk>, String>;
}

pub struct SystemDisks;

impl DiskSource for SystemDisks {
    fn list(&self) -> Result<Vec<Disk>, String> {
        return platform::enumerate();
    }
}

pub fn obvious_disk(disks: &[Disk]) -> Option<usize> {
    let mut found: Option<usize> = None;
    for (index, disk) in disks.iter().enumerate() {
        if !disk.is_candidate() {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(index);
    }
    return found;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DescriptorInfo {
    pub model: String,
    pub bus: Bus,
    pub removable: bool,
}

pub fn parse_device_descriptor(data: &[u8]) -> Option<DescriptorInfo> {
    if data.len() < 36 {
        return None;
    }
    let declared = read_u32(data, 4)? as usize;
    if declared < 36 {
        return None;
    }
    let vendor_offset = read_u32(data, 12)? as usize;
    let product_offset = read_u32(data, 16)? as usize;
    let vendor = read_ascii_z(data, vendor_offset).unwrap_or_default();
    let product = read_ascii_z(data, product_offset).unwrap_or_default();
    let mut model = String::new();
    if !vendor.is_empty() {
        model.push_str(&vendor);
    }
    if !product.is_empty() {
        if !model.is_empty() {
            model.push(' ');
        }
        model.push_str(&product);
    }
    let bus = Bus::from_code(read_u32(data, 28)?);
    let removable = data[10] != 0;
    return Some(DescriptorInfo {
        model: model.trim().to_string(),
        bus,
        removable,
    });
}

pub fn parse_geometry_size(data: &[u8]) -> Option<u64> {
    if data.len() < 32 {
        return None;
    }
    let size = read_i64(data, 24)?;
    if size <= 0 {
        return None;
    }
    return Some(size as u64);
}

pub fn parse_drive_layout_partitioned(data: &[u8]) -> Option<bool> {
    if data.len() < 8 {
        return None;
    }
    let style = read_u32(data, 0)?;
    let count = read_u32(data, 4)?;
    return Some(matches!(style, 0 | 1) && count > 0);
}

pub fn parse_device_number(data: &[u8]) -> Option<u32> {
    if data.len() < 12 {
        return None;
    }
    return read_u32(data, 4);
}

pub fn parse_volume_disk_number(data: &[u8]) -> Option<u32> {
    if data.len() < 12 {
        return None;
    }
    let extents = read_u32(data, 0)?;
    if extents == 0 {
        return None;
    }
    return read_u32(data, 8);
}

pub(crate) fn read_u16(data: &[u8], offset: usize) -> Option<u16> {
    let slice = data.get(offset..offset + 2)?;
    let mut bytes = [0u8; 2];
    bytes.copy_from_slice(slice);
    return Some(u16::from_le_bytes(bytes));
}

pub(crate) fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    let slice = data.get(offset..offset + 4)?;
    let mut bytes = [0u8; 4];
    bytes.copy_from_slice(slice);
    return Some(u32::from_le_bytes(bytes));
}

pub(crate) fn read_i64(data: &[u8], offset: usize) -> Option<i64> {
    let slice = data.get(offset..offset + 8)?;
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(slice);
    return Some(i64::from_le_bytes(bytes));
}

fn read_ascii_z(data: &[u8], offset: usize) -> Option<String> {
    if offset == 0 || offset >= data.len() {
        return None;
    }
    let slice = &data[offset..];
    let end = slice
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(slice.len());
    let text = String::from_utf8_lossy(&slice[..end]);
    let trimmed = text.trim_matches(|ch: char| ch.is_control() || ch.is_whitespace());
    return Some(trimmed.to_string());
}

mod platform {
    use super::*;

    const FILE_SHARE_READ_WRITE: u32 = 3;
    const OPEN_EXISTING: u32 = 3;
    const IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: u32 = 458912;
    const IOCTL_DISK_GET_DRIVE_LAYOUT_EX: u32 = 458832;
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 2954240;
    const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 2953344;
    const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 5636096;
    const CM_GET_DEVICE_INTERFACE_LIST_PRESENT: u32 = 0;
    const CR_SUCCESS: u32 = 0;
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const GUID_DEVINTERFACE_DISK: Guid = Guid {
        data1: 0x53f5_6307,
        data2: 0xb6bf,
        data3: 0x11d0,
        data4: [0x94, 0xf2, 0x00, 0xa0, 0xc9, 0x1e, 0xfb, 0x8b],
    };

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileW(
            file_name: *const u16,
            desired_access: u32,
            share_mode: u32,
            security_attributes: *const c_void,
            creation_disposition: u32,
            flags_and_attributes: u32,
            template_file: HANDLE,
        ) -> HANDLE;
        fn DeviceIoControl(
            device: HANDLE,
            io_control_code: u32,
            in_buffer: *const c_void,
            in_buffer_size: u32,
            out_buffer: *mut c_void,
            out_buffer_size: u32,
            bytes_returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn GetLogicalDrives() -> u32;
        fn GetDriveTypeW(root_path_name: *const u16) -> u32;
        fn GetVolumeInformationW(
            root_path_name: *const u16,
            volume_name_buffer: *mut u16,
            volume_name_size: u32,
            volume_serial_number: *mut u32,
            maximum_component_length: *mut u32,
            file_system_flags: *mut u32,
            file_system_name_buffer: *mut u16,
            file_system_name_size: u32,
        ) -> i32;
        fn GetVolumeNameForVolumeMountPointW(
            volume_mount_point: *const u16,
            volume_name: *mut u16,
            buffer_length: u32,
        ) -> i32;
    }

    #[link(name = "cfgmgr32")]
    unsafe extern "system" {
        fn CM_Get_Device_Interface_List_SizeW(
            length: *mut u32,
            interface_class_guid: *const Guid,
            device_id: *const u16,
            flags: u32,
        ) -> u32;
        fn CM_Get_Device_Interface_ListW(
            interface_class_guid: *const Guid,
            device_id: *const u16,
            buffer: *mut u16,
            buffer_length: u32,
            flags: u32,
        ) -> u32;
    }

    fn wide(text: &str) -> Vec<u16> {
        return text.encode_utf16().chain(std::iter::once(0)).collect();
    }

    fn open_path(path: &str) -> Option<HANDLE> {
        let name = wide(path);
        for access in [GENERIC_READ, 0] {
            let handle = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    access,
                    FILE_SHARE_READ_WRITE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
                return Some(handle);
            }
        }
        return None;
    }

    fn dev_io_control(
        handle: HANDLE,
        code: u32,
        input: Option<&[u8]>,
        output: &mut [u8],
    ) -> Result<usize, u32> {
        let mut returned = 0u32;
        let (input_ptr, input_len) = match input {
            Some(buffer) => (buffer.as_ptr() as *const c_void, buffer.len() as u32),
            None => (std::ptr::null(), 0),
        };
        let ok = unsafe {
            DeviceIoControl(
                handle,
                code,
                input_ptr,
                input_len,
                output.as_mut_ptr() as *mut c_void,
                output.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            let error = unsafe { GetLastError() };
            return Err(error);
        }
        return Ok(returned as usize);
    }

    fn interface_paths() -> Result<Vec<String>, String> {
        let guid = GUID_DEVINTERFACE_DISK;
        for _ in 0..4 {
            let mut length = 0u32;
            let status = unsafe {
                CM_Get_Device_Interface_List_SizeW(
                    &mut length,
                    &guid,
                    std::ptr::null(),
                    CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
                )
            };
            if status != CR_SUCCESS {
                return Err(format!(
                    "Can't size the disk interface list: cfgmgr32 error {status}."
                ));
            }
            if length == 0 {
                return Ok(Vec::new());
            }
            let mut buffer = vec![0u16; length as usize];
            let status = unsafe {
                CM_Get_Device_Interface_ListW(
                    &guid,
                    std::ptr::null(),
                    buffer.as_mut_ptr(),
                    length,
                    CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
                )
            };
            if status != CR_SUCCESS {
                continue;
            }
            let mut paths: Vec<String> = Vec::new();
            let mut start = 0usize;
            while start < buffer.len() {
                let Some(relative) = buffer[start..].iter().position(|unit| *unit == 0) else {
                    break;
                };
                if relative == 0 {
                    break;
                }
                let text = String::from_utf16_lossy(&buffer[start..start + relative]);
                if !text.is_empty() {
                    paths.push(text);
                }
                start += relative + 1;
            }
            return Ok(paths);
        }
        return Err(String::from("Can't read the disk interface list."));
    }

    fn query_descriptor(handle: HANDLE) -> Option<DescriptorInfo> {
        let query = [0u8; 12];
        let mut buffer = vec![0u8; 2048];
        let read = dev_io_control(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&query),
            &mut buffer,
        )
        .ok()?;
        return parse_device_descriptor(&buffer[..read.min(buffer.len())]);
    }

    fn query_device_number(handle: HANDLE) -> Option<u32> {
        let mut buffer = [0u8; 12];
        let read =
            dev_io_control(handle, IOCTL_STORAGE_GET_DEVICE_NUMBER, None, &mut buffer).ok()?;
        return parse_device_number(&buffer[..read.min(buffer.len())]);
    }

    fn query_size(handle: HANDLE) -> Option<u64> {
        let mut buffer = [0u8; 64];
        let read =
            dev_io_control(handle, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, None, &mut buffer).ok()?;
        return parse_geometry_size(&buffer[..read.min(buffer.len())]);
    }

    fn query_partitioned(handle: HANDLE) -> bool {
        let mut buffer = vec![0u8; 65536];
        let Ok(read) = dev_io_control(
            handle,
            IOCTL_DISK_GET_DRIVE_LAYOUT_EX,
            None,
            &mut buffer,
        ) else {
            return false;
        };
        return parse_drive_layout_partitioned(&buffer[..read.min(buffer.len())]).unwrap_or(false);
    }

    fn query_volume_disk(handle: HANDLE) -> Option<u32> {
        let mut buffer = [0u8; 64];
        let read = dev_io_control(
            handle,
            IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            None,
            &mut buffer,
        )
        .ok()?;
        return parse_volume_disk_number(&buffer[..read.min(buffer.len())]);
    }

    fn volume_info(root: &str) -> (String, String) {
        let wide_root = wide(root);
        let mut label = [0u16; 261];
        let mut filesystem = [0u16; 64];
        let ok = unsafe {
            GetVolumeInformationW(
                wide_root.as_ptr(),
                label.as_mut_ptr(),
                label.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                filesystem.as_mut_ptr(),
                filesystem.len() as u32,
            )
        };
        if ok == 0 {
            return (String::new(), String::new());
        }
        return (utf16_trim(&label), utf16_trim(&filesystem));
    }

    pub fn volume_identity(root: &str) -> (Option<String>, Option<String>) {
        let wide_root = wide(root);
        let mut guid_buffer = [0u16; 1024];
        let guid_ok = unsafe {
            GetVolumeNameForVolumeMountPointW(
                wide_root.as_ptr(),
                guid_buffer.as_mut_ptr(),
                guid_buffer.len() as u32,
            )
        };
        let guid = if guid_ok != 0 {
            let text = utf16_trim(&guid_buffer);
            if text.is_empty() { None } else { Some(text) }
        } else {
            None
        };
        let (label, _) = volume_info(root);
        let label = if label.is_empty() { None } else { Some(label) };
        return (guid, label);
    }

    fn utf16_trim(buffer: &[u16]) -> String {
        let end = buffer
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(buffer.len());
        return String::from_utf16_lossy(&buffer[..end]).trim().to_string();
    }

    fn has_windows_install(root: &str) -> bool {
        let path = format!("{root}Windows\\System32\\config\\SYSTEM");
        return Path::new(&path).is_file();
    }

    fn attach_volumes(disks: &mut [Disk]) {
        let mask = unsafe { GetLogicalDrives() };
        if mask == 0 {
            return;
        }
        for index in 0..26u32 {
            if mask & (1 << index) == 0 {
                continue;
            }
            let letter = (b'A' + index as u8) as char;
            let root = format!("{letter}:\\");
            let wide_root = wide(&root);
            let drive_type = unsafe { GetDriveTypeW(wide_root.as_ptr()) };
            if drive_type != DRIVE_FIXED && drive_type != DRIVE_REMOVABLE {
                continue;
            }
            let device = format!("\\\\.\\{letter}:");
            let Some(handle) = open_path(&device) else {
                continue;
            };
            let disk_number = query_volume_disk(handle);
            unsafe {
                CloseHandle(handle);
            }
            let Some(disk_number) = disk_number else {
                continue;
            };
            let Some(disk) = disks.iter_mut().find(|disk| disk.number == disk_number) else {
                continue;
            };
            let (label, filesystem) = volume_info(&root);
            let windows = has_windows_install(&root);
            disk.volumes.push(Volume {
                drive: format!("{letter}:"),
                label,
                filesystem,
                windows,
            });
        }
        for disk in disks {
            disk.volumes
                .sort_by(|left, right| left.drive.cmp(&right.drive));
        }
    }

    pub fn enumerate() -> Result<Vec<Disk>, String> {
        let paths = interface_paths()?;
        let mut disks: Vec<Disk> = Vec::new();
        for path in paths {
            let Some(handle) = open_path(&path) else {
                continue;
            };
            let descriptor = query_descriptor(handle);
            let number = query_device_number(handle);
            let partitioned = query_partitioned(handle);
            let mut size = query_size(handle);
            if size.is_none()
                && let Some(number) = number
                && let Some(physical) = open_path(&format!("\\\\.\\PhysicalDrive{number}"))
            {
                size = query_size(physical);
                unsafe {
                    CloseHandle(physical);
                }
            }
            unsafe {
                CloseHandle(handle);
            }
            let Some(number) = number else {
                continue;
            };
            let Some(size) = size else {
                continue;
            };
            if disks.iter().any(|disk| disk.number == number) {
                continue;
            }
            let info = descriptor.unwrap_or(DescriptorInfo {
                model: String::new(),
                bus: Bus::Unknown,
                removable: false,
            });
            let model = if info.model.is_empty() {
                format!("Disk {number}")
            } else {
                info.model
            };
            disks.push(Disk {
                number,
                model,
                size_bytes: size,
                bus: info.bus,
                removable: info.removable,
                partitioned,
                volumes: Vec::new(),
            });
        }
        disks.sort_by_key(|disk| disk.number);
        attach_volumes(&mut disks);
        return Ok(disks);
    }
}

pub fn volume_identity(root: &str) -> (Option<String>, Option<String>) {
    return platform::volume_identity(root);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(number: u32, bus: Bus, removable: bool) -> Disk {
        return Disk {
            number,
            model: format!("Disk {number}"),
            size_bytes: 500_000_000_000,
            bus,
            removable,
            partitioned: false,
            volumes: Vec::new(),
        };
    }

    #[test]
    fn desktop_descriptor_parses_model_bus_and_removable() {
        let mut data = vec![0u8; 128];
        data[4..8].copy_from_slice(&(128u32).to_le_bytes());
        data[10] = 0;
        data[12..16].copy_from_slice(&36u32.to_le_bytes());
        data[16..20].copy_from_slice(&44u32.to_le_bytes());
        data[28..32].copy_from_slice(&17u32.to_le_bytes());
        data[36..44].copy_from_slice(b"ACME\0\0\0\0");
        data[44..52].copy_from_slice(b"FastDisk");
        let info = parse_device_descriptor(&data).expect("descriptor parses");
        assert_eq!(info.model, "ACME FastDisk");
        assert_eq!(info.bus, Bus::Nvme);
        assert!(!info.removable);
        assert_eq!(info.bus.label(), "NVMe");
    }

    #[test]
    fn descriptor_marks_usb_removable() {
        let mut data = vec![0u8; 64];
        data[4..8].copy_from_slice(&(64u32).to_le_bytes());
        data[10] = 1;
        data[16..20].copy_from_slice(&36u32.to_le_bytes());
        data[28..32].copy_from_slice(&7u32.to_le_bytes());
        data[36..44].copy_from_slice(b"Ventoy  ");
        let info = parse_device_descriptor(&data).expect("descriptor parses");
        assert!(info.removable);
        assert_eq!(info.bus, Bus::Usb);
        assert_eq!(info.model, "Ventoy");
    }

    #[test]
    fn descriptor_rejects_short_and_bad_sizes() {
        assert!(parse_device_descriptor(&[0u8; 12]).is_none());
        let mut data = vec![0u8; 64];
        data[4..8].copy_from_slice(&(10u32).to_le_bytes());
        assert!(parse_device_descriptor(&data).is_none());
    }

    #[test]
    fn geometry_and_numbers_parse() {
        let mut geometry = vec![0u8; 64];
        geometry[24..32].copy_from_slice(&(512_110_190_592i64).to_le_bytes());
        assert_eq!(parse_geometry_size(&geometry), Some(512_110_190_592));
        let mut number = [0u8; 12];
        number[4..8].copy_from_slice(&3u32.to_le_bytes());
        assert_eq!(parse_device_number(&number), Some(3));
        let mut extents = [0u8; 64];
        extents[0..4].copy_from_slice(&1u32.to_le_bytes());
        extents[8..12].copy_from_slice(&3u32.to_le_bytes());
        assert_eq!(parse_volume_disk_number(&extents), Some(3));
        extents[0..4].copy_from_slice(&0u32.to_le_bytes());
        assert!(parse_volume_disk_number(&extents).is_none());
    }

    #[test]
    fn drive_layout_partition_style_and_count_parse() {
        assert!(parse_drive_layout_partitioned(&[0u8; 4]).is_none());
        let mut raw = [0u8; 8];
        raw[0..4].copy_from_slice(&2u32.to_le_bytes());
        raw[4..8].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(parse_drive_layout_partitioned(&raw), Some(false));
        let mut mbr = [0u8; 8];
        mbr[0..4].copy_from_slice(&0u32.to_le_bytes());
        mbr[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(parse_drive_layout_partitioned(&mbr), Some(true));
        let mut gpt = [0u8; 8];
        gpt[0..4].copy_from_slice(&1u32.to_le_bytes());
        gpt[4..8].copy_from_slice(&3u32.to_le_bytes());
        assert_eq!(parse_drive_layout_partitioned(&gpt), Some(true));
        let mut raw_with_count = [0u8; 8];
        raw_with_count[0..4].copy_from_slice(&2u32.to_le_bytes());
        raw_with_count[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(parse_drive_layout_partitioned(&raw_with_count), Some(false));
        let mut empty_table = [0u8; 8];
        empty_table[4..8].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(parse_drive_layout_partitioned(&empty_table), Some(false));
        let mut other_style = [0u8; 8];
        other_style[0..4].copy_from_slice(&3u32.to_le_bytes());
        other_style[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(parse_drive_layout_partitioned(&other_style), Some(false));
    }

    #[test]
    fn partitioned_disk_without_volumes_is_not_empty() {
        let mut hidden = disk(0, Bus::Nvme, false);
        hidden.partitioned = true;
        assert!(!hidden.is_empty());
        assert_eq!(hidden.content_label(), "partitioned (no mounted volume)");
        let empty = disk(1, Bus::Nvme, false);
        assert!(empty.is_empty());
    }

    #[test]
    fn single_candidate_disk_is_obvious_and_usb_is_ignored() {
        let disks = vec![disk(0, Bus::Usb, true), disk(1, Bus::Nvme, false)];
        assert_eq!(obvious_disk(&disks), Some(1));
    }

    #[test]
    fn multiple_candidates_are_not_obvious() {
        let disks = vec![disk(0, Bus::Nvme, false), disk(1, Bus::Sata, false)];
        assert_eq!(obvious_disk(&disks), None);
        let only_usb = vec![disk(2, Bus::Usb, false)];
        assert_eq!(obvious_disk(&only_usb), None);
    }

    #[test]
    fn content_labels_describe_windows_and_data() {
        let mut first = disk(0, Bus::Nvme, false);
        first.volumes.push(Volume {
            drive: String::from("C:"),
            label: String::from("Windows"),
            filesystem: String::from("NTFS"),
            windows: true,
        });
        first.volumes.push(Volume {
            drive: String::from("D:"),
            label: String::from("Stuff"),
            filesystem: String::from("NTFS"),
            windows: false,
        });
        assert!(first.has_windows());
        assert_eq!(first.windows_drive(), Some("C:"));
        assert_eq!(first.data_volumes().len(), 1);
        assert!(first.content_label().contains("Windows C:"));
        assert!(first.content_label().contains("data D:"));
        let empty = disk(1, Bus::Sata, false);
        assert!(empty.is_empty());
        assert_eq!(empty.content_label(), "empty");
    }

    struct FakeDisks(Vec<Disk>);

    impl DiskSource for FakeDisks {
        fn list(&self) -> Result<Vec<Disk>, String> {
            return Ok(self.0.clone());
        }
    }

    #[test]
    fn disk_source_trait_feeds_fake_disks() {
        let source = FakeDisks(vec![disk(0, Bus::Sata, false)]);
        let listed = source.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].number, 0);
    }
}

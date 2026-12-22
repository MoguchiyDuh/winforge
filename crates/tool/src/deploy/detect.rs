use std::env;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use winreg::RegKey;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE};

const TPM_VERSIONS: [u32; 2] = [1, 2];
const TPM_ACPI_IDS: [&str; 7] = [
    "MSFT0101", "PNP0C31", "ATM1200", "IFX0102", "BCM0101", "BCM0102", "NSC1200",
];

#[repr(C)]
#[derive(Default)]
struct TpmDeviceInfo {
    struct_version: u32,
    tpm_version: u32,
    interface_type: u32,
    implementation_revision: u32,
}

type GetDeviceInfo = unsafe extern "system" fn(u32, *mut TpmDeviceInfo) -> u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirmwareMode {
    Uefi,
    Bios,
    Unknown,
}

impl FirmwareMode {
    pub fn is_uefi(self) -> bool {
        return self == FirmwareMode::Uefi;
    }

    pub fn label(self) -> &'static str {
        return match self {
            FirmwareMode::Uefi => "UEFI",
            FirmwareMode::Bios => "BIOS",
            FirmwareMode::Unknown => "unknown",
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Probe {
    pub minint_key: bool,
    pub winpe_key: bool,
    pub wpeutil: bool,
    pub installed_os: bool,
    pub pe_firmware_type: Option<u32>,
    pub api_firmware: Option<FirmwareMode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detection {
    pub is_winpe: bool,
    pub firmware: FirmwareMode,
}

pub fn detect_environment() -> Detection {
    return detect_winpe(&probe_system());
}

pub fn detect_winpe(probe: &Probe) -> Detection {
    let markers = probe.minint_key || probe.winpe_key || probe.wpeutil || !probe.installed_os;
    let firmware = firmware_mode(probe);
    return Detection {
        is_winpe: markers,
        firmware,
    };
}

pub fn firmware_mode(probe: &Probe) -> FirmwareMode {
    if let Some(value) = probe.pe_firmware_type {
        match value {
            1 => return FirmwareMode::Bios,
            2 => return FirmwareMode::Uefi,
            _ => {}
        }
    }
    return probe.api_firmware.unwrap_or(FirmwareMode::Unknown);
}

pub fn probe_system() -> Probe {
    let minint_key = registry_key_exists(r"SYSTEM\CurrentControlSet\Control\MiniNT")
        || registry_key_exists(r"SYSTEM\ControlSet001\Control\MiniNT");
    let winpe_key = registry_key_exists(r"SYSTEM\CurrentControlSet\Control\WinPE")
        || registry_key_exists(r"SYSTEM\ControlSet001\Control\WinPE")
        || registry_key_exists(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\WinPE");
    let wpeutil_path = wpeutil_path();
    let wpeutil = wpeutil_path.is_some();
    let installed_os = installed_os_present();
    let mut pe_firmware_type = read_pe_firmware_type();
    if pe_firmware_type.is_none()
        && let Some(path) = wpeutil_path.as_deref()
    {
        update_boot_info(path);
        pe_firmware_type = read_pe_firmware_type();
    }
    let api_firmware = firmware_type_api();
    return Probe {
        minint_key,
        winpe_key,
        wpeutil,
        installed_os,
        pe_firmware_type,
        api_firmware,
    };
}

pub fn has_tpm() -> bool {
    return tpm_present(tbs_tpm_version(), |id| {
        registry_key_exists(&format!(r"SYSTEM\CurrentControlSet\Enum\ACPI\{id}"))
    });
}

fn tpm_present(tbs_version: Option<u32>, enumerated: impl Fn(&str) -> bool) -> bool {
    return tbs_version.is_some_and(|version| TPM_VERSIONS.contains(&version))
        || TPM_ACPI_IDS.iter().any(|id| enumerated(id));
}

fn tbs_tpm_version() -> Option<u32> {
    let name = shared::wide::to_wide("tbs.dll");
    let library = unsafe {
        LoadLibraryExW(
            name.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };
    if library.is_null() {
        return None;
    }
    let symbol = unsafe { GetProcAddress(library, c"Tbsi_GetDeviceInfo".as_ptr().cast()) }?;
    let get_device_info: GetDeviceInfo = unsafe { std::mem::transmute(symbol) };
    let mut info = TpmDeviceInfo::default();
    let result = unsafe { get_device_info(size_of::<TpmDeviceInfo>() as u32, &raw mut info) };
    return (result == 0).then_some(info.tpm_version);
}

fn registry_key_exists(path: &str) -> bool {
    let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(path, KEY_QUERY_VALUE);
    return key.is_ok();
}

fn wpeutil_path() -> Option<PathBuf> {
    let root = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("SystemDrive")
                .map(PathBuf::from)
                .map(|drive| drive.join("Windows"))
        })
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let path = root.join("System32").join("wpeutil.exe");
    if path.is_file() {
        return Some(path);
    }
    return None;
}

fn update_boot_info(path: &std::path::Path) {
    let _ = Command::new(path)
        .arg("UpdateBootInfo")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .status();
}

fn installed_os_present() -> bool {
    let drive = env::var("SystemDrive").unwrap_or_default();
    if drive.eq_ignore_ascii_case("X:") {
        return false;
    }
    let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        KEY_QUERY_VALUE,
    );
    let Ok(key) = key else {
        return false;
    };
    let raw: String = key.get_value("ProductName").unwrap_or_default();
    return !raw.trim().is_empty();
}

fn read_pe_firmware_type() -> Option<u32> {
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SYSTEM\CurrentControlSet\Control", KEY_QUERY_VALUE);
    let Ok(key) = key else {
        return None;
    };
    return key.get_value::<u32, _>("PEFirmwareType").ok();
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFirmwareType(firmware_type: *mut i32) -> i32;
}

fn firmware_type_api() -> Option<FirmwareMode> {
    let mut kind = 0i32;
    let ok = unsafe { GetFirmwareType(&raw mut kind) };
    if ok == 0 {
        return None;
    }
    return match kind {
        1 => Some(FirmwareMode::Bios),
        2 => Some(FirmwareMode::Uefi),
        _ => None,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mini_nt_key_marks_winpe() {
        let probe = Probe {
            minint_key: true,
            installed_os: true,
            ..Probe::default()
        };
        assert!(detect_winpe(&probe).is_winpe);
    }

    #[test]
    fn winpe_key_marks_winpe() {
        let probe = Probe {
            winpe_key: true,
            installed_os: true,
            ..Probe::default()
        };
        assert!(detect_winpe(&probe).is_winpe);
    }

    #[test]
    fn wpeutil_marks_winpe() {
        let probe = Probe {
            wpeutil: true,
            installed_os: true,
            ..Probe::default()
        };
        assert!(detect_winpe(&probe).is_winpe);
    }

    #[test]
    fn missing_installed_os_marks_winpe() {
        let probe = Probe {
            installed_os: false,
            ..Probe::default()
        };
        assert!(detect_winpe(&probe).is_winpe);
    }

    #[test]
    fn full_windows_is_not_winpe() {
        let probe = Probe {
            installed_os: true,
            ..Probe::default()
        };
        assert!(!detect_winpe(&probe).is_winpe);
    }

    #[test]
    fn firmware_prefers_pe_firmware_type() {
        let probe = Probe {
            pe_firmware_type: Some(2),
            api_firmware: Some(FirmwareMode::Bios),
            ..Probe::default()
        };
        assert_eq!(firmware_mode(&probe), FirmwareMode::Uefi);
        let probe = Probe {
            pe_firmware_type: Some(1),
            api_firmware: Some(FirmwareMode::Uefi),
            ..Probe::default()
        };
        assert_eq!(firmware_mode(&probe), FirmwareMode::Bios);
    }

    #[test]
    fn firmware_falls_back_to_api_and_unknown() {
        let probe = Probe {
            api_firmware: Some(FirmwareMode::Uefi),
            ..Probe::default()
        };
        assert_eq!(firmware_mode(&probe), FirmwareMode::Uefi);
        let probe = Probe {
            pe_firmware_type: Some(9),
            api_firmware: Some(FirmwareMode::Uefi),
            ..Probe::default()
        };
        assert_eq!(firmware_mode(&probe), FirmwareMode::Uefi);
        let probe = Probe::default();
        assert_eq!(firmware_mode(&probe), FirmwareMode::Unknown);
        assert!(!FirmwareMode::Uefi.label().is_empty());
        assert!(!FirmwareMode::Bios.is_uefi());
        assert!(FirmwareMode::Uefi.is_uefi());
    }

    #[test]
    fn tpm_needs_a_tbs_version_or_an_enumerated_device() {
        assert!(tpm_present(Some(1), |_| false));
        assert!(tpm_present(Some(2), |_| false));
        assert!(!tpm_present(Some(0), |_| false));
        assert!(!tpm_present(None, |_| false));
        assert!(tpm_present(None, |id| id == "MSFT0101"));
        assert!(tpm_present(None, |id| id == "PNP0C31"));
        return;
    }
}

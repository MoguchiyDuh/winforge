pub const HIVE_KEY_SYSTEM: &str = r"HKLM\WF-SYS";
pub const HIVE_KEY_SOFTWARE: &str = r"HKLM\WF-SOFTWARE";
pub const HIVE_KEY_DEFAULT: &str = r"HKLM\WF-DEFAULT";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OfflineHive {
    System,
    Software,
    DefaultUser,
}

impl OfflineHive {
    pub fn mount_key(self) -> &'static str {
        return match self {
            OfflineHive::System => HIVE_KEY_SYSTEM,
            OfflineHive::Software => HIVE_KEY_SOFTWARE,
            OfflineHive::DefaultUser => HIVE_KEY_DEFAULT,
        };
    }

    pub fn relative_file(self) -> &'static str {
        return match self {
            OfflineHive::System => r"Windows\System32\config\SYSTEM",
            OfflineHive::Software => r"Windows\System32\config\SOFTWARE",
            OfflineHive::DefaultUser => r"Users\Default\NTUSER.DAT",
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfflineImage {
    root: String,
}

impl OfflineImage {
    pub fn new(root: &str) -> Result<OfflineImage, String> {
        let trimmed = root.trim_end_matches(['\\', '/']);
        if trimmed.is_empty() {
            return Err(format!("The Windows image folder path is empty: '{root}'."));
        }
        return Ok(OfflineImage {
            root: format!("{trimmed}\\"),
        });
    }

    pub fn root(&self) -> &str {
        return &self.root;
    }

    pub fn hive_file(&self, hive: OfflineHive) -> String {
        return format!("{}{}", self.root, hive.relative_file());
    }

    pub fn journal_path(&self) -> String {
        return format!("{}ProgramData\\winforge\\journal.json", self.root);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappedPath {
    pub hive: OfflineHive,
    pub key: String,
}

pub fn map_offline_path(path: &str) -> Result<MappedPath, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(String::from("The registry path is empty."));
    }
    let Some((head, rest)) = trimmed.split_once('\\') else {
        return Err(format!(
            "The registry path needs a hive prefix such as HKLM\\SOFTWARE: {path}."
        ));
    };
    let rest = rest.trim_start_matches('\\');
    return match head.to_ascii_uppercase().as_str() {
        "HKLM" => map_hklm(rest, path),
        "HKCU" => Ok(MappedPath {
            hive: OfflineHive::DefaultUser,
            key: join_key(HIVE_KEY_DEFAULT, rest),
        }),
        "HKCR" => {
            let sub = if rest.is_empty() {
                String::from("Classes")
            } else {
                format!("Classes\\{rest}")
            };
            Ok(MappedPath {
                hive: OfflineHive::Software,
                key: join_key(HIVE_KEY_SOFTWARE, &sub),
            })
        }
        "HKU" => Err(format!(
            "HKU registry paths can't be changed in an offline Windows image: {path}."
        )),
        other => Err(format!("Unknown registry hive prefix: {other}.")),
    };
}

fn map_hklm(rest: &str, original: &str) -> Result<MappedPath, String> {
    let Some((sub, tail)) = rest.split_once('\\') else {
        return match rest.to_ascii_uppercase().as_str() {
            "SYSTEM" => Ok(MappedPath {
                hive: OfflineHive::System,
                key: HIVE_KEY_SYSTEM.to_owned(),
            }),
            "SOFTWARE" => Ok(MappedPath {
                hive: OfflineHive::Software,
                key: HIVE_KEY_SOFTWARE.to_owned(),
            }),
            _ => Err(format!(
                "This registry path can't be changed in an offline image (expected HKLM\\SYSTEM or HKLM\\SOFTWARE): {original}."
            )),
        };
    };
    return match sub.to_ascii_uppercase().as_str() {
        "SYSTEM" => Ok(MappedPath {
            hive: OfflineHive::System,
            key: join_key(HIVE_KEY_SYSTEM, &map_system_tail(tail)),
        }),
        "SOFTWARE" => Ok(MappedPath {
            hive: OfflineHive::Software,
            key: join_key(HIVE_KEY_SOFTWARE, tail),
        }),
        _ => Err(format!(
            "This registry path can't be changed in an offline image (expected HKLM\\SYSTEM or HKLM\\SOFTWARE): {original}."
        )),
    };
}

fn map_system_tail(tail: &str) -> String {
    if tail.eq_ignore_ascii_case("CurrentControlSet") {
        return String::from("ControlSet001");
    }
    if let Some(rest) = strip_prefix_ci(tail, "CurrentControlSet\\") {
        return format!("ControlSet001\\{rest}");
    }
    return tail.to_owned();
}

fn strip_prefix_ci<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let head = value.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        return value.get(prefix.len()..);
    }
    return None;
}

fn join_key(root: &str, tail: &str) -> String {
    let tail = tail.trim_start_matches('\\');
    if tail.is_empty() {
        return root.to_owned();
    }
    return format!("{root}\\{tail}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_image_normalizes_root_and_paths() {
        let image = OfflineImage::new(r"W:\").unwrap();
        assert_eq!(image.root(), r"W:\");
        assert_eq!(
            image.hive_file(OfflineHive::System),
            r"W:\Windows\System32\config\SYSTEM"
        );
        assert_eq!(
            image.hive_file(OfflineHive::Software),
            r"W:\Windows\System32\config\SOFTWARE"
        );
        assert_eq!(
            image.hive_file(OfflineHive::DefaultUser),
            r"W:\Users\Default\NTUSER.DAT"
        );
        assert_eq!(
            image.journal_path(),
            r"W:\ProgramData\winforge\journal.json"
        );
        assert_eq!(OfflineImage::new("W:").unwrap().root(), r"W:\");
        assert_eq!(OfflineImage::new(r"W:/").unwrap().root(), r"W:\");
        assert_eq!(
            OfflineImage::new(r"C:\mount\offline\\").unwrap().root(),
            r"C:\mount\offline\"
        );
        assert_eq!(
            OfflineImage::new(r"C:\mount\offline")
                .unwrap()
                .hive_file(OfflineHive::System),
            r"C:\mount\offline\Windows\System32\config\SYSTEM"
        );
        assert!(OfflineImage::new("").is_err());
        assert!(OfflineImage::new(r"\\").is_err());
    }

    #[test]
    fn hives_have_distinct_mount_keys() {
        assert_eq!(OfflineHive::System.mount_key(), r"HKLM\WF-SYS");
        assert_eq!(OfflineHive::Software.mount_key(), r"HKLM\WF-SOFTWARE");
        assert_eq!(OfflineHive::DefaultUser.mount_key(), r"HKLM\WF-DEFAULT");
    }

    #[test]
    fn system_currentcontrolset_maps_to_controlset001() {
        let mapped =
            map_offline_path(r"HKLM\SYSTEM\CurrentControlSet\Services\WinDefend\Start").unwrap();
        assert_eq!(mapped.hive, OfflineHive::System);
        assert_eq!(
            mapped.key,
            r"HKLM\WF-SYS\ControlSet001\Services\WinDefend\Start"
        );
        let mapped = map_offline_path(r"HKLM\SYSTEM\CurrentControlSet").unwrap();
        assert_eq!(mapped.key, r"HKLM\WF-SYS\ControlSet001");
        let mapped = map_offline_path(r"HKLM\SYSTEM\currentcontrolset\Control\SafeBoot").unwrap();
        assert_eq!(mapped.key, r"HKLM\WF-SYS\ControlSet001\Control\SafeBoot");
        let mapped = map_offline_path(r"HKLM\SYSTEM\ControlSet001\Services\WdFilter").unwrap();
        assert_eq!(mapped.key, r"HKLM\WF-SYS\ControlSet001\Services\WdFilter");
        let mapped = map_offline_path(r"HKLM\SYSTEM\CurrentControlSetExtra\Foo").unwrap();
        assert_eq!(mapped.key, r"HKLM\WF-SYS\CurrentControlSetExtra\Foo");
        let mapped = map_offline_path(r"HKLM\SYSTEM\Select").unwrap();
        assert_eq!(mapped.key, r"HKLM\WF-SYS\Select");
        let mapped = map_offline_path(r"hklm\system\CurrentControlSet\Services\Sense").unwrap();
        assert_eq!(mapped.key, r"HKLM\WF-SYS\ControlSet001\Services\Sense");
        assert_eq!(
            map_offline_path(r"HKLM\SYSTEM").unwrap().key,
            r"HKLM\WF-SYS"
        );
        assert_eq!(
            map_offline_path(r"HKLM\SYSTEM\").unwrap().key,
            r"HKLM\WF-SYS"
        );
    }

    #[test]
    fn software_hive_maps_under_wf_software() {
        let mapped =
            map_offline_path(r"HKLM\SOFTWARE\Microsoft\Windows Defender\Features\TamperProtection")
                .unwrap();
        assert_eq!(mapped.hive, OfflineHive::Software);
        assert_eq!(
            mapped.key,
            r"HKLM\WF-SOFTWARE\Microsoft\Windows Defender\Features\TamperProtection"
        );
        let mapped = map_offline_path(r"HKLM\SOFTWARE\Classes\CLSID").unwrap();
        assert_eq!(mapped.key, r"HKLM\WF-SOFTWARE\Classes\CLSID");
        assert_eq!(
            map_offline_path(r"HKLM\SOFTWARE").unwrap().key,
            r"HKLM\WF-SOFTWARE"
        );
        assert_eq!(
            map_offline_path(r"HKLM\SOFTWARE\").unwrap().key,
            r"HKLM\WF-SOFTWARE"
        );
    }

    #[test]
    fn hkcu_maps_to_default_user_hive() {
        let mapped =
            map_offline_path(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer").unwrap();
        assert_eq!(mapped.hive, OfflineHive::DefaultUser);
        assert_eq!(
            mapped.key,
            r"HKLM\WF-DEFAULT\Software\Microsoft\Windows\CurrentVersion\Explorer"
        );
        let mapped = map_offline_path(r"hkcu\Control Panel\Desktop").unwrap();
        assert_eq!(mapped.key, r"HKLM\WF-DEFAULT\Control Panel\Desktop");
    }

    #[test]
    fn hkcr_maps_to_software_classes() {
        let mapped = map_offline_path(r"HKCR\SystemFileAssociations\.txt").unwrap();
        assert_eq!(mapped.hive, OfflineHive::Software);
        assert_eq!(
            mapped.key,
            r"HKLM\WF-SOFTWARE\Classes\SystemFileAssociations\.txt"
        );
        let mapped = map_offline_path(r"hkcr\Directory\Background\shell").unwrap();
        assert_eq!(
            mapped.key,
            r"HKLM\WF-SOFTWARE\Classes\Directory\Background\shell"
        );
        let mapped = map_offline_path(r"HKCR\").unwrap();
        assert_eq!(mapped.key, r"HKLM\WF-SOFTWARE\Classes");
    }

    #[test]
    fn unsupported_or_malformed_paths_are_rejected() {
        assert!(map_offline_path("").is_err());
        assert!(map_offline_path("   ").is_err());
        assert!(map_offline_path("HKLM").is_err());
        assert!(map_offline_path(r"HKLM\HARDWARE\DESCRIPTION").is_err());
        assert!(map_offline_path(r"HKLM\SYSTEM32\Foo").is_err());
        assert!(map_offline_path(r"HKU\S-1-5-18\Software\X").is_err());
        assert!(map_offline_path(r"HKCC\System").is_err());
        assert!(map_offline_path(r"HKXX\Foo").is_err());
    }
}

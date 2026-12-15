#![allow(dead_code, unused_imports)]

mod scripts;
mod xml;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogonCommand {
    pub description: String,
    pub command_line: String,
}

impl LogonCommand {
    pub fn new(description: &str, command_line: &str) -> LogonCommand {
        return LogonCommand {
            description: description.to_owned(),
            command_line: command_line.to_owned(),
        };
    }
}

pub use scripts::{setup_complete_cmd, user_logon_commands};
pub use xml::{autounattend_xml, first_logon_commands_xml, generic_key};

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        return list.iter().map(|item| (*item).to_owned()).collect();
    }

    #[test]
    fn generic_key_maps_standard_editions() {
        assert_eq!(
            generic_key("Pro"),
            Some("W269N-WFGWX-YVC9B-4J6C9-T83GX")
        );
        assert_eq!(
            generic_key("  windows 11  PROFESSIONAL "),
            Some("W269N-WFGWX-YVC9B-4J6C9-T83GX")
        );
        assert_eq!(
            generic_key("Windows 11 Home"),
            Some("TX9XD-98N7V-6WMQ6-BX7FG-H8Q99")
        );
        assert_eq!(
            generic_key("Enterprise LTSC 2024"),
            Some("M7XTQ-FN8P6-TTKYV-9D4CC-J462D")
        );
        assert_eq!(
            generic_key("Windows 11 Enterprise N LTSC 2024"),
            Some("92NFX-8DJQP-P6BBQ-THF9C-7CG2H")
        );
        assert_eq!(
            generic_key("IoT Enterprise LTSC 2024"),
            Some("KBN8V-HFGQ4-MGXVD-347P6-PDQGT")
        );
        assert_eq!(generic_key("Pro N"), Some("MH37W-N47XK-V7XM9-C7227-GCQG9"));
        assert_eq!(
            generic_key("Pro for Workstations"),
            Some("NRG8B-VKK3Q-CXVCJ-9G2XF-6Q84J")
        );
        assert_eq!(
            generic_key("Education"),
            Some("NW6C2-QMPVW-D7KKK-3GKT6-VCFB2")
        );
        assert_eq!(
            generic_key("Enterprise G N"),
            Some("44RPN-FTY23-9VTTB-MP9BX-T84FV")
        );
        assert_eq!(generic_key("Nonsense Edition"), None);
        return;
    }

    #[test]
    fn autounattend_contains_account_oobe_key_labconfig_and_launcher() {
        let commands = user_logon_commands(
            &ids(&["folder-type-discovery"]),
            &ids(&["Microsoft.PowerShell"]),
            r"C:\ProgramData\winforge\winforge.exe",
        );
        let key = generic_key("Pro").expect("pro key");
        let xml = autounattend_xml(
            "Alice",
            "pw",
            Some(key),
            false,
            true,
            Some(r"D:\winforge.exe --winpe"),
            &commands,
        );
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>"));
        assert!(xml.contains("<unattend xmlns=\"urn:schemas-microsoft-com:unattend\">"));
        assert!(xml.contains("<settings pass=\"windowsPE\">"));
        assert!(xml.contains(
            "<component name=\"Microsoft-Windows-Setup\" processorArchitecture=\"amd64\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\""
        ));
        assert!(xml.contains("<UserData>"));
        assert!(xml.contains("<AcceptEula>true</AcceptEula>"));
        assert!(xml.contains("<Key>W269N-WFGWX-YVC9B-4J6C9-T83GX</Key>"));
        assert!(xml.contains("<WillShowUI>Never</WillShowUI>"));
        assert!(xml.contains("<RunSynchronous>"));
        assert!(xml.contains("<RunSynchronousCommand wcm:action=\"add\">"));
        for flag in [
            "BypassTPMCheck",
            "BypassSecureBootCheck",
            "BypassRAMCheck",
            "BypassStorageCheck",
            "BypassCPUCheck",
        ] {
            let expected = format!(
                "<Path>reg add &quot;HKLM\\SYSTEM\\Setup\\LabConfig&quot; /v {flag} /t REG_DWORD /d 1 /f</Path>"
            );
            assert!(xml.contains(&expected), "missing {flag} in {xml}");
        }
        assert!(xml.contains("<Path>D:\\winforge.exe --winpe</Path>"));
        assert!(xml.contains("<Order>6</Order>"));
        assert!(xml.contains("<settings pass=\"specialize\">"));
        assert!(xml.contains(
            "<component name=\"Microsoft-Windows-Shell-Setup\" processorArchitecture=\"amd64\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\""
        ));
        assert!(xml.contains("<ProductKey>W269N-WFGWX-YVC9B-4J6C9-T83GX</ProductKey>"));
        assert!(xml.contains("<settings pass=\"oobeSystem\">"));
        assert!(xml.contains("<HideOnlineAccountScreens>true</HideOnlineAccountScreens>"));
        assert!(xml.contains("<HideEULAPage>true</HideEULAPage>"));
        assert!(xml.contains("<HideLocalAccountScreen>true</HideLocalAccountScreen>"));
        assert!(xml.contains("<HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>"));
        assert!(xml.contains("<HideOEMRegistrationScreen>true</HideOEMRegistrationScreen>"));
        assert!(xml.contains("<ProtectYourPC>3</ProtectYourPC>"));
        assert!(xml.contains("<UserAccounts>"));
        assert!(xml.contains("<LocalAccounts>"));
        assert!(xml.contains("<LocalAccount wcm:action=\"add\">"));
        assert!(xml.contains("<Name>Alice</Name>"));
        assert!(xml.contains("<Group>Administrators</Group>"));
        assert!(xml.contains("<Value>cAB3AFAAYQBzAHMAdwBvAHIAZAA=</Value>"));
        assert!(xml.contains("<PlainText>false</PlainText>"));
        assert!(!xml.contains("<AutoLogon>"));
        assert!(!xml.contains("NoLocalPasswordResetQuestions"));
        assert!(xml.contains("<FirstLogonCommands>"));
        assert!(xml.contains("<Order>1</Order>"));
        assert!(xml.contains("<Order>2</Order>"));
        assert!(xml.contains(
            "cmd /c winget install --exact --id Microsoft.PowerShell --silent --accept-source-agreements --disable-interactivity --accept-package-agreements"
        ));
        assert!(xml.contains(
            "&quot;C:\\ProgramData\\winforge\\winforge.exe&quot; --select folder-type-discovery --apply --yes"
        ));
        return;
    }

    #[test]
    fn autologon_and_product_key_override_are_emitted() {
        let key = "AAAAA-BBBBB-CCCCC-DDDDD-EEEEE";
        let commands = user_logon_commands(&ids(&["tweak-a", "tweak-b"]), &[], "winforge.exe");
        let xml = autounattend_xml(
            "Bob & <Co>",
            "p&ss",
            Some(key),
            true,
            false,
            None,
            &commands,
        );
        assert!(!xml.contains("<RunSynchronous>"));
        assert!(!xml.contains("LabConfig"));
        assert!(xml.contains("<UserData>"));
        assert!(xml.contains(&format!("<Key>{key}</Key>")));
        assert!(xml.contains(&format!("<ProductKey>{key}</ProductKey>")));
        assert!(!xml.contains("W269N-WFGWX-YVC9B-4J6C9-T83GX"));
        assert!(xml.contains("<AutoLogon>"));
        assert!(xml.contains("<Enabled>true</Enabled>"));
        assert!(xml.contains("<LogonCount>1</LogonCount>"));
        assert!(xml.contains("<Username>Bob &amp; &lt;Co&gt;</Username>"));
        assert!(xml.contains("<Name>Bob &amp; &lt;Co&gt;</Name>"));
        assert!(
            xml.contains("reg add &quot;HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon&quot; /v AutoLogonCount /t REG_DWORD /d 0 /f")
        );
        let cleanup = xml.find("AutoLogonCount").expect("cleanup");
        let tweak = xml.find("tweak-a").expect("tweak command");
        assert!(cleanup < tweak);
        let first = xml.find("<Order>1</Order>").expect("order 1");
        let second = xml.find("<Order>2</Order>").expect("order 2");
        assert!(first < second);
        assert!(xml.contains(
            "&quot;winforge.exe&quot; --select tweak-a tweak-b --apply --yes"
        ));
        return;
    }

    #[test]
    fn minimal_autounattend_omits_optional_blocks() {
        let xml = autounattend_xml("user", "pass", None, false, false, None, &[]);
        assert!(!xml.contains("<ProductKey>"));
        assert!(!xml.contains("<settings pass=\"specialize\">"));
        assert!(!xml.contains("<RunSynchronous>"));
        assert!(!xml.contains("<AutoLogon>"));
        assert!(!xml.contains("<FirstLogonCommands>"));
        assert!(xml.contains("<settings pass=\"windowsPE\">"));
        assert!(xml.contains("<settings pass=\"oobeSystem\">"));
        assert!(xml.contains("<LocalAccount wcm:action=\"add\">"));
        let encoded = xml
            .split("<Value>")
            .nth(1)
            .and_then(|text| text.split("</Value>").next())
            .expect("password value");
        assert_eq!(encoded, "cABhAHMAcwBQAGEAcwBzAHcAbwByAGQA");
        return;
    }

    #[test]
    fn first_logon_commands_xml_lists_user_tweaks_and_apps() {
        let commands = user_logon_commands(
            &ids(&["context-menu-git-sharex", "explorer-3d-objects"]),
            &ids(&["Microsoft.PowerShell", "9NBLGGH516XP"]),
            r"C:\ProgramData\winforge\winforge.exe",
        );
        assert_eq!(commands.len(), 3);
        let xml = first_logon_commands_xml(&commands);
        assert!(xml.contains("<FirstLogonCommands>"));
        assert!(xml.contains("<SynchronousCommand wcm:action=\"add\">"));
        assert!(xml.contains("<Order>1</Order>"));
        assert!(xml.contains("<Order>2</Order>"));
        assert!(xml.contains("<Order>3</Order>"));
        assert!(xml.contains("Install Microsoft.PowerShell"));
        assert!(xml.contains("Install 9NBLGGH516XP"));
        assert!(xml.contains("Apply user-stage tweaks"));
        assert!(xml.contains(
            "cmd /c winget install --exact --id Microsoft.PowerShell --silent --accept-source-agreements --disable-interactivity --accept-package-agreements"
        ));
        assert!(xml.contains(
            "&quot;C:\\ProgramData\\winforge\\winforge.exe&quot; --select context-menu-git-sharex explorer-3d-objects --apply --yes"
        ));
        assert_eq!(first_logon_commands_xml(&[]), String::new());
        return;
    }

    #[test]
    fn setup_complete_copies_runs_firstboot_and_scrubs_answer_file() {
        let script = setup_complete_cmd(
            &ids(&["nagle-off", "power-plan-balanced"]),
            r"E:\winforge\winforge.exe",
            r"C:\ProgramData\winforge\winforge.exe",
        );
        assert!(script.starts_with("@echo off\r\n") || script.starts_with("@echo off\n"));
        assert!(script.contains("set \"WINFORGE_SRC=E:\\winforge\\winforge.exe\""));
        assert!(script.contains("set \"WINFORGE_DST=C:\\ProgramData\\winforge\\winforge.exe\""));
        assert!(script.contains("mkdir \"%%~dpI\""));
        assert!(script.contains(
            "copy /y \"%WINFORGE_SRC%\" \"%WINFORGE_DST%\" >nul"
        ));
        assert!(script.contains(
            "\"%WINFORGE_DST%\" --select nagle-off power-plan-balanced --apply --yes"
        ));
        assert!(script.contains("del /f /q \"%SystemRoot%\\Panther\\unattend.xml\""));
        assert!(script.contains("del /f /q \"%SystemRoot%\\Panther\\AutoUnattend.xml\""));
        assert!(script.contains("del /f /q \"%SystemRoot%\\Panther\\Unattend\\unattend.xml\""));
        assert!(!script.to_ascii_lowercase().contains("shutdown"));

        let empty = setup_complete_cmd(&[], r"E:\winforge.exe", r"C:\ProgramData\winforge\winforge.exe");
        assert!(!empty.contains("--select"));
        assert!(empty.contains("copy /y"));
        assert!(empty.contains("del /f /q \"%SystemRoot%\\Panther\\unattend.xml\""));
        return;
    }
}

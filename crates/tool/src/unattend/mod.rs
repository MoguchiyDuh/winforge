mod answer;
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

pub(crate) use answer::base64;
pub use answer::{DeployAnswer, deploy_answer, setup_answer};
pub use scripts::{
    BOOT_WINDOWS_NEXT_ARGS, FIRSTBOOT_SCRIPT_RELATIVE, FORGET_AUTOLOGON_FLAG,
    firstboot_logon_command, firstboot_script,
};
pub use xml::{Element, document};

#[cfg(test)]
mod tests {
    use super::answer::{Answer, Pass};
    use super::xml::escape;
    use super::*;

    fn utf16le(text: &str) -> Vec<u8> {
        return text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    }

    #[test]
    fn auto_logon_keeps_non_ascii_names_and_needs_first_logon_commands() {
        let answer = |first_logon: &[LogonCommand]| {
            return deploy_answer(&DeployAnswer {
                username: "Кирилл & Zoë",
                password: "пароль",
                computer_name: None,
                timezone: None,
                input_locale: None,
                locale: None,
                device_encryption: true,
                first_logon,
            });
        };
        let xml = answer(&[firstboot_logon_command()]);
        assert!(xml.contains("<Username>Кирилл &amp; Zoë</Username>"));
        assert!(!xml.contains("пароль"));
        assert!(!answer(&[]).contains("<AutoLogon>"));
        return;
    }

    fn ids(list: &[&str]) -> Vec<String> {
        return list.iter().map(|item| (*item).to_owned()).collect();
    }

    #[test]
    fn setup_answer_emits_winpe_setup_labconfig_launcher_and_account() {
        let xml = setup_answer("Alice", "pw", r"D:\winforge.exe --winpe");
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n"));
        assert!(xml.contains("<unattend xmlns=\"urn:schemas-microsoft-com:unattend\">"));
        assert!(xml.contains("<settings pass=\"windowsPE\">"));
        assert!(xml.contains(
            "<component name=\"Microsoft-Windows-Setup\" processorArchitecture=\"amd64\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">"
        ));
        assert!(xml.contains("<AcceptEula>true</AcceptEula>"));
        assert!(xml.contains("<RunSynchronous>"));
        assert!(xml.contains("<RunSynchronousCommand wcm:action=\"add\">"));
        for (order, flag) in [
            "BypassTPMCheck",
            "BypassSecureBootCheck",
            "BypassRAMCheck",
            "BypassStorageCheck",
            "BypassCPUCheck",
        ]
        .iter()
        .enumerate()
        {
            let expected = format!(
                "<Order>{}</Order>\n          <Path>reg add &quot;HKLM\\SYSTEM\\Setup\\LabConfig&quot; /v {flag} /t REG_DWORD /d 1 /f</Path>",
                order + 1
            );
            assert!(xml.contains(&expected), "missing {flag} in {xml}");
        }
        assert!(xml.contains(
            "<Order>6</Order>\n          <Path>D:\\winforge.exe --winpe</Path>\n          <Description>Launch winforge</Description>"
        ));
        assert!(!xml.contains("<ProductKey>"));
        assert!(!xml.contains("<settings pass=\"specialize\">"));
        assert!(xml.contains("<settings pass=\"oobeSystem\">"));
        assert!(xml.contains("<component name=\"Microsoft-Windows-Shell-Setup\""));
        assert!(xml.contains("<HideEULAPage>true</HideEULAPage>"));
        assert!(xml.contains("<HideOEMRegistrationScreen>true</HideOEMRegistrationScreen>"));
        assert!(xml.contains("<HideOnlineAccountScreens>true</HideOnlineAccountScreens>"));
        assert!(xml.contains("<HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>"));
        assert!(xml.contains("<ProtectYourPC>3</ProtectYourPC>"));
        assert!(!xml.contains("HideLocalAccountScreen"));
        assert!(xml.contains("<Name>Alice</Name>"));
        assert!(xml.contains("<DisplayName>Alice</DisplayName>"));
        assert!(xml.contains("<Group>Administrators</Group>"));
        assert!(xml.contains("<Value>cAB3AFAAYQBzAHMAdwBvAHIAZAA=</Value>"));
        assert!(xml.contains("<PlainText>false</PlainText>"));
        assert!(!xml.contains("<FirstLogonCommands>"));
        assert!(!xml.contains("<AutoLogon>"));
        assert!(!xml.contains("NoLocalPasswordResetQuestions"));
        return;
    }

    #[test]
    fn deploy_answer_renders_exact_minimal_specialize_and_oobe() {
        let xml = deploy_answer(&DeployAnswer {
            username: "Alice",
            password: "pw",
            computer_name: Some("PC-01"),
            timezone: Some("UTC"),
            input_locale: None,
            locale: None,
            device_encryption: true,
            first_logon: &[],
        });
        let expected = format!(
            "{}\
<unattend xmlns=\"urn:schemas-microsoft-com:unattend\">
  <settings pass=\"specialize\">
    <component name=\"Microsoft-Windows-Shell-Setup\" processorArchitecture=\"amd64\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">
      <ComputerName>PC-01</ComputerName>
      <TimeZone>UTC</TimeZone>
    </component>
    <component name=\"Microsoft-Windows-Deployment\" processorArchitecture=\"amd64\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">
      <RunSynchronous>
        <RunSynchronousCommand wcm:action=\"add\">
          <Order>1</Order>
          <Path>cmd.exe /c &quot;bcdedit /set {{fwbootmgr}} bootsequence {{bootmgr}} &amp; exit /b 0&quot;</Path>
          <Description>Start Windows after the next restart</Description>
        </RunSynchronousCommand>
      </RunSynchronous>
    </component>
  </settings>
  <settings pass=\"oobeSystem\">
    <component name=\"Microsoft-Windows-Shell-Setup\" processorArchitecture=\"amd64\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">
      <OOBE>
        <HideEULAPage>true</HideEULAPage>
        <HideOEMRegistrationScreen>true</HideOEMRegistrationScreen>
        <HideOnlineAccountScreens>true</HideOnlineAccountScreens>
        <HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>
        <ProtectYourPC>3</ProtectYourPC>
      </OOBE>
      <UserAccounts>
        <LocalAccounts>
          <LocalAccount wcm:action=\"add\">
            <Name>Alice</Name>
            <DisplayName>Alice</DisplayName>
            <Group>Administrators</Group>
            <Password>
              <Value>cAB3AFAAYQBzAHMAdwBvAHIAZAA=</Value>
              <PlainText>false</PlainText>
            </Password>
          </LocalAccount>
        </LocalAccounts>
      </UserAccounts>
    </component>
  </settings>
</unattend>
",
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n"
        );
        assert_eq!(xml, expected);
        assert!(!xml.contains("windowsPE"));
        assert!(!xml.contains("BypassTPMCheck"));
        assert!(!xml.contains("<ProductKey>"));
        assert!(!xml.contains("UILanguage"));
        assert!(!xml.contains("HideLocalAccountScreen"));
        return;
    }

    #[test]
    fn deploy_answer_adds_international_and_firstlogon() {
        let commands = vec![firstboot_logon_command()];
        let xml = deploy_answer(&DeployAnswer {
            username: "Bob & <Co> \"x\" 'y'",
            password: "p&ss",
            computer_name: None,
            timezone: Some("Pacific Standard Time"),
            input_locale: Some("0409:00000409"),
            locale: Some("en-US"),
            device_encryption: true,
            first_logon: &commands,
        });
        assert!(!xml.contains("windowsPE"));
        let specialize_start = xml
            .find("<settings pass=\"specialize\">")
            .expect("specialize");
        let specialize_tail = &xml[specialize_start..];
        let specialize_end = specialize_tail
            .find("  </settings>")
            .expect("specialize close");
        let specialize = &specialize_tail[..specialize_end];
        assert!(!specialize.contains("<ProductKey>"));
        assert!(specialize.contains("<TimeZone>Pacific Standard Time</TimeZone>"));
        assert!(!specialize.contains("<ComputerName>"));
        assert!(specialize.contains("<component name=\"Microsoft-Windows-International-Core\""));
        assert!(specialize.contains("<InputLocale>0409:00000409</InputLocale>"));
        assert!(specialize.contains("<SystemLocale>en-US</SystemLocale>"));
        assert!(specialize.contains("<UserLocale>en-US</UserLocale>"));
        assert!(!specialize.contains("UILanguage"));
        let oobe_start = xml.find("<settings pass=\"oobeSystem\">").expect("oobe");
        let oobe = &xml[oobe_start..];
        let intl = oobe
            .find("<component name=\"Microsoft-Windows-International-Core\"")
            .expect("oobe intl");
        let shell = oobe
            .find("<component name=\"Microsoft-Windows-Shell-Setup\"")
            .expect("oobe shell");
        assert!(intl < shell);
        assert!(oobe.contains("<Name>Bob &amp; &lt;Co&gt; &quot;x&quot; &apos;y&apos;</Name>"));
        assert!(oobe.contains(
            "<DisplayName>Bob &amp; &lt;Co&gt; &quot;x&quot; &apos;y&apos;</DisplayName>"
        ));
        assert!(oobe.contains(&format!(
            "<AutoLogon>\n        <Username>Bob &amp; &lt;Co&gt; &quot;x&quot; &apos;y&apos;</Username>\n        <Enabled>true</Enabled>\n        <LogonCount>1</LogonCount>\n        <Password>\n          <Value>{}</Value>\n          <PlainText>false</PlainText>",
            super::base64(&utf16le("p&ssPassword"))
        )));
        assert!(!specialize.contains("<AutoLogon>"));
        assert!(oobe.contains("<FirstLogonCommands>"));
        assert!(oobe.contains("<SynchronousCommand wcm:action=\"add\">"));
        assert!(oobe.contains("<Order>1</Order>"));
        assert!(oobe.contains(
            "<CommandLine>cmd.exe /c &quot;%SystemRoot%\\Setup\\Scripts\\winforge-firstboot.cmd&quot;</CommandLine>"
        ));
        assert!(!oobe.contains("UILanguage"));
        return;
    }

    #[test]
    fn deploy_answer_escapes_command_text() {
        let commands = vec![LogonCommand::new("Run <a & b>", "tool \"x\" 'y' & z")];
        let xml = deploy_answer(&DeployAnswer {
            username: "user",
            password: "pw",
            computer_name: None,
            timezone: None,
            input_locale: None,
            locale: None,
            device_encryption: true,
            first_logon: &commands,
        });
        assert!(!xml.contains("<ProductKey>"));
        assert!(!xml.contains("Microsoft-Windows-International-Core"));
        assert!(xml.contains("<Description>Run &lt;a &amp; b&gt;</Description>"));
        assert!(
            xml.contains("<CommandLine>tool &quot;x&quot; &apos;y&apos; &amp; z</CommandLine>")
        );
        return;
    }

    #[test]
    fn answer_add_merges_elements_into_one_component_and_orders_passes() {
        let mut answer = Answer::new();
        answer.add(
            Pass::OobeSystem,
            "Microsoft-Windows-Shell-Setup",
            Element::leaf("A", "1"),
        );
        answer.add(
            Pass::WindowsPe,
            "Microsoft-Windows-Setup",
            Element::leaf("W", "1"),
        );
        answer.add(
            Pass::Specialize,
            "Microsoft-Windows-Shell-Setup",
            Element::leaf("B", "2"),
        );
        answer.add(
            Pass::OobeSystem,
            "Microsoft-Windows-Shell-Setup",
            Element::leaf("C", "3"),
        );
        let xml = answer.render();
        assert_eq!(
            xml.matches("<component name=\"Microsoft-Windows-Shell-Setup\"")
                .count(),
            2
        );
        assert_eq!(
            xml.matches("<component name=\"Microsoft-Windows-Shell-Setup\"")
                .count(),
            2
        );
        let oobe = xml.find("pass=\"oobeSystem\"").expect("oobe");
        let oobe_block = &xml[oobe..];
        let a = oobe_block.find("<A>1</A>").expect("A");
        let c = oobe_block.find("<C>3</C>").expect("C");
        assert!(a < c);
        let winpe = xml.find("pass=\"windowsPE\"").expect("windowsPE");
        let specialize = xml.find("pass=\"specialize\"").expect("specialize");
        let oobe = xml.find("pass=\"oobeSystem\"").expect("oobeSystem");
        assert!(winpe < specialize && specialize < oobe);
        return;
    }

    #[test]
    fn element_serializer_emits_self_closing_and_escapes_attrs() {
        let root = Element::new("root")
            .attr("a", "<\"'>")
            .child(Element::leaf("leaf", "x & <y>"))
            .child(Element::new("empty"));
        let xml = document(&root);
        assert_eq!(
            xml,
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<root a=\"&lt;&quot;&apos;&gt;\">\n  <leaf>x &amp; &lt;y&gt;</leaf>\n  <empty />\n</root>\n"
        );
        assert_eq!(escape("<&>\"'"), "&lt;&amp;&gt;&quot;&apos;");
        return;
    }

    #[test]
    fn firstboot_script_runs_setup_then_tweaks_then_scrubs_answer_file() {
        let script = firstboot_script(
            &[String::from("echo setup line")],
            &ids(&["nagle-off", "folder-type-discovery"]),
            r"C:\ProgramData\winforge\winforge.exe",
        );
        assert!(script.starts_with("@echo off\r\n"));
        assert!(script.contains("set \"WINFORGE_EXE=C:\\ProgramData\\winforge\\winforge.exe\""));
        assert!(script.contains("set \"WINFORGE_LOG=%WINFORGE_LOG_DIR%\\winforge.log\""));
        assert!(
            script.contains(">>\"%WINFORGE_LOG%\" echo [%date% %time%] INFO  first logon: start")
        );
        let setup = script.find("echo setup line").expect("setup line");
        let apply = script
            .find("\"%WINFORGE_EXE%\" --select nagle-off folder-type-discovery --apply --yes")
            .expect("apply command");
        let status = script
            .find("\"%WINFORGE_EXE%\" --list >\"%WINFORGE_LOG%.tmp\" 2>&1")
            .expect("status line");
        let status_append = script
            .find("type \"%WINFORGE_LOG%.tmp\" >>\"%WINFORGE_LOG%\"")
            .expect("status append line");
        let scrub = script
            .find("del /f /q \"%SystemRoot%\\Panther\\unattend.xml\"")
            .expect("scrub line");
        assert!(setup < apply && apply < status && status < status_append && status_append < scrub);
        assert!(script.contains("if not exist \"%WINFORGE_EXE%\" goto :winforge_missing"));
        assert!(script.contains("first logon: tweaks finished with exit code %errorlevel%"));
        assert!(!script.contains("%errorlevel%>>"));
        assert!(script.contains("del /f /q \"%SystemRoot%\\Panther\\AutoUnattend.xml\""));
        assert!(script.contains("del /f /q \"%SystemRoot%\\Panther\\Unattend\\*.xml\""));
        assert!(script.contains("del /f /q \"%SystemRoot%\\Panther\\UnattendGC\\*.xml\""));
        for trace in [
            "/v AutoAdminLogon /t REG_SZ /d 0 /f",
            "/v DefaultPassword /f",
            "/v AutoLogonCount /f",
        ] {
            assert!(script.find(trace).expect(trace) < setup, "{trace}");
            assert!(script.rfind(trace).expect(trace) > status, "{trace}");
        }
        assert!(!script.contains("DefaultUserName"));
        let forget = script
            .find("\"%WINFORGE_EXE%\" --forget-autologon")
            .expect("forget line");
        assert!(forget < setup);
        let restart_at = script.find("shutdown /r /t 10").expect("restart");
        assert!(scrub < restart_at);
        let boot_next = script
            .find("bcdedit /set {fwbootmgr} bootsequence {bootmgr}")
            .expect("boot next");
        assert!(boot_next < restart_at);
        assert!(script.trim_end().ends_with("endlocal"));

        let empty = firstboot_script(&[], &[], r"C:\ProgramData\winforge\winforge.exe");
        assert!(!empty.contains("--select"));
        assert!(!empty.contains(":winforge_missing"));
        assert!(empty.contains("del /f /q \"%SystemRoot%\\Panther\\unattend.xml\""));
        assert!(empty.contains("shutdown /r /t 10"));
        assert_eq!(
            firstboot_logon_command().command_line,
            r#"cmd.exe /c "%SystemRoot%\Setup\Scripts\winforge-firstboot.cmd""#
        );
        assert_eq!(
            FIRSTBOOT_SCRIPT_RELATIVE,
            r"Windows\Setup\Scripts\winforge-firstboot.cmd"
        );
        return;
    }
}

use std::fmt::Write;

use super::LogonCommand;

const COMPONENT_ATTRS: &str = "processorArchitecture=\"amd64\" publicKeyToken=\"31bf3856ad364e35\" language=\"neutral\" versionScope=\"nonSxS\" xmlns:wcm=\"http://schemas.microsoft.com/WMIConfig/2002/State\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"";
const BASE64_TABLE: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const AUTOLOGON_CLEANUP: &str =
    "reg add \"HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon\" /v AutoLogonCount /t REG_DWORD /d 0 /f";
const LABCONFIG: [(&str, &str); 5] = [
    ("BypassTPMCheck", "Bypass TPM check"),
    ("BypassSecureBootCheck", "Bypass Secure Boot check"),
    ("BypassRAMCheck", "Bypass RAM check"),
    ("BypassStorageCheck", "Bypass storage check"),
    ("BypassCPUCheck", "Bypass CPU check"),
];

pub fn generic_key(edition: &str) -> Option<&'static str> {
    let lowered = edition.trim().to_ascii_lowercase();
    let collapsed = lowered
        .split_whitespace()
        .collect::<Vec<&str>>()
        .join(" ");
    let stripped = collapsed
        .strip_prefix("windows 11 ")
        .or_else(|| collapsed.strip_prefix("windows 10 "))
        .or_else(|| collapsed.strip_prefix("win 11 "))
        .or_else(|| collapsed.strip_prefix("win 10 "))
        .unwrap_or(&collapsed);
    return match stripped {
        "home" => Some("TX9XD-98N7V-6WMQ6-BX7FG-H8Q99"),
        "home n" => Some("3KHY7-WNT83-DGQKR-F7HPR-844BM"),
        "home single language" | "home sl" => Some("7HNRX-D7KGG-3K4RQ-4WPJ4-YTDFH"),
        "home country specific" => Some("PVMJN-6DFY6-9CCP6-7BKTT-D3WVR"),
        "pro" | "professional" => Some("W269N-WFGWX-YVC9B-4J6C9-T83GX"),
        "pro n" | "professional n" => Some("MH37W-N47XK-V7XM9-C7227-GCQG9"),
        "pro for workstations" => Some("NRG8B-VKK3Q-CXVCJ-9G2XF-6Q84J"),
        "pro for workstations n" => Some("9FNHH-K3HBT-3W4TD-6383H-6XYWF"),
        "pro education" => Some("6TP4R-GNPTD-KYYHQ-7B7DP-J447Y"),
        "pro education n" => Some("YVWGF-BXNMC-HTQYQ-CPQ99-66QFC"),
        "education" => Some("NW6C2-QMPVW-D7KKK-3GKT6-VCFB2"),
        "education n" => Some("2WH4N-8QGBV-H22JP-CT43Q-MDWWJ"),
        "enterprise" => Some("NPPR9-FWDCX-D2C8J-H872K-2YT43"),
        "enterprise n" => Some("DPH2V-TTNVB-4X9Q3-TJR4H-KHJW4"),
        "enterprise g" => Some("YYVX9-NTFWV-6MDM3-9PT4T-4M68B"),
        "enterprise g n" => Some("44RPN-FTY23-9VTTB-MP9BX-T84FV"),
        "enterprise ltsc 2024" | "enterprise ltsc" | "ltsc 2024" => {
            Some("M7XTQ-FN8P6-TTKYV-9D4CC-J462D")
        }
        "enterprise n ltsc 2024" | "enterprise n ltsc" | "ltsc n 2024" => {
            Some("92NFX-8DJQP-P6BBQ-THF9C-7CG2H")
        }
        "iot enterprise ltsc 2024" | "iot enterprise ltsc" => {
            Some("KBN8V-HFGQ4-MGXVD-347P6-PDQGT")
        }
        "iot enterprise" | "iot enterprise pro" => Some("XQQYW-NFFMW-XJPTT-K8732-CKFFD"),
        _ => None,
    };
}

pub fn autounattend_xml(
    username: &str,
    password: &str,
    product_key: Option<&str>,
    auto_logon: bool,
    hardware_bypass: bool,
    winpe_command: Option<&str>,
    logon_commands: &[LogonCommand],
) -> String {
    let key = product_key
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let escape_name = escape(username);
    let user_password = hidden_secret(password, "Password");
    let mut out = String::new();
    let _ = writeln!(out, "<?xml version=\"1.0\" encoding=\"utf-8\"?>");
    let _ = writeln!(out, "<unattend xmlns=\"urn:schemas-microsoft-com:unattend\">");
    let _ = writeln!(out, "  <settings pass=\"windowsPE\">");
    let _ = writeln!(
        out,
        "    <component name=\"Microsoft-Windows-Setup\" {COMPONENT_ATTRS}>"
    );
    let _ = writeln!(out, "      <UserData>");
    let _ = writeln!(out, "        <AcceptEula>true</AcceptEula>");
    if let Some(key) = key {
        let _ = writeln!(out, "        <ProductKey>");
        let _ = writeln!(out, "          <Key>{}</Key>", escape(key));
        let _ = writeln!(out, "          <WillShowUI>Never</WillShowUI>");
        let _ = writeln!(out, "        </ProductKey>");
    }
    let _ = writeln!(out, "      </UserData>");
    let mut run_commands: Vec<(String, String)> = Vec::new();
    if hardware_bypass {
        for (value, description) in LABCONFIG {
            let path = format!(
                "reg add \"HKLM\\SYSTEM\\Setup\\LabConfig\" /v {value} /t REG_DWORD /d 1 /f"
            );
            run_commands.push((String::from(description), path));
        }
    }
    if let Some(command) = winpe_command
        && !command.trim().is_empty()
    {
        run_commands.push((
            String::from("Launch winforge"),
            String::from(command.trim()),
        ));
    }
    if !run_commands.is_empty() {
        let _ = writeln!(out, "      <RunSynchronous>");
        for (index, (description, path)) in run_commands.iter().enumerate() {
            let order = index + 1;
            let _ = writeln!(
                out,
                "        <RunSynchronousCommand wcm:action=\"add\">"
            );
            let _ = writeln!(out, "          <Order>{order}</Order>");
            let _ = writeln!(out, "          <Path>{}</Path>", escape(path));
            let _ = writeln!(
                out,
                "          <Description>{}</Description>",
                escape(description)
            );
            let _ = writeln!(
                out,
                "        </RunSynchronousCommand>"
            );
        }
        let _ = writeln!(out, "      </RunSynchronous>");
    }
    let _ = writeln!(out, "    </component>");
    let _ = writeln!(out, "  </settings>");
    if let Some(key) = key {
        let _ = writeln!(out, "  <settings pass=\"specialize\">");
        let _ = writeln!(
            out,
            "    <component name=\"Microsoft-Windows-Shell-Setup\" {COMPONENT_ATTRS}>"
        );
        let _ = writeln!(out, "      <ProductKey>{}</ProductKey>", escape(key));
        let _ = writeln!(out, "    </component>");
        let _ = writeln!(out, "  </settings>");
    }
    let _ = writeln!(out, "  <settings pass=\"oobeSystem\">");
    let _ = writeln!(
        out,
        "    <component name=\"Microsoft-Windows-Shell-Setup\" {COMPONENT_ATTRS}>"
    );
    let _ = writeln!(out, "      <OOBE>");
    let _ = writeln!(out, "        <HideEULAPage>true</HideEULAPage>");
    let _ = writeln!(
        out,
        "        <HideLocalAccountScreen>true</HideLocalAccountScreen>"
    );
    let _ = writeln!(
        out,
        "        <HideOEMRegistrationScreen>true</HideOEMRegistrationScreen>"
    );
    let _ = writeln!(
        out,
        "        <HideOnlineAccountScreens>true</HideOnlineAccountScreens>"
    );
    let _ = writeln!(
        out,
        "        <HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>"
    );
    let _ = writeln!(out, "        <ProtectYourPC>3</ProtectYourPC>");
    let _ = writeln!(out, "      </OOBE>");
    let _ = writeln!(out, "      <UserAccounts>");
    let _ = writeln!(out, "        <LocalAccounts>");
    let _ = writeln!(
        out,
        "          <LocalAccount wcm:action=\"add\">"
    );
    let _ = writeln!(out, "            <Name>{escape_name}</Name>");
    let _ = writeln!(
        out,
        "            <DisplayName>{escape_name}</DisplayName>"
    );
    let _ = writeln!(out, "            <Group>Administrators</Group>");
    let _ = writeln!(out, "            <Password>");
    let _ = writeln!(out, "              <Value>{user_password}</Value>");
    let _ = writeln!(out, "              <PlainText>false</PlainText>");
    let _ = writeln!(out, "            </Password>");
    let _ = writeln!(out, "          </LocalAccount>");
    let _ = writeln!(out, "        </LocalAccounts>");
    let _ = writeln!(out, "      </UserAccounts>");
    if auto_logon {
        let _ = writeln!(out, "      <AutoLogon>");
        let _ = writeln!(out, "        <Password>");
        let _ = writeln!(out, "          <Value>{user_password}</Value>");
        let _ = writeln!(out, "          <PlainText>false</PlainText>");
        let _ = writeln!(out, "        </Password>");
        let _ = writeln!(out, "        <Enabled>true</Enabled>");
        let _ = writeln!(out, "        <LogonCount>1</LogonCount>");
        let _ = writeln!(out, "        <Username>{escape_name}</Username>");
        let _ = writeln!(out, "      </AutoLogon>");
    }
    let mut all_commands: Vec<LogonCommand> = Vec::new();
    if auto_logon {
        all_commands.push(LogonCommand::new(
            "Clear AutoLogon after first logon",
            AUTOLOGON_CLEANUP,
        ));
    }
    all_commands.extend_from_slice(logon_commands);
    write_first_logon(&mut out, "      ", &all_commands, 1);
    let _ = writeln!(out, "    </component>");
    let _ = writeln!(out, "  </settings>");
    let _ = writeln!(out, "</unattend>");
    return out;
}

pub fn first_logon_commands_xml(commands: &[LogonCommand]) -> String {
    let mut out = String::new();
    write_first_logon(&mut out, "", commands, 1);
    return out;
}

fn write_first_logon(
    out: &mut String,
    indent: &str,
    commands: &[LogonCommand],
    start_order: usize,
) {
    if commands.is_empty() {
        return;
    }
    let _ = writeln!(out, "{indent}<FirstLogonCommands>");
    for (index, command) in commands.iter().enumerate() {
        let order = start_order + index;
        let _ = writeln!(
            out,
            "{indent}  <SynchronousCommand wcm:action=\"add\">"
        );
        let _ = writeln!(out, "{indent}    <Order>{order}</Order>");
        let _ = writeln!(
            out,
            "{indent}    <Description>{}</Description>",
            escape(&command.description)
        );
        let _ = writeln!(
            out,
            "{indent}    <CommandLine>{}</CommandLine>",
            escape(&command.command_line)
        );
        let _ = writeln!(out, "{indent}  </SynchronousCommand>");
    }
    let _ = writeln!(out, "{indent}</FirstLogonCommands>");
    return;
}

fn hidden_secret(password: &str, suffix: &str) -> String {
    let mut bytes = Vec::new();
    for unit in password.encode_utf16().chain(suffix.encode_utf16()) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    return base64(&bytes);
}

fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    let mut index = 0;
    while index < data.len() {
        let first = data[index] as u32;
        let second = data.get(index + 1).copied().unwrap_or(0) as u32;
        let third = data.get(index + 2).copied().unwrap_or(0) as u32;
        let triple = (first << 16) | (second << 8) | third;
        out.push(BASE64_TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(BASE64_TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if index + 1 < data.len() {
            out.push(BASE64_TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if index + 2 < data.len() {
            out.push(BASE64_TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        index += 3;
    }
    return out;
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    return out;
}

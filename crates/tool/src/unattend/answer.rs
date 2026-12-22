use super::LogonCommand;
use super::scripts::BOOT_WINDOWS_NEXT_ARGS;
use super::xml::{self, Element};

const COMPONENT_ATTRS: [(&str, &str); 6] = [
    ("processorArchitecture", "amd64"),
    ("publicKeyToken", "31bf3856ad364e35"),
    ("language", "neutral"),
    ("versionScope", "nonSxS"),
    (
        "xmlns:wcm",
        "http://schemas.microsoft.com/WMIConfig/2002/State",
    ),
    ("xmlns:xsi", "http://www.w3.org/2001/XMLSchema-instance"),
];
const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const LABCONFIG: [(&str, &str); 5] = [
    ("BypassTPMCheck", "Bypass TPM check"),
    ("BypassSecureBootCheck", "Bypass Secure Boot check"),
    ("BypassRAMCheck", "Bypass RAM check"),
    ("BypassStorageCheck", "Bypass storage check"),
    ("BypassCPUCheck", "Bypass CPU check"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    WindowsPe,
    Specialize,
    OobeSystem,
}

impl Pass {
    pub fn name(self) -> &'static str {
        return match self {
            Pass::WindowsPe => "windowsPE",
            Pass::Specialize => "specialize",
            Pass::OobeSystem => "oobeSystem",
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Component {
    name: &'static str,
    children: Vec<Element>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AnswerPass {
    pass: Pass,
    components: Vec<Component>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Answer {
    passes: Vec<AnswerPass>,
}

impl Answer {
    pub fn new() -> Answer {
        return Answer { passes: Vec::new() };
    }

    pub fn add(&mut self, pass: Pass, component: &'static str, element: Element) {
        let pass_index = if let Some(index) = self.passes.iter().position(|item| item.pass == pass)
        {
            index
        } else {
            self.passes.push(AnswerPass {
                pass,
                components: Vec::new(),
            });
            self.passes.len() - 1
        };
        let answer_pass = &mut self.passes[pass_index];
        match answer_pass
            .components
            .iter_mut()
            .find(|item| item.name == component)
        {
            Some(existing) => existing.children.push(element),
            None => answer_pass.components.push(Component {
                name: component,
                children: vec![element],
            }),
        }
        return;
    }

    pub fn render(&self) -> String {
        let mut root = Element::new("unattend").attr("xmlns", "urn:schemas-microsoft-com:unattend");
        for pass in [Pass::WindowsPe, Pass::Specialize, Pass::OobeSystem] {
            let Some(answer_pass) = self.passes.iter().find(|item| item.pass == pass) else {
                continue;
            };
            if answer_pass.components.is_empty() {
                continue;
            }
            let mut settings = Element::new("settings").attr("pass", pass.name());
            for component in &answer_pass.components {
                let mut element = Element::new("component").attr("name", component.name);
                for (key, value) in COMPONENT_ATTRS {
                    element = element.attr(key, value);
                }
                for child in &component.children {
                    element = element.child(child.clone());
                }
                settings = settings.child(element);
            }
            root = root.child(settings);
        }
        return xml::document(&root);
    }
}

pub fn setup_answer(username: &str, password: &str, winpe_command: &str) -> String {
    let mut answer = Answer::new();
    let mut run_commands = Element::new("RunSynchronous");
    let mut order = 1usize;
    for (value, description) in LABCONFIG {
        let path =
            format!("reg add \"HKLM\\SYSTEM\\Setup\\LabConfig\" /v {value} /t REG_DWORD /d 1 /f");
        run_commands.push(run_synchronous_command(order, description, &path));
        order += 1;
    }
    run_commands.push(run_synchronous_command(
        order,
        "Launch winforge",
        winpe_command.trim(),
    ));
    answer.add(
        Pass::WindowsPe,
        "Microsoft-Windows-Setup",
        Element::new("UserData").child(Element::leaf("AcceptEula", "true")),
    );
    answer.add(Pass::WindowsPe, "Microsoft-Windows-Setup", run_commands);
    add_shell_setup(&mut answer, Pass::OobeSystem, username, password);
    return answer.render();
}

pub struct DeployAnswer<'a> {
    pub username: &'a str,
    pub password: &'a str,
    pub computer_name: Option<&'a str>,
    pub timezone: Option<&'a str>,
    pub input_locale: Option<&'a str>,
    pub locale: Option<&'a str>,
    pub device_encryption: bool,
    pub first_logon: &'a [LogonCommand],
}

pub fn deploy_answer(answer: &DeployAnswer) -> String {
    let mut rendered = Answer::new();
    if let Some(computer_name) = answer.computer_name {
        rendered.add(
            Pass::Specialize,
            "Microsoft-Windows-Shell-Setup",
            Element::leaf("ComputerName", computer_name),
        );
    }
    if let Some(timezone) = answer.timezone {
        rendered.add(
            Pass::Specialize,
            "Microsoft-Windows-Shell-Setup",
            Element::leaf("TimeZone", timezone),
        );
    }
    if !answer.device_encryption {
        rendered.add(
            Pass::Specialize,
            "Microsoft-Windows-SecureStartup-FilterDriver",
            Element::leaf("PreventDeviceEncryption", "true"),
        );
    }
    let boot_next = format!(
        "cmd.exe /c \"bcdedit {} & exit /b 0\"",
        BOOT_WINDOWS_NEXT_ARGS.join(" ")
    );
    rendered.add(
        Pass::Specialize,
        "Microsoft-Windows-Deployment",
        Element::new("RunSynchronous").child(run_synchronous_command(
            1,
            "Start Windows after the next restart",
            &boot_next,
        )),
    );
    let international = international_children(answer);
    for pass in [Pass::Specialize, Pass::OobeSystem] {
        for element in &international {
            rendered.add(
                pass,
                "Microsoft-Windows-International-Core",
                element.clone(),
            );
        }
    }
    add_shell_setup(
        &mut rendered,
        Pass::OobeSystem,
        answer.username,
        answer.password,
    );
    if !answer.first_logon.is_empty() {
        rendered.add(
            Pass::OobeSystem,
            "Microsoft-Windows-Shell-Setup",
            auto_logon(answer.username, answer.password),
        );
        let mut commands = Element::new("FirstLogonCommands");
        for (index, command) in answer.first_logon.iter().enumerate() {
            commands.push(command_element(
                "SynchronousCommand",
                index + 1,
                &command.description,
                &command.command_line,
            ));
        }
        rendered.add(Pass::OobeSystem, "Microsoft-Windows-Shell-Setup", commands);
    }
    return rendered.render();
}

fn international_children(answer: &DeployAnswer) -> Vec<Element> {
    let mut children = Vec::new();
    if let Some(input_locale) = answer.input_locale {
        children.push(Element::leaf("InputLocale", input_locale));
    }
    if let Some(locale) = answer.locale {
        children.push(Element::leaf("SystemLocale", locale));
        children.push(Element::leaf("UserLocale", locale));
    }
    return children;
}

fn add_shell_setup(answer: &mut Answer, pass: Pass, username: &str, password: &str) {
    let oobe = Element::new("OOBE")
        .child(Element::leaf("HideEULAPage", "true"))
        .child(Element::leaf("HideOEMRegistrationScreen", "true"))
        .child(Element::leaf("HideOnlineAccountScreens", "true"))
        .child(Element::leaf("HideWirelessSetupInOOBE", "true"))
        .child(Element::leaf("ProtectYourPC", "3"));
    let account = Element::new("LocalAccount")
        .attr("wcm:action", "add")
        .child(Element::leaf("Name", username))
        .child(Element::leaf("DisplayName", username))
        .child(Element::leaf("Group", "Administrators"))
        .child(
            Element::new("Password")
                .child(Element::leaf("Value", &hidden_secret(password, "Password")))
                .child(Element::leaf("PlainText", "false")),
        );
    let accounts = Element::new("UserAccounts").child(Element::new("LocalAccounts").child(account));
    answer.add(pass, "Microsoft-Windows-Shell-Setup", oobe);
    answer.add(pass, "Microsoft-Windows-Shell-Setup", accounts);
    return;
}

fn auto_logon(username: &str, password: &str) -> Element {
    return Element::new("AutoLogon")
        .child(Element::leaf("Username", username))
        .child(Element::leaf("Enabled", "true"))
        .child(Element::leaf("LogonCount", "1"))
        .child(
            Element::new("Password")
                .child(Element::leaf("Value", &hidden_secret(password, "Password")))
                .child(Element::leaf("PlainText", "false")),
        );
}

fn command_element(name: &str, order: usize, description: &str, command_line: &str) -> Element {
    return Element::new(name)
        .attr("wcm:action", "add")
        .child(Element::leaf("Order", &order.to_string()))
        .child(Element::leaf("Description", description))
        .child(Element::leaf("CommandLine", command_line));
}

fn run_synchronous_command(order: usize, description: &str, path: &str) -> Element {
    return Element::new("RunSynchronousCommand")
        .attr("wcm:action", "add")
        .child(Element::leaf("Order", &order.to_string()))
        .child(Element::leaf("Path", path))
        .child(Element::leaf("Description", description));
}

fn hidden_secret(password: &str, suffix: &str) -> String {
    let mut bytes = Vec::new();
    for unit in password.encode_utf16().chain(suffix.encode_utf16()) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    return base64(&bytes);
}

pub(crate) fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    let mut index = 0;
    while index < data.len() {
        let first = u32::from(data[index]);
        let second = u32::from(data.get(index + 1).copied().unwrap_or(0));
        let third = u32::from(data.get(index + 2).copied().unwrap_or(0));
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

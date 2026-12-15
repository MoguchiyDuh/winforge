use std::path::PathBuf;

use crate::sys;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Reg,
    Dism,
    Diskpart,
    Bcdboot,
}

impl Tool {
    pub fn name(self) -> &'static str {
        return match self {
            Tool::Reg => "reg",
            Tool::Dism => "dism",
            Tool::Diskpart => "diskpart",
            Tool::Bcdboot => "bcdboot",
        };
    }

    pub fn executable(self) -> PathBuf {
        return match self {
            Tool::Reg => sys::reg_exe(),
            Tool::Dism => sys::dism_exe(),
            Tool::Diskpart => sys::diskpart_exe(),
            Tool::Bcdboot => sys::bcdboot_exe(),
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub tool: Tool,
    pub args: Vec<String>,
}

impl CommandSpec {
    pub fn new(tool: Tool, args: Vec<String>) -> CommandSpec {
        return CommandSpec { tool, args };
    }

    pub fn arg_refs(&self) -> Vec<&str> {
        return self.args.iter().map(String::as_str).collect();
    }

    pub fn render(&self) -> String {
        let mut parts = Vec::with_capacity(self.args.len() + 1);
        parts.push(self.tool.name().to_owned());
        for arg in &self.args {
            if arg.is_empty() || arg.chars().any(|ch| ch.is_whitespace() || ch == '"') {
                parts.push(format!("\"{}\"", arg.replace('"', "\\\"")));
            } else {
                parts.push(arg.clone());
            }
        }
        return parts.join(" ");
    }
}

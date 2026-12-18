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
        return sys::render_command(self.tool.name(), &self.args);
    }
}

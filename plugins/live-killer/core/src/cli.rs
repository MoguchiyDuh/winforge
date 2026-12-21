use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Default,
    Defender,
    Ai,
    Reset,
    Status,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invocation {
    pub mode: Mode,
    pub rm_rf: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliError {
    UnexpectedArgument(String),
    UnknownCommand(String),
    StatusWithRmRf,
    ResetWithRmRf,
}

impl CliError {
    pub fn shows_usage(&self) -> bool {
        return matches!(
            self,
            CliError::UnexpectedArgument(_) | CliError::UnknownCommand(_)
        );
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        return match self {
            CliError::UnexpectedArgument(argument) => {
                write!(formatter, "unexpected argument: {argument}")
            }
            CliError::UnknownCommand(command) => write!(formatter, "unknown command: {command}"),
            CliError::StatusWithRmRf => {
                write!(formatter, "--rm-rf cannot be used with status")
            }
            CliError::ResetWithRmRf => write!(formatter, "--rm-rf cannot be used with reset"),
        };
    }
}

pub fn parse(args: &[String]) -> Result<Invocation, CliError> {
    let mut rm_rf = false;
    let mut mode: Option<String> = None;
    for arg in args {
        let lower = arg.to_ascii_lowercase();
        if lower == "--rm-rf" {
            rm_rf = true;
            continue;
        }
        if mode.is_some() {
            return Err(CliError::UnexpectedArgument(lower));
        }
        mode = Some(lower);
    }
    let mode = mode.unwrap_or_default();
    return match mode.as_str() {
        "" => Ok(Invocation {
            mode: Mode::Default,
            rm_rf,
        }),
        "defender" => Ok(Invocation {
            mode: Mode::Defender,
            rm_rf,
        }),
        "ai" => Ok(Invocation {
            mode: Mode::Ai,
            rm_rf,
        }),
        "help" | "-h" | "--help" => Ok(Invocation {
            mode: Mode::Help,
            rm_rf,
        }),
        "status" => {
            if rm_rf {
                return Err(CliError::StatusWithRmRf);
            }
            Ok(Invocation {
                mode: Mode::Status,
                rm_rf: false,
            })
        }
        "reset" | "--reset" => {
            if rm_rf {
                return Err(CliError::ResetWithRmRf);
            }
            Ok(Invocation {
                mode: Mode::Reset,
                rm_rf: false,
            })
        }
        other => Err(CliError::UnknownCommand(other.to_owned())),
    };
}

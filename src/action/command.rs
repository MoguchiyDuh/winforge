use std::process::Output;

use super::{Outcome, Status};
use crate::schema::CommandAction;
use crate::sys;

pub fn current(act: &CommandAction) -> (Status, String) {
    let out = match sys::run_script_scan(&act.check, sys::TIMEOUT_SCRIPT) {
        Ok(out) => out,
        Err(_) => return (Status::Unknown, String::from("unknown")),
    };
    let code = out.status.code().unwrap_or(-1);
    let status = match code {
        0 => Status::Applied,
        1 => Status::Default,
        _ => Status::Unknown,
    };
    return (status, format!("rc {code}"));
}

pub fn apply(act: &CommandAction) -> Outcome {
    let outcome = change(&act.apply);
    if outcome != Outcome::Done {
        return outcome;
    }
    return match current(act).0 {
        Status::Applied => Outcome::Done,
        Status::Default => Outcome::Failed("applied, but check still reports default".into()),
        _ => Outcome::Failed("applied, but check could not confirm".into()),
    };
}

pub fn reset(act: &CommandAction) -> Outcome {
    let Some(script) = act.reset.as_deref() else {
        return Outcome::Skipped;
    };
    return change(script);
}

fn change(script: &str) -> Outcome {
    return change_with(script, &|text| sys::run_script(text, sys::TIMEOUT_SCRIPT));
}

fn change_with(
    script: &str,
    run: &dyn Fn(&str) -> Result<Output, String>,
) -> Outcome {
    let out = match run(script) {
        Ok(out) => out,
        Err(err) => return Outcome::Failed(err),
    };
    if !out.status.success() {
        let code = out.status.code().unwrap_or(-1);
        if code == 3 {
            return Outcome::Skipped;
        }
        return Outcome::Failed(format!("command failed ({code}): {}", failure_text(&out)));
    }
    let text = sys::output_text(&out);
    if !text.trim().is_empty() {
        sys::log(text.trim());
    }
    return Outcome::Done;
}

fn failure_text(out: &Output) -> String {
    let text = sys::output_text(out);
    if text.trim().is_empty() {
        return String::from("no error output");
    }
    return text;
}

#[cfg(test)]
mod tests {
    use std::os::windows::process::ExitStatusExt;
    use std::process::ExitStatus;

    use super::*;

    fn output(code: i32, stdout: &str, stderr: &str) -> Output {
        return Output {
            status: ExitStatus::from_raw(code as u32),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        };
    }

    #[test]
    fn failure_carries_stderr_text() {
        let run = |_script: &str| {
            Ok(output(
                1,
                "",
                "Hibernation failed: The request is not supported.",
            ))
        };
        let outcome = change_with("x", &run);
        assert_eq!(
            outcome,
            Outcome::Failed(String::from(
                "command failed (1): Hibernation failed: The request is not supported."
            ))
        );
    }

    #[test]
    fn failure_carries_powershell_exception_text() {
        let run = |_script: &str| {
            Ok(output(
                1,
                "Enable-WindowsOptionalFeature : The specified package is not present.\r\n",
                "",
            ))
        };
        let outcome = change_with("x", &run);
        match outcome {
            Outcome::Failed(message) => {
                assert!(message.starts_with("command failed (1): "), "{message}");
                assert!(message.contains("specified package"), "{message}");
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn failure_without_output_still_has_a_message() {
        let run = |_script: &str| Ok(output(2, "", ""));
        assert_eq!(
            change_with("x", &run),
            Outcome::Failed(String::from("command failed (2): no error output"))
        );
    }

    #[test]
    fn exit_three_is_skipped() {
        let run = |_script: &str| Ok(output(3, "not installed", ""));
        assert_eq!(change_with("x", &run), Outcome::Skipped);
    }

    #[test]
    fn runner_error_is_reported() {
        let run = |_script: &str| Err(String::from("powershell host died"));
        assert_eq!(
            change_with("x", &run),
            Outcome::Failed(String::from("powershell host died"))
        );
    }

    #[test]
    fn success_is_done() {
        let run = |_script: &str| Ok(output(0, "", ""));
        assert_eq!(change_with("x", &run), Outcome::Done);
        let noisy = |_script: &str| Ok(output(0, "Recall payload already removed\r\n", ""));
        assert_eq!(change_with("x", &noisy), Outcome::Done);
    }
}

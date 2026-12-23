use std::process::Output;

use super::{Outcome, Status};
use crate::schema::CommandAction;
use crate::sys;
use crate::winget;

const STATUS_MARK: &str = "---WF-STATUS---|";

const REFUSED_CHECK_CODE: i32 = 4;

pub fn current(act: &CommandAction) -> (Status, String) {
    let Ok(out) = sys::run_script_scan(&act.check, sys::TIMEOUT_SCRIPT) else {
        return status_for_code(None);
    };
    let text = sys::output_text(&out);
    return status_from_code(out.status.code(), &text);
}

pub fn status_for_code(code: Option<i32>) -> (Status, String) {
    let Some(code) = code else {
        return (Status::Unknown, String::from("unknown"));
    };
    let status = match code {
        0 => Status::Applied,
        1 => Status::Default,
        REFUSED_CHECK_CODE => Status::Mixed,
        _ => Status::Unknown,
    };
    return (status, format!("rc {code}"));
}

pub fn status_from_code(code: Option<i32>, text: &str) -> (Status, String) {
    let (status, value) = status_for_code(code);
    for line in text.lines() {
        if let Some(note) = line.trim().strip_prefix(STATUS_MARK) {
            let note = note.trim();
            if !note.is_empty() {
                return (status, note.to_owned());
            }
        }
    }
    return (status, value);
}

const CMD_MARK: &str = "---WF-CMD---|";

pub fn combined_script(apply_path: &std::path::Path, check_path: &std::path::Path) -> String {
    let apply = ps_literal(&apply_path.to_string_lossy());
    let check = ps_literal(&check_path.to_string_lossy());
    return format!(
        "$global:LASTEXITCODE = 0\n\
         try {{ & {apply} 2>&1 }} catch {{ $_ | Out-String; $global:LASTEXITCODE = 1 }}\n\
         $__wf_apply_rc = $global:LASTEXITCODE\n\
         $__wf_check_rc = -1\n\
         if ($__wf_apply_rc -eq 0) {{\n\
         \x20 $global:LASTEXITCODE = 0\n\
         \x20 try {{ $__wf_check_out = & {check} 2>&1 }} catch {{ $global:LASTEXITCODE = 1 }}\n\
         \x20 $__wf_check_rc = $global:LASTEXITCODE\n\
         }}\n\
         Write-Output (\"{CMD_MARK}\" + $__wf_apply_rc + \"|\" + $__wf_check_rc)\n\
         exit 0\n"
    );
}

fn ps_literal(text: &str) -> String {
    return format!("'{}'", text.replace('\'', "''"));
}

fn split_combined(out: &Output) -> (Option<(i32, i32)>, String) {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut codes = None;
    let mut kept = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(CMD_MARK)
            && let Some((apply, check)) = rest.split_once('|')
            && let (Ok(apply), Ok(check)) =
                (apply.trim().parse::<i32>(), check.trim().parse::<i32>())
        {
            codes = Some((apply, check));
            continue;
        }
        kept.push(line);
    }
    let mut text = kept.join("\n").trim_end().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !stderr.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(stderr.trim_end());
    }
    return (codes, text);
}

fn failure_text_from_text(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::from("no error output");
    }
    return trimmed.to_owned();
}

pub fn combined_outcome(
    codes: Option<(i32, i32)>,
    text: &str,
) -> Option<(Option<String>, Outcome)> {
    let (apply_code, check_code) = codes?;
    if apply_code == 3 {
        return Some((None, Outcome::Skipped));
    }
    if apply_code != 0 {
        let message = format!(
            "command failed ({apply_code}): {}",
            failure_text_from_text(text)
        );
        return Some((None, Outcome::Failed(message)));
    }
    let logged = if text.trim().is_empty() {
        None
    } else {
        Some(text.trim().to_owned())
    };
    let outcome = match check_code {
        0 | REFUSED_CHECK_CODE => Outcome::Done,
        1 => Outcome::Failed("applied, but check still reports default".into()),
        _ => Outcome::Failed("applied, but check could not confirm".into()),
    };
    return Some((logged, outcome));
}

fn apply_combined_with(
    apply_script: &str,
    check_script: &str,
    run: &dyn Fn(&str) -> Result<Output, String>,
) -> Outcome {
    let apply_path = match sys::write_temp("winforge-ps-apply", "ps1", apply_script.as_bytes()) {
        Ok(path) => path,
        Err(err) => return Outcome::Failed(err),
    };
    let check_path = match sys::write_temp("winforge-ps-check", "ps1", check_script.as_bytes()) {
        Ok(path) => path,
        Err(err) => {
            let _ = std::fs::remove_file(&apply_path);
            return Outcome::Failed(err);
        }
    };
    let script = combined_script(&apply_path, &check_path);
    let result = run(&script);
    let _ = std::fs::remove_file(&apply_path);
    let _ = std::fs::remove_file(&check_path);
    let out = match result {
        Ok(out) => out,
        Err(err) => return Outcome::Failed(err),
    };
    let (codes, text) = split_combined(&out);
    let Some((logged, outcome)) = combined_outcome(codes, &text) else {
        let code = out.status.code().unwrap_or(-1);
        if code == 3 {
            return Outcome::Skipped;
        }
        return Outcome::Failed(format!(
            "command failed ({code}): {}",
            failure_text_from_text(&text)
        ));
    };
    if let Some(text) = logged {
        log::debug!(target: "command", "{text}");
    }
    return outcome;
}

pub fn apply(act: &CommandAction) -> Outcome {
    for app in &act.apps {
        if let Err(err) = winget::ensure_app(app) {
            return Outcome::Failed(err);
        }
    }
    return apply_combined_with(&act.apply, &act.check, &|text| {
        sys::run_script(text, sys::TIMEOUT_SCRIPT)
    });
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

fn change_with(script: &str, run: &dyn Fn(&str) -> Result<Output, String>) -> Outcome {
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
        log::debug!(target: "command", "{}", text.trim());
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

    #[test]
    fn combined_script_runs_check_only_after_apply_success() {
        let script = combined_script(
            std::path::Path::new(r"C:\Temp\ap.ps1"),
            std::path::Path::new(r"C:\Temp\chk.ps1"),
        );
        assert!(script.contains("'C:\\Temp\\ap.ps1'"), "{script}");
        assert!(script.contains("'C:\\Temp\\chk.ps1'"), "{script}");
        assert!(
            script.contains("if ($__wf_apply_rc -eq 0) {\n  $global:LASTEXITCODE = 0"),
            "{script}"
        );
        assert!(script.contains("---WF-CMD---|"), "{script}");
    }

    #[test]
    fn combined_outcome_maps_codes_and_text() {
        assert_eq!(
            combined_outcome(Some((3, -1)), "skipped"),
            Some((None, Outcome::Skipped))
        );
        assert_eq!(
            combined_outcome(Some((2, -1)), "boom\r\n"),
            Some((
                None,
                Outcome::Failed(String::from("command failed (2): boom"))
            ))
        );
        assert_eq!(
            combined_outcome(Some((2, -1)), ""),
            Some((
                None,
                Outcome::Failed(String::from("command failed (2): no error output"))
            ))
        );
        assert_eq!(
            combined_outcome(Some((0, 0)), " done \n"),
            Some((Some(String::from("done")), Outcome::Done))
        );
        assert_eq!(
            combined_outcome(Some((0, 0)), ""),
            Some((None, Outcome::Done))
        );
        assert_eq!(
            combined_outcome(Some((0, 1)), ""),
            Some((
                None,
                Outcome::Failed(String::from("applied, but check still reports default"))
            ))
        );
        assert_eq!(
            combined_outcome(Some((0, 7)), ""),
            Some((
                None,
                Outcome::Failed(String::from("applied, but check could not confirm"))
            ))
        );
        assert_eq!(
            combined_outcome(
                Some((0, 4)),
                "Windows refuses live removal; offline deploy strips it"
            ),
            Some((
                Some(String::from(
                    "Windows refuses live removal; offline deploy strips it"
                )),
                Outcome::Done
            ))
        );
        assert_eq!(combined_outcome(None, ""), None);
    }

    #[test]
    fn combined_apply_uses_one_runner_call() {
        let calls = std::cell::Cell::new(0);
        let run = |script: &str| {
            calls.set(calls.get() + 1);
            assert!(script.contains("---WF-CMD---|"), "{script}");
            Ok(output(0, "applied text\r\n---WF-CMD---|0|0\r\n", ""))
        };
        let outcome = apply_combined_with("apply", "check", &run);
        assert_eq!(outcome, Outcome::Done);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn combined_apply_failure_keeps_error_text_and_skips_check() {
        let run = |_script: &str| {
            Ok(output(
                0,
                "Hibernation failed\r\n---WF-CMD---|1|-1\r\n",
                "native stderr\r\n",
            ))
        };
        let outcome = apply_combined_with("apply", "check", &run);
        match outcome {
            Outcome::Failed(message) => {
                assert!(message.starts_with("command failed (1): "), "{message}");
                assert!(message.contains("Hibernation failed"), "{message}");
                assert!(message.contains("native stderr"), "{message}");
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn status_marker_overrides_value_and_keeps_code_status() {
        assert_eq!(
            status_from_code(
                Some(0),
                "note\r\n---WF-STATUS---|removal pending reboot\r\n"
            ),
            (Status::Applied, String::from("removal pending reboot"))
        );
        assert_eq!(
            status_from_code(Some(1), "---WF-STATUS---|not installed yet"),
            (Status::Default, String::from("not installed yet"))
        );
        assert_eq!(
            status_from_code(Some(0), "no marker\r\n"),
            (Status::Applied, String::from("rc 0"))
        );
        assert_eq!(
            status_from_code(Some(0), "---WF-STATUS---|\r\n"),
            (Status::Applied, String::from("rc 0"))
        );
        assert_eq!(
            status_from_code(None, "---WF-STATUS---|x"),
            (Status::Unknown, String::from("x"))
        );
        assert_eq!(
            status_from_code(
                Some(4),
                "---WF-STATUS---|Windows refuses live removal; offline deploy strips it\r\n"
            ),
            (
                Status::Mixed,
                String::from("Windows refuses live removal; offline deploy strips it")
            )
        );
        assert_eq!(
            status_from_code(Some(4), "no marker"),
            (Status::Mixed, String::from("rc 4"))
        );
    }

    #[test]
    fn combined_apply_runner_error_fails() {
        let run = |_script: &str| Err(String::from("powershell host died"));
        assert_eq!(
            apply_combined_with("apply", "check", &run),
            Outcome::Failed(String::from("powershell host died"))
        );
    }

    #[test]
    fn split_combined_separates_marker_and_output() {
        let out = output(0, "line one\r\n---WF-CMD---|0|1\r\ntwo\r\n", "err\r\n");
        let (codes, text) = split_combined(&out);
        assert_eq!(codes, Some((0, 1)));
        assert_eq!(text, "line one\ntwo\nerr");
    }
}

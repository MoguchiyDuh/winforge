use std::fmt::Write;

use super::LogonCommand;

pub const FIRSTBOOT_SCRIPT_RELATIVE: &str = r"Windows\Setup\Scripts\winforge-firstboot.cmd";
const FIRSTBOOT_SCRIPT_PATH: &str = r"%SystemRoot%\Setup\Scripts\winforge-firstboot.cmd";

pub fn firstboot_logon_command() -> LogonCommand {
    return LogonCommand::new(
        "Finish winforge setup and apply the selected tweaks",
        &format!("cmd.exe /c \"{FIRSTBOOT_SCRIPT_PATH}\""),
    );
}

fn log_line(out: &mut String, text: &str) {
    let _ = writeln!(
        out,
        ">>\"%WINFORGE_LOG%\" echo [%date% %time%] INFO  first logon: {text}"
    );
}

pub fn firstboot_script(
    setup_lines: &[String],
    tweak_ids: &[String],
    reboot: bool,
    winforge_exe: &str,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "@echo off");
    let _ = writeln!(out, "setlocal");
    let _ = writeln!(out, "set \"WINFORGE_EXE={winforge_exe}\"");
    let _ = writeln!(out, "set \"WINFORGE_LOG_DIR=%ProgramData%\\winforge\\logs\"");
    let _ = writeln!(out, "set \"WINFORGE_LOG=%WINFORGE_LOG_DIR%\\winforge.log\"");
    let _ = writeln!(
        out,
        "if not exist \"%WINFORGE_LOG_DIR%\" mkdir \"%WINFORGE_LOG_DIR%\""
    );
    log_line(&mut out, "start");
    for line in setup_lines {
        let _ = writeln!(out, "{line}");
    }
    if !tweak_ids.is_empty() {
        let _ = writeln!(out, "if not exist \"%WINFORGE_EXE%\" goto :winforge_missing");
        let _ = writeln!(
            out,
            "\"%WINFORGE_EXE%\" --select {} --apply --yes",
            tweak_ids.join(" ")
        );
        log_line(&mut out, "tweaks finished with exit code %errorlevel%");
        log_line(&mut out, "status of every tweak after the run:");
        let _ = writeln!(out, "\"%WINFORGE_EXE%\" --list >\"%WINFORGE_LOG%.tmp\" 2>&1");
        let _ = writeln!(out, "type \"%WINFORGE_LOG%.tmp\" >>\"%WINFORGE_LOG%\"");
        let _ = writeln!(out, "del /f /q \"%WINFORGE_LOG%.tmp\" >nul 2>&1");
        let _ = writeln!(out, "goto :winforge_tweaks_done");
        let _ = writeln!(out, ":winforge_missing");
        log_line(&mut out, "tweaks skipped because %WINFORGE_EXE% is missing");
        let _ = writeln!(out, ":winforge_tweaks_done");
    }
    let _ = writeln!(
        out,
        "del /f /q \"%SystemRoot%\\Panther\\unattend.xml\" >nul 2>&1"
    );
    let _ = writeln!(
        out,
        "del /f /q \"%SystemRoot%\\Panther\\AutoUnattend.xml\" >nul 2>&1"
    );
    let _ = writeln!(
        out,
        "del /f /q \"%SystemRoot%\\Panther\\Unattend\\unattend.xml\" >nul 2>&1"
    );
    if reboot {
        log_line(&mut out, "done, restarting so every tweak takes effect");
        let _ = writeln!(
            out,
            "shutdown /r /t 10 /c \"winforge: restarting once to finish setup\""
        );
    } else {
        log_line(&mut out, "done");
    }
    let _ = writeln!(out, "endlocal");
    return out.replace('\n', "\r\n");
}

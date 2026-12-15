use std::fmt::Write;

use super::LogonCommand;

pub fn user_logon_commands(
    user_tweak_ids: &[String],
    winget_app_ids: &[String],
    winforge_exe: &str,
) -> Vec<LogonCommand> {
    let mut commands = Vec::new();
    for app in winget_app_ids {
        let line = format!(
            "cmd /c winget install --exact --id {app} --silent --accept-source-agreements --disable-interactivity --accept-package-agreements"
        );
        commands.push(LogonCommand::new(&format!("Install {app}"), &line));
    }
    if !user_tweak_ids.is_empty() {
        let line = format!(
            "\"{}\" --select {} --apply --yes",
            winforge_exe,
            user_tweak_ids.join(" ")
        );
        commands.push(LogonCommand::new(
            "Apply user-stage tweaks",
            &line,
        ));
    }
    return commands;
}

pub fn setup_complete_cmd(
    firstboot_ids: &[String],
    exe_source: &str,
    exe_dest: &str,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "@echo off");
    let _ = writeln!(out, "setlocal");
    let _ = writeln!(out, "set \"WINFORGE_SRC={exe_source}\"");
    let _ = writeln!(out, "set \"WINFORGE_DST={exe_dest}\"");
    let _ = writeln!(
        out,
        "for %%I in (\"%WINFORGE_DST%\") do if not exist \"%%~dpI\" mkdir \"%%~dpI\""
    );
    let _ = writeln!(
        out,
        "if /i not \"%WINFORGE_SRC%\"==\"%WINFORGE_DST%\" if exist \"%WINFORGE_SRC%\" copy /y \"%WINFORGE_SRC%\" \"%WINFORGE_DST%\" >nul"
    );
    if !firstboot_ids.is_empty() {
        let _ = writeln!(
            out,
            "if exist \"%WINFORGE_DST%\" \"%WINFORGE_DST%\" --select {} --apply --yes",
            firstboot_ids.join(" ")
        );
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
    let _ = writeln!(out, "endlocal");
    return out.replace('\n', "\r\n");
}

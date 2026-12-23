use std::fmt::Write;

use super::LogonCommand;

pub const FIRSTBOOT_SCRIPT_RELATIVE: &str = r"Windows\Setup\Scripts\winforge-firstboot.cmd";
pub const BOOT_WINDOWS_NEXT_ARGS: [&str; 4] = ["/set", "{fwbootmgr}", "bootsequence", "{bootmgr}"];
const FIRSTBOOT_SCRIPT_PATH: &str = r"%SystemRoot%\Setup\Scripts\winforge-firstboot.cmd";
pub const FORGET_AUTOLOGON_FLAG: &str = "--forget-autologon";
const WINLOGON_KEY: &str = r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon";
const ANSWER_FILES: [&str; 4] = [
    r"Panther\unattend.xml",
    r"Panther\AutoUnattend.xml",
    r"Panther\Unattend\*.xml",
    r"Panther\UnattendGC\*.xml",
];

pub fn firstboot_logon_command() -> LogonCommand {
    return LogonCommand::new(
        "Finish winforge setup and apply the selected tweaks",
        &format!("cmd.exe /c \"{FIRSTBOOT_SCRIPT_PATH}\""),
    );
}

pub fn log_command(level: &str, component: &str, text: &str) -> String {
    let text = text.replace('\'', "''");
    return format!(
        "powershell.exe -NoProfile -NonInteractive -Command \"Add-Content -LiteralPath $env:WINFORGE_LOG -Encoding Ascii -Value ([DateTime]::UtcNow.ToString('s') + 'Z {level:<5} {component}: {text}')\""
    );
}

fn log_line(out: &mut String, text: &str) {
    let _ = writeln!(out, "{}", log_command("INFO", "first logon", text));
}

fn remove_auto_logon(out: &mut String) {
    let _ = writeln!(
        out,
        "reg add \"{WINLOGON_KEY}\" /v AutoAdminLogon /t REG_SZ /d 0 /f >nul 2>&1"
    );
    for value in ["DefaultPassword", "AutoLogonCount"] {
        let _ = writeln!(out, "reg delete \"{WINLOGON_KEY}\" /v {value} /f >nul 2>&1");
    }
}

pub fn firstboot_script(
    setup_lines: &[String],
    tweak_ids: &[String],
    winforge_exe: &str,
) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "@echo off");
    let _ = writeln!(out, "setlocal");
    let _ = writeln!(out, "set \"WINFORGE_EXE={winforge_exe}\"");
    let _ = writeln!(
        out,
        "set \"WINFORGE_LOG_DIR=%ProgramData%\\winforge\\logs\""
    );
    let _ = writeln!(out, "set \"WINFORGE_LOG=%WINFORGE_LOG_DIR%\\winforge.log\"");
    let _ = writeln!(
        out,
        "if not exist \"%WINFORGE_LOG_DIR%\" mkdir \"%WINFORGE_LOG_DIR%\""
    );
    log_line(&mut out, "start");
    remove_auto_logon(&mut out);
    let _ = writeln!(out, "\"%WINFORGE_EXE%\" {FORGET_AUTOLOGON_FLAG} >nul 2>&1");
    let _ = writeln!(
        out,
        "if errorlevel 1 {}",
        log_command(
            "ERROR",
            "first logon",
            "couldn't erase the stored sign-in password"
        )
    );
    for line in setup_lines {
        let _ = writeln!(out, "{line}");
    }
    if !tweak_ids.is_empty() {
        let _ = writeln!(
            out,
            "if not exist \"%WINFORGE_EXE%\" goto :winforge_missing"
        );
        let _ = writeln!(
            out,
            "\"%WINFORGE_EXE%\" --select {} --apply --yes",
            tweak_ids.join(" ")
        );
        log_line(&mut out, "tweaks finished with exit code %errorlevel%");
        log_line(&mut out, "status of every tweak after the run:");
        let _ = writeln!(
            out,
            "\"%WINFORGE_EXE%\" --list >\"%WINFORGE_LOG%.tmp\" 2>&1"
        );
        let _ = writeln!(out, "type \"%WINFORGE_LOG%.tmp\" >>\"%WINFORGE_LOG%\"");
        let _ = writeln!(out, "del /f /q \"%WINFORGE_LOG%.tmp\" >nul 2>&1");
        let _ = writeln!(out, "goto :winforge_tweaks_done");
        let _ = writeln!(out, ":winforge_missing");
        log_line(&mut out, "tweaks skipped because %WINFORGE_EXE% is missing");
        let _ = writeln!(out, ":winforge_tweaks_done");
    }
    remove_auto_logon(&mut out);
    for file in ANSWER_FILES {
        let _ = writeln!(out, "del /f /q \"%SystemRoot%\\{file}\" >nul 2>&1");
    }
    let _ = writeln!(
        out,
        "bcdedit {} >>\"%WINFORGE_LOG%\" 2>&1",
        BOOT_WINDOWS_NEXT_ARGS.join(" ")
    );
    log_line(&mut out, "done, restarting to the sign-in screen");
    let _ = writeln!(
        out,
        "shutdown /r /t 10 /c \"winforge: restarting once to finish setup\""
    );
    let _ = writeln!(out, "endlocal");
    return out.replace('\n', "\r\n");
}

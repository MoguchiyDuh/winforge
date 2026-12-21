use std::mem::{size_of, zeroed};
use std::path::Path;

use live_killer_core::platform as sys;
use live_killer_core::powershell;

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
use windows_sys::Win32::Security::{
    SecurityImpersonation, TokenPrimary, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessWithTokenW, GetExitCodeProcess, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW, WaitForSingleObject,
};

const MAXIMUM_ALLOWED_ACCESS: u32 = 0x0200_0000;
const WAIT_TIMEOUT: u32 = 258;

fn ti_service_error(err: sys::TiServiceError) -> String {
    return match err {
        sys::TiServiceError::OpenScm(code) => {
            format!("start TrustedInstaller failed: OpenSCManager failed (error {code})")
        }
        sys::TiServiceError::OpenService(code) => format!(
            "start TrustedInstaller failed: OpenService(TrustedInstaller) failed (error {code})"
        ),
        sys::TiServiceError::QueryStatus(code) => {
            format!("QueryServiceStatusEx(TrustedInstaller) failed (error {code})")
        }
        sys::TiServiceError::Stopped {
            win32_exit,
            service_exit,
        } => format!(
            "TrustedInstaller service stopped while starting (win32 exit {win32_exit}, service exit {service_exit})"
        ),
        sys::TiServiceError::Start(code) => format!(
            "start TrustedInstaller failed: StartService(TrustedInstaller) failed (error {code})"
        ),
        sys::TiServiceError::Timeout => String::from("TrustedInstaller process did not appear"),
    };
}

fn ensure_trusted_installer() -> Result<u32, String> {
    return sys::ensure_trusted_installer().map_err(ti_service_error);
}

fn spawn_as_token(pid: u32, command_line: &str, timeout_ms: u32) -> Result<u32, String> {
    let token = match sys::open_process_token(
        pid,
        PROCESS_QUERY_LIMITED_INFORMATION,
        TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY,
    ) {
        Ok(token) => token,
        Err(sys::TokenError::OpenProcess(code)) => {
            return Err(format!("OpenProcess({pid}) failed (error {code})"));
        }
        Err(sys::TokenError::OpenProcessToken(code)) => {
            return Err(format!("OpenProcessToken({pid}) failed (error {code})"));
        }
    };
    let primary = match sys::duplicate_token(
        &token,
        MAXIMUM_ALLOWED_ACCESS,
        SecurityImpersonation,
        TokenPrimary,
    ) {
        Ok(primary) => primary,
        Err(code) => return Err(format!("DuplicateTokenEx failed (error {code})")),
    };
    let mut command: Vec<u16> = command_line
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut startup: STARTUPINFOW = unsafe { zeroed() };
    startup.cb = size_of::<STARTUPINFOW>() as u32;
    let mut info: PROCESS_INFORMATION = unsafe { zeroed() };
    let created = unsafe {
        CreateProcessWithTokenW(
            primary.raw(),
            0,
            std::ptr::null(),
            command.as_mut_ptr(),
            CREATE_NO_WINDOW,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut info,
        )
    };
    if created == 0 {
        return Err(format!(
            "CreateProcessWithTokenW failed (error {})",
            unsafe { GetLastError() }
        ));
    }
    let wait = unsafe { WaitForSingleObject(info.hProcess, timeout_ms) };
    let mut exit_code: u32 = 0;
    unsafe {
        GetExitCodeProcess(info.hProcess, &mut exit_code);
        CloseHandle(info.hThread);
        CloseHandle(info.hProcess);
    }
    if wait == WAIT_TIMEOUT {
        return Err(format!(
            "TrustedInstaller worker timed out after {timeout_ms}ms"
        ));
    }
    return Ok(exit_code);
}

fn read_log(path: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_start_matches('\u{feff}').trim();
        if !line.is_empty() {
            lines.push(line.to_owned());
        }
    }
    return lines;
}

pub fn run_script(
    work_dir: &Path,
    name: &str,
    body: &str,
    timeout_ms: u32,
) -> Result<Vec<String>, String> {
    let log_path = work_dir.join(format!("{name}.log"));
    let script_path = work_dir.join(format!("{name}.ps1"));
    let _ = std::fs::remove_file(&log_path);
    let script = format!(
        "$log = {}\nSet-Content -LiteralPath $log -Value 'START' -Encoding UTF8\nfunction Write-Log([string]$line) {{ Add-Content -LiteralPath $log -Value $line -Encoding UTF8 }}\ntry {{\n{}\n}} catch {{\n  Write-Log ('FATAL ' + (($_.Exception.Message -replace \"[\\r\\n]+\", ' ')))\n}}\n",
        powershell::ps_quote(&log_path.to_string_lossy()),
        body
    );
    std::fs::write(&script_path, script)
        .map_err(|err| format!("write {name} script failed: {err}"))?;
    let ti_pid = match ensure_trusted_installer() {
        Ok(pid) => pid,
        Err(err) => {
            let _ = std::fs::remove_file(&script_path);
            return Err(err);
        }
    };
    let command_line = format!(
        "\"{}\" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\"",
        sys::powershell_exe().display(),
        script_path.to_string_lossy()
    );
    let result = spawn_as_token(ti_pid, &command_line, timeout_ms);
    let lines = read_log(&log_path);
    let _ = std::fs::remove_file(&script_path);
    let _ = std::fs::remove_file(&log_path);
    let exit_code = result?;
    if exit_code != 0 {
        return Err(format!(
            "{name} worker exited with code {exit_code}: {}",
            lines.join(" | ")
        ));
    }
    return Ok(lines);
}

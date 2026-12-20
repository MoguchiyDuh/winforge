use std::env;
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetCurrentProcess, OpenProcessToken,
};

pub fn wide(text: &str) -> Vec<u16> {
    return text.encode_utf16().chain(std::iter::once(0)).collect();
}

pub fn wide_path(path: &Path) -> Vec<u16> {
    return path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
}

pub fn from_wide_nul(data: &[u16]) -> String {
    let len = data.iter().position(|c| *c == 0).unwrap_or(data.len());
    return String::from_utf16_lossy(&data[..len]);
}

pub fn to_wide(value: &str) -> Vec<u16> {
    return wide(value);
}

pub fn system32(rel: &str) -> PathBuf {
    let root = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("SystemDrive")
                .map(PathBuf::from)
                .map(|drive| drive.join("Windows"))
        })
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    return root.join("System32").join(rel);
}

pub fn powershell_exe() -> PathBuf {
    return system32(r"WindowsPowerShell\v1.0\powershell.exe");
}

pub fn is_admin() -> bool {
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut returned = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut TOKEN_ELEVATION as *mut core::ffi::c_void,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        );
        CloseHandle(token);
        return ok != 0 && elevation.TokenIsElevated != 0;
    }
}

pub fn run(program: &Path, args: &[&str], timeout: Duration) -> Result<Output, String> {
    return run_env(program, args, None, timeout);
}

pub fn run_env(
    program: &Path,
    args: &[&str],
    env: Option<(&str, &str)>,
    timeout: Duration,
) -> Result<Output, String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some((key, value)) = env {
        command.env(key, value);
    }
    let child = command
        .spawn()
        .map_err(|err| format!("Couldn't run {}: {err}.", program.display()))?;
    return wait_captured(child, timeout, &program.display().to_string());
}

pub fn wait_captured(mut child: Child, timeout: Duration, program: &str) -> Result<Output, String> {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_reader = thread::spawn(move || drain(stdout));
    let stderr_reader = thread::spawn(move || drain(stderr));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_reader.join();
                    let _ = stderr_reader.join();
                    return Err(format!("{program} timed out after {timeout:?}."));
                }
                thread::sleep(Duration::from_millis(100));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Couldn't wait for {program}: {err}."));
            }
        }
    };
    let stdout_bytes = stdout_reader.join().unwrap_or_default();
    let stderr_bytes = stderr_reader.join().unwrap_or_default();
    return Ok(Output {
        status,
        stdout: stdout_bytes,
        stderr: stderr_bytes,
    });
}

pub fn drain<R: Read>(pipe: Option<R>) -> Vec<u8> {
    let Some(mut pipe) = pipe else {
        return Vec::new();
    };
    let mut buf = Vec::new();
    let _ = pipe.read_to_end(&mut buf);
    return buf;
}

pub fn output_text(out: &Output) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let mut text = stdout.trim_end().to_owned();
    if !stderr.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(stderr.trim_end());
    }
    return text;
}

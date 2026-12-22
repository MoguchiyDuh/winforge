use std::env;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetCurrentProcess, OpenProcessToken,
};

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
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) == 0 {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut returned = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            (&raw mut elevation).cast::<core::ffi::c_void>(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &raw mut returned,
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
    let mut command = hidden_command(program, args);
    if let Some((key, value)) = env {
        command.env(key, value);
    }
    let child = spawn(&mut command, program)?;
    return wait_captured(child, timeout, &program.display().to_string());
}

pub fn run_watched(
    program: &Path,
    args: &[&str],
    timeout: Duration,
    watch: &mut dyn FnMut(&[u8]),
) -> Result<Output, String> {
    let child = spawn(&mut hidden_command(program, args), program)?;
    return wait_watched(child, timeout, &program.display().to_string(), watch);
}

fn hidden_command(program: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    return command;
}

fn spawn(command: &mut Command, program: &Path) -> Result<Child, String> {
    return command
        .spawn()
        .map_err(|err| format!("Couldn't run {}: {err}.", program.display()));
}

pub fn wait_captured(child: Child, timeout: Duration, program: &str) -> Result<Output, String> {
    return wait_watched(child, timeout, program, &mut |_| {});
}

fn wait_watched(
    mut child: Child,
    timeout: Duration,
    program: &str,
    watch: &mut dyn FnMut(&[u8]),
) -> Result<Output, String> {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (sender, chunks) = mpsc::channel();
    let stdout_reader = thread::spawn(move || drain_to(stdout, &sender));
    let stderr_reader = thread::spawn(move || drain(stderr));
    let deadline = Instant::now() + timeout;
    let status = loop {
        while let Ok(chunk) = chunks.try_recv() {
            watch(&chunk);
        }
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

fn drain_to<R: Read>(pipe: Option<R>, chunks: &Sender<Vec<u8>>) -> Vec<u8> {
    let Some(mut pipe) = pipe else {
        return Vec::new();
    };
    let mut all = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(count) = pipe.read(&mut chunk) {
        if count == 0 {
            break;
        }
        all.extend_from_slice(&chunk[..count]);
        let _ = chunks.send(chunk[..count].to_vec());
    }
    return all;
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

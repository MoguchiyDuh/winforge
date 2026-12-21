use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::io::IntoRawHandle;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use live_killer_core::platform as sys;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_CANCELLED, GetLastError, HANDLE, WAIT_FAILED,
};
use windows_sys::Win32::System::Console::{
    STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_NOCLOSEPROCESS, SEE_MASK_NO_CONSOLE, SHELLEXECUTEINFOW, ShellExecuteExW,
};

use crate::entry::{ERR_ARG, OUT_ARG};

fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|ch| ch == ' ' || ch == '\t' || ch == '"') {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
            continue;
        }
        if ch == '"' {
            out.push_str(&"\\".repeat(backslashes * 2 + 1));
            out.push('"');
            backslashes = 0;
            continue;
        }
        out.push_str(&"\\".repeat(backslashes));
        backslashes = 0;
        out.push(ch);
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    return out;
}

struct RedirectFiles {
    dir: PathBuf,
    out_path: PathBuf,
    err_path: PathBuf,
    out_reader: Option<File>,
    err_reader: Option<File>,
}

impl RedirectFiles {
    fn create() -> Result<Self, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos() as u64)
            .unwrap_or(0);
        let dir = env::temp_dir().join(format!(
            "winforge-live-killer-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).map_err(|err| {
            format!(
                "create output bridge directory {} failed: {err}",
                dir.display()
            )
        })?;
        let out_path = dir.join("stdout.log");
        let err_path = dir.join("stderr.log");
        let setup = (|| -> Result<(File, File), String> {
            File::create(&out_path)
                .map_err(|err| format!("create {} failed: {err}", out_path.display()))?;
            File::create(&err_path)
                .map_err(|err| format!("create {} failed: {err}", err_path.display()))?;
            let out_reader = File::open(&out_path)
                .map_err(|err| format!("open {} failed: {err}", out_path.display()))?;
            let err_reader = File::open(&err_path)
                .map_err(|err| format!("open {} failed: {err}", err_path.display()))?;
            return Ok((out_reader, err_reader));
        })();
        match setup {
            Ok((out_reader, err_reader)) => {
                return Ok(Self {
                    dir,
                    out_path,
                    err_path,
                    out_reader: Some(out_reader),
                    err_reader: Some(err_reader),
                });
            }
            Err(err) => {
                let _ = fs::remove_dir_all(&dir);
                return Err(err);
            }
        }
    }

    fn take_readers(&mut self) -> (File, File) {
        return (
            self.out_reader.take().unwrap(),
            self.err_reader.take().unwrap(),
        );
    }
}

impl Drop for RedirectFiles {
    fn drop(&mut self) {
        self.out_reader = None;
        self.err_reader = None;
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn pump_file(file: &mut File, dest: &mut dyn Write) -> io::Result<()> {
    let mut buffer = [0u8; 8192];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        dest.write_all(&buffer[..count])?;
    }
    return Ok(());
}

pub(super) fn relaunch_elevated(args: &[String]) -> Result<i32, String> {
    let exe = env::current_exe()
        .map_err(|err| format!("current exe failed: {err}"))?
        .to_string_lossy()
        .into_owned();
    let mut redirect = RedirectFiles::create()?;
    let mut params: Vec<String> = Vec::with_capacity(args.len() + 2);
    params.push(quote_arg(&format!(
        "{OUT_ARG}{}",
        redirect.out_path.to_string_lossy()
    )));
    params.push(quote_arg(&format!(
        "{ERR_ARG}{}",
        redirect.err_path.to_string_lossy()
    )));
    for arg in args {
        params.push(quote_arg(arg));
    }
    let parameters = params.join(" ");
    let verb = sys::to_wide("runas");
    let file = sys::to_wide(&exe);
    let parameters_w = sys::to_wide(&parameters);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NO_CONSOLE,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: parameters_w.as_ptr(),
        nShow: 1,
        ..Default::default()
    };
    let started = unsafe { ShellExecuteExW(&mut info) };
    if started == 0 {
        let error = unsafe { GetLastError() };
        if error == ERROR_CANCELLED {
            return Err(String::from(
                "administrator rights are needed (UAC prompt was cancelled)",
            ));
        }
        return Err(format!(
            "administrator rights are needed (ShellExecuteExW failed with error {error})"
        ));
    }
    if info.hProcess.is_null() {
        return Err(String::from(
            "administrator rights are needed (no process handle returned)",
        ));
    }
    let process = info.hProcess;
    let (mut out_reader, mut err_reader) = redirect.take_readers();
    let mut out = io::stdout();
    let mut err = io::stderr();
    loop {
        let state = unsafe { WaitForSingleObject(process, 0) };
        let _ = pump_file(&mut out_reader, &mut out);
        let _ = pump_file(&mut err_reader, &mut err);
        let _ = out.flush();
        let _ = err.flush();
        if state == 0 {
            break;
        }
        if state == WAIT_FAILED {
            let error = unsafe { GetLastError() };
            unsafe { CloseHandle(process); }
            return Err(format!(
                "wait for elevated live-killer failed (error {error})"
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut code = 0u32;
    let ok = unsafe { GetExitCodeProcess(process, &mut code) };
    unsafe { CloseHandle(process); }
    if ok == 0 {
        return Err(String::from("cannot read elevated live-killer exit code"));
    }
    return Ok(code as i32);
}

pub(super) fn redirect_stdio(out_path: &Path, err_path: &Path) -> Result<(), String> {
    let out = OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(out_path)
        .map_err(|err| format!("open redirected stdout {} failed: {err}", out_path.display()))?;
    let err = OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(err_path)
        .map_err(|err| format!("open redirected stderr {} failed: {err}", err_path.display()))?;
    if let Ok(input) = File::open(r"\\.\NUL") {
        let raw = input.into_raw_handle() as HANDLE;
        unsafe {
            SetStdHandle(STD_INPUT_HANDLE, raw);
        }
    }
    let out_raw = out.into_raw_handle() as HANDLE;
    let err_raw = err.into_raw_handle() as HANDLE;
    unsafe {
        SetStdHandle(STD_OUTPUT_HANDLE, out_raw);
        SetStdHandle(STD_ERROR_HANDLE, err_raw);
    }
    return Ok(());
}

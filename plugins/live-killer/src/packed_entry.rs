use crate::crypto;
use crate::status;
use crate::sys;

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::io::IntoRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_CANCELLED, GetLastError, HANDLE, WAIT_FAILED,
};
use windows_sys::Win32::System::Console::{
    STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_NOCLOSEPROCESS, SEE_MASK_NO_CONSOLE, SHELLEXECUTEINFOW, ShellExecuteExW,
};

use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

const OUT_ARG: &str = "--winforge-stdout=";
const ERR_ARG: &str = "--winforge-stderr=";
const PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.enc"));

fn to_wide(value: &str) -> Vec<u16> {
    let mut wide: Vec<u16> = value.encode_utf16().collect();
    wide.push(0);
    return wide;
}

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
        return;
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

fn relaunch_elevated(args: &[String]) -> Result<i32, String> {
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
    let verb = to_wide("runas");
    let file = to_wide(&exe);
    let parameters_w = to_wide(&parameters);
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

fn redirect_stdio(out_path: &Path, err_path: &Path) -> Result<(), String> {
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

fn temp_root() -> PathBuf {
    let root = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    return root.join("Temp");
}

fn run_powershell(script: &str, exclusion: &Path) -> Result<i32, String> {
    let exclusion_text = exclusion.to_string_lossy().into_owned();
    let output = sys::run_env(
        &sys::powershell_exe(),
        &[
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ],
        Some(("WF_EXCL_PATH", exclusion_text.as_str())),
        Duration::from_secs(120),
    )
    .map_err(|err| format!("powershell failed: {err}"))?;
    if output.status.success() {
        return Ok(0);
    }
    if output.status.code() == Some(42) {
        return Ok(42);
    }
    let text = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if text.is_empty() {
        return Err(format!(
            "powershell exited with {:?}",
            output.status.code()
        ));
    }
    return Err(text);
}

fn add_exclusion(path: &Path) -> Result<bool, String> {
    let script = "$ErrorActionPreference='Stop'; $p=$env:WF_EXCL_PATH; $e=@((Get-MpPreference).ExclusionPath); if ($e -contains $p) { exit 0 }; Add-MpPreference -ExclusionPath $p; exit 42";
    let code = run_powershell(script, path)?;
    return Ok(code == 42);
}

fn remove_exclusion(path: &Path) {
    let script = "$ErrorActionPreference='SilentlyContinue'; Remove-MpPreference -ExclusionPath $env:WF_EXCL_PATH -ErrorAction SilentlyContinue";
    let _ = run_powershell(script, path);
    return;
}

fn exclusion_exists(path: &Path) -> bool {
    let wanted = path.to_string_lossy();
    let wanted = wanted.trim_end_matches('\\');
    let key = match RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows Defender\Exclusions\Paths")
    {
        Ok(key) => key,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return false,
        Err(_) => return true,
    };
    return key
        .enum_values()
        .flatten()
        .any(|(name, _)| name.trim_end_matches('\\').eq_ignore_ascii_case(wanted));
}

struct Staging {
    dir: PathBuf,
    file: PathBuf,
    work_dir: Option<PathBuf>,
    remove_exclusion: bool,
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.file);
        let _ = fs::remove_dir_all(&self.dir);
        if let Some(dir) = &self.work_dir {
            let _ = fs::remove_dir_all(dir);
        }
        if self.remove_exclusion && exclusion_exists(&temp_root()) {
            remove_exclusion(&temp_root());
        }
        return;
    }
}

fn run(args: &[String]) -> Result<i32, String> {
    let root = temp_root();
    let remove_exclusion = match add_exclusion(&root) {
        Ok(added) => added,
        Err(err) => {
            let lower = err.to_ascii_lowercase();
            if !lower.contains("800106ba") && !lower.contains("not recognized") {
                sys::log_err(&format!("[!] Defender exclusion not added: {err}"));
            }
            false
        }
    };
    if remove_exclusion {
        std::thread::sleep(std::time::Duration::from_millis(2000));
    }
    let dir = root.join(format!("winforge-loader-{}", std::process::id()));
    let file = dir.join("live-killer.exe");
    let mut staging = Staging {
        dir,
        file,
        work_dir: None,
        remove_exclusion,
    };
    if staging.dir.exists() {
        let _ = fs::remove_dir_all(&staging.dir);
    }
    fs::create_dir_all(&staging.dir)
        .map_err(|err| format!("create staging directory failed: {err}"))?;
    let mut payload = PAYLOAD.to_vec();
    crypto::apply(&mut payload);
    if payload.len() < 2 || &payload[..2] != b"MZ" {
        return Err(String::from("embedded payload decryption failed"));
    }
    fs::write(&staging.file, &payload)
        .map_err(|err| format!("write payload failed: {err}"))?;
    let mut command = Command::new(&staging.file);
    command
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    if let Some(dir) = sys::log_dir() {
        command.env("WINFORGE_LOG_DIR", dir.as_os_str());
    }
    if remove_exclusion {
        command.env("WF_LOADER_EXCLUSION_PATH", root.as_os_str());
    }
    let mut child = command
        .spawn()
        .map_err(|err| format!("launch live-killer failed: {err}"))?;
    let child_pid = child.id();
    staging.work_dir = Some(root.join(format!("winforge-live-killer-{child_pid}")));
    let status = child
        .wait()
        .map_err(|err| format!("wait for live-killer failed: {err}"))?;
    return Ok(status.code().unwrap_or(1));
}

fn pause() {
    print!("Press Enter to close...");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
    return;
}

fn handle_local(args: &[String]) -> Option<i32> {
    let mut rm_rf = false;
    let mut mode: Option<String> = None;
    for arg in args {
        let lower = arg.to_ascii_lowercase();
        if lower == "--rm-rf" {
            rm_rf = true;
            continue;
        }
        if mode.is_none() {
            mode = Some(lower);
        } else {
            sys::log_err(&format!("[-] unexpected argument: {lower}"));
            status::usage();
            return Some(2);
        }
    }
    let mut mode = mode.unwrap_or_default();
    if mode == "help" || mode == "-h" || mode == "--help" {
        status::usage();
        return Some(0);
    }
    if mode == "status" {
        if rm_rf {
            sys::log_err("[-] --rm-rf cannot be used with status");
            return Some(2);
        }
        status::run_status();
        return Some(0);
    }
    if mode == "--reset" {
        mode = String::from("reset");
    }
    if mode == "reset" {
        if rm_rf {
            sys::log_err("[-] --rm-rf cannot be used with reset");
            return Some(2);
        }
        return None;
    }
    return match mode.as_str() {
        "" | "defender" | "ai" => None,
        other => {
            sys::log_err(&format!("[-] unknown command: {other}"));
            status::usage();
            Some(2)
        }
    };
}

fn strip_internal(args: &mut Vec<String>) -> Option<(PathBuf, PathBuf)> {
    if args.len() >= 2
        && let Some(out) = args[0].strip_prefix(OUT_ARG)
        && let Some(err) = args[1].strip_prefix(ERR_ARG)
    {
        let paths = (PathBuf::from(out), PathBuf::from(err));
        args.drain(..2);
        return Some(paths);
    }
    return None;
}

pub fn entry() {
    let mut args: Vec<String> = env::args().skip(1).collect();
    let redirected = strip_internal(&mut args);
    if let Some((out_path, err_path)) = &redirected
        && let Err(_) = redirect_stdio(out_path, err_path)
    {
        std::process::exit(1);
    }
    sys::init_log(false);
    if let Some(code) = handle_local(&args) {
        std::process::exit(code);
    }
    if !sys::is_admin() {
        match relaunch_elevated(&args) {
            Ok(code) => {
                if args.is_empty() {
                    pause();
                }
                std::process::exit(code);
            }
            Err(err) => {
                sys::log_err(&format!("[-] {err}"));
                if args.is_empty() {
                    pause();
                }
                std::process::exit(1);
            }
        }
    }
    match run(&args) {
        Ok(code) => {
            if args.is_empty() && redirected.is_none() {
                pause();
            }
            std::process::exit(code);
        }
        Err(err) => {
            sys::log_err(&format!("[-] {err}"));
            if args.is_empty() && redirected.is_none() {
                pause();
            }
            std::process::exit(1);
        }
    }
}

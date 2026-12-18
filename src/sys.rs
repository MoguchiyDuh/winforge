use std::cell::RefCell;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::windows::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError, LocalFree};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
};
use windows_sys::Win32::System::Console::{
    ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE,
    STD_OUTPUT_HANDLE, SetConsoleMode,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetCurrentProcess, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;

use crate::schema::{Build, Os};

pub const TIMEOUT_PROBE: Duration = Duration::from_secs(30);
pub const TIMEOUT_SCRIPT: Duration = Duration::from_secs(900);
pub const TIMEOUT_WINGET_INSTALL: Duration = Duration::from_secs(1800);
pub const TIMEOUT_WINGET_SCRIPT: Duration = Duration::from_secs(900);

pub fn system32(rel: &str) -> PathBuf {
    let root = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    return root.join("System32").join(rel);
}

pub fn powershell_exe() -> PathBuf {
    return system32(r"WindowsPowerShell\v1.0\powershell.exe");
}

pub fn cmd_exe() -> PathBuf {
    return system32("cmd.exe");
}

pub fn reg_exe() -> PathBuf {
    return system32("reg.exe");
}

pub fn dism_exe() -> PathBuf {
    return system32("dism.exe");
}

pub fn diskpart_exe() -> PathBuf {
    return system32("diskpart.exe");
}

pub fn bcdboot_exe() -> PathBuf {
    return system32("bcdboot.exe");
}

pub fn run_reg(args: &[&str], timeout: Duration) -> Result<Output, String> {
    return run(&reg_exe(), args, timeout);
}

pub fn run_dism(args: &[&str], timeout: Duration) -> Result<Output, String> {
    return run(&dism_exe(), args, timeout);
}

pub fn run_diskpart(args: &[&str], timeout: Duration) -> Result<Output, String> {
    return run(&diskpart_exe(), args, timeout);
}

pub fn run_bcdboot(args: &[&str], timeout: Duration) -> Result<Output, String> {
    return run(&bcdboot_exe(), args, timeout);
}

pub fn run_diskpart_script(script: &str, timeout: Duration) -> Result<Output, String> {
    let path = write_temp("winforge-diskpart", "txt", script.as_bytes())?;
    let path_text = path.to_string_lossy().into_owned();
    let result = run(&diskpart_exe(), &["/s", &path_text], timeout);
    let _ = fs::remove_file(&path);
    return result;
}

pub fn rand_suffix() -> String {
    return format!("{}-{}", std::process::id(), nanos());
}

pub fn enable_vt() {
    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0u32;
        if GetConsoleMode(handle, &mut mode) != 0 {
            SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
        }
    }
}

pub fn stdin_is_console() -> bool {
    unsafe {
        let handle = GetStdHandle(STD_INPUT_HANDLE);
        let mut mode = 0u32;
        return GetConsoleMode(handle, &mut mode) != 0;
    }
}

pub fn windows_build() -> Result<u32, String> {
    return read_current_build().map(|build| build.number);
}

pub fn read_current_build() -> Result<Build, String> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE};
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            KEY_QUERY_VALUE,
        )
        .map_err(|err| format!("Couldn't open the CurrentVersion registry key: {err}."))?;
    let raw: String = key
        .get_value("CurrentBuildNumber")
        .map_err(|err| format!("Couldn't read CurrentBuildNumber: {err}."))?;
    let number = raw
        .trim()
        .parse::<u32>()
        .map_err(|err| format!("Couldn't read CurrentBuildNumber '{raw}': {err}."))?;
    let ubr = key.get_value::<u32, _>("UBR").unwrap_or(0);
    return Ok(Build { number, ubr });
}

pub fn current_build() -> Option<Build> {
    static BUILD: OnceLock<Option<Build>> = OnceLock::new();
    return *BUILD.get_or_init(|| read_current_build().ok());
}

pub fn current_os() -> Option<Os> {
    static OS: OnceLock<Option<Os>> = OnceLock::new();
    return *OS.get_or_init(|| windows_build().ok().map(Os::from_build));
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

static ORIGIN_SID: OnceLock<Option<String>> = OnceLock::new();

pub fn set_origin_sid(sid: Option<String>) {
    let _ = ORIGIN_SID.set(sid);
}

pub fn origin_sid() -> Option<String> {
    return ORIGIN_SID.get().and_then(|sid| sid.clone());
}

pub fn foreign_user_warning() -> Option<String> {
    let origin = ORIGIN_SID.get()?.as_ref()?;
    let current = current_user_sid()?;
    if origin.eq_ignore_ascii_case(&current) {
        return None;
    }
    return Some(String::from(
        "winforge is running as a different admin account than the one you signed in with. HKCU tweaks apply to that admin account, not to your signed-in account.",
    ));
}

pub fn current_user_sid() -> Option<String> {
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut needed = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        let mut buf = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            (buf.len() * 8) as u32,
            &mut needed,
        );
        CloseHandle(token);
        if ok == 0 {
            return None;
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut wide: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut wide) == 0 || wide.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *wide.add(len) != 0 {
            len += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(wide, len));
        LocalFree(wide as *mut core::ffi::c_void);
        return Some(sid);
    }
}

pub fn elevate(args: &[String]) -> Result<(), String> {
    let exe = env::current_exe()
        .map_err(|err| format!("Couldn't find the winforge exe path: {err}."))?
        .to_string_lossy()
        .into_owned();
    let parameters = args
        .iter()
        .map(|arg| {
            if arg.as_bytes().iter().any(|b| *b == b'"' || *b == b' ') {
                return format!("\"{}\"", arg.replace('"', "\\\""));
            }
            return arg.clone();
        })
        .collect::<Vec<_>>()
        .join(" ");
    let verb = to_wide("runas");
    let file = to_wide(&exe);
    let param_wide = if parameters.is_empty() {
        None
    } else {
        Some(to_wide(&parameters))
    };
    let param_ptr = match param_wide.as_ref() {
        Some(wide) => wide.as_ptr(),
        None => std::ptr::null(),
    };
    unsafe {
        let result = ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            param_ptr,
            std::ptr::null(),
            1,
        );
        if result as isize > 32 {
            return Ok(());
        }
        return Err(String::from("Administrator rights are needed. Approve the Windows prompt and try again."));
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

pub fn split_args(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut started = false;
    for ch in text.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            ch if ch.is_whitespace() && !quoted => {
                if started || !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            ch => {
                current.push(ch);
                started = true;
            }
        }
    }
    if started || !current.is_empty() {
        out.push(current);
    }
    return out;
}

pub fn glob_match(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.to_lowercase().chars().collect();
    let name: Vec<char> = name.to_lowercase().chars().collect();
    let mut p = 0usize;
    let mut n = 0usize;
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if let Some((star_p, star_n)) = star {
            p = star_p + 1;
            n = star_n + 1;
            star = Some((star_p, star_n + 1));
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    return p == pattern.len();
}

pub fn render_command(program: &str, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(program.to_owned());
    for arg in args {
        if arg.is_empty() || arg.chars().any(|ch| ch.is_whitespace() || ch == '"') {
            parts.push(format!("\"{}\"", arg.replace('"', "\\\"")));
        } else {
            parts.push(arg.clone());
        }
    }
    return parts.join(" ");
}

pub fn run_script(script: &str, timeout: Duration) -> Result<Output, String> {
    return run_script_on(Lane::Job, script, &[], timeout);
}

pub fn run_script_scan(script: &str, timeout: Duration) -> Result<Output, String> {
    return run_script_on(Lane::Scan, script, &[], timeout);
}

pub fn run_script_args(
    script: &str,
    extra_args: &[&str],
    timeout: Duration,
) -> Result<Output, String> {
    return run_script_on(Lane::Job, script, extra_args, timeout);
}

fn run_script_on(
    lane: Lane,
    script: &str,
    extra_args: &[&str],
    timeout: Duration,
) -> Result<Output, String> {
    let path = write_temp("winforge-ps", "ps1", script.as_bytes())?;
    let mut line = format!("& \"{}\"", path.to_string_lossy());
    for arg in extra_args {
        if is_switch(arg) {
            line.push(' ');
            line.push_str(arg);
            continue;
        }
        line.push_str(&format!(" \"{}\"", arg.replace('"', "")));
    }
    line.push('\n');
    let result = match lane {
        Lane::Job => ps_host_run(&line, timeout),
        Lane::Scan => ps_host_run_scan(&line, timeout),
    };
    let _ = fs::remove_file(&path);
    return result;
}

fn is_switch(arg: &str) -> bool {
    let Some(name) = arg.strip_prefix('-') else {
        return false;
    };
    return !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric());
}

const PS_MARKER: &str = "__WF_RC__";
const PS_EOF: &str = "__WF_EOF__";
const PS_BOOTSTRAP: &str = "while ($true) { $p = [Console]::In.ReadLine(); if ($null -eq $p) { break }; $global:LASTEXITCODE = 0; try { Invoke-Expression $p 2>&1 | ForEach-Object { \"$_\" } } catch { $_ | Out-String; $global:LASTEXITCODE = 1 }; \"__WF_RC__$($global:LASTEXITCODE)\" }";

pub const POOL_SIZE: usize = 4;
pub const SCAN_SLOTS: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Scan,
    Job,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PsExecError {
    Dead,
    Msg(String),
}

pub trait PsExec: Send {
    fn exec(&mut self, line: &str, timeout: Duration) -> Result<Output, PsExecError>;
}

struct PsHost {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<String>,
    buf: Arc<Mutex<Vec<u8>>>,
    err_path: PathBuf,
    err_offset: u64,
}

impl Drop for PsHost {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.err_path);
    }
}

impl PsHost {
    fn spawn() -> Result<PsHost, String> {
        let err_path = temp_file(&format!("winforge-ps-err-{}.tmp", rand_suffix()));
        let err_file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&err_path)
            .map_err(|err| format!("Couldn't create the PowerShell error log: {err}."))?;
        let mut child = Command::new(powershell_exe())
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                PS_BOOTSTRAP,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(err_file))
            .spawn()
            .map_err(|err| {
                let _ = fs::remove_file(&err_path);
                format!("Couldn't start PowerShell: {err}.")
            })?;
        let stdin = child
            .stdin
            .take()
            .ok_or(String::from("PowerShell input pipe is missing."))?;
        let stdout = child
            .stdout
            .take()
            .ok_or(String::from("PowerShell output pipe is missing."))?;
        let buf = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = mpsc::channel();
        let buf2 = buf.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => {
                        let _ = tx.send(String::from(PS_EOF));
                        break;
                    }
                    Ok(_) => match line.trim_end_matches(['\r', '\n']).strip_prefix(PS_MARKER) {
                        Some(code) => {
                            let _ = tx.send(code.to_string());
                        }
                        None => {
                            if let Ok(mut guard) = buf2.lock() {
                                guard.extend_from_slice(line.as_bytes());
                            }
                        }
                    },
                }
            }
        });
        return Ok(PsHost {
            child,
            stdin,
            rx,
            buf,
            err_path,
            err_offset: 0,
        });
    }
}

impl PsExec for PsHost {
    fn exec(&mut self, line: &str, timeout: Duration) -> Result<Output, PsExecError> {
        if let Ok(mut guard) = self.buf.lock() {
            guard.clear();
        }
        self.err_offset = fs::metadata(&self.err_path).map(|meta| meta.len()).unwrap_or(0);
        if self.stdin.write_all(line.as_bytes()).is_err() || self.stdin.flush().is_err() {
            return Err(PsExecError::Dead);
        }
        let code: i32 = match self.rx.recv_timeout(timeout) {
            Ok(marker) if marker == PS_EOF => return Err(PsExecError::Dead),
            Ok(code) => code.parse().unwrap_or(-1),
            Err(RecvTimeoutError::Timeout) => {
                return Err(PsExecError::Msg(format!(
                    "PowerShell timed out after {timeout:?}."
                )));
            }
            Err(_) => return Err(PsExecError::Dead),
        };
        let stdout = self
            .buf
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let stderr = read_stderr_tail(&self.err_path, &mut self.err_offset);
        return Ok(Output {
            status: ExitStatus::from_raw(code as u32),
            stdout,
            stderr,
        });
    }
}

fn read_stderr_tail(path: &Path, offset: &mut u64) -> Vec<u8> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(_) => return Vec::new(),
    };
    let start = usize::try_from(*offset).unwrap_or(0).min(bytes.len());
    *offset = bytes.len() as u64;
    return bytes[start..].to_vec();
}

type HostFactory = dyn Fn() -> Result<Box<dyn PsExec>, String> + Send + Sync;

struct PoolState {
    busy: [bool; POOL_SIZE],
    job_active: usize,
    job_waiting: usize,
}

pub struct HostPool {
    slots: Vec<Mutex<Option<Box<dyn PsExec>>>>,
    state: Mutex<PoolState>,
    ready: Condvar,
    factory: Box<HostFactory>,
    shutdown: AtomicBool,
}

pub struct HostCheckout<'a> {
    slot: MutexGuard<'a, Option<Box<dyn PsExec>>>,
    factory: &'a HostFactory,
    pool: &'a HostPool,
    index: usize,
    job: bool,
}

impl Drop for HostCheckout<'_> {
    fn drop(&mut self) {
        {
            let mut state = self
                .pool
                .state
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            state.busy[self.index] = false;
            if self.job {
                state.job_active = state.job_active.saturating_sub(1);
            }
        }
        self.pool.ready.notify_all();
    }
}

fn lock_slot<'a>(slot: &'a Mutex<Option<Box<dyn PsExec>>>) -> MutexGuard<'a, Option<Box<dyn PsExec>>> {
    return slot.lock().unwrap_or_else(|err| err.into_inner());
}

fn lane_slots(lane: Lane) -> std::ops::Range<usize> {
    return match lane {
        Lane::Scan => 0..SCAN_SLOTS,
        Lane::Job => SCAN_SLOTS..POOL_SIZE,
    };
}

impl HostPool {
    pub fn with_factory(factory: Box<HostFactory>) -> HostPool {
        let mut slots = Vec::with_capacity(POOL_SIZE);
        for _ in 0..POOL_SIZE {
            slots.push(Mutex::new(None));
        }
        return HostPool {
            slots,
            state: Mutex::new(PoolState {
                busy: [false; POOL_SIZE],
                job_active: 0,
                job_waiting: 0,
            }),
            ready: Condvar::new(),
            factory,
            shutdown: AtomicBool::new(false),
        };
    }

    pub fn warm(self: &Arc<Self>) {
        for index in 0..POOL_SIZE {
            let pool = self.clone();
            thread::spawn(move || {
                let mut slot = lock_slot(&pool.slots[index]);
                if !pool.shutdown.load(Ordering::SeqCst)
                    && slot.is_none()
                    && let Ok(host) = (pool.factory)()
                {
                    *slot = Some(host);
                }
            });
        }
    }

    fn acquire(&self, lane: Lane) -> (usize, bool) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        loop {
            match lane {
                Lane::Job => {
                    if let Some(index) = lane_slots(Lane::Job).find(|&index| !state.busy[index]) {
                        state.busy[index] = true;
                        state.job_active += 1;
                        return (index, true);
                    }
                    state.job_waiting += 1;
                    state = self
                        .ready
                        .wait(state)
                        .unwrap_or_else(|err| err.into_inner());
                    state.job_waiting -= 1;
                }
                Lane::Scan => {
                    if let Some(index) = lane_slots(Lane::Scan).find(|&index| !state.busy[index]) {
                        state.busy[index] = true;
                        return (index, false);
                    }
                    if state.job_active == 0
                        && state.job_waiting == 0
                        && let Some(index) =
                            lane_slots(Lane::Job).find(|&index| !state.busy[index])
                    {
                        state.busy[index] = true;
                        return (index, false);
                    }
                    state = self
                        .ready
                        .wait(state)
                        .unwrap_or_else(|err| err.into_inner());
                }
            }
        }
    }

    pub fn checkout(&self, lane: Lane) -> HostCheckout<'_> {
        let (index, job) = self.acquire(lane);
        return HostCheckout {
            slot: lock_slot(&self.slots[index]),
            factory: &self.factory,
            pool: self,
            index,
            job,
        };
    }

    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        for slot in &self.slots {
            let mut guard = lock_slot(slot);
            let _ = guard.take();
        }
        return;
    }
}

impl HostCheckout<'_> {
    pub fn exec(&mut self, line: &str, timeout: Duration) -> Result<Output, String> {
        let mut retried = false;
        loop {
            if self.slot.is_none() {
                match (self.factory)() {
                    Ok(host) => *self.slot = Some(host),
                    Err(err) => return Err(err),
                }
            }
            let Some(host) = self.slot.as_mut() else {
                return Err(String::from("PowerShell isn't available."));
            };
            match host.exec(line, timeout) {
                Ok(output) => return Ok(output),
                Err(PsExecError::Dead) => {
                    *self.slot = None;
                    if retried {
                        return Err(String::from("PowerShell stopped unexpectedly."));
                    }
                    retried = true;
                }
                Err(PsExecError::Msg(message)) => {
                    *self.slot = None;
                    return Err(message);
                }
            }
        }
    }
}

static POOL: OnceLock<Arc<HostPool>> = OnceLock::new();

fn pool() -> Arc<HostPool> {
    return POOL
        .get_or_init(|| {
            let pool = Arc::new(HostPool::with_factory(Box::new(|| {
                return PsHost::spawn().map(|host| Box::new(host) as Box<dyn PsExec>);
            })));
            pool.warm();
            return pool;
        })
        .clone();
}

pub fn shutdown_hosts() {
    if let Some(pool) = POOL.get() {
        pool.shutdown();
    }
    return;
}

const ERR_LOG_PREFIX: &str = "winforge-ps-err-";
const ERR_LOG_SUFFIX: &str = ".tmp";
const STALE_ERR_LOG_AGE: Duration = Duration::from_secs(24 * 60 * 60);

pub fn err_log_pid(name: &str) -> Option<u32> {
    let rest = name
        .strip_prefix(ERR_LOG_PREFIX)?
        .strip_suffix(ERR_LOG_SUFFIX)?;
    let pid = rest.split('-').next()?;
    return pid.parse::<u32>().ok();
}

pub fn stale_err_log(name: &str, age: Duration, running: &dyn Fn(u32) -> bool) -> bool {
    let Some(pid) = err_log_pid(name) else {
        return false;
    };
    return age > STALE_ERR_LOG_AGE || !running(pid);
}

pub fn pid_running(pid: u32) -> bool {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if !handle.is_null() {
            CloseHandle(handle);
            return true;
        }
        return GetLastError() == ERROR_ACCESS_DENIED;
    }
}

pub fn cleanup_stale_err_logs() {
    let dir = env::temp_dir();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if err_log_pid(name).is_none() {
            continue;
        }
        let age = entry
            .metadata()
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|time| now.duration_since(time).ok())
            .unwrap_or(Duration::ZERO);
        if stale_err_log(name, age, &pid_running) {
            let _ = fs::remove_file(entry.path());
        }
    }
    return;
}

const APPX_WORKER_CLEANUP: &str = "$ErrorActionPreference = 'SilentlyContinue'\n\
$tasks = @(Get-ScheduledTask -TaskName 'winforge-appx-*' -ErrorAction SilentlyContinue)\n\
foreach ($item in $tasks) { Unregister-ScheduledTask -TaskName $item.TaskName -TaskPath $item.TaskPath -Confirm:$false -ErrorAction SilentlyContinue }\n\
$files = @(Get-ChildItem -Path 'C:\\ProgramData\\winforge\\appx-remove-*.ps1', 'C:\\ProgramData\\winforge\\appx-remove-*.result' -ErrorAction SilentlyContinue)\n\
foreach ($entry in $files) { Remove-Item -LiteralPath $entry.FullName -Force -ErrorAction SilentlyContinue }\n\
Write-Output (\"Removed {0} scheduled task entries and {1} leftover files.\" -f $tasks.Count, $files.Count)\n\
exit 0\n";

pub fn cleanup_appx_workers() -> Vec<String> {
    let mut lines = Vec::new();
    match run_script(APPX_WORKER_CLEANUP, TIMEOUT_SCRIPT) {
        Ok(out) => {
            let text = output_text(&out);
            if !text.is_empty() {
                lines.push(format!("Leftover cleanup: {text}"));
            }
        }
        Err(err) => lines.push(format!("Leftover cleanup failed: {err}.")),
    }
    return lines;
}

pub fn ps_host_run(line: &str, timeout: Duration) -> Result<Output, String> {
    return ps_host_run_on(Lane::Job, line, timeout);
}

pub fn ps_host_run_scan(line: &str, timeout: Duration) -> Result<Output, String> {
    return ps_host_run_on(Lane::Scan, line, timeout);
}

fn ps_host_run_on(lane: Lane, line: &str, timeout: Duration) -> Result<Output, String> {
    let pool = pool();
    let mut checkout = pool.checkout(lane);
    return checkout.exec(line, timeout);
}


fn wait_captured(mut child: Child, timeout: Duration, program: &str) -> Result<Output, String> {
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

fn drain<R: Read>(pipe: Option<R>) -> Vec<u8> {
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

pub fn write_temp(prefix: &str, ext: &str, data: &[u8]) -> Result<PathBuf, String> {
    let path = temp_file(&format!(
        "{prefix}-{}-{}.{ext}",
        std::process::id(),
        nanos()
    ));
    fs::write(&path, data).map_err(|err| format!("Couldn't write {}: {err}.", path.display()))?;
    return Ok(path);
}

pub fn temp_file(name: &str) -> PathBuf {
    return env::temp_dir().join(name);
}

fn nanos() -> u128 {
    return SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as u128 * 1_000_000_000 + d.subsec_nanos() as u128)
        .unwrap_or(0);
}

pub fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    return format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

impl Level {
    fn label(self) -> &'static str {
        return match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
            Level::Debug => "DEBUG",
        };
    }
}

const LOG_FILE_NAME: &str = "winforge.log";
const LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;
const LOG_BACKUPS: u32 = 2;
const LOG_RING_LINES: usize = 500;

static DEBUG_LOG: AtomicBool = AtomicBool::new(false);

pub fn set_debug(enabled: bool) {
    DEBUG_LOG.store(enabled, Ordering::Relaxed);
    return;
}

pub fn debug_enabled() -> bool {
    return DEBUG_LOG.load(Ordering::Relaxed);
}

fn backup_path(path: &Path, index: u32) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{index}"));
    return PathBuf::from(name);
}

fn rotate_log(path: &Path) {
    let size = match fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(_) => return,
    };
    if size < LOG_MAX_BYTES {
        return;
    }
    let _ = fs::remove_file(backup_path(path, LOG_BACKUPS));
    let mut index = LOG_BACKUPS;
    while index > 1 {
        let from = backup_path(path, index - 1);
        let to = backup_path(path, index);
        if from.exists() {
            let _ = fs::rename(&from, &to);
        }
        index -= 1;
    }
    let _ = fs::rename(path, backup_path(path, 1));
    return;
}

fn log_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if system32("winpeshl.exe").is_file() {
        if let Some(dir) = runtime_dir() {
            out.push(dir.join("logs").join(LOG_FILE_NAME));
        }
        out.push(
            env::temp_dir()
                .join("winforge")
                .join("logs")
                .join(LOG_FILE_NAME),
        );
        return out;
    }
    let program_data = env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    out.push(
        program_data
            .join("winforge")
            .join("logs")
            .join(LOG_FILE_NAME),
    );
    if let Some(local) = env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        out.push(local.join("winforge").join("logs").join(LOG_FILE_NAME));
    }
    out.push(
        env::temp_dir()
            .join("winforge")
            .join("logs")
            .join(LOG_FILE_NAME),
    );
    return out;
}

pub fn log_file_path() -> Option<PathBuf> {
    let state = LOG.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(path) = &state.path {
        return Some(path.clone());
    }
    drop(state);
    return log_candidates().into_iter().next();
}

pub fn format_line(level: Level, component: &str, message: &str) -> String {
    let trimmed = component.trim();
    let component = if trimmed.is_empty() {
        "winforge"
    } else {
        trimmed
    };
    return format!(
        "{} {:<5} {}: {}",
        timestamp(),
        level.label(),
        component,
        message
    );
}

struct LogState {
    lines: Vec<String>,
    file: Option<File>,
    path: Option<PathBuf>,
    warned: bool,
}

static LOG: Mutex<LogState> = Mutex::new(LogState {
    lines: Vec::new(),
    file: None,
    path: None,
    warned: false,
});

static SECRETS: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn register_secret(secret: &str) {
    let trimmed = secret.trim();
    if trimmed.chars().count() < 4 {
        return;
    }
    let mut secrets = SECRETS.lock().unwrap_or_else(|err| err.into_inner());
    if secrets.iter().any(|existing| existing == trimmed) {
        return;
    }
    secrets.push(trimmed.to_owned());
    secrets.sort_by(|left, right| right.chars().count().cmp(&left.chars().count()));
}

pub fn register_secrets<'a>(secrets: impl IntoIterator<Item = &'a str>) {
    for secret in secrets {
        register_secret(secret);
    }
}

fn redact_with(secrets: &[String], text: &str) -> String {
    let mut usable = secrets
        .iter()
        .map(String::as_str)
        .filter(|secret| secret.chars().count() >= 4)
        .collect::<Vec<&str>>();
    usable.sort_by(|left, right| right.chars().count().cmp(&left.chars().count()));
    let mut out = text.to_owned();
    for secret in usable {
        out = out.replace(secret, "<redacted>");
    }
    return out;
}

pub fn redact(text: &str) -> String {
    let secrets = SECRETS.lock().unwrap_or_else(|err| err.into_inner());
    return redact_with(&secrets, text);
}

thread_local! {
    static TAG: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub struct LogTag(Option<String>);

impl Drop for LogTag {
    fn drop(&mut self) {
        let previous = self.0.take();
        let _ = TAG.try_with(|cell| {
            *cell.borrow_mut() = previous;
        });
    }
}

pub fn tag(tweak: &str) -> LogTag {
    let previous = TAG
        .try_with(|cell| cell.borrow_mut().replace(tweak.to_owned()))
        .unwrap_or(None);
    return LogTag(previous);
}

pub fn runtime_dir() -> Option<PathBuf> {
    return env::current_exe().ok()?.parent().map(Path::to_path_buf);
}

fn push_ring(lines: &mut Vec<String>, line: String) {
    lines.push(line);
    if lines.len() > LOG_RING_LINES {
        let overflow = lines.len() - LOG_RING_LINES;
        lines.drain(0..overflow);
    }
    return;
}

fn warn_state(state: &mut LogState, message: String) {
    if state.warned {
        return;
    }
    state.warned = true;
    eprintln!("winforge: {message}");
    let line = format_line(Level::Warn, "log", &redact(&message));
    push_ring(&mut state.lines, line);
    return;
}

fn open_log(state: &mut LogState) {
    if state.file.is_some() {
        return;
    }
    let candidates = log_candidates();
    if state.path.is_none() {
        state.path = candidates.first().cloned();
    }
    let mut last_error: Option<(PathBuf, io::Error)> = None;
    for path in candidates {
        let Some(parent) = path.parent() else {
            continue;
        };
        if let Err(err) = fs::create_dir_all(parent) {
            last_error = Some((path, err));
            continue;
        }
        rotate_log(&path);
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(file) => {
                state.path = Some(path);
                state.file = Some(file);
                return;
            }
            Err(err) => last_error = Some((path, err)),
        }
    }
    let message = match last_error {
        Some((path, err)) => format!("Couldn't write the log {}: {err}.", path.display()),
        None => String::from("Can't find the log folder."),
    };
    warn_state(state, message);
    return;
}

pub fn init_log() -> Option<PathBuf> {
    if let Ok(value) = env::var("WINFORGE_LOG_LEVEL")
        && value.trim().eq_ignore_ascii_case("debug")
    {
        set_debug(true);
    }
    let mut state = LOG.lock().unwrap_or_else(|err| err.into_inner());
    open_log(&mut state);
    return state.path.clone();
}

pub fn log_at(level: Level, component: &str, line: &str) -> String {
    if level == Level::Debug && !debug_enabled() {
        return String::new();
    }
    let tag = TAG.try_with(|cell| cell.borrow().clone()).unwrap_or(None);
    let component = match (component.trim(), tag) {
        ("", Some(tag)) => format!("tweak:{tag}"),
        ("", None) => String::from("winforge"),
        (value, _) => value.to_owned(),
    };
    let text = format_line(level, &component, &redact(line));
    let mut state = LOG.lock().unwrap_or_else(|err| err.into_inner());
    push_ring(&mut state.lines, text.clone());
    open_log(&mut state);
    let failure = match state.file.as_mut() {
        Some(file) => writeln!(file, "{text}").err(),
        None => None,
    };
    if let Some(err) = failure {
        let path = state
            .path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| String::from("<unknown>"));
        state.file = None;
        warn_state(&mut state, format!("Couldn't write the log {path}: {err}."));
        return text;
    }
    let over_limit = state
        .file
        .as_ref()
        .and_then(|file| file.metadata().ok())
        .map(|meta| meta.len() >= LOG_MAX_BYTES)
        .unwrap_or(false);
    if over_limit
        && let Some(path) = state.path.clone()
    {
        state.file = None;
        rotate_log(&path);
        open_log(&mut state);
    }
    return text;
}

pub fn info(component: &str, line: &str) {
    let _ = log_at(Level::Info, component, line);
    return;
}

pub fn warn(component: &str, line: &str) {
    let _ = log_at(Level::Warn, component, line);
    return;
}

pub fn error(component: &str, line: &str) {
    let _ = log_at(Level::Error, component, line);
    return;
}

pub fn debug(component: &str, line: &str) {
    let _ = log_at(Level::Debug, component, line);
    return;
}

pub fn log(line: &str) {
    let _ = log_at(Level::Info, "", line);
    return;
}

pub fn log_tail(max: usize) -> Vec<String> {
    let state = LOG.lock().unwrap_or_else(|err| err.into_inner());
    let start = state.lines.len().saturating_sub(max);
    return state.lines[start..].to_vec();
}

fn to_wide(value: &str) -> Vec<u16> {
    return value.encode_utf16().chain(std::iter::once(0)).collect();
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use super::*;

    struct FakeHost {
        id: usize,
        dead: Arc<Mutex<usize>>,
    }

    impl PsExec for FakeHost {
        fn exec(&mut self, line: &str, timeout: Duration) -> Result<Output, PsExecError> {
            let _ = timeout;
            {
                let mut dead = self.dead.lock().unwrap_or_else(|err| err.into_inner());
                if *dead > 0 {
                    *dead -= 1;
                    return Err(PsExecError::Dead);
                }
            }
            if line == "boom" {
                return Err(PsExecError::Msg(String::from("boom")));
            }
            return Ok(Output {
                status: ExitStatus::from_raw(0),
                stdout: format!("{}:{line}", self.id).into_bytes(),
                stderr: Vec::new(),
            });
        }
    }

    fn fake_pool(dead_first: usize) -> (Arc<HostPool>, Arc<Mutex<Vec<usize>>>) {
        let spawns: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
        let counter = Arc::clone(&spawns);
        let factory: Box<HostFactory> = Box::new(move || {
            let mut seen = counter.lock().unwrap_or_else(|err| err.into_inner());
            let id = seen.len();
            seen.push(id);
            let dead = if id == 0 { dead_first } else { 0 };
            return Ok(Box::new(FakeHost {
                id,
                dead: Arc::new(Mutex::new(dead)),
            }) as Box<dyn PsExec>);
        });
        return (Arc::new(HostPool::with_factory(factory)), spawns);
    }

    fn text(output: &Output) -> String {
        return String::from_utf8_lossy(&output.stdout).into_owned();
    }

    #[test]
    fn lane_slots_are_partitioned() {
        assert_eq!(lane_slots(Lane::Scan), 0..SCAN_SLOTS);
        assert_eq!(lane_slots(Lane::Job), SCAN_SLOTS..POOL_SIZE);
        assert!(lane_slots(Lane::Scan).all(|slot| !lane_slots(Lane::Job).contains(&slot)));
        assert_eq!(lane_slots(Lane::Scan).count() + lane_slots(Lane::Job).count(), POOL_SIZE);
    }

    #[test]
    fn lanes_use_separate_hosts() {
        let (pool, _spawns) = fake_pool(0);
        let mut scan_first = pool.checkout(Lane::Scan);
        let mut scan_second = pool.checkout(Lane::Scan);
        let mut job = pool.checkout(Lane::Job);
        assert_eq!(text(&scan_first.exec("x", TIMEOUT_PROBE).unwrap()), "0:x");
        assert_eq!(text(&scan_second.exec("x", TIMEOUT_PROBE).unwrap()), "1:x");
        assert_eq!(text(&job.exec("x", TIMEOUT_PROBE).unwrap()), "2:x");
    }

    #[test]
    fn checkout_returns_its_slot_on_drop() {
        let (pool, spawns) = fake_pool(0);
        {
            let mut host = pool.checkout(Lane::Job);
            assert_eq!(text(&host.exec("a", TIMEOUT_PROBE).unwrap()), "0:a");
        }
        let mut again = pool.checkout(Lane::Job);
        assert_eq!(text(&again.exec("b", TIMEOUT_PROBE).unwrap()), "0:b");
        assert_eq!(spawns.lock().unwrap().len(), 1);
    }

    #[test]
    fn scan_waits_when_all_hosts_are_busy() {
        let (pool, _spawns) = fake_pool(0);
        let mut job = pool.checkout(Lane::Job);
        assert_eq!(text(&job.exec("x", TIMEOUT_PROBE).unwrap()), "0:x");
        let mut first = pool.checkout(Lane::Scan);
        let second = pool.checkout(Lane::Scan);
        assert_eq!(text(&first.exec("x", TIMEOUT_PROBE).unwrap()), "1:x");
        let (tx, rx) = channel();
        let handle = {
            let pool = Arc::clone(&pool);
            thread::spawn(move || {
                let mut host = pool.checkout(Lane::Scan);
                let out = host.exec("y", TIMEOUT_PROBE).map(|out| text(&out));
                let _ = tx.send(out);
            })
        };
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        drop(first);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap(),
            "1:y"
        );
        drop(second);
        handle.join().unwrap();
        drop(job);
    }

    #[test]
    fn scan_borrows_idle_job_slots_without_jobs() {
        let (pool, spawns) = fake_pool(0);
        let mut first = pool.checkout(Lane::Scan);
        let mut second = pool.checkout(Lane::Scan);
        assert_eq!(text(&first.exec("x", TIMEOUT_PROBE).unwrap()), "0:x");
        assert_eq!(text(&second.exec("x", TIMEOUT_PROBE).unwrap()), "1:x");
        let mut third = pool.checkout(Lane::Scan);
        let mut fourth = pool.checkout(Lane::Scan);
        assert_eq!(text(&third.exec("x", TIMEOUT_PROBE).unwrap()), "2:x");
        assert_eq!(text(&fourth.exec("y", TIMEOUT_PROBE).unwrap()), "3:y");
        let (tx, rx) = channel();
        let handle = {
            let pool = Arc::clone(&pool);
            thread::spawn(move || {
                let mut host = pool.checkout(Lane::Scan);
                let out = host.exec("z", TIMEOUT_PROBE).map(|out| text(&out));
                let _ = tx.send(out);
            })
        };
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        drop(first);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap(),
            "0:z"
        );
        drop(second);
        drop(third);
        drop(fourth);
        handle.join().unwrap();
        assert_eq!(spawns.lock().unwrap().len(), 4);
    }

    #[test]
    fn scan_does_not_borrow_while_a_job_is_active() {
        let (pool, _spawns) = fake_pool(0);
        let mut job = pool.checkout(Lane::Job);
        assert_eq!(text(&job.exec("x", TIMEOUT_PROBE).unwrap()), "0:x");
        let mut first = pool.checkout(Lane::Scan);
        let second = pool.checkout(Lane::Scan);
        assert_eq!(text(&first.exec("x", TIMEOUT_PROBE).unwrap()), "1:x");
        let (tx, rx) = channel();
        let handle = {
            let pool = Arc::clone(&pool);
            thread::spawn(move || {
                let mut host = pool.checkout(Lane::Scan);
                let out = host.exec("x", TIMEOUT_PROBE).map(|out| text(&out));
                let _ = tx.send(out);
            })
        };
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        drop(first);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap(),
            "1:x"
        );
        drop(second);
        drop(job);
        handle.join().unwrap();
    }

    #[test]
    fn job_keeps_priority_when_scan_holds_job_slots() {
        let (pool, _spawns) = fake_pool(0);
        let mut scan0 = pool.checkout(Lane::Scan);
        let mut scan1 = pool.checkout(Lane::Scan);
        let mut borrow0 = pool.checkout(Lane::Scan);
        let mut borrow1 = pool.checkout(Lane::Scan);
        assert_eq!(text(&scan0.exec("x", TIMEOUT_PROBE).unwrap()), "0:x");
        assert_eq!(text(&scan1.exec("x", TIMEOUT_PROBE).unwrap()), "1:x");
        assert_eq!(text(&borrow0.exec("x", TIMEOUT_PROBE).unwrap()), "2:x");
        assert_eq!(text(&borrow1.exec("x", TIMEOUT_PROBE).unwrap()), "3:x");
        let (job_tx, job_rx) = channel();
        let job_handle = {
            let pool = Arc::clone(&pool);
            thread::spawn(move || {
                let mut host = pool.checkout(Lane::Job);
                let out = host.exec("job", TIMEOUT_PROBE).map(|out| text(&out));
                let _ = job_tx.send(out);
            })
        };
        loop {
            let state = pool.state.lock().unwrap();
            if state.job_waiting == 1 {
                break;
            }
            drop(state);
            thread::sleep(Duration::from_millis(5));
        }
        let (scan_tx, scan_rx) = channel();
        let scan_handle = {
            let pool = Arc::clone(&pool);
            thread::spawn(move || {
                let mut host = pool.checkout(Lane::Scan);
                let out = host.exec("scan", TIMEOUT_PROBE).map(|out| text(&out));
                let _ = scan_tx.send(out);
            })
        };
        thread::sleep(Duration::from_millis(50));
        assert!(scan_rx.recv_timeout(Duration::from_millis(100)).is_err());
        drop(borrow0);
        assert_eq!(
            job_rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap(),
            "2:job"
        );
        drop(scan0);
        let scan = scan_rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        assert!(scan == "0:scan" || scan == "2:scan", "{scan}");
        drop(scan1);
        drop(borrow1);
        job_handle.join().unwrap();
        scan_handle.join().unwrap();
    }

    #[test]
    fn dead_host_is_respawned_once() {
        let (pool, spawns) = fake_pool(1);
        let mut host = pool.checkout(Lane::Job);
        assert_eq!(text(&host.exec("hello", TIMEOUT_PROBE).unwrap()), "1:hello");
        assert_eq!(*spawns.lock().unwrap(), vec![0, 1]);
    }

    #[test]
    fn script_error_reaches_the_caller_and_retires_the_host() {
        let (pool, spawns) = fake_pool(0);
        let mut host = pool.checkout(Lane::Scan);
        assert_eq!(host.exec("boom", TIMEOUT_PROBE).unwrap_err(), "boom");
        assert_eq!(text(&host.exec("ok", TIMEOUT_PROBE).unwrap()), "1:ok");
        assert_eq!(spawns.lock().unwrap().len(), 2);
    }

    #[test]
    fn spawn_failure_is_reported() {
        let factory: Box<HostFactory> = Box::new(|| Err(String::from("no powershell")));
        let pool = HostPool::with_factory(factory);
        let mut host = pool.checkout(Lane::Job);
        assert_eq!(
            host.exec("x", TIMEOUT_PROBE).unwrap_err(),
            "no powershell"
        );
    }

    #[test]
    fn log_lines_carry_the_thread_tag() {
        let marker = format!("tag-{}", rand_suffix());
        let inner = format!("inner {marker}");
        let outer = format!("outer {marker}");
        {
            let _tag = tag(&marker);
            log(&inner);
        }
        log(&outer);
        let lines = log_tail(500);
        let tagged = lines
            .iter()
            .find(|line| line.ends_with(&inner))
            .expect("tagged line missing");
        assert!(tagged.contains(&format!("tweak:{marker}: {inner}")), "{tagged}");
        let plain = lines
            .iter()
            .find(|line| line.ends_with(&outer))
            .expect("untagged line missing");
        assert!(plain.contains(&format!("winforge: {outer}")), "{plain}");
        assert!(!plain.contains(&format!("tweak:{marker}")), "{plain}");
    }

    #[test]
    fn log_path_is_a_single_rotating_file_under_logs() {
        let candidates = log_candidates();
        assert!(!candidates.is_empty());
        let first = &candidates[0];
        assert_eq!(first.file_name().unwrap(), "winforge.log");
        assert_eq!(first.parent().unwrap().file_name().unwrap(), "logs");
        let path = log_file_path().unwrap();
        assert_eq!(path.file_name().unwrap(), "winforge.log");
    }

    #[test]
    fn log_rotation_keeps_two_backups() {
        let dir = env::temp_dir().join(format!("winforge-log-test-{}", rand_suffix()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("winforge.log");
        let big = vec![b'x'; (LOG_MAX_BYTES as usize) + 1];
        fs::write(&path, &big).unwrap();
        fs::write(backup_path(&path, 1), b"older").unwrap();
        rotate_log(&path);
        assert!(!path.exists());
        assert_eq!(fs::read(backup_path(&path, 1)).unwrap(), big);
        assert_eq!(fs::read(backup_path(&path, 2)).unwrap(), b"older");
        fs::write(&path, &big).unwrap();
        rotate_log(&path);
        assert_eq!(fs::read(backup_path(&path, 1)).unwrap(), big);
        assert_eq!(fs::read(backup_path(&path, 2)).unwrap(), big);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn formatted_lines_have_timestamp_level_and_component() {
        let line = format_line(Level::Warn, "deploy", "hello");
        assert!(line.ends_with(" WARN  deploy: hello"), "{line}");
        assert_eq!(line.as_bytes().get(4), Some(&b'-'));
        assert!(line.contains('T') && line.ends_with("hello"));
        let info = format_line(Level::Info, "tweak:abc", "ok");
        assert!(info.ends_with(" INFO  tweak:abc: ok"), "{info}");
    }

    #[test]
    fn registered_secrets_are_redacted_from_log_lines() {
        let secret = format!("sec-{}", rand_suffix());
        let marker = format!("marker-{}", rand_suffix());
        register_secret(&secret);
        log(&format!("{marker} {secret}"));
        let lines = log_tail(500);
        let line = lines
            .iter()
            .find(|line| line.contains(&marker))
            .expect("logged line missing");
        assert!(!line.contains(&secret), "{line}");
        assert!(line.contains("<redacted>"), "{line}");
    }

    #[test]
    fn err_log_pid_parses_only_worker_temp_files() {
        assert_eq!(err_log_pid("winforge-ps-err-123-456.tmp"), Some(123));
        assert_eq!(err_log_pid("winforge-ps-err-42-7.tmp"), Some(42));
        assert_eq!(err_log_pid("winforge-ps-err-0-1.tmp"), Some(0));
        assert_eq!(err_log_pid("winforge-ps-err-x-1.tmp"), None);
        assert_eq!(err_log_pid("winforge-ps-err-123-1.log"), None);
        assert_eq!(err_log_pid("winforge-ps-123-1.tmp"), None);
        assert_eq!(err_log_pid("winforge-ps-err-.tmp"), None);
    }

    #[test]
    fn stale_err_log_selection() {
        let old = Duration::from_secs(25 * 60 * 60);
        let fresh = Duration::from_secs(60);
        let running = |pid: u32| pid == 100;
        assert!(stale_err_log("winforge-ps-err-100-1.tmp", old, &running));
        assert!(!stale_err_log("winforge-ps-err-100-1.tmp", fresh, &running));
        assert!(stale_err_log("winforge-ps-err-200-1.tmp", fresh, &running));
        assert!(stale_err_log("winforge-ps-err-200-1.tmp", old, &running));
        assert!(!stale_err_log("winforge-ps-err-bad-1.tmp", old, &running));
        assert!(!stale_err_log("other-100-1.tmp", old, &running));
    }

    struct DropHost(Arc<Mutex<usize>>);

    impl PsExec for DropHost {
        fn exec(&mut self, line: &str, timeout: Duration) -> Result<Output, PsExecError> {
            let _ = timeout;
            return Ok(Output {
                status: ExitStatus::from_raw(0),
                stdout: line.as_bytes().to_vec(),
                stderr: Vec::new(),
            });
        }
    }

    impl Drop for DropHost {
        fn drop(&mut self) {
            *self.0.lock().unwrap_or_else(|err| err.into_inner()) += 1;
        }
    }

    #[test]
    fn shutdown_ends_hosts() {
        let dropped = Arc::new(Mutex::new(0usize));
        let counter = Arc::clone(&dropped);
        let factory: Box<HostFactory> = Box::new(move || {
            return Ok(Box::new(DropHost(Arc::clone(&counter))) as Box<dyn PsExec>);
        });
        let pool = HostPool::with_factory(factory);
        {
            let mut host = pool.checkout(Lane::Job);
            assert_eq!(text(&host.exec("x", TIMEOUT_PROBE).unwrap()), "x");
            assert_eq!(text(&host.exec("y", TIMEOUT_PROBE).unwrap()), "y");
        }
        assert_eq!(*dropped.lock().unwrap(), 0);
        pool.shutdown();
        assert_eq!(*dropped.lock().unwrap(), 1);
        pool.shutdown();
        assert_eq!(*dropped.lock().unwrap(), 1);
    }
}

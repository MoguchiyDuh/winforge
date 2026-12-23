mod env_path;
mod github;
mod portable;
mod post;
pub(crate) mod scan;
#[cfg(test)]
mod tests;

use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::catalog;
use crate::schema::{App, AppSource, RequiredApp};
use crate::sys;
use crate::winget::github::execute_github;
use crate::winget::post::run_post;

pub use crate::winget::env_path::expand_percent;
pub use crate::winget::scan::{ActiveSource, AppState, ScanReport, scan};

const OP_TIMEOUT: Duration = Duration::from_secs(1800);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppTask {
    Install,
    Update,
    Uninstall,
}

impl AppTask {
    pub fn verb(self) -> &'static str {
        return match self {
            AppTask::Install => "install",
            AppTask::Update => "upgrade",
            AppTask::Uninstall => "uninstall",
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpResult {
    Ok,
    AlreadyPresent,
    NoUpdate,
    RebootRequired,
    Partial(String),
    Failed(String),
}

impl OpResult {
    pub fn label(&self) -> String {
        return match self {
            OpResult::Ok => String::from("ok"),
            OpResult::AlreadyPresent => String::from("already installed"),
            OpResult::NoUpdate => String::from("no update"),
            OpResult::RebootRequired => String::from("done, reboot required"),
            OpResult::Partial(text) => String::from(text),
            OpResult::Failed(text) => format!("FAILED ({text})"),
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEvent {
    Started {
        id: String,
        task: AppTask,
    },
    Finished {
        id: String,
        task: AppTask,
        result: OpResult,
    },
}

pub type Progress<'a> = &'a mut dyn FnMut(AppEvent);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WingetStatus {
    Ready { version: Option<String> },
    Broken,
    Missing,
}

impl WingetStatus {
    pub fn present(&self) -> bool {
        return matches!(self, WingetStatus::Ready { .. });
    }
}

pub fn winget_exe() -> Option<PathBuf> {
    if let Some(path) = find_in_path("winget.exe") {
        return Some(path);
    }
    let local = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    if let Some(local) = local {
        let candidate = local
            .join("Microsoft")
            .join("WindowsApps")
            .join("winget.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    return package_exe();
}

fn package_exe() -> Option<PathBuf> {
    let script = "$p = Get-AppxPackage -Name 'Microsoft.DesktopAppInstaller' -ErrorAction SilentlyContinue | Sort-Object Version -Descending | Select-Object -First 1\nif ($p) { Join-Path $p.InstallLocation 'winget.exe' }\n";
    let out = sys::run_script(script, sys::TIMEOUT_PROBE).ok()?;
    let text = sys::output_text(&out);
    let path = PathBuf::from(text.lines().last()?.trim());
    if path.is_file() {
        return Some(path);
    }
    return None;
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    return None;
}

pub fn winget_status() -> WingetStatus {
    let Some(exe) = winget_exe() else {
        return WingetStatus::Missing;
    };
    return match sys::run(&exe, &["--version"], sys::TIMEOUT_PROBE) {
        Ok(out) if out.status.success() => WingetStatus::Ready {
            version: parse_version(&sys::output_text(&out)),
        },
        _ => WingetStatus::Broken,
    };
}

pub fn parse_version(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let version = line.trim_start_matches(['v', 'V']).trim();
    if version.is_empty() {
        return None;
    }
    return Some(version.to_string());
}

pub fn available() -> bool {
    return winget_status().present();
}

pub fn ensure() -> Result<(), String> {
    if available() {
        return Ok(());
    }
    run_winget_script(false)?;
    if available() {
        return Ok(());
    }
    return Err(String::from("winget is still unavailable after bootstrap"));
}

pub fn ensure_app(required: &RequiredApp) -> Result<(), String> {
    let file = PathBuf::from(expand_percent(&required.file, &|name| env::var(name).ok()));
    if file.is_file() {
        return Ok(());
    }
    let Some(app) = catalog::app_groups()
        .into_iter()
        .flat_map(|group| group.app)
        .find(|app| app.id == required.id)
    else {
        return Err(format!("Unknown app '{}'.", required.id));
    };
    log::info!(target: "winget", "Installing {} (needs internet).", app.name);
    ensure().map_err(|err| format!("{} was not installed: {err}", app.name))?;
    let result = install(&app, &mut |_| {});
    if file.is_file() {
        return Ok(());
    }
    return Err(format!(
        "{} was not installed: {}",
        app.name,
        result.label()
    ));
}

pub fn repair() -> Result<String, String> {
    let text = run_winget_script(true)?;
    if !available() {
        return Err(format!("winget is still unavailable after repair: {text}"));
    }
    return Ok(text);
}

fn run_winget_script(force: bool) -> Result<String, String> {
    let Some(script) = catalog::script("winget.ps1") else {
        return Err(String::from("winget.ps1 is not embedded"));
    };
    let extra: &[&str] = if force { &["-Force"] } else { &[] };
    let out = sys::run_script_args(script, extra, sys::TIMEOUT_WINGET_SCRIPT)?;
    let text = sys::output_text(&out);
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        log::debug!(target: "winget", "winget.ps1: {}", line.trim());
    }
    if !out.status.success() {
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        let tail = lines
            .iter()
            .rev()
            .take(3)
            .rev()
            .copied()
            .collect::<Vec<_>>()
            .join("; ");
        let detail = if tail.is_empty() {
            String::from("no output")
        } else {
            tail
        };
        return Err(format!(
            "winget script failed (exit {}): {detail}",
            out.status.code().unwrap_or(-1)
        ));
    }
    return Ok(text.lines().last().unwrap_or("").trim().to_string());
}

pub fn install(app: &App, progress: Progress) -> OpResult {
    return bracket(app, AppTask::Install, progress, execute);
}

pub fn update(app: &App, progress: Progress) -> OpResult {
    return bracket(app, AppTask::Update, progress, execute);
}

pub fn uninstall(app: &App, progress: Progress) -> OpResult {
    return bracket(app, AppTask::Uninstall, progress, execute);
}

pub fn run(app: &App, task: AppTask, progress: Progress) -> OpResult {
    return match task {
        AppTask::Install => install(app, progress),
        AppTask::Update => update(app, progress),
        AppTask::Uninstall => uninstall(app, progress),
    };
}

fn bracket<F>(app: &App, task: AppTask, progress: Progress, run: F) -> OpResult
where
    F: FnOnce(&App, AppTask) -> OpResult,
{
    progress(AppEvent::Started {
        id: app.id.clone(),
        task,
    });
    let result = run(app, task);
    progress(AppEvent::Finished {
        id: app.id.clone(),
        task,
        result: result.clone(),
    });
    return result;
}

fn execute(app: &App, task: AppTask) -> OpResult {
    let result = if app.source == Some(AppSource::Github) {
        execute_github(app, task)
    } else {
        execute_winget(app, task)
    };
    if task == AppTask::Uninstall
        || !matches!(result, OpResult::Ok | OpResult::RebootRequired)
        || app.post.is_empty()
    {
        return result;
    }
    return post_result(task, result, run_post(app));
}

fn post_result(task: AppTask, result: OpResult, post: Result<(), String>) -> OpResult {
    let Err(err) = post else {
        return result;
    };
    let base = if task == AppTask::Update {
        "updated"
    } else {
        "installed"
    };
    let reboot = if matches!(result, OpResult::RebootRequired) {
        ", reboot required"
    } else {
        ""
    };
    return OpResult::Partial(format!("{base}{reboot}, {err}"));
}

const ERROR_ADMIN_CONTEXT: u32 = 0x8A15_007D;
const ERROR_HASH_MISMATCH: u32 = 0x8A15_0011;

fn execute_winget(app: &App, task: AppTask) -> OpResult {
    let Some(exe) = winget_exe() else {
        return OpResult::Failed(String::from("winget not found"));
    };
    let (code, text) = match run_winget(&exe, &task_args(app, task)) {
        Ok(result) => result,
        Err(err) => return OpResult::Failed(err),
    };
    let mut code = code;
    let mut text = text;
    if retry_machine_scope(app, task, code) {
        log::info!(
            target: "winget",
            "winget install {}: user-scope portable blocked while elevated, retrying with machine scope",
            app.id
        );
        let args = task_args_scoped(app, task, true);
        match run_winget(&exe, &args) {
            Ok(result) => {
                code = result.0;
                text = result.1;
            }
            Err(err) => return OpResult::Failed(err),
        }
    }
    let result = classify(task, code);
    if matches!(result, OpResult::Failed(_))
        && let Some(line) = text.lines().rev().find(|line| !line.trim().is_empty())
    {
        log::error!(
            target: "winget",
            "winget {} {} [{}] failed: {}",
            task.verb(),
            app.id,
            app.package_id(),
            line.trim()
        );
    }
    log::info!(
        target: "winget",
        "winget {} {} [{}] exit {code}",
        task.verb(),
        app.id,
        app.package_id()
    );
    return result;
}

fn retry_machine_scope(app: &App, task: AppTask, code: i32) -> bool {
    return task == AppTask::Install
        && app.source != Some(AppSource::Msstore)
        && code as u32 == ERROR_ADMIN_CONTEXT;
}

fn run_winget(exe: &Path, args: &[String]) -> Result<(i32, String), String> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = sys::run(exe, &refs, sys::TIMEOUT_WINGET_INSTALL)?;
    return Ok((out.status.code().unwrap_or(-1), sys::output_text(&out)));
}

fn task_args(app: &App, task: AppTask) -> Vec<String> {
    return task_args_scoped(app, task, false);
}

fn task_args_scoped(app: &App, task: AppTask, machine_scope: bool) -> Vec<String> {
    let mut args: Vec<String> = vec![
        String::from(task.verb()),
        String::from("--exact"),
        String::from("--id"),
        String::from(app.package_id()),
        String::from("--silent"),
        String::from("--accept-source-agreements"),
        String::from("--disable-interactivity"),
    ];
    if task != AppTask::Uninstall {
        args.push(String::from("--accept-package-agreements"));
    }
    if let Some(source) = app.source {
        args.push(String::from("--source"));
        args.push(String::from(source.label()));
    }
    if machine_scope {
        args.push(String::from("--scope"));
        args.push(String::from("machine"));
    }
    if task != AppTask::Uninstall
        && let Some(override_args) = app.override_.as_deref()
    {
        args.push(String::from("--override"));
        args.push(String::from(override_args));
    }
    return args;
}

fn classify(task: AppTask, code: i32) -> OpResult {
    let hex = code as u32;
    return match hex {
        0 => OpResult::Ok,
        0x8A150109 | 0x8A15010B => OpResult::RebootRequired,
        0x8A150061 | 0x8A15010D => OpResult::AlreadyPresent,
        0x8A15010E => match task {
            AppTask::Install => OpResult::AlreadyPresent,
            _ => OpResult::NoUpdate,
        },
        0x8A15002B | 0x8A15004F => OpResult::NoUpdate,
        0x8A150001 => OpResult::Failed(String::from("internal winget error")),
        0x8A150002 => OpResult::Failed(String::from("invalid winget arguments")),
        0x8A150006 => OpResult::Failed(String::from("ShellExecute failed")),
        0x8A150008 => OpResult::Failed(String::from("download failed")),
        0x8A15000F => OpResult::Failed(String::from("source data missing; repair winget")),
        0x8A150012 => OpResult::Failed(String::from("source name does not exist")),
        0x8A150014 => OpResult::Failed(String::from("no package found")),
        0x8A150015 => OpResult::Failed(String::from("no sources defined")),
        0x8A150019 => OpResult::Failed(String::from("needs admin")),
        ERROR_ADMIN_CONTEXT => OpResult::Failed(String::from(
            "admin context cannot change a user-scope package",
        )),
        ERROR_HASH_MISMATCH => OpResult::Failed(String::from("installer hash mismatch")),
        0x8A15001B => OpResult::Failed(String::from("Store client blocked by policy")),
        0x8A15001C => OpResult::Failed(String::from("Store app blocked by policy")),
        0x8A15001E => OpResult::Failed(String::from("Store install failed")),
        0x8A15002D => OpResult::Failed(String::from("installer security check failed")),
        0x8A15002F => OpResult::Failed(String::from("no uninstall information")),
        0x8A150030 => OpResult::Failed(String::from("uninstall command failed")),
        0x8A15003A => OpResult::Failed(String::from("blocked by group policy")),
        0x8A150045 => OpResult::Failed(String::from("cannot open source; repair winget")),
        0x8A150049 => OpResult::Failed(String::from("MSI install failed")),
        0x8A150050 => OpResult::Failed(String::from("upgrade version unknown")),
        0x8A150056 => OpResult::Failed(String::from("installer refuses admin context")),
        0x8A150068 => OpResult::Failed(String::from("package is pinned")),
        0x8A15006D => OpResult::Failed(String::from("a required service is busy")),
        0x8A150101 => OpResult::Failed(String::from("application is running")),
        0x8A150102 => OpResult::Failed(String::from("another installation in progress")),
        0x8A150103 => OpResult::Failed(String::from("file in use")),
        0x8A150104 => OpResult::Failed(String::from("missing dependency")),
        0x8A150105 => OpResult::Failed(String::from("disk full")),
        0x8A150107 => OpResult::Failed(String::from("no network")),
        0x8A15010A => OpResult::Failed(String::from("reboot required before install")),
        0x8A15010C => OpResult::Failed(String::from("cancelled by user")),
        0x8A15010F => OpResult::Failed(String::from("blocked by policy")),
        0x8A150113 => OpResult::Failed(String::from("not supported by this system")),
        0x8A150114 => OpResult::Failed(String::from("installer cannot upgrade in place")),
        0x8A150115 => OpResult::Failed(String::from("custom installer error")),
        other => OpResult::Failed(format!("0x{other:08X}")),
    };
}

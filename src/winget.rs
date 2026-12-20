use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};
use winreg::RegKey;
use winreg::enums::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY, KEY_WRITE,
    REG_EXPAND_SZ,
};
use winreg::RegValue;

use crate::catalog;
use crate::schema::{App, AppSource};
use crate::sys;

const SCAN_TIMEOUT: Duration = Duration::from_secs(300);
const OP_TIMEOUT: Duration = Duration::from_secs(1800);
const POST_TIMEOUT: Duration = Duration::from_secs(600);
const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
const MACHINE_ENV_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
const USER_ENV_KEY: &str = "Environment";
const VERSION_MARKER: &str = ".winforge-version";
const UPGRADE_ARGS: [&str; 5] = [
    "upgrade",
    "--include-unknown",
    "--accept-source-agreements",
    "--disable-interactivity",
    "--nowarn",
];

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
pub struct UpdateInfo {
    pub version: String,
    pub source: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GithubScan {
    pub installed: Option<String>,
    pub latest: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanReport {
    pub installed: BTreeMap<String, String>,
    pub updates: BTreeMap<String, Vec<UpdateInfo>>,
    pub github: BTreeMap<String, GithubScan>,
    pub errors: Vec<String>,
}

impl ScanReport {
    pub fn installed_version(&self, id: &str) -> Option<&str> {
        let key = find_key(&self.installed, id)?;
        return self.installed.get(key.as_str()).map(String::as_str);
    }

    pub fn update_for(&self, app: &App) -> Option<&UpdateInfo> {
        let key = find_key(&self.updates, app.package_id())?;
        let list = self.updates.get(key.as_str())?;
        let wanted = app.source.unwrap_or(AppSource::Winget).label();
        if let Some(info) = list
            .iter()
            .find(|info| info.source.eq_ignore_ascii_case(wanted))
        {
            return Some(info);
        }
        return list.first();
    }

    fn variant_status(&self, app: &App) -> (bool, AppState) {
        if app.source == Some(AppSource::Github) {
            let entry = self.github.get(&app.id);
            let installed = entry.and_then(|scan| scan.installed.as_deref());
            let latest = entry.and_then(|scan| scan.latest.as_deref());
            if let (Some(installed), Some(latest)) = (installed, latest)
                && version_cmp(latest, installed) == Ordering::Greater
            {
                return (true, AppState::Update(String::from(latest)));
            }
            if installed.is_some() {
                return (true, AppState::Installed);
            }
            return (false, AppState::Missing);
        }
        if let Some(update) = self.update_for(app) {
            return (true, AppState::Update(update.version.clone()));
        }
        if self.installed_version(app.package_id()).is_some() {
            return (true, AppState::Installed);
        }
        return (false, AppState::Missing);
    }

    pub fn active_source(&self, app: &App) -> Option<ActiveSource> {
        let (installed, _) = self.variant_status(app);
        if installed {
            return Some(ActiveSource::Primary);
        }
        let fallback = app.fallback_variant()?;
        let (installed, _) = self.variant_status(&fallback);
        if installed {
            return Some(ActiveSource::Fallback);
        }
        return None;
    }

    pub fn state(&self, app: &App) -> AppState {
        let (installed, state) = self.variant_status(app);
        if installed {
            return state;
        }
        if let Some(fallback) = app.fallback_variant() {
            let (installed, state) = self.variant_status(&fallback);
            if installed {
                return state;
            }
        }
        return AppState::Missing;
    }

    pub fn installed_version_for(&self, app: &App) -> Option<&str> {
        let variant = match self.active_source(app)? {
            ActiveSource::Primary => app.clone(),
            ActiveSource::Fallback => app.fallback_variant()?,
        };
        if variant.source == Some(AppSource::Github) {
            return self
                .github
                .get(&variant.id)
                .and_then(|scan| scan.installed.as_deref());
        }
        return self.installed_version(variant.package_id());
    }

    pub fn variant_for_installed(&self, app: &App) -> App {
        return match self.active_source(app) {
            Some(ActiveSource::Fallback) => {
                app.fallback_variant().unwrap_or_else(|| app.clone())
            }
            _ => app.clone(),
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveSource {
    Primary,
    Fallback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppState {
    Missing,
    Installed,
    Update(String),
}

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

pub fn scan(apps: &[App]) -> Result<ScanReport, String> {
    let mut report = ScanReport::default();
    match winget_exe() {
        Some(exe) => {
            match scan_installed(&exe) {
                Ok(installed) => report.installed = installed,
                Err(err) => report.errors.push(format!("installed scan: {err}")),
            }
            match scan_updates(&exe) {
                Ok(updates) => report.updates = updates,
                Err(err) => report.errors.push(format!("update scan: {err}")),
            }
        }
        None => report.errors.push(String::from("winget not found")),
    }
    for app in apps {
        let github = if app.source == Some(AppSource::Github) {
            Some(app.clone())
        } else {
            app.fallback_variant()
                .filter(|variant| variant.source == Some(AppSource::Github))
        };
        let Some(github) = github else {
            continue;
        };
        let (state, errors) = scan_github(&github);
        for error in errors {
            report.errors.push(format!("{}: {error}", app.id));
        }
        report.github.insert(app.id.clone(), state);
    }
    return Ok(report);
}

fn scan_github(app: &App) -> (GithubScan, Vec<String>) {
    return scan_github_with(app, github_latest);
}

fn scan_github_with(
    app: &App,
    fetch: impl FnOnce(&str) -> Result<Release, String>,
) -> (GithubScan, Vec<String>) {
    let mut state = GithubScan::default();
    let mut errors: Vec<String> = Vec::new();
    if app.portable {
        match portable_plan(app, &local_app_data()) {
            Ok(plan) => state.installed = read_marker(&plan.marker),
            Err(err) => errors.push(err),
        }
    } else {
        state.installed = uninstall_entry(app).map(|entry| entry.version);
    }
    if state.installed.is_some() {
        match app.repo.as_deref() {
            Some(repo) => match fetch(repo) {
                Ok(release) => state.latest = Some(release.tag_name),
                Err(err) => state.error = Some(err),
            },
            None => state.error = Some(String::from("github app has no repo")),
        }
    }
    return (state, errors);
}

fn scan_installed(exe: &Path) -> Result<BTreeMap<String, String>, String> {
    let path = scan_path();
    let target = path.to_string_lossy().to_string();
    let args = vec![
        "export",
        "-o",
        target.as_str(),
        "--include-versions",
        "--accept-source-agreements",
    ];
    let run = sys::run(exe, &args, SCAN_TIMEOUT);
    let text = fs::read_to_string(&path).ok();
    let _ = fs::remove_file(&path);
    let code = run.as_ref().ok().map(|out| out.status.code().unwrap_or(-1));
    let Some(text) = text else {
        return Err(match &run {
            Ok(_) => format!(
                "winget export wrote no file (exit {})",
                code.unwrap_or(-1)
            ),
            Err(err) => err.clone(),
        });
    };
    return parse_export(&text).map_err(|err| match code {
        Some(code) if !text.trim().is_empty() => format!("{err} (exit {code})"),
        _ => err,
    });
}

fn scan_updates(exe: &Path) -> Result<BTreeMap<String, Vec<UpdateInfo>>, String> {
    let out = sys::run(exe, &UPGRADE_ARGS, SCAN_TIMEOUT)?;
    let text = sys::output_text(&out);
    let updates = parse_upgrades(&text);
    if !out.status.success() && updates.is_empty() {
        return Err(format!(
            "winget upgrade listing failed (exit {})",
            out.status.code().unwrap_or(-1)
        ));
    }
    return Ok(updates);
}

fn scan_path() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    return sys::temp_file(&format!(
        "winforge-winget-{}-{nanos}.json",
        std::process::id()
    ));
}

#[derive(Debug, Default, Deserialize)]
struct ExportFile {
    #[serde(default, rename = "Sources")]
    sources: Vec<ExportSource>,
    #[serde(default, rename = "Packages")]
    packages: Vec<ExportPackage>,
}

#[derive(Debug, Default, Deserialize)]
struct ExportSource {
    #[serde(default, rename = "Packages")]
    packages: Vec<ExportPackage>,
}

#[derive(Debug, Default, Deserialize)]
struct ExportPackage {
    #[serde(default, rename = "PackageIdentifier")]
    id: String,
    #[serde(default, rename = "Version")]
    version: String,
}

fn parse_export(text: &str) -> Result<BTreeMap<String, String>, String> {
    let file: ExportFile = serde_json::from_str(text)
        .map_err(|err| format!("cannot parse winget export JSON: {err}"))?;
    let mut installed = BTreeMap::new();
    for package in file
        .sources
        .iter()
        .flat_map(|source| source.packages.iter())
        .chain(file.packages.iter())
    {
        let id = package.id.trim();
        if id.is_empty()
            || id.eq_ignore_ascii_case("unknown")
            || id.eq_ignore_ascii_case("<unknown>")
        {
            continue;
        }
        installed.insert(String::from(id), package.version.trim().to_string());
    }
    return Ok(installed);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    Name,
    Id,
    Version,
    Available,
    Source,
}

const HEADER_LABELS: [(&str, Column); 5] = [
    ("name", Column::Name),
    ("id", Column::Id),
    ("version", Column::Version),
    ("available", Column::Available),
    ("source", Column::Source),
];

fn parse_upgrades(text: &str) -> BTreeMap<String, Vec<UpdateInfo>> {
    let mut updates: BTreeMap<String, Vec<UpdateInfo>> = BTreeMap::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut index = 0;
    while index < lines.len() {
        let Some(starts) = parse_header(lines[index]) else {
            index += 1;
            continue;
        };
        index += 1;
        while index < lines.len() {
            let line = lines[index];
            index += 1;
            let trimmed = line.trim();
            if trimmed.is_empty() || is_table_note(trimmed) {
                break;
            }
            if trimmed.chars().all(|c| c == '-' || c == ' ') {
                continue;
            }
            if parse_header(line).is_some() {
                break;
            }
            let Some((id, info)) = parse_row(line, &starts) else {
                break;
            };
            let entry = updates.entry(id).or_default();
            if !entry.contains(&info) {
                entry.push(info);
            }
        }
    }
    return updates;
}

fn parse_row(line: &str, starts: &[(usize, Column)]) -> Option<(String, UpdateInfo)> {
    let chars: Vec<char> = line.chars().collect();
    let cell = |column: Column| -> Option<String> {
        let pos = starts.iter().position(|(_, col)| *col == column)?;
        let start = starts[pos].0;
        if start >= chars.len() {
            return Some(String::new());
        }
        let end = starts
            .get(pos + 1)
            .map(|(next, _)| *next)
            .unwrap_or(chars.len())
            .min(chars.len());
        return Some(cell_text(&chars, start, end));
    };
    let id = trim_truncated(&cell(Column::Id)?);
    let available = cell(Column::Available).unwrap_or_default();
    let source = cell(Column::Source).unwrap_or_default();
    if id.is_empty() || id.contains(char::is_whitespace) || available.contains(char::is_whitespace) {
        return None;
    }
    let info = UpdateInfo {
        version: available,
        source: if source.is_empty() {
            String::from("winget")
        } else {
            source
        },
    };
    return Some((id, info));
}

fn is_table_note(trimmed: &str) -> bool {
    let lower = trimmed.to_lowercase();
    return lower.contains("upgrades available")
        || lower.contains("explicit targeting")
        || lower.contains("cannot be determined")
        || lower.contains("package found matching");
}

fn parse_header(line: &str) -> Option<Vec<(usize, Column)>> {
    let lower = line.to_lowercase();
    if lower.chars().count() != line.chars().count() {
        return None;
    }
    let mut starts: Vec<(usize, Column)> = Vec::new();
    let mut from = 0usize;
    for (label, column) in HEADER_LABELS {
        let found = lower.get(from..)?.find(label)? + from;
        let index = lower.get(..found)?.chars().count();
        if starts.iter().any(|(start, _)| *start == index) {
            return None;
        }
        starts.push((index, column));
        from = found + label.len();
    }
    return Some(starts);
}

fn cell_text(chars: &[char], start: usize, end: usize) -> String {
    return chars[start..end]
        .iter()
        .collect::<String>()
        .trim()
        .to_string();
}

fn trim_truncated(cell: &str) -> String {
    let trimmed = cell.trim();
    if let Some(stripped) = trimmed.strip_suffix('…') {
        return stripped.trim().to_string();
    }
    if let Some(stripped) = trimmed.strip_suffix("...") {
        return stripped.trim().to_string();
    }
    return trimmed.to_string();
}

fn find_key<'a, V>(map: &'a BTreeMap<String, V>, id: &str) -> Option<&'a String> {
    if let Some(key) = map.keys().find(|key| key.eq_ignore_ascii_case(id)) {
        return Some(key);
    }
    return map.keys().find(|key| {
        key.len() < id.len()
            && id.is_char_boundary(key.len())
            && id.get(..key.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(key))
    });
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
    if code != 0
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
    return classify(task, code);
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

#[derive(Debug, Clone, Deserialize)]
struct Release {
    #[serde(default, rename = "tag_name")]
    tag_name: String,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct ReleaseAsset {
    #[serde(default)]
    name: String,
    #[serde(default, rename = "browser_download_url")]
    url: String,
}

impl ReleaseAsset {
    fn extension(&self) -> String {
        return Path::new(&self.name)
            .extension()
            .map(|ext| ext.to_string_lossy().to_lowercase())
            .unwrap_or_default();
    }
}

#[derive(Debug, Clone)]
struct UninstallEntry {
    version: String,
    uninstall: Option<String>,
    quiet_uninstall: Option<String>,
}

fn parse_release(text: &str) -> Result<Release, String> {
    let release: Release = serde_json::from_str(text)
        .map_err(|err| format!("cannot parse GitHub release JSON: {err}"))?;
    if release.tag_name.trim().is_empty() {
        return Err(String::from("GitHub release has no tag_name"));
    }
    return Ok(release);
}

fn github_latest(repo: &str) -> Result<Release, String> {
    return cached_latest(repo, fetch_latest);
}

fn release_cache() -> &'static Mutex<BTreeMap<String, Result<Release, String>>> {
    static CACHE: OnceLock<Mutex<BTreeMap<String, Result<Release, String>>>> = OnceLock::new();
    return CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
}

fn cached_latest(
    repo: &str,
    fetch: impl FnOnce(&str) -> Result<Release, String>,
) -> Result<Release, String> {
    let key = repo.to_ascii_lowercase();
    let mut cache = release_cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    if let Some(hit) = cache.get(&key) {
        return hit.clone();
    }
    let result = fetch(repo);
    cache.insert(key, result.clone());
    return result;
}

fn fetch_latest(repo: &str) -> Result<Release, String> {
    let path = temp_dir().join(format!("release-{}.json", safe_name(repo)));
    let _ = fs::remove_file(&path);
    let target = path.to_string_lossy().to_string();
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let args = vec![
        "-fsSL",
        "--max-time",
        "60",
        "-H",
        "User-Agent: winforge",
        "-H",
        "Accept: application/vnd.github+json",
        "-o",
        target.as_str(),
        url.as_str(),
    ];
    let curl = sys::system32("curl.exe");
    let out = match sys::run(&curl, &args, Duration::from_secs(90)) {
        Ok(out) => out,
        Err(err) => return Err(format!("cannot run curl.exe: {err}")),
    };
    let text = fs::read_to_string(&path).ok();
    let _ = fs::remove_file(&path);
    if !out.status.success() {
        let detail = sys::output_text(&out);
        let detail = detail.lines().last().unwrap_or("").trim().to_string();
        return Err(format!(
            "GitHub release lookup failed (exit {}){}{}",
            out.status.code().unwrap_or(-1),
            if detail.is_empty() { "" } else { ": " },
            detail
        ));
    }
    let Some(text) = text else {
        return Err(String::from("GitHub release lookup wrote no file"));
    };
    return parse_release(&text);
}

fn download(url: &str, dest: &Path) -> Result<(), String> {
    let target = dest.to_string_lossy().to_string();
    let args = vec![
        "-fsSL",
        "--max-time",
        "900",
        "-H",
        "User-Agent: winforge",
        "-o",
        target.as_str(),
        url,
    ];
    let curl = sys::system32("curl.exe");
    let out = sys::run(&curl, &args, Duration::from_secs(960))?;
    if !out.status.success() {
        return Err(format!(
            "installer download failed (exit {})",
            out.status.code().unwrap_or(-1)
        ));
    }
    if !dest.is_file() {
        return Err(String::from("installer download produced no file"));
    }
    return Ok(());
}

fn execute_github(app: &App, task: AppTask) -> OpResult {
    return match (task, app.portable) {
        (AppTask::Uninstall, true) => portable_uninstall(app),
        (AppTask::Uninstall, false) => github_uninstall(app),
        (_, true) => portable_install(app),
        (_, false) => github_install(app),
    };
}

fn github_install(app: &App) -> OpResult {
    let Some(repo) = app.repo.as_deref() else {
        return OpResult::Failed(String::from("github app has no repo"));
    };
    let Some(pattern) = app.asset.as_deref() else {
        return OpResult::Failed(String::from("github app has no asset"));
    };
    let release = match github_latest(repo) {
        Ok(release) => release,
        Err(err) => return OpResult::Failed(err),
    };
    let Some(asset) = select_asset(&release.assets, pattern, app.asset_exclude.as_deref()) else {
        return OpResult::Failed(format!(
            "no asset matches {pattern} in {}",
            release.tag_name
        ));
    };
    let name = format!(
        "{}-{}-{}",
        safe_name(repo),
        safe_name(&release.tag_name),
        safe_name(&asset.name)
    );
    let path = temp_dir().join(name);
    if let Err(err) = download(&asset.url, &path) {
        return OpResult::Failed(err);
    }
    log::info!(
        target: "winget",
        "github {}: {} {}",
        app.id,
        release.tag_name,
        asset.name
    );
    let result = run_installer(&path, app.args.as_deref());
    let _ = fs::remove_file(&path);
    return result;
}

fn github_uninstall(app: &App) -> OpResult {
    let Some(entry) = uninstall_entry(app) else {
        return OpResult::Failed(String::from("not installed"));
    };
    let Some(command) = entry.quiet_uninstall.or(entry.uninstall) else {
        return OpResult::Failed(String::from("no uninstall string in the registry"));
    };
    if let Some(args) = msi_uninstall_args(&command) {
        return run_process(&sys::system32("msiexec.exe"), &args, true);
    }
    let (program, args) = split_command(&command);
    if program.as_os_str().is_empty() {
        return OpResult::Failed(format!("cannot parse uninstall command: {command}"));
    }
    return run_process(&program, &args, false);
}

fn uninstall_entry(app: &App) -> Option<UninstallEntry> {
    let pattern = app.match_.as_deref().unwrap_or(&app.name).trim().to_lowercase();
    if pattern.is_empty() {
        return None;
    }
    for (hive, view) in [
        (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY),
        (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
        (HKEY_CURRENT_USER, KEY_WOW64_64KEY),
    ] {
        let Ok(root) =
            RegKey::predef(hive).open_subkey_with_flags(UNINSTALL_KEY, KEY_READ | view)
        else {
            continue;
        };
        for name in root.enum_keys().flatten() {
            let Ok(key) = root.open_subkey_with_flags(&name, KEY_READ | view) else {
                continue;
            };
            let Ok(display) = key.get_value::<String, _>("DisplayName") else {
                continue;
            };
            if !display.to_lowercase().starts_with(&pattern) {
                continue;
            }
            if key.get_value::<u32, _>("SystemComponent").unwrap_or(0) == 1 {
                continue;
            }
            return Some(UninstallEntry {
                version: key.get_value::<String, _>("DisplayVersion").unwrap_or_default(),
                uninstall: key.get_value::<String, _>("UninstallString").ok(),
                quiet_uninstall: key.get_value::<String, _>("QuietUninstallString").ok(),
            });
        }
    }
    return None;
}

fn run_installer(file: &Path, args: Option<&str>) -> OpResult {
    let extension = file
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    return match extension.as_str() {
        "msi" => {
            let mut argv = vec![
                String::from("/i"),
                file.to_string_lossy().to_string(),
                String::from("/qn"),
                String::from("/norestart"),
            ];
            if let Some(extra) = args {
                argv.extend(sys::split_args(extra));
            }
            run_process(&sys::system32("msiexec.exe"), &argv, true)
        }
        "exe" => match args {
            Some(extra) => run_process(file, &sys::split_args(extra), false),
            None => OpResult::Failed(String::from(".exe asset needs args")),
        },
        other => OpResult::Failed(format!("unsupported installer type '.{other}'")),
    };
}

fn run_process(program: &Path, args: &[String], msi: bool) -> OpResult {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = match sys::run(program, &refs, OP_TIMEOUT) {
        Ok(out) => out,
        Err(err) => return OpResult::Failed(err),
    };
    let code = out.status.code().unwrap_or(-1);
    if !out.status.success()
        && let Some(line) = sys::output_text(&out)
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
    {
        log::warn!(target: "installer", "{}: {}", program.display(), line.trim());
    }
    log::info!(target: "installer", "{} exit {code}", program.display());
    return classify_installer(code, msi);
}

fn classify_installer(code: i32, msi: bool) -> OpResult {
    return match code {
        0 => OpResult::Ok,
        3010 | 1641 => OpResult::RebootRequired,
        1638 => OpResult::AlreadyPresent,
        5 => OpResult::Failed(String::from("needs admin")),
        1602 => OpResult::Failed(String::from("cancelled by user")),
        1603 => OpResult::Failed(String::from("installer failed")),
        1605 => OpResult::Failed(String::from("product is not installed")),
        1618 => OpResult::Failed(String::from("another installation in progress")),
        1625 => OpResult::Failed(String::from("blocked by policy")),
        1633 => OpResult::Failed(String::from("unsupported platform")),
        _ => match msi {
            true => OpResult::Failed(format!("msiexec exit {code}")),
            false => OpResult::Failed(format!("installer exit {code}")),
        },
    };
}

fn split_command(command: &str) -> (PathBuf, Vec<String>) {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return (PathBuf::new(), Vec::new());
    }
    if !trimmed.starts_with('"') {
        let lower = trimmed.to_lowercase();
        for marker in [".exe", ".com", ".bat", ".cmd", ".msi"] {
            if let Some(index) = lower.find(marker) {
                let end = index + marker.len();
                let program = trimmed.get(..end).unwrap_or(trimmed);
                let rest = trimmed.get(end..).unwrap_or("").trim();
                return (PathBuf::from(program), sys::split_args(rest));
            }
        }
    }
    let mut tokens = sys::split_args(trimmed);
    if tokens.is_empty() {
        return (PathBuf::new(), Vec::new());
    }
    let program = PathBuf::from(tokens.remove(0));
    return (program, tokens);
}

fn msi_uninstall_args(command: &str) -> Option<Vec<String>> {
    if !command.to_lowercase().contains("msiexec") {
        return None;
    }
    let guid = braced_guid(command)?;
    return Some(vec![
        String::from("/x"),
        guid,
        String::from("/qn"),
        String::from("/norestart"),
    ]);
}

fn braced_guid(text: &str) -> Option<String> {
    let start = text.find('{')?;
    let offset = text.get(start..)?.find('}')?;
    return Some(text.get(start..=start + offset)?.to_string());
}

fn version_cmp(left: &str, right: &str) -> Ordering {
    let left = version_parts(left);
    let right = version_parts(right);
    for index in 0..left.len().max(right.len()) {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        if a != b {
            return a.cmp(&b);
        }
    }
    return Ordering::Equal;
}

fn version_parts(text: &str) -> Vec<u64> {
    let text = text.trim().trim_start_matches(['v', 'V']);
    let mut parts: Vec<u64> = Vec::new();
    for part in text.split(['.', '-', '+', '_', ' ']) {
        if part.is_empty() {
            continue;
        }
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        parts.push(digits.parse().unwrap_or(0));
    }
    return parts;
}

fn temp_dir() -> PathBuf {
    let dir = sys::temp_file("winforge");
    let _ = fs::create_dir_all(&dir);
    return dir;
}

fn safe_name(text: &str) -> String {
    return text
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect();
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PortablePlan {
    dir: PathBuf,
    bin_dir: Option<PathBuf>,
    bin_pattern: Option<String>,
    marker: PathBuf,
}

fn portable_plan(app: &App, local: &Path) -> Result<PortablePlan, String> {
    if app.id.trim().is_empty() {
        return Err(String::from("app has no id"));
    }
    let dir = local
        .join("Programs")
        .join("winforge")
        .join(safe_name(&app.id));
    let mut bin_dir: Option<PathBuf> = None;
    let mut bin_pattern: Option<String> = None;
    if let Some(bin) = app.bin.as_deref() {
        if bin.contains(['*', '?']) {
            bin_pattern = Some(bin.to_string());
        } else {
            let mut path = dir.clone();
            for part in bin.split(['/', '\\']).filter(|part| !part.is_empty() && *part != ".") {
                if part == ".." {
                    return Err(format!("bin must stay inside the app dir: {bin}"));
                }
                path.push(part);
            }
            bin_dir = Some(path);
        }
    }
    let marker = dir.join(VERSION_MARKER);
    return Ok(PortablePlan {
        dir,
        bin_dir,
        bin_pattern,
        marker,
    });
}

fn resolve_glob_dir(root: &Path, pattern: &str) -> Option<PathBuf> {
    let segments: Vec<&str> = pattern
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if segments.is_empty() {
        return None;
    }
    let mut current: Vec<PathBuf> = vec![root.to_path_buf()];
    for segment in segments {
        let wildcard = segment.contains(['*', '?']);
        let mut next: Vec<PathBuf> = Vec::new();
        for base in &current {
            if wildcard {
                let Ok(entries) = fs::read_dir(base) else {
                    continue;
                };
                let mut names: Vec<_> = entries
                    .flatten()
                    .filter(|entry| {
                        entry.file_type().is_ok_and(|kind| kind.is_dir())
                    })
                    .map(|entry| entry.file_name())
                    .collect();
                names.sort();
                for name in names {
                    if sys::glob_match(segment, &name.to_string_lossy()) {
                        next.push(base.join(name));
                    }
                }
            } else {
                let path = base.join(segment);
                if path.is_dir() {
                    next.push(path);
                }
            }
        }
        current = next;
        if current.is_empty() {
            return None;
        }
    }
    return current.into_iter().next();
}

fn resolve_bin_dir(plan: &mut PortablePlan) -> Result<Option<PathBuf>, String> {
    if let Some(pattern) = plan.bin_pattern.clone() {
        let Some(path) = resolve_glob_dir(&plan.dir, &pattern) else {
            return Err(format!("archive has no directory matching {pattern}"));
        };
        plan.bin_dir = Some(path);
    }
    if let Some(bin_dir) = plan.bin_dir.as_deref()
        && !bin_dir.is_dir()
    {
        return Err(format!(
            "archive has no {} directory",
            bin_dir.display()
        ));
    }
    return Ok(plan.bin_dir.clone());
}

fn local_app_data() -> PathBuf {
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local);
    }
    if let Some(profile) = env::var_os("USERPROFILE") {
        return PathBuf::from(profile).join("AppData").join("Local");
    }
    return sys::temp_file("winforge-local");
}

fn read_marker(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let tag = text.trim();
    if tag.is_empty() {
        return None;
    }
    return Some(tag.to_string());
}

fn write_marker(path: &Path, tag: &str) -> Result<(), String> {
    return fs::write(path, format!("{tag}\n"))
        .map_err(|err| format!("cannot write {}: {err}", path.display()));
}

fn select_asset<'a>(
    assets: &'a [ReleaseAsset],
    pattern: &str,
    exclude: Option<&str>,
) -> Option<&'a ReleaseAsset> {
    return assets.iter().find(|asset| {
        sys::glob_match(pattern, &asset.name)
            && !exclude.is_some_and(|exclude| sys::glob_match(exclude, &asset.name))
    });
}

fn portable_install(app: &App) -> OpResult {
    let mut plan = match portable_plan(app, &local_app_data()) {
        Ok(plan) => plan,
        Err(err) => return OpResult::Failed(err),
    };
    let Some(repo) = app.repo.as_deref() else {
        return OpResult::Failed(String::from("github app has no repo"));
    };
    let Some(pattern) = app.asset.as_deref() else {
        return OpResult::Failed(String::from("github app has no asset"));
    };
    let release = match github_latest(repo) {
        Ok(release) => release,
        Err(err) => return OpResult::Failed(err),
    };
    let Some(asset) = select_asset(&release.assets, pattern, app.asset_exclude.as_deref()) else {
        return OpResult::Failed(format!(
            "no asset matches {pattern} in {}",
            release.tag_name
        ));
    };
    let name = format!(
        "{}-{}-{}",
        safe_name(repo),
        safe_name(&release.tag_name),
        safe_name(&asset.name)
    );
    let temp = temp_dir().join(name);
    if let Err(err) = download(&asset.url, &temp) {
        return OpResult::Failed(err);
    }
    log::info!(
        target: "winget",
        "github {}: {} {} (portable)",
        app.id,
        release.tag_name,
        asset.name
    );
    let extension = asset.extension().to_lowercase();
    let result = match extension.as_str() {
        "zip" => extract_zip(&temp, &plan),
        "exe" => copy_exe(&temp, &plan, app, &asset.name),
        other => OpResult::Failed(format!("unsupported portable asset '.{other}'")),
    };
    let _ = fs::remove_file(&temp);
    if result != OpResult::Ok {
        return result;
    }
    let bin_dir = match resolve_bin_dir(&mut plan) {
        Ok(bin_dir) => bin_dir,
        Err(err) => {
            let _ = fs::remove_dir_all(&plan.dir);
            return OpResult::Failed(err);
        }
    };
    if let Err(err) = write_marker(&plan.marker, &release.tag_name) {
        return OpResult::Failed(err);
    }
    if bin_dir.is_some()
        && let Err(err) = remove_user_paths_under(&plan.dir)
    {
        return OpResult::Partial(format!("installed, PATH cleanup failed: {err}"));
    }
    if let Some(bin_dir) = bin_dir.as_deref()
        && let Err(err) = ensure_user_path(&bin_dir.to_string_lossy())
    {
        return OpResult::Partial(format!("installed, PATH update failed: {err}"));
    }
    return OpResult::Ok;
}

fn extract_zip(archive: &Path, plan: &PortablePlan) -> OpResult {
    if plan.dir.exists()
        && let Err(err) = fs::remove_dir_all(&plan.dir)
    {
        return OpResult::Failed(format!(
            "cannot replace {}: {err}",
            plan.dir.display()
        ));
    }
    if let Err(err) = fs::create_dir_all(&plan.dir) {
        return OpResult::Failed(format!(
            "cannot create {}: {err}",
            plan.dir.display()
        ));
    }
    let args = vec![
        String::from("-xf"),
        archive.to_string_lossy().to_string(),
        String::from("-C"),
        plan.dir.to_string_lossy().to_string(),
    ];
    return run_process(&sys::system32("tar.exe"), &args, false);
}

fn copy_exe(source: &Path, plan: &PortablePlan, app: &App, asset_name: &str) -> OpResult {
    if let Err(err) = fs::create_dir_all(&plan.dir) {
        return OpResult::Failed(format!(
            "cannot create {}: {err}",
            plan.dir.display()
        ));
    }
    let target = plan.dir.join(app.bin_name.as_deref().unwrap_or(asset_name));
    return match fs::copy(source, &target) {
        Ok(_) => OpResult::Ok,
        Err(err) => OpResult::Failed(format!("cannot copy {}: {err}", target.display())),
    };
}

fn portable_uninstall(app: &App) -> OpResult {
    let plan = match portable_plan(app, &local_app_data()) {
        Ok(plan) => plan,
        Err(err) => return OpResult::Failed(err),
    };
    if read_marker(&plan.marker).is_none() && !plan.dir.exists() {
        return OpResult::Failed(String::from("not installed"));
    }
    let path_cleanup = remove_user_paths_under(&plan.dir).and_then(|_| {
        let bin_dir = match plan.bin_pattern.as_deref() {
            Some(pattern) if plan.dir.is_dir() => resolve_glob_dir(&plan.dir, pattern),
            _ => plan.bin_dir.clone(),
        };
        match bin_dir {
            Some(bin_dir) => remove_user_path(&bin_dir.to_string_lossy()),
            None => Ok(()),
        }
    });
    let removed = match fs::remove_dir_all(&plan.dir) {
        Ok(()) => OpResult::Ok,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            OpResult::Failed(String::from("not installed"))
        }
        Err(err) => OpResult::Failed(format!("cannot remove {}: {err}", plan.dir.display())),
    };
    if removed != OpResult::Ok {
        return removed;
    }
    if let Err(err) = path_cleanup {
        return OpResult::Partial(format!("removed, PATH cleanup failed: {err}"));
    }
    return OpResult::Ok;
}

fn run_post(app: &App) -> Result<(), String> {
    let path = merged_path();
    let mut run = |program: &str, args: &[String]| -> Result<(), String> {
        return run_post_step(program, args, &path);
    };
    return run_steps(&app.post, &mut run);
}

fn run_steps<F>(commands: &[String], run: &mut F) -> Result<(), String>
where
    F: FnMut(&str, &[String]) -> Result<(), String>,
{
    for (index, command) in commands.iter().enumerate() {
        let tokens = sys::split_args(command);
        let Some(program) = tokens.first() else {
            return Err(format!("post step {} failed: empty command", index + 1));
        };
        if let Err(err) = run(program, &tokens[1..]) {
            return Err(format!("post step {} failed: {err}", index + 1));
        }
    }
    return Ok(());
}

fn run_post_step(program: &str, args: &[String], path: &str) -> Result<(), String> {
    let (program, shell) =
        resolve_program(program, path).ok_or_else(|| format!("{program} not found"))?;
    let out = if shell {
        let mut line = format!("\"{}\"", program.display());
        for arg in args {
            line.push(' ');
            line.push_str(arg);
        }
        sys::run_env(
            &sys::system32("cmd.exe"),
            &["/d", "/s", "/c", &line],
            Some(("PATH", path)),
            POST_TIMEOUT,
        )?
    } else {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        sys::run_env(&program, &refs, Some(("PATH", path)), POST_TIMEOUT)?
    };
    let text = sys::output_text(&out);
    for line in text.lines().filter(|line| !line.trim().is_empty()).take(3) {
        log::debug!(target: "post", "post: {}", line.trim());
    }
    if !out.status.success() {
        return Err(format!("exit {}", out.status.code().unwrap_or(-1)));
    }
    return Ok(());
}

fn resolve_program(name: &str, path: &str) -> Option<(PathBuf, bool)> {
    if name.contains(['/', '\\', ':']) {
        let program = PathBuf::from(name);
        if !program.is_file() {
            return None;
        }
        let shell = is_script(&program);
        return Some((program, shell));
    }
    for dir in path.split(';') {
        let dir = dir.trim();
        if dir.is_empty() {
            continue;
        }
        let base = Path::new(dir);
        for candidate in [
            name.to_string(),
            format!("{name}.exe"),
            format!("{name}.cmd"),
            format!("{name}.bat"),
            format!("{name}.com"),
        ] {
            let full = base.join(&candidate);
            if full.is_file() {
                let shell = is_script(&full);
                return Some((full, shell));
            }
        }
    }
    return None;
}

fn is_script(path: &Path) -> bool {
    return path.extension().and_then(OsStr::to_str).is_some_and(|ext| {
        ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat")
    });
}

fn registry_path(hive: winreg::HKEY, subkey: &str) -> Option<String> {
    let key = RegKey::predef(hive)
        .open_subkey_with_flags(subkey, KEY_READ)
        .ok()?;
    return key.get_value::<String, _>("Path").ok();
}

fn merged_path() -> String {
    let lookup = |name: &str| env::var(name).ok();
    return join_env_paths(
        &[
            registry_path(HKEY_LOCAL_MACHINE, MACHINE_ENV_KEY).unwrap_or_default(),
            registry_path(HKEY_CURRENT_USER, USER_ENV_KEY).unwrap_or_default(),
            env::var("PATH").unwrap_or_default(),
        ],
        &lookup,
    );
}

fn join_env_paths(parts: &[String], lookup: &dyn Fn(&str) -> Option<String>) -> String {
    let mut merged: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for part in parts {
        for segment in part.split(';') {
            let segment = segment.trim();
            if segment.is_empty() {
                continue;
            }
            let expanded = expand_percent(segment, lookup);
            let key = path_key(&expanded, lookup);
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            merged.push(expanded);
        }
    }
    return merged.join(";");
}

pub fn expand_percent(text: &str, lookup: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let name = &after[..end];
        match lookup(name) {
            Some(value) => out.push_str(&value),
            None => {
                out.push('%');
                out.push_str(name);
                out.push('%');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    return out;
}

fn path_key(segment: &str, lookup: &dyn Fn(&str) -> Option<String>) -> String {
    let expanded = expand_percent(segment.trim(), lookup);
    return expanded
        .trim()
        .trim_end_matches(['\\', '/'])
        .to_lowercase();
}

fn merge_path(
    current: &str,
    entry: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let wanted = path_key(entry, lookup);
    if wanted.is_empty() {
        return None;
    }
    let present = current
        .split(';')
        .any(|segment| !segment.trim().is_empty() && path_key(segment, lookup) == wanted);
    if present {
        return None;
    }
    let trimmed = current.trim().trim_end_matches(';');
    if trimmed.is_empty() {
        return Some(entry.trim().to_string());
    }
    return Some(format!("{};{}", trimmed, entry.trim()));
}

fn remove_path(
    current: &str,
    entry: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let wanted = path_key(entry, lookup);
    if wanted.is_empty() {
        return None;
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut changed = false;
    for segment in current.split(';') {
        let trimmed = segment.trim();
        if trimmed.is_empty() {
            continue;
        }
        if path_key(trimmed, lookup) == wanted {
            changed = true;
            continue;
        }
        kept.push(trimmed);
    }
    if !changed {
        return None;
    }
    return Some(kept.join(";"));
}

fn open_user_env(write: bool) -> Result<RegKey, String> {
    let root = RegKey::predef(HKEY_CURRENT_USER);
    let flags = if write { KEY_READ | KEY_WRITE } else { KEY_READ };
    return match root.open_subkey_with_flags(USER_ENV_KEY, flags) {
        Ok(key) => Ok(key),
        Err(err) if write && err.kind() == std::io::ErrorKind::NotFound => root
            .create_subkey(USER_ENV_KEY)
            .map(|(key, _)| key)
            .map_err(|err| format!("cannot create HKCU\\Environment: {err}")),
        Err(err) => Err(format!("cannot open HKCU\\Environment: {err}")),
    };
}

fn write_user_path(key: &RegKey, value: &str) -> Result<(), String> {
    let mut bytes: Vec<u8> = value.encode_utf16().flat_map(u16::to_le_bytes).collect();
    bytes.extend_from_slice(&[0, 0]);
    return key
        .set_raw_value("Path", &RegValue {
            bytes: bytes.into(),
            vtype: REG_EXPAND_SZ,
        })
        .map_err(|err| format!("cannot write HKCU\\Environment Path: {err}"));
}

fn ensure_user_path(entry: &str) -> Result<(), String> {
    let key = open_user_env(true)?;
    let current = key.get_value::<String, _>("Path").unwrap_or_default();
    let lookup = |name: &str| env::var(name).ok();
    let Some(merged) = merge_path(&current, entry, &lookup) else {
        return Ok(());
    };
    write_user_path(&key, &merged)?;
    broadcast_environment();
    return Ok(());
}

fn remove_user_path(entry: &str) -> Result<(), String> {
    let key = open_user_env(true)?;
    let current = key.get_value::<String, _>("Path").unwrap_or_default();
    let lookup = |name: &str| env::var(name).ok();
    let Some(reduced) = remove_path(&current, entry, &lookup) else {
        return Ok(());
    };
    write_user_path(&key, &reduced)?;
    broadcast_environment();
    return Ok(());
}

fn remove_user_paths_under(prefix: &Path) -> Result<(), String> {
    let key = open_user_env(true)?;
    let current = key.get_value::<String, _>("Path").unwrap_or_default();
    let lookup = |name: &str| env::var(name).ok();
    let base = path_key(&prefix.to_string_lossy(), &lookup).replace('/', "\\");
    if base.is_empty() {
        return Ok(());
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut changed = false;
    for segment in current.split(';') {
        let trimmed = segment.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = path_key(trimmed, &lookup).replace('/', "\\");
        if key == base || key.starts_with(&format!("{base}\\")) {
            changed = true;
            continue;
        }
        kept.push(trimmed);
    }
    if !changed {
        return Ok(());
    }
    write_user_path(&key, &kept.join(";"))?;
    broadcast_environment();
    return Ok(());
}

fn broadcast_environment() {
    let message: Vec<u16> = "Environment\0".encode_utf16().collect();
    let mut result: usize = 0;
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            message.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            5000,
            &mut result,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::AppGroup;

    const EXPORT_SAMPLE: &str = r#"{
    "$schema": "https://aka.ms/winget-packages.schema.2.0.json",
    "CreationDate": "2026-12-14T08:00:00.000-00:00",
    "Sources": [
        {
            "Packages": [
                { "PackageIdentifier": "Microsoft.PowerShell", "Version": "7.4.6.0" },
                { "PackageIdentifier": "Git.Git", "Version": "2.47.1" },
                { "PackageIdentifier": "Valve.Steam", "Version": "1.0" }
            ],
            "SourceDetails": {
                "Argument": "https://cdn.winget.microsoft.com/cache",
                "Identifier": "Microsoft.Winget.Source_8wekyb3d8bbwe",
                "Name": "winget",
                "Type": "Microsoft.PreIndexed.Package"
            }
        },
        {
            "Packages": [
                { "PackageIdentifier": "9NBLGGH516XP", "Version": "2.3.0.0" }
            ],
            "SourceDetails": {
                "Argument": "https://storeedgefd.dsx.mp.microsoft.com/v9.0",
                "Identifier": "StoreEdgeFD",
                "Name": "msstore",
                "Type": "Microsoft.Rest"
            }
        }
    ]
}
"#;

    const UPGRADE_SAMPLE: &str = "\
Name                                  Id                                      Version       Available     Source
-----------------------------------------------------------------------------------------------------------
Microsoft Visual Studio Code          Microsoft.VisualStudioCode              1.95.3        1.96.0        winget
PowerToys                             Microsoft.PowerToys                     0.86.0        0.87.0        winget
EarTrumpet                            9NBLGGH516XP                            2.2.0.0       2.3.0.0       msstore
ÜberTool                              Some.Publisher.UeberTool                1.0.0         1.1.0         winget
非常长的应用程序名称                            Some.Publisher.LongPackageIdentifier    1.0.0         2.0.0         winget
Truncated Name That Does Not Fit The …Some.Publisher.TruncatedApplicationIden…3.1.0         3.2.0         winget
Pinned App                            Some.Pinned.App                         1.5.0         1.6.0         winget
4 upgrades available.

The following packages have an upgrade available, but require explicit targeting for upgrade:
Name          Id                    Version       Available     Source
------------------------------------------------------------------
Unknown App   Some.Unknown.App      Unknown       9.9.9         winget
";

    fn app(id: &str, source: Option<AppSource>, override_: Option<&str>) -> App {
        return App {
            name: String::from("Test App"),
            desc: String::from("Test application"),
            id: String::from(id),
            source,
            override_: override_.map(String::from),
            repo: None,
            asset: None,
            args: None,
            match_: None,
            asset_exclude: None,
            post: Vec::new(),
            portable: false,
            bin: None,
            bin_name: None,
            fallback: None,
            package_override: None,
            via_fallback: false,
        };
    }

    fn group(text: &str) -> AppGroup {
        return toml::from_str::<AppGroup>(text).expect("apps TOML must parse");
    }

    #[test]
    fn export_sources_and_versions_parse() {
        let installed = parse_export(EXPORT_SAMPLE).expect("export JSON");
        assert_eq!(installed.len(), 4);
        assert_eq!(
            installed.get("Microsoft.PowerShell").map(String::as_str),
            Some("7.4.6.0")
        );
        assert_eq!(installed.get("9NBLGGH516XP").map(String::as_str), Some("2.3.0.0"));
        assert_eq!(installed.get("Git.Git").map(String::as_str), Some("2.47.1"));
    }

    #[test]
    fn export_flat_packages_parse() {
        let text = r#"{ "Packages": [ { "PackageIdentifier": "Git.Git" } ] }"#;
        let installed = parse_export(text).expect("flat export JSON");
        assert_eq!(installed.get("Git.Git").map(String::as_str), Some(""));
    }

    #[test]
    fn export_rejects_garbage() {
        assert!(parse_export("not json").is_err());
        assert!(parse_export("").is_err());
        let empty = parse_export(r#"{ "Sources": [] }"#).expect("empty export");
        assert!(empty.is_empty());
    }

    #[test]
    fn upgrade_table_parses_versions_and_sources() {
        let updates = parse_upgrades(UPGRADE_SAMPLE);
        assert_eq!(
            updates
                .get("Microsoft.VisualStudioCode")
                .map(|list| list[0].version.as_str()),
            Some("1.96.0")
        );
        assert_eq!(
            updates
                .get("9NBLGGH516XP")
                .map(|list| list[0].source.as_str()),
            Some("msstore")
        );
        assert_eq!(updates.get("Pinned App"), None);
        assert_eq!(
            updates
                .get("Some.Pinned.App")
                .map(|list| list[0].version.as_str()),
            Some("1.6.0")
        );
        assert_eq!(
            updates
                .get("Some.Unknown.App")
                .map(|list| list[0].version.as_str()),
            Some("9.9.9")
        );
        assert_eq!(updates.len(), 8);
    }

    #[test]
    fn upgrade_table_handles_unicode_and_truncation() {
        let updates = parse_upgrades(UPGRADE_SAMPLE);
        assert_eq!(
            updates
                .get("Some.Publisher.UeberTool")
                .map(|list| list[0].version.as_str()),
            Some("1.1.0")
        );
        assert_eq!(
            updates
                .get("Some.Publisher.LongPackageIdentifier")
                .map(|list| list[0].version.as_str()),
            Some("2.0.0")
        );
        assert_eq!(
            updates
                .get("Some.Publisher.TruncatedApplicationIden")
                .map(|list| list[0].version.as_str()),
            Some("3.2.0")
        );
    }

    #[test]
    fn truncated_ids_match_state() {
        let report = ScanReport {
            installed: BTreeMap::new(),
            updates: parse_upgrades(UPGRADE_SAMPLE),
            github: BTreeMap::new(),
            errors: Vec::new(),
        };
        let long = app("Some.Publisher.TruncatedApplicationIdentifier", None, None);
        assert_eq!(report.state(&long), AppState::Update(String::from("3.2.0")));
        let unknown = app("Some.Other.App", None, None);
        assert_eq!(report.state(&unknown), AppState::Missing);
    }

    #[test]
    fn state_prefers_declared_source() {
        let mut report = ScanReport::default();
        let mut both = Vec::new();
        both.push(UpdateInfo {
            version: String::from("1.1"),
            source: String::from("winget"),
        });
        both.push(UpdateInfo {
            version: String::from("2.2"),
            source: String::from("msstore"),
        });
        report.updates.insert(String::from("Vendor.App"), both);
        let winget_app = app("Vendor.App", None, None);
        let store_app = app("Vendor.App", Some(AppSource::Msstore), None);
        assert_eq!(
            report.state(&winget_app),
            AppState::Update(String::from("1.1"))
        );
        assert_eq!(
            report.state(&store_app),
            AppState::Update(String::from("2.2"))
        );
    }

    #[test]
    fn installed_is_reported_without_update() {
        let mut report = ScanReport::default();
        report.installed.insert(String::from("Git.Git"), String::from("2.47.1"));
        assert_eq!(
            report.state(&app("git.git", None, None)),
            AppState::Installed
        );
        assert_eq!(
            report.installed_version("Git.Git"),
            Some("2.47.1")
        );
    }

    #[test]
    fn empty_upgrade_output_is_empty() {
        assert!(parse_upgrades("No installed package found matching input criteria.").is_empty());
        assert!(parse_upgrades("").is_empty());
    }

    #[test]
    fn version_text_is_normalised() {
        assert_eq!(parse_version("v1.11.430\n"), Some(String::from("1.11.430")));
        assert_eq!(parse_version("  V1.2\n"), Some(String::from("1.2")));
        assert_eq!(parse_version("\n\n"), None);
        assert_eq!(parse_version("v"), None);
    }

    #[test]
    fn exit_codes_map_to_results() {
        assert_eq!(classify(AppTask::Install, 0), OpResult::Ok);
        assert_eq!(
            classify(AppTask::Install, 0x8A15010Du32 as i32),
            OpResult::AlreadyPresent
        );
        assert_eq!(
            classify(AppTask::Install, 0x8A150061u32 as i32),
            OpResult::AlreadyPresent
        );
        assert_eq!(
            classify(AppTask::Install, 0x8A15010Eu32 as i32),
            OpResult::AlreadyPresent
        );
        assert_eq!(
            classify(AppTask::Update, 0x8A15010Eu32 as i32),
            OpResult::NoUpdate
        );
        assert_eq!(
            classify(AppTask::Update, 0x8A15002Bu32 as i32),
            OpResult::NoUpdate
        );
        assert_eq!(
            classify(AppTask::Update, 0x8A15004Fu32 as i32),
            OpResult::NoUpdate
        );
        assert_eq!(
            classify(AppTask::Install, 0x8A150109u32 as i32),
            OpResult::RebootRequired
        );
        assert_eq!(
            classify(AppTask::Uninstall, 0x8A150030u32 as i32),
            OpResult::Failed(String::from("uninstall command failed"))
        );
        assert_eq!(
            classify(AppTask::Update, 0x8A150068u32 as i32),
            OpResult::Failed(String::from("package is pinned"))
        );
        assert_eq!(
            classify(AppTask::Install, 0x8A150045u32 as i32),
            OpResult::Failed(String::from("cannot open source; repair winget"))
        );
        assert_eq!(
            classify(AppTask::Install, 0x12345678),
            OpResult::Failed(String::from("0x12345678"))
        );
    }

    #[test]
    fn result_labels_are_readable() {
        assert_eq!(OpResult::Ok.label(), "ok");
        assert_eq!(OpResult::AlreadyPresent.label(), "already installed");
        assert_eq!(OpResult::NoUpdate.label(), "no update");
        assert_eq!(
            OpResult::RebootRequired.label(),
            "done, reboot required"
        );
        assert_eq!(
            OpResult::Failed(String::from("disk full")).label(),
            "FAILED (disk full)"
        );
    }

    #[test]
    fn install_command_is_silent_and_exact() {
        let args = task_args(&app("Git.Git", None, None), AppTask::Install);
        assert_eq!(
            args,
            vec![
                "install",
                "--exact",
                "--id",
                "Git.Git",
                "--silent",
                "--accept-source-agreements",
                "--disable-interactivity",
                "--accept-package-agreements",
            ]
        );
    }

    #[test]
    fn portable_retry_requests_machine_scope() {
        let target = app("BurntSushi.ripgrep.MSVC", None, None);
        let args = task_args_scoped(&target, AppTask::Install, true);
        let scope = args.iter().position(|arg| arg == "--scope");
        assert_eq!(scope, Some(args.len() - 2));
        assert_eq!(args.last().map(String::as_str), Some("machine"));
        let with_override = app("Vendor.App", None, Some("--quiet --wait"));
        let args = task_args_scoped(&with_override, AppTask::Install, true);
        let scope = args.iter().position(|arg| arg == "--scope").unwrap();
        let override_pos = args.iter().position(|arg| arg == "--override").unwrap();
        assert!(scope + 1 < override_pos);
    }

    #[test]
    fn admin_context_retry_is_install_only_and_not_store() {
        let winget_app = app("BurntSushi.ripgrep.MSVC", None, None);
        assert!(retry_machine_scope(
            &winget_app,
            AppTask::Install,
            ERROR_ADMIN_CONTEXT as i32
        ));
        assert!(!retry_machine_scope(
            &winget_app,
            AppTask::Update,
            ERROR_ADMIN_CONTEXT as i32
        ));
        assert!(!retry_machine_scope(
            &winget_app,
            AppTask::Install,
            0x8A15_0011u32 as i32
        ));
        let store_app = app("9NBLGGH516XP", Some(AppSource::Msstore), None);
        assert!(!retry_machine_scope(
            &store_app,
            AppTask::Install,
            ERROR_ADMIN_CONTEXT as i32
        ));
    }

    #[test]
    fn elevated_scope_errors_map_to_results() {
        assert_eq!(
            classify(AppTask::Install, ERROR_ADMIN_CONTEXT as i32),
            OpResult::Failed(String::from(
                "admin context cannot change a user-scope package"
            ))
        );
        assert_eq!(
            classify(AppTask::Install, ERROR_HASH_MISMATCH as i32),
            OpResult::Failed(String::from("installer hash mismatch"))
        );
    }

    #[test]
    fn install_command_carries_msstore_source() {
        let args = task_args(
            &app("9NBLGGH516XP", Some(AppSource::Msstore), None),
            AppTask::Install,
        );
        let source = args.iter().position(|arg| arg == "--source");
        assert_eq!(source, Some(8));
        assert_eq!(args.get(9).map(String::as_str), Some("msstore"));
    }

    #[test]
    fn install_command_keeps_override() {
        let args = task_args(
            &app(
                "Microsoft.VisualStudio.2022.BuildTools",
                Some(AppSource::Winget),
                Some("--quiet --wait --norestart"),
            ),
            AppTask::Install,
        );
        assert_eq!(
            args.get(args.len() - 2).map(String::as_str),
            Some("--override")
        );
        assert_eq!(
            args.last().map(String::as_str),
            Some("--quiet --wait --norestart")
        );
    }

    #[test]
    fn update_command_uses_upgrade() {
        let args = task_args(
            &app(
                "Microsoft.VisualStudio.2022.BuildTools",
                None,
                Some("--quiet"),
            ),
            AppTask::Update,
        );
        assert_eq!(args.first().map(String::as_str), Some("upgrade"));
        assert!(args.contains(&String::from("--override")));
        assert!(!args.contains(&String::from("--include-unknown")));
    }

    #[test]
    fn uninstall_command_drops_install_only_flags() {
        let args = task_args(
            &app(
                "Microsoft.VisualStudio.2022.BuildTools",
                Some(AppSource::Winget),
                Some("--quiet --add VCTools"),
            ),
            AppTask::Uninstall,
        );
        assert_eq!(args.first().map(String::as_str), Some("uninstall"));
        assert!(args.contains(&String::from("--silent")));
        assert!(!args.contains(&String::from("--accept-package-agreements")));
        assert!(!args.contains(&String::from("--override")));
        assert_eq!(args.last().map(String::as_str), Some("winget"));
    }

    #[test]
    fn progress_events_bracket_the_task() {
        let mut events: Vec<AppEvent> = Vec::new();
        let mut sink = |event: AppEvent| events.push(event);
        let target = app("Vendor.App", None, None);
        let report = bracket(&target, AppTask::Install, &mut sink, |_, _| {
            OpResult::Failed(String::from("stub failure"))
        });
        assert_eq!(report, OpResult::Failed(String::from("stub failure")));
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0],
            AppEvent::Started {
                id: String::from("Vendor.App"),
                task: AppTask::Install,
            }
        );
        assert_eq!(
            events[1],
            AppEvent::Finished {
                id: String::from("Vendor.App"),
                task: AppTask::Install,
                result: OpResult::Failed(String::from("stub failure")),
            }
        );
    }

    #[test]
    fn apps_toml_requires_desc() {
        let missing = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\nid = \"Vendor.App\"\n";
        assert!(toml::from_str::<AppGroup>(missing).is_err());
        let ok = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"Plain one-line description\"\nid = \"Vendor.App\"\n";
        let parsed = group(ok);
        assert_eq!(parsed.app[0].desc, "Plain one-line description");
    }

    #[test]
    fn catalog_apps_have_short_descriptions() {
        let mut seen = 0;
        for app_group in catalog::app_groups() {
            for app in &app_group.app {
                seen += 1;
                let len = app.desc.chars().count();
                assert!(!app.desc.trim().is_empty(), "app {} has no desc", app.id);
                assert!(
                    len <= 80,
                    "app {} desc is {len} characters",
                    app.id
                );
                assert!(
                    !app.desc.contains('\n') && !app.desc.contains('\r'),
                    "app {} desc is not a single line",
                    app.id
                );
                assert_eq!(app.desc.trim(), app.desc, "app {} desc has padding", app.id);
            }
        }
        assert!(seen >= 60);
    }

    const RELEASE_SAMPLE: &str = r###"{
  "url": "https://api.github.com/repos/rustdesk/rustdesk/releases/270000000",
  "assets_url": "https://api.github.com/repos/rustdesk/rustdesk/releases/270000000/assets",
  "upload_url": "https://uploads.github.com/repos/rustdesk/rustdesk/releases/270000000/assets{?name,label}",
  "html_url": "https://github.com/rustdesk/rustdesk/releases/tag/1.5.5",
  "id": 270000000,
  "author": { "login": "rustdesk", "id": 1, "node_id": "MDQ6VXNlcjE=", "type": "User" },
  "node_id": "RE_kwDOBdM3M84QGm3A",
  "tag_name": "1.5.5",
  "target_commitish": "master",
  "name": "1.5.5",
  "draft": false,
  "immutable": false,
  "prerelease": false,
  "created_at": "2026-11-20T08:00:00Z",
  "published_at": "2026-11-20T08:12:00Z",
  "assets": [
    {
      "url": "https://api.github.com/repos/rustdesk/rustdesk/releases/assets/1001",
      "id": 1001,
      "node_id": "RA_kwDOBdM3M84ADQ",
      "name": "rustdesk-1.5.5-x86_64.msi",
      "label": "",
      "uploader": { "login": "github-actions[bot]", "id": 41898282, "type": "Bot" },
      "content_type": "application/x-msi",
      "state": "uploaded",
      "size": 30214144,
      "download_count": 12345,
      "created_at": "2026-11-20T08:03:00Z",
      "updated_at": "2026-11-20T08:05:00Z",
      "browser_download_url": "https://github.com/rustdesk/rustdesk/releases/download/1.5.5/rustdesk-1.5.5-x86_64.msi"
    },
    {
      "name": "rustdesk-1.5.5-x86_64.exe",
      "browser_download_url": "https://github.com/rustdesk/rustdesk/releases/download/1.5.5/rustdesk-1.5.5-x86_64.exe"
    },
    {
      "name": "rustdesk-1.5.5-aarch64.msi",
      "browser_download_url": "https://github.com/rustdesk/rustdesk/releases/download/1.5.5/rustdesk-1.5.5-aarch64.msi"
    },
    {
      "name": "rustdesk-1.5.5-x86-sciter.exe",
      "browser_download_url": "https://github.com/rustdesk/rustdesk/releases/download/1.5.5/rustdesk-1.5.5-x86-sciter.exe"
    },
    {
      "name": "rustdesk-1.5.5-arm64.apk",
      "browser_download_url": "https://github.com/rustdesk/rustdesk/releases/download/1.5.5/rustdesk-1.5.5-arm64.apk"
    }
  ],
  "tarball_url": "https://api.github.com/repos/rustdesk/rustdesk/tarball/1.5.5",
  "zipball_url": "https://api.github.com/repos/rustdesk/rustdesk/zipball/1.5.5",
  "body": "## What's Changed\r\n* update\r\n"
}"###;

    fn github_app(id: &str, repo: &str, asset: &str, args: Option<&str>, match_: Option<&str>) -> App {
        return App {
            name: String::from("Test App"),
            desc: String::from("Test application"),
            id: String::from(id),
            source: Some(AppSource::Github),
            override_: None,
            repo: Some(String::from(repo)),
            asset: Some(String::from(asset)),
            args: args.map(String::from),
            match_: match_.map(String::from),
            asset_exclude: None,
            post: Vec::new(),
            portable: false,
            bin: None,
            bin_name: None,
            fallback: None,
            package_override: None,
            via_fallback: false,
        };
    }

    fn portable_app(id: &str, bin: Option<&str>, bin_name: Option<&str>) -> App {
        let mut app = github_app(id, "vendor/repo", "app-*.zip", None, None);
        app.portable = true;
        app.bin = bin.map(String::from);
        app.bin_name = bin_name.map(String::from);
        return app;
    }

    fn lookup(name: &str) -> Option<String> {
        return match name {
            "TEMP" => Some(String::from(r"C:\Temp")),
            "LOCALAPPDATA" => Some(String::from(r"C:\Users\test\AppData\Local")),
            _ => None,
        };
    }

    #[test]
    fn release_json_parses_real_shape() {
        let release = parse_release(RELEASE_SAMPLE).expect("release JSON");
        assert_eq!(release.tag_name, "1.5.5");
        assert_eq!(release.assets.len(), 5);
        assert_eq!(release.assets[0].name, "rustdesk-1.5.5-x86_64.msi");
        assert_eq!(
            release.assets[0].url,
            "https://github.com/rustdesk/rustdesk/releases/download/1.5.5/rustdesk-1.5.5-x86_64.msi"
        );
    }

    #[test]
    fn release_lookups_are_cached_per_repo() {
        let mut calls = 0;
        for _ in 0..3 {
            let release = cached_latest("winforge-test/cache", |repo| {
                calls += 1;
                Ok(Release {
                    tag_name: format!("v1-{repo}"),
                    assets: Vec::new(),
                })
            })
            .expect("cached release");
            assert_eq!(release.tag_name, "v1-winforge-test/cache");
        }
        assert_eq!(calls, 1);
    }

    #[test]
    fn release_errors_are_cached_per_repo() {
        let mut calls = 0;
        for _ in 0..2 {
            let result = cached_latest("Winforge-Test/Error", |_| {
                calls += 1;
                Err(String::from("rate limited"))
            });
            assert_eq!(result.expect_err("cached error"), "rate limited");
        }
        assert_eq!(calls, 1);
    }

    #[test]
    fn scan_github_skips_network_for_missing_apps() {
        let app = portable_app("winforge-scan-skip-test", None, None);
        let plan = portable_plan(&app, &local_app_data()).expect("portable plan");
        let _ = fs::remove_dir_all(&plan.dir);
        let mut calls = 0;
        let (state, errors) = scan_github_with(&app, |_| {
            calls += 1;
            Err(String::from("must not fetch"))
        });
        assert_eq!(calls, 0);
        assert_eq!(state.installed, None);
        assert_eq!(state.latest, None);
        assert_eq!(state.error, None);
        assert!(errors.is_empty());
    }

    #[test]
    fn scan_github_fetches_latest_only_for_installed_apps() {
        let app = portable_app("winforge-scan-installed-test", None, None);
        let plan = portable_plan(&app, &local_app_data()).expect("portable plan");
        let _ = fs::remove_dir_all(&plan.dir);
        fs::create_dir_all(&plan.dir).expect("temp dir");
        write_marker(&plan.marker, "v1.0.0").expect("marker");
        let mut calls = 0;
        let (state, errors) = scan_github_with(&app, |repo| {
            calls += 1;
            assert_eq!(repo, "vendor/repo");
            Ok(Release {
                tag_name: String::from("v2.0.0"),
                assets: Vec::new(),
            })
        });
        assert_eq!(calls, 1);
        assert_eq!(state.installed.as_deref(), Some("v1.0.0"));
        assert_eq!(state.latest.as_deref(), Some("v2.0.0"));
        assert_eq!(state.error, None);
        assert!(errors.is_empty());
        let _ = fs::remove_dir_all(&plan.dir);
    }

    #[test]
    fn scan_github_lookup_errors_stay_on_the_app() {
        let app = portable_app("winforge-scan-error-test", None, None);
        let plan = portable_plan(&app, &local_app_data()).expect("portable plan");
        let _ = fs::remove_dir_all(&plan.dir);
        fs::create_dir_all(&plan.dir).expect("temp dir");
        write_marker(&plan.marker, "v1.0.0").expect("marker");
        let (state, errors) = scan_github_with(&app, |_| {
            Err(String::from("GitHub release lookup failed (exit 22): 403"))
        });
        assert_eq!(state.installed.as_deref(), Some("v1.0.0"));
        assert_eq!(state.latest, None);
        assert_eq!(
            state.error.as_deref(),
            Some("GitHub release lookup failed (exit 22): 403")
        );
        assert!(errors.is_empty());
        let mut report = ScanReport::default();
        report.github.insert(app.id.clone(), state);
        assert_eq!(report.state(&app), AppState::Installed);
        let _ = fs::remove_dir_all(&plan.dir);
    }

    #[test]
    fn release_json_rejects_garbage() {
        assert!(parse_release("not json").is_err());
        assert!(parse_release(r#"{ "assets": [] }"#).is_err());
        let minimal = parse_release(r#"{ "tag_name": "v2.0.0" }"#).expect("minimal release");
        assert_eq!(minimal.tag_name, "v2.0.0");
        assert!(minimal.assets.is_empty());
    }

    #[test]
    fn assets_select_one_glob() {
        let release = parse_release(RELEASE_SAMPLE).expect("release JSON");
        let chosen = release
            .assets
            .iter()
            .find(|asset| sys::glob_match("rustdesk-*-x86_64.msi", &asset.name));
        assert_eq!(
            chosen.map(|asset| asset.name.as_str()),
            Some("rustdesk-1.5.5-x86_64.msi")
        );
        let exe = release
            .assets
            .iter()
            .find(|asset| sys::glob_match("rustdesk-?.?.?-x86_64.exe", &asset.name));
        assert_eq!(
            exe.map(|asset| asset.name.as_str()),
            Some("rustdesk-1.5.5-x86_64.exe")
        );
        assert!(
            !release
                .assets
                .iter()
                .any(|asset| sys::glob_match("rustdesk-*-aarch64.msi", &asset.name)
                    && asset.name.contains("x86_64"))
        );
    }

    #[test]
    fn glob_matching_rules() {
        assert!(sys::glob_match("a*b", "ab"));
        assert!(sys::glob_match("a*b", "axxxb"));
        assert!(sys::glob_match("*", "anything"));
        assert!(sys::glob_match("rustdesk-*-x86_64.msi", "RustDesk-1.5.5-X86_64.MSI"));
        assert!(sys::glob_match("file.???", "file.msi"));
        assert!(!sys::glob_match("file.??", "file.msi"));
        assert!(sys::glob_match("file.??", "file.ms"));
        assert!(!sys::glob_match("a*b", "ac"));
        assert!(!sys::glob_match("rustdesk-*-x86_64.msi", "rustdesk-1.5.5-x86-sciter.exe"));
    }

    #[test]
    fn versions_compare_numerically() {
        assert_eq!(version_cmp("1.5.5", "1.5.5"), Ordering::Equal);
        assert_eq!(version_cmp("v1.5.5", "1.5.5"), Ordering::Equal);
        assert_eq!(version_cmp("V1.5.5", "v1.5.5"), Ordering::Equal);
        assert_eq!(version_cmp("1.5.10", "1.5.9"), Ordering::Greater);
        assert_eq!(version_cmp("1.5", "1.5.0"), Ordering::Equal);
        assert_eq!(version_cmp("1.5.0.0", "1.5"), Ordering::Equal);
        assert_eq!(version_cmp("1.5.5-beta", "1.5.5"), Ordering::Equal);
        assert_eq!(version_cmp("1.5.5.1", "1.5.5"), Ordering::Greater);
        assert_eq!(version_cmp("", "0"), Ordering::Equal);
        assert_eq!(version_cmp("v", ""), Ordering::Equal);
        assert_eq!(version_cmp("2.0", "10.0"), Ordering::Less);
    }

    #[test]
    fn github_state_compares_installed_with_latest() {
        let mut report = ScanReport::default();
        report.github.insert(
            String::from("rustdesk/rustdesk"),
            GithubScan {
                installed: Some(String::from("1.5.4")),
                latest: Some(String::from("1.5.5")),
                error: None,
            },
        );
        report.github.insert(
            String::from("vendor/current"),
            GithubScan {
                installed: Some(String::from("v2.0")),
                latest: Some(String::from("2.0.0")),
                error: None,
            },
        );
        report.github.insert(
            String::from("vendor/missing"),
            GithubScan {
                installed: None,
                latest: Some(String::from("1.0")),
                error: None,
            },
        );
        report.github.insert(
            String::from("vendor/offline"),
            GithubScan {
                installed: Some(String::from("3.1")),
                latest: None,
                error: None,
            },
        );
        let app_at = |id: &str| github_app(id, "vendor/repo", "a*.msi", None, None);
        assert_eq!(
            report.state(&app_at("rustdesk/rustdesk")),
            AppState::Update(String::from("1.5.5"))
        );
        assert_eq!(
            report.state(&app_at("vendor/current")),
            AppState::Installed
        );
        assert_eq!(report.state(&app_at("vendor/missing")), AppState::Missing);
        assert_eq!(report.state(&app_at("vendor/offline")), AppState::Installed);
    }

    #[test]
    fn msi_uninstall_commands_are_normalised() {
        assert_eq!(
            msi_uninstall_args("MsiExec.exe /I{24559D0F-481C-F3BE-8DD0-D908923A38F8}"),
            Some(vec![
                String::from("/x"),
                String::from("{24559D0F-481C-F3BE-8DD0-D908923A38F8}"),
                String::from("/qn"),
                String::from("/norestart"),
            ])
        );
        assert_eq!(
            msi_uninstall_args("msiexec /x {ABCDEF01-2345-6789-ABCD-EF0123456789} /qb"),
            Some(vec![
                String::from("/x"),
                String::from("{ABCDEF01-2345-6789-ABCD-EF0123456789}"),
                String::from("/qn"),
                String::from("/norestart"),
            ])
        );
        assert_eq!(msi_uninstall_args("C:\\Program Files\\RustDesk\\uninstall.exe /S"), None);
        assert_eq!(msi_uninstall_args("msiexec /x no-guid-here"), None);
    }

    #[test]
    fn exe_uninstall_commands_split_into_program_and_args() {
        let (program, args) =
            split_command("\"C:\\Program Files\\RustDesk\\uninstall.exe\" --uninstall --silent");
        assert_eq!(program, PathBuf::from(r"C:\Program Files\RustDesk\uninstall.exe"));
        assert_eq!(args, vec![String::from("--uninstall"), String::from("--silent")]);
        let (program, args) = split_command("C:\\Program Files\\App Name\\uninstall.exe /S");
        assert_eq!(
            program,
            PathBuf::from(r"C:\Program Files\App Name\uninstall.exe")
        );
        assert_eq!(args, vec![String::from("/S")]);
        let (program, args) = split_command("   ");
        assert!(program.as_os_str().is_empty());
        assert!(args.is_empty());
    }

    #[test]
    fn asset_selection_respects_asset_exclude() {
        let assets = vec![
            ReleaseAsset {
                name: String::from("qbittorrent_5.0.0_lt12_x64_setup.exe"),
                url: String::from("https://example/lt12.exe"),
            },
            ReleaseAsset {
                name: String::from("qbittorrent_5.0.0_x64_setup.exe"),
                url: String::from("https://example/current.exe"),
            },
        ];
        let chosen = select_asset(&assets, "qbittorrent_*_x64_setup.exe", Some("*_lt12_*"));
        assert_eq!(
            chosen.map(|asset| asset.name.as_str()),
            Some("qbittorrent_5.0.0_x64_setup.exe")
        );
    }

    #[test]
    fn installer_args_are_split() {
        assert_eq!(
            sys::split_args("/S --mode silent"),
            vec![String::from("/S"), String::from("--mode"), String::from("silent")]
        );
        assert_eq!(
            sys::split_args("/D=\"C:\\Program Files\\App\""),
            vec![String::from("/D=C:\\Program Files\\App")]
        );
        assert!(sys::split_args("").is_empty());
        assert_eq!(sys::split_args("  /S  "), vec![String::from("/S")]);
    }

    #[test]
    fn installed_versions_parse() {
        assert_eq!(version_parts("v1.5.5"), vec![1, 5, 5]);
        assert_eq!(version_parts("1.5.5-beta"), vec![1, 5, 5, 0]);
        assert_eq!(version_parts(""), Vec::<u64>::new());
        assert_eq!(version_parts("1..2"), vec![1, 2]);
    }

    #[test]
    fn github_source_fields_are_validated() {
        let good = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"RustDesk\"\ndesc = \"Remote desktop\"\nid = \"rustdesk/rustdesk\"\nsource = \"github\"\nrepo = \"rustdesk/rustdesk\"\nasset = \"rustdesk-*-x86_64.msi\"\nmatch = \"RustDesk\"\n";
        let parsed = group(good);
        assert_eq!(parsed.app[0].source, Some(AppSource::Github));
        assert_eq!(parsed.app[0].repo.as_deref(), Some("rustdesk/rustdesk"));
        assert_eq!(parsed.app[0].asset.as_deref(), Some("rustdesk-*-x86_64.msi"));

        let no_repo = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"d\"\nid = \"a/b\"\nsource = \"github\"\nasset = \"a*.msi\"\n";
        let err = toml::from_str::<AppGroup>(no_repo).expect_err("repo is required");
        assert!(err.to_string().contains("requires repo"), "{err}");

        let no_asset = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"d\"\nid = \"a/b\"\nsource = \"github\"\nrepo = \"a/b\"\n";
        let err = toml::from_str::<AppGroup>(no_asset).expect_err("asset is required");
        assert!(err.to_string().contains("requires asset"), "{err}");

        let bad_repo = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"d\"\nid = \"a/b\"\nsource = \"github\"\nrepo = \"ab\"\nasset = \"a*.msi\"\n";
        let err = toml::from_str::<AppGroup>(bad_repo).expect_err("repo must be owner/name");
        assert!(err.to_string().contains("owner/name"), "{err}");

        let stray = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"d\"\nid = \"Vendor.App\"\nrepo = \"a/b\"\n";
        let err = toml::from_str::<AppGroup>(stray).expect_err("repo needs source github");
        assert!(err.to_string().contains("only allowed"), "{err}");

        let stray_asset = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"d\"\nid = \"Vendor.App\"\nsource = \"winget\"\nasset = \"a*.msi\"\n";
        let err = toml::from_str::<AppGroup>(stray_asset).expect_err("asset needs source github");
        assert!(err.to_string().contains("only allowed"), "{err}");
    }

    #[test]
    fn catalog_github_apps_resolve_their_assets() {
        let release = parse_release(RELEASE_SAMPLE).expect("release JSON");
        let mut github = 0;
        for app_group in catalog::app_groups() {
            for app in &app_group.app {
                if app.source != Some(AppSource::Github) || app.portable {
                    continue;
                }
                github += 1;
                let repo = app.repo.as_deref().expect("repo");
                let pattern = app.asset.as_deref().expect("asset");
                assert_eq!(repo, "rustdesk/rustdesk");
                let chosen = release
                    .assets
                    .iter()
                    .find(|asset| sys::glob_match(pattern, &asset.name));
                assert_eq!(
                    chosen.map(|asset| asset.name.as_str()),
                    Some("rustdesk-1.5.5-x86_64.msi"),
                    "app {} asset {pattern}",
                    app.id
                );
                assert!(chosen.is_some_and(|asset| asset.url.ends_with(".msi")));
            }
        }
        assert_eq!(github, 1);
    }

    #[test]
    fn post_steps_run_in_order_and_stop_on_failure() {
        let commands = vec![
            String::from("go install golang.org/x/tools/gopls@latest"),
            String::from("rustup component add rust-analyzer"),
            String::from("npm install -g typescript"),
        ];
        let mut seen: Vec<String> = Vec::new();
        let result = run_steps(&commands, &mut |program, args| {
            seen.push(format!("{program} {}", args.join(" ")));
            return Ok(());
        });
        assert_eq!(result, Ok(()));
        assert_eq!(
            seen,
            vec![
                String::from("go install golang.org/x/tools/gopls@latest"),
                String::from("rustup component add rust-analyzer"),
                String::from("npm install -g typescript"),
            ]
        );

        let mut seen: Vec<String> = Vec::new();
        let result = run_steps(&commands, &mut |program, _| {
            seen.push(String::from(program));
            if program == "rustup" {
                return Err(String::from("exit 1"));
            }
            return Ok(());
        });
        assert_eq!(
            result,
            Err(String::from("post step 2 failed: exit 1"))
        );
        assert_eq!(seen, vec![String::from("go"), String::from("rustup")]);
    }

    #[test]
    fn post_failure_marks_an_installed_result_partial() {
        assert_eq!(
            post_result(
                AppTask::Install,
                OpResult::Ok,
                Err(String::from("post step 1 failed: exit 1"))
            ),
            OpResult::Partial(String::from(
                "installed, post step 1 failed: exit 1"
            ))
        );
        assert_eq!(
            post_result(
                AppTask::Update,
                OpResult::Ok,
                Err(String::from("post step 2 failed: go not found"))
            ),
            OpResult::Partial(String::from(
                "updated, post step 2 failed: go not found"
            ))
        );
        assert_eq!(
            post_result(
                AppTask::Install,
                OpResult::RebootRequired,
                Err(String::from("post step 1 failed: exit 1"))
            ),
            OpResult::Partial(String::from(
                "installed, reboot required, post step 1 failed: exit 1"
            ))
        );
        assert_eq!(
            post_result(AppTask::Install, OpResult::Ok, Ok(())),
            OpResult::Ok
        );
        assert_eq!(
            OpResult::Partial(String::from("installed, post step 1 failed: exit 1")).label(),
            "installed, post step 1 failed: exit 1"
        );
    }

    #[test]
    fn percent_variables_expand() {
        assert_eq!(expand_percent("%TEMP%\\x", &lookup), r"C:\Temp\x");
        assert_eq!(
            expand_percent("%LOCALAPPDATA%\\Programs", &lookup),
            r"C:\Users\test\AppData\Local\Programs"
        );
        assert_eq!(expand_percent("%MISSING%\\x", &lookup), "%MISSING%\\x");
        assert_eq!(expand_percent("plain", &lookup), "plain");
        assert_eq!(expand_percent("100%", &lookup), "100%");
        assert_eq!(expand_percent("", &lookup), "");
    }

    #[test]
    fn user_path_merge_appends_once() {
        let merged = merge_path(r"C:\Windows;C:\Tools", r"C:\New Bin", &lookup);
        assert_eq!(merged, Some(String::from(r"C:\Windows;C:\Tools;C:\New Bin")));
        assert_eq!(merge_path(r"C:\Windows", r"C:\Windows\\", &lookup), None);
        assert_eq!(merge_path(r"C:\WINDOWS", r"c:\windows", &lookup), None);
        assert_eq!(
            merge_path("%TEMP%\\bin", r"C:\Temp\bin", &lookup),
            None
        );
        assert_eq!(merge_path("", r"C:\New", &lookup), Some(String::from(r"C:\New")));
        assert_eq!(
            merge_path("C:\\Tools;", r"C:\New", &lookup),
            Some(String::from(r"C:\Tools;C:\New"))
        );
        assert_eq!(merge_path("C:\\Tools", "", &lookup), None);
    }

    #[test]
    fn user_path_removal_drops_the_entry() {
        let reduced = remove_path(r"C:\Windows;C:\New Bin;C:\Tools", r"c:\new bin\", &lookup);
        assert_eq!(reduced, Some(String::from(r"C:\Windows;C:\Tools")));
        assert_eq!(remove_path(r"C:\Windows", r"C:\New", &lookup), None);
        assert_eq!(
            remove_path("%TEMP%\\bin;C:\\Tools", r"C:\Temp\bin", &lookup),
            Some(String::from(r"C:\Tools"))
        );
    }

    #[test]
    fn portable_install_plan_points_inside_local_app_data() {
        let local = Path::new(r"C:\Users\test\AppData\Local");
        let plan = portable_plan(&portable_app("JetBrains/kotlin", Some("kotlinc/bin"), None), local)
            .expect("plan");
        assert_eq!(
            plan.dir,
            PathBuf::from(r"C:\Users\test\AppData\Local\Programs\winforge\JetBrains-kotlin")
        );
        assert_eq!(
            plan.bin_dir,
            Some(PathBuf::from(
                r"C:\Users\test\AppData\Local\Programs\winforge\JetBrains-kotlin\kotlinc\bin"
            ))
        );
        assert_eq!(
            plan.marker,
            PathBuf::from(
                r"C:\Users\test\AppData\Local\Programs\winforge\JetBrains-kotlin\.winforge-version"
            )
        );

        let root = portable_plan(&portable_app("pinterest/ktlint", Some("."), Some("ktlint.exe")), local)
            .expect("plan");
        assert_eq!(root.bin_dir, Some(root.dir.clone()));

        let none = portable_plan(&portable_app("ouch-org/ouch", None, None), local)
            .expect("plan");
        assert_eq!(none.bin_dir, None);
        assert!(none.dir.ends_with(r"winforge\ouch-org-ouch"));

        let escape = portable_plan(&portable_app("vendor/app", Some("../outside"), None), local);
        assert!(escape.is_err());
    }

    #[test]
    fn asset_exclusion_skips_unwanted_builds() {
        let assets = vec![
            ReleaseAsset {
                name: String::from(
                    "kotlin-compiler-graalvm-native-image-windows-x86_64-2.5.0.zip",
                ),
                url: String::from("https://example/graalvm.zip"),
            },
            ReleaseAsset {
                name: String::from("kotlin-compiler-2.5.0.zip"),
                url: String::from("https://example/compiler.zip"),
            },
            ReleaseAsset {
                name: String::from("kotlin-compiler-2.5.0.zip.sha256"),
                url: String::from("https://example/compiler.zip.sha256"),
            },
        ];
        let chosen = select_asset(&assets, "kotlin-compiler-*.zip", None);
        assert_eq!(
            chosen.map(|asset| asset.name.as_str()),
            Some("kotlin-compiler-graalvm-native-image-windows-x86_64-2.5.0.zip")
        );
        let chosen = select_asset(&assets, "kotlin-compiler-*.zip", Some("*graalvm*"));
        assert_eq!(
            chosen.map(|asset| asset.name.as_str()),
            Some("kotlin-compiler-2.5.0.zip")
        );
        assert!(select_asset(&assets, "*.msi", None).is_none());
        assert_eq!(
            assets[1].extension(),
            String::from("zip")
        );
    }

    #[test]
    fn portable_schema_rules_are_enforced() {
        let prefix = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"d\"\n";
        let base = |extra: &str| {
            return format!(
                "{prefix}id = \"a/b\"\nsource = \"github\"\nrepo = \"a/b\"\nasset = \"a*.zip\"\n{extra}"
            );
        };
        let ok = base("portable = true\nbin = \"bin\"\n");
        let parsed = group(&ok);
        assert!(parsed.app[0].portable);
        assert_eq!(parsed.app[0].bin.as_deref(), Some("bin"));

        let err = toml::from_str::<AppGroup>(&base("bin = \"bin\"\n"))
            .expect_err("bin needs portable");
        assert!(err.to_string().contains("require portable"), "{err}");

        let err = toml::from_str::<AppGroup>(&base("portable = true\nargs = \"/S\"\n"))
            .expect_err("args cannot be portable");
        assert!(err.to_string().contains("args cannot"), "{err}");

        let err = toml::from_str::<AppGroup>(&base("portable = true\nmatch = \"App\"\n"))
            .expect_err("match cannot be portable");
        assert!(err.to_string().contains("match cannot"), "{err}");

        let err = toml::from_str::<AppGroup>(&base("portable = true\nbin = \"../escape\"\n"))
            .expect_err("bin must not escape");
        assert!(err.to_string().contains("relative subdirectory"), "{err}");

        let err = toml::from_str::<AppGroup>(&base("portable = true\nbin_name = \"a\\\\b.exe\"\n"))
            .expect_err("bin_name must be a file name");
        assert!(err.to_string().contains("bin_name"), "{err}");

        let winget_portable = format!(
            "{prefix}id = \"Vendor.App\"\nportable = true\n"
        );
        let err = toml::from_str::<AppGroup>(&winget_portable)
            .expect_err("portable needs github");
        assert!(err.to_string().contains("only allowed"), "{err}");
    }

    #[test]
    fn merged_path_expands_and_deduplicates() {
        let machine = String::from(r"%TEMP%\bin;C:\Windows");
        let user = String::from(r"%LOCALAPPDATA%\Programs;c:\windows");
        let process = String::from("C:\\Tools;%TEMP%\\bin");
        let merged = join_env_paths(&[machine, user, process], &lookup);
        assert_eq!(
            merged,
            r"C:\Temp\bin;C:\Windows;C:\Users\test\AppData\Local\Programs;C:\Tools"
        );
        assert_eq!(join_env_paths(&[String::new(), String::from(" ; ")], &lookup), "");
        assert_eq!(
            join_env_paths(&[String::from("%KEEP%")], &lookup),
            "%KEEP%"
        );
    }

    #[test]
    fn programs_resolve_against_a_path_list() {
        let dir = sys::temp_file("winforge-test-path");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        let script = dir.join("npm.cmd");
        fs::write(&script, "echo hi\n").expect("write cmd");
        let path = dir.to_string_lossy().to_string();
        let (program, shell) = resolve_program("npm", &path).expect("npm resolves");
        assert_eq!(program, script);
        assert!(shell);
        assert!(resolve_program("missing", &path).is_none());
        let explicit = resolve_program(&script.to_string_lossy(), "").expect("explicit path");
        assert!(explicit.1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn post_lists_parse_and_validate() {
        let text = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"Go\"\ndesc = \"d\"\nid = \"GoLang.Go\"\npost = [\"go install a@latest\", \"go install b@latest\"]\n";
        let parsed = group(text);
        assert_eq!(parsed.app[0].post.len(), 2);
        assert_eq!(parsed.app[0].post[0], "go install a@latest");

        let bad = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"Go\"\ndesc = \"d\"\nid = \"GoLang.Go\"\npost = [\"  \"]\n";
        let err = toml::from_str::<AppGroup>(bad).expect_err("empty post");
        assert!(err.to_string().contains("post command"), "{err}");
    }

    #[test]
    fn fallback_schema_and_variants() {
        let text = r#"
meta = { id = "x", title = "X" }

[[app]]
name = "Sysinternals Suite"
desc = "d"
id = "Microsoft.Sysinternals.Suite"
fallback = { source = "msstore", id = "9P7KNL5RWT25" }

[[app]]
name = "ripgrep"
desc = "d"
id = "BurntSushi.ripgrep.MSVC"
fallback = { source = "github", repo = "BurntSushi/ripgrep", asset = "ripgrep-*-x86_64-pc-windows-msvc.zip", portable = true, bin = "ripgrep-*" }
"#;
        let parsed = group(text);
        let sys = &parsed.app[0];
        assert_eq!(sys.source_problem(), None);
        let sys_alt = sys.fallback_variant().expect("msstore fallback");
        assert_eq!(sys_alt.source, Some(AppSource::Msstore));
        assert_eq!(sys_alt.id, "Microsoft.Sysinternals.Suite");
        assert_eq!(sys_alt.package_id(), "9P7KNL5RWT25");
        assert!(sys_alt.via_fallback);
        assert!(sys_alt.fallback.is_none());
        let args = task_args_scoped(&sys_alt, AppTask::Install, false);
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--id" && pair[1] == "9P7KNL5RWT25")
        );
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--source" && pair[1] == "msstore")
        );
        assert!(!retry_machine_scope(&sys_alt, AppTask::Install, ERROR_ADMIN_CONTEXT as i32));

        let rg = &parsed.app[1];
        assert_eq!(rg.source_problem(), None);
        let rg_alt = rg.fallback_variant().expect("github fallback");
        assert_eq!(rg_alt.source, Some(AppSource::Github));
        assert_eq!(rg_alt.id, "BurntSushi.ripgrep.MSVC");
        assert_eq!(rg_alt.package_id(), "BurntSushi.ripgrep.MSVC");
        assert_eq!(rg_alt.repo.as_deref(), Some("BurntSushi/ripgrep"));
        assert!(rg_alt.portable);
        assert!(rg_alt.via_fallback);
        let plan = portable_plan(&rg_alt, Path::new(r"C:\Local")).expect("plan");
        assert_eq!(plan.bin_dir, None);
        assert_eq!(plan.bin_pattern.as_deref(), Some("ripgrep-*"));
    }

    #[test]
    fn fallback_schema_validation_errors() {
        let prefix = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"d\"\nid = \"Vendor.App\"\n";
        let error = |extra: &str| {
            return toml::from_str::<AppGroup>(&format!("{prefix}{extra}"))
                .expect_err("fallback must be rejected")
                .to_string();
        };
        assert!(error("fallback = { source = \"msstore\" }\n").contains("fallback requires id"));
        assert!(
            error("fallback = { source = \"winget\", id = \"Other.App\" }\n")
                .contains("fallback source must differ")
        );
        assert!(
            error("fallback = { source = \"github\", repo = \"a/b\" }\n")
                .contains("fallback: source = \"github\" requires asset")
        );
        assert!(
            error("fallback = { source = \"msstore\", id = \"X\", repo = \"a/b\" }\n")
                .contains("fallback: repo is only allowed")
        );
        assert!(
            error("fallback = { source = \"github\", repo = \"a/b\", asset = \"a.zip\", portable = true, args = \"/S\" }\n")
                .contains("args cannot be combined")
        );
    }

    #[test]
    fn fallback_state_follows_installed_source() {
        let text = r#"
meta = { id = "x", title = "X" }

[[app]]
name = "Sysinternals Suite"
desc = "d"
id = "Microsoft.Sysinternals.Suite"
fallback = { source = "msstore", id = "9P7KNL5RWT25" }

[[app]]
name = "ripgrep"
desc = "d"
id = "BurntSushi.ripgrep.MSVC"
fallback = { source = "github", repo = "BurntSushi/ripgrep", asset = "ripgrep-*-x86_64-pc-windows-msvc.zip", portable = true, bin = "ripgrep-*" }
"#;
        let parsed = group(text);
        let sys = &parsed.app[0];
        let rg = &parsed.app[1];
        let mut report = ScanReport::default();
        report
            .installed
            .insert(String::from("9P7KNL5RWT25"), String::from("2026.11.0.0"));
        assert_eq!(report.state(sys), AppState::Installed);
        assert_eq!(report.active_source(sys), Some(ActiveSource::Fallback));
        assert_eq!(report.installed_version_for(sys), Some("2026.11.0.0"));
        let active = report.variant_for_installed(sys);
        assert_eq!(active.source, Some(AppSource::Msstore));
        assert!(active.via_fallback);
        assert_eq!(active.package_id(), "9P7KNL5RWT25");

        report.updates.insert(
            String::from("9P7KNL5RWT25"),
            vec![UpdateInfo {
                version: String::from("2026.12.0.0"),
                source: String::from("msstore"),
            }],
        );
        assert_eq!(
            report.state(sys),
            AppState::Update(String::from("2026.12.0.0"))
        );

        report.installed.insert(
            String::from("Microsoft.Sysinternals.Suite"),
            String::from("2026.10.0.0"),
        );
        assert_eq!(report.active_source(sys), Some(ActiveSource::Primary));

        report.github.insert(
            String::from("BurntSushi.ripgrep.MSVC"),
            GithubScan {
                installed: Some(String::from("v14.0.0")),
                latest: Some(String::from("v15.0.0")),
                error: None,
            },
        );
        assert_eq!(
            report.state(rg),
            AppState::Update(String::from("v15.0.0"))
        );
        assert_eq!(report.active_source(rg), Some(ActiveSource::Fallback));
        assert_eq!(report.installed_version_for(rg), Some("v14.0.0"));
    }

    #[test]
    fn wildcard_bin_resolves_directory() {
        let root = sys::temp_file("winforge-test-glob");
        let _ = fs::remove_dir_all(&root);
        let versioned = root.join("ripgrep-16.0.0-x86_64-pc-windows-msvc");
        fs::create_dir_all(&versioned).expect("temp dirs");
        fs::create_dir_all(root.join("other")).expect("temp dirs");
        assert_eq!(
            resolve_glob_dir(&root, "ripgrep-*"),
            Some(versioned.clone())
        );
        assert_eq!(resolve_glob_dir(&root, "missing-*"), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn catalog_apps_are_valid() {
        let mut github_portable = 0;
        let mut posted = 0;
        for app_group in catalog::app_groups() {
            for app in &app_group.app {
                assert_eq!(
                    app.source_problem(),
                    None,
                    "app {} has invalid source fields",
                    app.id
                );
                if app.portable {
                    github_portable += 1;
                    assert!(portable_plan(app, Path::new(r"C:\Local")).is_ok());
                }
                if !app.post.is_empty() {
                    posted += 1;
                }
            }
        }
        assert_eq!(github_portable, 3);
        assert_eq!(posted, 3);
    }

    #[test]
    fn catalog_portable_apps_match_real_assets() {
        let kotlin = vec![
            ReleaseAsset {
                name: String::from(
                    "kotlin-compiler-graalvm-native-image-windows-x86_64-2.5.0.zip",
                ),
                url: String::from("https://example/graalvm.zip"),
            },
            ReleaseAsset {
                name: String::from("kotlin-compiler-2.5.0.zip"),
                url: String::from("https://example/kotlin.zip"),
            },
        ];
        let ouch = vec![ReleaseAsset {
            name: String::from("ouch-x86_64-pc-windows-msvc.zip"),
            url: String::from("https://example/ouch.zip"),
        }];
        let ktlint = vec![ReleaseAsset {
            name: String::from("ktlint_windows-x86-64.exe"),
            url: String::from("https://example/ktlint.exe"),
        }];
        for app_group in catalog::app_groups() {
            for app in &app_group.app {
                if !app.portable {
                    continue;
                }
                let (assets, expected) = match app.id.as_str() {
                    "JetBrains/kotlin" => (&kotlin, "kotlin-compiler-2.5.0.zip"),
                    "ouch-org/ouch" => (&ouch, "ouch-x86_64-pc-windows-msvc.zip"),
                    "pinterest/ktlint" => (&ktlint, "ktlint_windows-x86-64.exe"),
                    other => panic!("unexpected portable app {other}"),
                };
                let chosen = select_asset(
                    assets,
                    app.asset.as_deref().expect("asset"),
                    app.asset_exclude.as_deref(),
                );
                assert_eq!(
                    chosen.map(|asset| asset.name.as_str()),
                    Some(expected),
                    "app {}",
                    app.id
                );
            }
        }
    }
}

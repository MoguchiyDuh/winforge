use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY};

use crate::catalog;
use crate::schema::{App, AppSource};
use crate::sys;

const SCAN_TIMEOUT: Duration = Duration::from_secs(300);
const OP_TIMEOUT: Duration = Duration::from_secs(1800);
const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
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
    Failed(String),
}

impl OpResult {
    pub fn label(&self) -> String {
        return match self {
            OpResult::Ok => String::from("ok"),
            OpResult::AlreadyPresent => String::from("already installed"),
            OpResult::NoUpdate => String::from("no update"),
            OpResult::RebootRequired => String::from("done, reboot required"),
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
        let key = find_key(&self.updates, &app.id)?;
        let list = self.updates.get(key.as_str())?;
        let wanted = source_name(app.source);
        if let Some(info) = list
            .iter()
            .find(|info| info.source.eq_ignore_ascii_case(wanted))
        {
            return Some(info);
        }
        return list.first();
    }

    pub fn state(&self, app: &App) -> AppState {
        if app.source == Some(AppSource::Github) {
            let entry = self.github.get(&app.id);
            let installed = entry.and_then(|scan| scan.installed.as_deref());
            let latest = entry.and_then(|scan| scan.latest.as_deref());
            if let (Some(installed), Some(latest)) = (installed, latest)
                && version_cmp(latest, installed) == Ordering::Greater
            {
                return AppState::Update(String::from(latest));
            }
            if installed.is_some() {
                return AppState::Installed;
            }
            return AppState::Missing;
        }
        if let Some(update) = self.update_for(app) {
            return AppState::Update(update.version.clone());
        }
        if self.installed_version(&app.id).is_some() {
            return AppState::Installed;
        }
        return AppState::Missing;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppState {
    Missing,
    Installed,
    Update(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WingetStatus {
    pub present: bool,
    pub version: Option<String>,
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
        return WingetStatus {
            present: false,
            version: None,
        };
    };
    return match sys::run(&exe, &["--version"], sys::TIMEOUT_PROBE) {
        Ok(out) if out.status.success() => WingetStatus {
            present: true,
            version: parse_version(&sys::output_text(&out)),
        },
        _ => WingetStatus {
            present: false,
            version: None,
        },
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
    return winget_status().present;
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
        sys::log(&format!("winget.ps1: {}", line.trim()));
    }
    if !out.status.success() {
        return Err(format!(
            "winget bootstrap failed (exit {})",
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
    for app in apps
        .iter()
        .filter(|app| app.source == Some(AppSource::Github))
    {
        let mut state = GithubScan {
            installed: uninstall_entry(app).map(|entry| entry.version),
            latest: None,
        };
        match app.repo.as_deref() {
            Some(repo) => match github_latest(repo) {
                Ok(release) => state.latest = Some(release.tag_name),
                Err(err) => report.errors.push(format!("{}: {err}", app.id)),
            },
            None => report.errors.push(format!("{}: github app has no repo", app.id)),
        }
        report.github.insert(app.id.clone(), state);
    }
    return Ok(report);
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

fn source_name(source: Option<AppSource>) -> &'static str {
    return match source {
        Some(AppSource::Msstore) => "msstore",
        Some(AppSource::Github) => "github",
        _ => "winget",
    };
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
    if app.source == Some(AppSource::Github) {
        return execute_github(app, task);
    }
    return execute_winget(app, task);
}

fn execute_winget(app: &App, task: AppTask) -> OpResult {
    let Some(exe) = winget_exe() else {
        return OpResult::Failed(String::from("winget not found"));
    };
    let args = task_args(app, task);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = match sys::run(&exe, &refs, sys::TIMEOUT_WINGET_INSTALL) {
        Ok(out) => out,
        Err(err) => return OpResult::Failed(err),
    };
    let code = out.status.code().unwrap_or(-1);
    let text = sys::output_text(&out);
    if !out.status.success()
        && let Some(line) = text.lines().rev().find(|line| !line.trim().is_empty())
    {
        sys::log(&format!("winget {} {}: {}", task.verb(), app.id, line.trim()));
    }
    sys::log(&format!("winget {} {} exit {code}", task.verb(), app.id));
    return classify(task, code);
}

fn task_args(app: &App, task: AppTask) -> Vec<String> {
    let mut args: Vec<String> = vec![
        String::from(task.verb()),
        String::from("--exact"),
        String::from("--id"),
        app.id.clone(),
        String::from("--silent"),
        String::from("--accept-source-agreements"),
        String::from("--disable-interactivity"),
    ];
    if task != AppTask::Uninstall {
        args.push(String::from("--accept-package-agreements"));
    }
    if let Some(source) = app.source {
        args.push(String::from("--source"));
        args.push(String::from(match source {
            AppSource::Winget => "winget",
            AppSource::Msstore => "msstore",
            AppSource::Github => "github",
        }));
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
    return match task {
        AppTask::Uninstall => github_uninstall(app),
        AppTask::Install | AppTask::Update => github_install(app),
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
    let Some(asset) = release
        .assets
        .iter()
        .find(|asset| glob_match(pattern, &asset.name))
    else {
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
    sys::log(&format!(
        "github {}: {} {}",
        app.id, release.tag_name, asset.name
    ));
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
                argv.extend(split_args(extra));
            }
            run_process(&sys::system32("msiexec.exe"), &argv, true)
        }
        "exe" => match args {
            Some(extra) => run_process(file, &split_args(extra), false),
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
        sys::log(&format!("{}: {}", program.display(), line.trim()));
    }
    sys::log(&format!("{} exit {code}", program.display()));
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
                return (PathBuf::from(program), split_args(rest));
            }
        }
    }
    let mut tokens = split_args(trimmed);
    if tokens.is_empty() {
        return (PathBuf::new(), Vec::new());
    }
    let program = PathBuf::from(tokens.remove(0));
    return (program, tokens);
}

fn split_args(text: &str) -> Vec<String> {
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

fn glob_match(pattern: &str, name: &str) -> bool {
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
            .find(|asset| glob_match("rustdesk-*-x86_64.msi", &asset.name));
        assert_eq!(
            chosen.map(|asset| asset.name.as_str()),
            Some("rustdesk-1.5.5-x86_64.msi")
        );
        let exe = release
            .assets
            .iter()
            .find(|asset| glob_match("rustdesk-?.?.?-x86_64.exe", &asset.name));
        assert_eq!(
            exe.map(|asset| asset.name.as_str()),
            Some("rustdesk-1.5.5-x86_64.exe")
        );
        assert!(
            !release
                .assets
                .iter()
                .any(|asset| glob_match("rustdesk-*-aarch64.msi", &asset.name)
                    && asset.name.contains("x86_64"))
        );
    }

    #[test]
    fn glob_matching_rules() {
        assert!(glob_match("a*b", "ab"));
        assert!(glob_match("a*b", "axxxb"));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("rustdesk-*-x86_64.msi", "RustDesk-1.5.5-X86_64.MSI"));
        assert!(glob_match("file.???", "file.msi"));
        assert!(!glob_match("file.??", "file.msi"));
        assert!(glob_match("file.??", "file.ms"));
        assert!(!glob_match("a*b", "ac"));
        assert!(!glob_match("rustdesk-*-x86_64.msi", "rustdesk-1.5.5-x86-sciter.exe"));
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
            },
        );
        report.github.insert(
            String::from("vendor/current"),
            GithubScan {
                installed: Some(String::from("v2.0")),
                latest: Some(String::from("2.0.0")),
            },
        );
        report.github.insert(
            String::from("vendor/missing"),
            GithubScan {
                installed: None,
                latest: Some(String::from("1.0")),
            },
        );
        report.github.insert(
            String::from("vendor/offline"),
            GithubScan {
                installed: Some(String::from("3.1")),
                latest: None,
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
    fn installer_args_are_split() {
        assert_eq!(
            split_args("/S --mode silent"),
            vec![String::from("/S"), String::from("--mode"), String::from("silent")]
        );
        assert_eq!(
            split_args("/D=\"C:\\Program Files\\App\""),
            vec![String::from("/D=C:\\Program Files\\App")]
        );
        assert!(split_args("").is_empty());
        assert_eq!(split_args("  /S  "), vec![String::from("/S")]);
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
                if app.source != Some(AppSource::Github) {
                    continue;
                }
                github += 1;
                let repo = app.repo.as_deref().expect("repo");
                let pattern = app.asset.as_deref().expect("asset");
                assert_eq!(repo, "rustdesk/rustdesk");
                let chosen = release
                    .assets
                    .iter()
                    .find(|asset| glob_match(pattern, &asset.name));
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
}

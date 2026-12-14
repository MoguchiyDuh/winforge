use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::catalog;
use crate::schema::{App, AppSource};
use crate::sys;

const SCAN_TIMEOUT: Duration = Duration::from_secs(300);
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
pub struct ScanReport {
    pub installed: BTreeMap<String, String>,
    pub updates: BTreeMap<String, Vec<UpdateInfo>>,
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

pub fn scan() -> Result<ScanReport, String> {
    let Some(exe) = winget_exe() else {
        return Err(String::from("winget not found"));
    };
    let mut report = ScanReport::default();
    match scan_installed(&exe) {
        Ok(installed) => report.installed = installed,
        Err(err) => report.errors.push(format!("installed scan: {err}")),
    }
    match scan_updates(&exe) {
        Ok(updates) => report.updates = updates,
        Err(err) => report.errors.push(format!("update scan: {err}")),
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
}

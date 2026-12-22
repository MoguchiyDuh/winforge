use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::schema::{App, AppSource};
use crate::sys;
use crate::tui::char_width;
use crate::winget::github::{Release, github_latest, uninstall_entry, version_cmp};
use crate::winget::portable::{local_app_data, portable_plan, read_marker};
use crate::winget::winget_exe;

const SCAN_TIMEOUT: Duration = Duration::from_secs(300);
const UPGRADE_ARGS: [&str; 5] = [
    "upgrade",
    "--include-unknown",
    "--accept-source-agreements",
    "--disable-interactivity",
    "--nowarn",
];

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
            Some(ActiveSource::Fallback) => app.fallback_variant().unwrap_or_else(|| app.clone()),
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

pub fn scan(apps: &[App]) -> ScanReport {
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
    return report;
}

fn scan_github(app: &App) -> (GithubScan, Vec<String>) {
    return scan_github_with(app, github_latest);
}

pub(super) fn scan_github_with(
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
            Ok(_) => format!("winget export wrote no file (exit {})", code.unwrap_or(-1)),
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
        .map_or(0, |duration| duration.as_nanos());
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

pub(super) fn parse_export(text: &str) -> Result<BTreeMap<String, String>, String> {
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

const HEADER_LABELS: [(&[&str], Column); 5] = [
    (
        &[
            "name", "nombre", "nom", "nome", "名前", "이름", "имя", "名称", "名稱",
        ],
        Column::Name,
    ),
    (&["장치 id", "id", "ид", "識別碼"], Column::Id),
    (
        &[
            "version",
            "versión",
            "versione",
            "versão",
            "バージョン",
            "버전",
            "версия",
            "版本",
        ],
        Column::Version,
    ),
    (
        &[
            "available",
            "verfügbar",
            "disponible",
            "disponibile",
            "disponível",
            "利用可能",
            "사용 가능",
            "доступно",
            "可用",
        ],
        Column::Available,
    ),
    (
        &[
            "source",
            "quelle",
            "origen",
            "origine",
            "origem",
            "ソース",
            "원본",
            "источник",
            "源",
            "來源",
        ],
        Column::Source,
    ),
];

pub(super) fn parse_upgrades(text: &str) -> BTreeMap<String, Vec<UpdateInfo>> {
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
    let width = display_width(line);
    let cell = |column: Column| -> Option<String> {
        let pos = starts.iter().position(|(_, col)| *col == column)?;
        let start = starts[pos].0;
        if start >= width {
            return Some(String::new());
        }
        let end = starts.get(pos + 1).map_or(width, |(next, _)| *next);
        return Some(cell_text(line, start, end));
    };
    let id = cell(Column::Id)?;
    let available = cell(Column::Available).unwrap_or_default();
    let source = cell(Column::Source).unwrap_or_default();
    if id.is_empty() || id.contains(char::is_whitespace) || available.contains(char::is_whitespace)
    {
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
    for (labels, column) in HEADER_LABELS {
        let rest = lower.get(from..)?;
        let found = labels
            .iter()
            .filter_map(|label| rest.find(label).map(|at| (from + at, label.len())))
            .min_by_key(|(at, len)| (*at, usize::MAX - *len));
        let Some((found, len)) = found else {
            if column == Column::Source {
                break;
            }
            return None;
        };
        let index = display_width(lower.get(..found)?);
        if starts.iter().any(|(start, _)| *start == index) {
            return None;
        }
        starts.push((index, column));
        from = found + len;
    }
    return Some(starts);
}

fn display_width(text: &str) -> usize {
    return text.chars().map(char_width).sum();
}

fn cell_text(line: &str, start: usize, end: usize) -> String {
    let mut column = 0;
    let mut cell = String::new();
    for ch in line.chars() {
        if column >= start && column < end {
            cell.push(ch);
        }
        column += char_width(ch);
    }
    return cell.trim().to_owned();
}

fn find_key<'a, V>(map: &'a BTreeMap<String, V>, id: &str) -> Option<&'a String> {
    if let Some(key) = map.keys().find(|key| key.eq_ignore_ascii_case(id)) {
        return Some(key);
    }
    return map.keys().find(|key| {
        key.strip_suffix('…').is_some_and(|prefix| {
            id.get(..prefix.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
        })
    });
}

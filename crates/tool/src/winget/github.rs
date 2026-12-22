use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::Deserialize;
use winreg::RegKey;
use winreg::enums::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
};

use crate::schema::App;
use crate::sys;
use crate::winget::portable::{portable_install, portable_uninstall};
use crate::winget::{AppTask, OP_TIMEOUT, OpResult};

const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
#[derive(Debug, Clone, Deserialize)]
pub(super) struct Release {
    #[serde(default, rename = "tag_name")]
    pub(super) tag_name: String,
    #[serde(default)]
    pub(super) assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct ReleaseAsset {
    #[serde(default)]
    pub(super) name: String,
    #[serde(default, rename = "browser_download_url")]
    pub(super) url: String,
}

impl ReleaseAsset {
    pub(super) fn extension(&self) -> String {
        return Path::new(&self.name)
            .extension()
            .map(|ext| ext.to_string_lossy().to_lowercase())
            .unwrap_or_default();
    }
}

#[derive(Debug, Clone)]
pub(super) struct UninstallEntry {
    pub(super) version: String,
    uninstall: Option<String>,
    quiet_uninstall: Option<String>,
}

pub(super) fn parse_release(text: &str) -> Result<Release, String> {
    let release: Release = serde_json::from_str(text)
        .map_err(|err| format!("cannot parse GitHub release JSON: {err}"))?;
    if release.tag_name.trim().is_empty() {
        return Err(String::from("GitHub release has no tag_name"));
    }
    return Ok(release);
}

pub(super) fn github_latest(repo: &str) -> Result<Release, String> {
    return cached_latest(repo, fetch_latest);
}

fn release_cache() -> &'static Mutex<BTreeMap<String, Result<Release, String>>> {
    static CACHE: OnceLock<Mutex<BTreeMap<String, Result<Release, String>>>> = OnceLock::new();
    return CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
}

pub(super) fn cached_latest(
    repo: &str,
    fetch: impl FnOnce(&str) -> Result<Release, String>,
) -> Result<Release, String> {
    let key = repo.to_ascii_lowercase();
    let mut cache = release_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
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

pub(super) fn download(url: &str, dest: &Path) -> Result<(), String> {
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

pub(super) fn execute_github(app: &App, task: AppTask) -> OpResult {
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

pub(super) fn uninstall_entry(app: &App) -> Option<UninstallEntry> {
    let pattern = app
        .match_
        .as_deref()
        .unwrap_or(&app.name)
        .trim()
        .to_lowercase();
    if pattern.is_empty() {
        return None;
    }
    for (hive, view) in [
        (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY),
        (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
        (HKEY_CURRENT_USER, KEY_WOW64_64KEY),
    ] {
        let Ok(root) = RegKey::predef(hive).open_subkey_with_flags(UNINSTALL_KEY, KEY_READ | view)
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
            let display = display.to_lowercase();
            let Some(rest) = display.strip_prefix(&pattern) else {
                continue;
            };
            let suffix = rest.trim_start();
            if rest.starts_with(char::is_alphanumeric)
                || app.match_.is_none()
                    && suffix.starts_with(char::is_alphabetic)
                    && !suffix.starts_with("version")
            {
                continue;
            }
            if key.get_value::<u32, _>("SystemComponent").unwrap_or(0) == 1 {
                continue;
            }
            return Some(UninstallEntry {
                version: key
                    .get_value::<String, _>("DisplayVersion")
                    .unwrap_or_default(),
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

pub(super) fn run_process(program: &Path, args: &[String], msi: bool) -> OpResult {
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

pub(super) fn split_command(command: &str) -> (PathBuf, Vec<String>) {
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

pub(super) fn msi_uninstall_args(command: &str) -> Option<Vec<String>> {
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

pub(super) fn version_cmp(left: &str, right: &str) -> Ordering {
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

pub(super) fn version_parts(text: &str) -> Vec<u64> {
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

pub(super) fn temp_dir() -> PathBuf {
    let dir = sys::temp_file("winforge");
    let _ = fs::create_dir_all(&dir);
    return dir;
}

pub(super) fn safe_name(text: &str) -> String {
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

pub(super) fn select_asset<'a>(
    assets: &'a [ReleaseAsset],
    pattern: &str,
    exclude: Option<&str>,
) -> Option<&'a ReleaseAsset> {
    return assets.iter().find(|asset| {
        sys::glob_match(pattern, &asset.name)
            && !exclude.is_some_and(|exclude| sys::glob_match(exclude, &asset.name))
    });
}

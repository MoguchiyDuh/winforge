use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::schema::App;
use crate::sys;
use crate::winget::OpResult;
use crate::winget::env_path::{ensure_user_path, remove_user_path, remove_user_paths_under};
use crate::winget::github::{
    download, github_latest, run_process, safe_name, select_asset, temp_dir,
};

const VERSION_MARKER: &str = ".winforge-version";
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PortablePlan {
    pub(super) dir: PathBuf,
    pub(super) bin_dir: Option<PathBuf>,
    pub(super) bin_pattern: Option<String>,
    pub(super) marker: PathBuf,
}

pub(super) fn portable_plan(app: &App, local: &Path) -> Result<PortablePlan, String> {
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
            for part in bin
                .split(['/', '\\'])
                .filter(|part| !part.is_empty() && *part != ".")
            {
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

pub(super) fn resolve_glob_dir(root: &Path, pattern: &str) -> Option<PathBuf> {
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
                    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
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
        return Err(format!("archive has no {} directory", bin_dir.display()));
    }
    return Ok(plan.bin_dir.clone());
}

pub(super) fn local_app_data() -> PathBuf {
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local);
    }
    if let Some(profile) = env::var_os("USERPROFILE") {
        return PathBuf::from(profile).join("AppData").join("Local");
    }
    return sys::temp_file("winforge-local");
}

pub(super) fn read_marker(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let tag = text.trim();
    if tag.is_empty() {
        return None;
    }
    return Some(tag.to_string());
}

pub(super) fn write_marker(path: &Path, tag: &str) -> Result<(), String> {
    return fs::write(path, format!("{tag}\n"))
        .map_err(|err| format!("cannot write {}: {err}", path.display()));
}

pub(super) fn portable_install(app: &App) -> OpResult {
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
        return OpResult::Failed(format!("cannot replace {}: {err}", plan.dir.display()));
    }
    if let Err(err) = fs::create_dir_all(&plan.dir) {
        return OpResult::Failed(format!("cannot create {}: {err}", plan.dir.display()));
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
        return OpResult::Failed(format!("cannot create {}: {err}", plan.dir.display()));
    }
    let target = plan.dir.join(app.bin_name.as_deref().unwrap_or(asset_name));
    return match fs::copy(source, &target) {
        Ok(_) => OpResult::Ok,
        Err(err) => OpResult::Failed(format!("cannot copy {}: {err}", target.display())),
    };
}

pub(super) fn portable_uninstall(app: &App) -> OpResult {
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

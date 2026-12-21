use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

use crate::journal::{self, Entry, Journal, TaskState};
use crate::sys;

const LIST_SCRIPT: &str = r#"$ErrorActionPreference = 'Stop'
$items = @(Get-ScheduledTask | Where-Object { $_.TaskPath -like '\Microsoft\Windows\Windows Defender\*' -or $_.TaskPath -like '\Microsoft\Windows\WindowsAI\*' } | ForEach-Object { [pscustomobject]@{ path = [string]$_.TaskPath; name = [string]$_.TaskName; enabled = [bool]$_.Settings.Enabled } })
if ($items.Count -eq 0) { '[]' } else { ConvertTo-Json -InputObject $items -Compress }
"#;

#[derive(Debug, Deserialize)]
struct RawTask {
    path: String,
    name: String,
    enabled: bool,
}

#[derive(Debug, Clone)]
pub struct TaskInfo {
    pub path: String,
    pub name: String,
    pub enabled: bool,
}

fn ps_quote(text: &str) -> String {
    return format!("'{}'", text.replace('\'', "''"));
}

fn run_ps(work_dir: &Path, name: &str, script: &str) -> Result<String, String> {
    let script_path = work_dir.join(name);
    std::fs::write(&script_path, script)
        .map_err(|err| format!("write {} failed: {err}", script_path.display()))?;
    let script_arg = script_path.to_string_lossy().into_owned();
    let output = sys::run(
        &sys::powershell_exe(),
        &[
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            script_arg.as_str(),
        ],
        Duration::from_secs(300),
    )
    .map_err(|err| format!("run {name} failed: {err}"))?;
    let _ = std::fs::remove_file(&script_path);
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "{name} exited with {}: {} {}",
            output.status,
            stdout,
            stderr.trim()
        ));
    }
    return Ok(stdout);
}

pub fn list_tasks(work_dir: &Path) -> Result<Vec<TaskInfo>, String> {
    let output = run_ps(work_dir, "tasks_list.ps1", LIST_SCRIPT)?;
    if output.is_empty() {
        return Err(String::from("task query returned no output"));
    }
    let raw: Vec<RawTask> = serde_json::from_str(&output)
        .map_err(|err| format!("cannot parse task list: {err} ({output})"))?;
    let mut result = Vec::with_capacity(raw.len());
    for item in raw {
        result.push(TaskInfo {
            path: item.path,
            name: item.name,
            enabled: item.enabled,
        });
    }
    return Ok(result);
}

pub fn apply_states(work_dir: &Path, items: &[(String, String, bool)]) -> Result<(), String> {
    if items.is_empty() {
        return Ok(());
    }
    let mut items_script: Vec<String> = Vec::with_capacity(items.len());
    for (path, name, enabled) in items {
        let flag = if *enabled { "$true" } else { "$false" };
        items_script.push(format!(
            "  @{{ path = {}; name = {}; enabled = {} }}",
            ps_quote(path),
            ps_quote(name),
            flag
        ));
    }
    let mut script = String::from(
        "$ErrorActionPreference = 'Continue'\n$failed = 0\n$items = @(\n",
    );
    script.push_str(&items_script.join(",\n"));
    script.push_str("\n)\n");
    script.push_str(
        r#"foreach ($item in $items) {
  try {
    if ($item.enabled) {
      Enable-ScheduledTask -TaskPath $item.path -TaskName $item.name -ErrorAction Stop | Out-Null
    } else {
      Disable-ScheduledTask -TaskPath $item.path -TaskName $item.name -ErrorAction Stop | Out-Null
    }
  } catch {
    $failed++
    $msg = ($_.Exception.Message -replace "[\r\n]+", " ")
    Write-Output ('ERR|' + $item.path + $item.name + '|' + $msg)
  }
}
Write-Output ('SUMMARY|' + $failed)
"#,
    );
    let output = run_ps(work_dir, "tasks_apply.ps1", &script)?;
    let mut errors = Vec::new();
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("ERR|") {
            errors.push(rest.trim().to_owned());
        }
    }
    if !errors.is_empty() {
        return Err(format!("scheduled task update failed: {}", errors.join("; ")));
    }
    if !output.contains("SUMMARY|0") {
        return Err(format!("scheduled task update incomplete: {output}"));
    }
    return Ok(());
}

fn is_target_path(path: &str, do_defender: bool, do_ai: bool) -> bool {
    let lower = path.to_ascii_lowercase();
    if do_defender && lower.starts_with(r"\microsoft\windows\windows defender\") {
        return true;
    }
    if do_ai && lower.starts_with(r"\microsoft\windows\windowsai\") {
        return true;
    }
    return false;
}

pub fn disable_targets(
    journal: &mut Journal,
    work_dir: &Path,
    do_defender: bool,
    do_ai: bool,
) -> Result<usize, String> {
    let tasks = list_tasks(work_dir)?;
    let selected: Vec<TaskInfo> = tasks
        .into_iter()
        .filter(|task| is_target_path(&task.path, do_defender, do_ai))
        .collect();
    let mut dirty = false;
    for task in &selected {
        let key = journal::task_key(&task.path, &task.name);
        let entry = Entry::Task {
            path: task.path.clone(),
            name: task.name.clone(),
            state: TaskState {
                enabled: task.enabled,
            },
        };
        dirty |= journal.capture(key, entry);
    }
    if dirty {
        journal.save()?;
    }
    let changes: Vec<(String, String, bool)> = selected
        .iter()
        .filter(|task| task.enabled)
        .map(|task| (task.path.clone(), task.name.clone(), false))
        .collect();
    apply_states(work_dir, &changes)?;
    return Ok(changes.len());
}

pub fn restore_tasks(work_dir: &Path, items: &[(String, String, bool)]) -> Result<(), String> {
    return apply_states(work_dir, items);
}

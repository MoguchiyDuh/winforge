use std::collections::HashMap;
use std::process::Output;

use super::{Outcome, Status, Which};
use crate::journal::TaskState as RecordedTask;
use crate::schema::{TaskAction, TaskState};
use crate::sys;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskMap {
    states: HashMap<String, TaskState>,
}

impl TaskMap {
    pub fn from_bulk_xml(bytes: &[u8]) -> Result<TaskMap, String> {
        let text = decode(bytes);
        let mut map = TaskMap::default();
        let mut cursor = 0usize;
        while let Some(open_rel) = text[cursor..].find("<!--") {
            let open = cursor + open_rel;
            let Some(close_rel) = text[open..].find("-->") else {
                break;
            };
            let close = open + close_rel;
            let label = text[open + 4..close].trim();
            let section_end = text[close..]
                .find("<!--")
                .map(|pos| close + pos)
                .unwrap_or(text.len());
            if label.starts_with('\\') {
                map.states
                    .insert(normalize(label), section_state(&text[close..section_end]));
            }
            cursor = section_end;
        }
        if map.states.is_empty() {
            return Err(String::from("bulk task query contained no tasks"));
        }
        return Ok(map);
    }

    pub fn state(&self, path: &str, name: &str) -> Option<TaskState> {
        return self.states.get(&normalize(&task_id(path, name))).copied();
    }

    pub fn len(&self) -> usize {
        return self.states.len();
    }
}

pub fn decode(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16_le(rest);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if bytes.len() >= 2 && bytes[0] != 0 && bytes[1] == 0 {
        return utf16_le(bytes);
    }
    return String::from_utf8_lossy(bytes).into_owned();
}

fn utf16_le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    return String::from_utf16_lossy(&units);
}

fn normalize(id: &str) -> String {
    return id.trim().to_ascii_lowercase();
}

fn section_state(section: &str) -> TaskState {
    let lowered = section.to_ascii_lowercase();
    let Some(start) = lowered.find("<settings>") else {
        return TaskState::Enabled;
    };
    let after = &lowered[start..];
    let Some(end) = after.find("</settings>") else {
        return TaskState::Enabled;
    };
    if after[..end].contains("<enabled>false</enabled>") {
        return TaskState::Disabled;
    }
    return TaskState::Enabled;
}

pub fn bulk_query() -> Result<TaskMap, String> {
    let out = sys::run(
        &sys::system32("schtasks.exe"),
        &["/Query", "/XML"],
        sys::TIMEOUT_PROBE,
    )?;
    if !out.status.success() {
        return Err(format!(
            "schtasks /Query /XML failed: {}",
            sys::output_text(&out)
        ));
    }
    return TaskMap::from_bulk_xml(&out.stdout);
}

pub fn current(act: &TaskAction, oneway: bool) -> (Status, String) {
    return current_with(None, act, oneway);
}

pub fn current_with(
    map: Option<&TaskMap>,
    act: &TaskAction,
    oneway: bool,
) -> (Status, String) {
    let cur = match lookup(map, act) {
        Ok(Some(cur)) => cur,
        Ok(None) => return (Status::Absent, String::from("absent")),
        Err(_) => return (Status::Unknown, String::from("unknown")),
    };
    let text = state_text(cur);
    let apply = act.apply;
    if oneway {
        return if apply == cur {
            (Status::Applied, text)
        } else {
            (Status::Default, text)
        };
    }
    let Some(reset) = act.reset else {
        return (Status::Unknown, text);
    };
    if apply == reset {
        return (Status::Neutral, text);
    }
    let status = match (apply == cur, reset == cur) {
        (true, _) => Status::Applied,
        (false, true) => Status::Default,
        (false, false) => Status::Mixed,
    };
    return (status, text);
}

fn state_text(state: TaskState) -> String {
    return match state {
        TaskState::Enabled => String::from("enabled"),
        TaskState::Disabled => String::from("disabled"),
    };
}

fn lookup(map: Option<&TaskMap>, act: &TaskAction) -> Result<Option<TaskState>, String> {
    let Some(map) = map else {
        return query_state(&task_id(&act.path, &act.name));
    };
    return Ok(map.state(&act.path, &act.name));
}

pub fn apply(act: &TaskAction) -> Outcome {
    return change(act, Which::Apply);
}

pub fn reset(act: &TaskAction) -> Outcome {
    return change(act, Which::Reset);
}

fn task_id(path: &str, name: &str) -> String {
    if path.ends_with('\\') {
        return format!("{path}{name}");
    }
    return format!("{path}\\{name}");
}

fn ps_quote(text: &str) -> String {
    return format!("'{}'", text.replace('\'', "''"));
}

fn query_state(id: &str) -> Result<Option<TaskState>, String> {
    let out = sys::run(
        &sys::system32("schtasks.exe"),
        &["/Query", "/TN", id, "/XML"],
        sys::TIMEOUT_PROBE,
    )?;
    if !out.status.success() {
        return Ok(None);
    }
    let text = decode(&out.stdout);
    let settings = match_settings_block(&text);
    if settings
        .to_ascii_lowercase()
        .contains("<enabled>false</enabled>")
    {
        return Ok(Some(TaskState::Disabled));
    }
    return Ok(Some(TaskState::Enabled));
}

fn match_settings_block(text: &str) -> String {
    let lowered = text.to_ascii_lowercase();
    let Some(start) = lowered.find("<settings>") else {
        return String::new();
    };
    let after = &lowered[start..];
    let Some(end) = after.find("</settings>") else {
        return String::new();
    };
    return text[start..start + end].to_owned();
}

fn change(act: &TaskAction, which: Which) -> Outcome {
    let flag = match which {
        Which::Apply => act.apply,
        Which::Reset => match act.reset {
            Some(flag) => flag,
            None => return Outcome::Skipped,
        },
    };
    let id = task_id(&act.path, &act.name);
    match query_state(&id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            sys::info("task", &format!("task {id} not found, skipped"));
            return Outcome::Skipped;
        }
        Err(err) => return Outcome::Failed(err),
    }
    let flag_arg = if flag == TaskState::Enabled {
        "/ENABLE"
    } else {
        "/DISABLE"
    };
    let out = match sys::run(
        &sys::system32("schtasks.exe"),
        &["/Change", "/TN", &id, flag_arg],
        sys::TIMEOUT_PROBE,
    ) {
        Ok(out) => out,
        Err(err) => return Outcome::Failed(err),
    };
    if !out.status.success() {
        return Outcome::Failed(format!(
            "schtasks /Change {id} failed: {}",
            sys::output_text(&out)
        ));
    }
    return Outcome::Done;
}

pub fn capture(act: &TaskAction) -> Result<RecordedTask, String> {
    let id = task_id(&act.path, &act.name);
    let current = query_state(&id)?;
    return Ok(capture_state(current));
}

fn capture_state(current: Option<TaskState>) -> RecordedTask {
    return match current {
        Some(TaskState::Enabled) => RecordedTask::Present { enabled: true },
        Some(TaskState::Disabled) => RecordedTask::Present { enabled: false },
        None => RecordedTask::Absent,
    };
}

pub fn restore(act: &TaskAction, state: &RecordedTask) -> Outcome {
    return match state {
        RecordedTask::Present { enabled } => restore_enabled(act, *enabled),
        RecordedTask::Absent => restore_absent(act),
    };
}

fn restore_absent(act: &TaskAction) -> Outcome {
    let id = task_id(&act.path, &act.name);
    match query_state(&id) {
        Ok(None) => {
            sys::info("task", &format!("task {id} not found, skipped"));
            return Outcome::Skipped;
        }
        Ok(Some(_)) => {}
        Err(err) => return Outcome::Failed(err),
    }
    let out = match sys::run(
        &sys::system32("schtasks.exe"),
        &["/Delete", "/TN", &id, "/F"],
        sys::TIMEOUT_PROBE,
    ) {
        Ok(out) => out,
        Err(err) => return Outcome::Failed(err),
    };
    if !out.status.success() {
        return Outcome::Failed(format!(
            "schtasks /Delete {id} failed: {}",
            sys::output_text(&out)
        ));
    }
    return Outcome::Done;
}

fn restore_enabled(act: &TaskAction, enabled: bool) -> Outcome {
    let id = task_id(&act.path, &act.name);
    match query_state(&id) {
        Ok(Some(_)) => {}
        Ok(None) => {
            sys::info("task", &format!("task {id} not found, skipped"));
            return Outcome::Skipped;
        }
        Err(err) => return Outcome::Failed(err),
    }
    let flag_arg = if enabled { "/ENABLE" } else { "/DISABLE" };
    let out = match sys::run(
        &sys::system32("schtasks.exe"),
        &["/Change", "/TN", &id, flag_arg],
        sys::TIMEOUT_PROBE,
    ) {
        Ok(out) => out,
        Err(err) => return Outcome::Failed(err),
    };
    if !out.status.success() {
        return Outcome::Failed(format!(
            "schtasks /Change {id} failed: {}",
            sys::output_text(&out)
        ));
    }
    return Outcome::Done;
}

const TASK_MARK: &str = "---WF-TASK---|";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskOpKind {
    Enable,
    Disable,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskOp {
    pub id: String,
    pub kind: TaskOpKind,
}

pub struct TaskReset<'a> {
    pub action: &'a TaskAction,
    pub recorded: Option<&'a RecordedTask>,
}

fn op_word(kind: TaskOpKind) -> &'static str {
    return match kind {
        TaskOpKind::Enable => "enable",
        TaskOpKind::Disable => "disable",
        TaskOpKind::Delete => "delete",
    };
}

pub fn batch_script(ops: &[TaskOp]) -> String {
    let mut script = String::new();
    script.push_str("function __wf_esc([string]$text) { return $text.Replace('\\','\\\\').Replace(\"`r\",'\\r').Replace(\"`n\",'\\n') }\n");
    script.push_str("$__wf_ops = @(\n");
    for (index, op) in ops.iter().enumerate() {
        script.push_str(&format!(
            "  @{{ i = {}; id = {}; kind = '{}' }}\n",
            index,
            ps_quote(&op.id),
            op_word(op.kind)
        ));
    }
    script.push_str(")\n");
    script.push_str(
        "$__wf_svc = $null\n\
         $__wf_connect = ''\n\
         try { $__wf_svc = New-Object -ComObject Schedule.Service; $__wf_svc.Connect() } catch { $__wf_connect = ((\"$_\" | Out-String).Trim()) }\n\
         foreach ($__wf_op in $__wf_ops) {\n\
         \x20 try {\n\
         \x20   if ($null -eq $__wf_svc) {\n\
         \x20     Write-Output (\"---WF-TASK---|\" + $__wf_op.i + \"|failed|\" + (__wf_esc $__wf_connect))\n\
         \x20     continue\n\
         \x20   }\n\
         \x20   $__wf_id = $__wf_op.id\n\
         \x20   $__wf_split = $__wf_id.LastIndexOf('\\')\n\
         \x20   $__wf_folder_path = $__wf_id.Substring(0, $__wf_split)\n\
         \x20   if ($__wf_folder_path -eq '') { $__wf_folder_path = '\\' }\n\
         \x20   $__wf_name = $__wf_id.Substring($__wf_split + 1)\n\
         \x20   $__wf_task = $null\n\
         \x20   $__wf_dir = $null\n\
         \x20   try {\n\
         \x20     $__wf_dir = $__wf_svc.GetFolder($__wf_folder_path)\n\
         \x20     try { $__wf_task = $__wf_dir.GetTask($__wf_name) } catch { $__wf_task = $null }\n\
         \x20   } catch { $__wf_task = $null }\n\
         \x20   if ($null -eq $__wf_task) {\n\
         \x20     Write-Output (\"---WF-TASK---|\" + $__wf_op.i + \"|absent|\")\n\
         \x20     continue\n\
         \x20   }\n\
         \x20   if ($__wf_op.kind -eq 'delete') {\n\
         \x20     $__wf_dir.DeleteTask($__wf_name, 0)\n\
         \x20   } else {\n\
         \x20     $__wf_task.Enabled = ($__wf_op.kind -eq 'enable')\n\
         \x20   }\n\
         \x20   Write-Output (\"---WF-TASK---|\" + $__wf_op.i + \"|ok|\")\n\
         \x20 } catch {\n\
         \x20   Write-Output (\"---WF-TASK---|\" + $__wf_op.i + \"|failed|\" + (__wf_esc ((\"$_\" | Out-String).Trim())))\n\
         \x20 }\n\
         }\n\
         exit 0\n",
    );
    return script;
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('r') => out.push('\r'),
                Some('n') => out.push('\n'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    return out;
}

fn failed_message(op: &TaskOp, message: &str) -> String {
    return match op.kind {
        TaskOpKind::Delete => format!("schtasks /Delete {} failed: {message}", op.id),
        _ => format!("schtasks /Change {} failed: {message}", op.id),
    };
}

pub fn parse_batch(ops: &[TaskOp], text: &str) -> Vec<Outcome> {
    let mut outcomes: Vec<Option<Outcome>> = vec![None; ops.len()];
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix(TASK_MARK) else {
            continue;
        };
        let mut parts = rest.splitn(3, '|');
        let Some(index) = parts.next().and_then(|raw| raw.trim().parse::<usize>().ok()) else {
            continue;
        };
        let Some(kind) = parts.next() else {
            continue;
        };
        let payload = parts.next().unwrap_or("");
        let Some(op) = ops.get(index) else {
            continue;
        };
        outcomes[index] = Some(match kind {
            "ok" => Outcome::Done,
            "absent" => Outcome::Skipped,
            "failed" => Outcome::Failed(failed_message(op, &unescape(payload))),
            _ => continue,
        });
    }
    return ops
        .iter()
        .enumerate()
        .map(|(index, op)| {
            outcomes[index]
                .clone()
                .unwrap_or_else(|| Outcome::Failed(format!("task {} failed: no result", op.id)))
        })
        .collect();
}

fn change_many_with(
    ops: &[TaskOp],
    run: &dyn Fn(&str) -> Result<Output, String>,
) -> Vec<Outcome> {
    if ops.is_empty() {
        return Vec::new();
    }
    let script = batch_script(ops);
    let out = match run(&script) {
        Ok(out) => out,
        Err(err) => return vec![Outcome::Failed(err); ops.len()],
    };
    let text = sys::output_text(&out);
    let outcomes = parse_batch(ops, &text);
    for (op, outcome) in ops.iter().zip(&outcomes) {
        if *outcome == Outcome::Skipped {
            sys::info("task", &format!("task {} not found, skipped", op.id));
        }
    }
    return outcomes;
}

pub fn apply_batch(actions: &[&TaskAction]) -> Vec<Outcome> {
    return apply_batch_with(actions, &|script| {
        sys::run_script(script, sys::TIMEOUT_SCRIPT)
    });
}

fn apply_batch_with(
    actions: &[&TaskAction],
    run: &dyn Fn(&str) -> Result<Output, String>,
) -> Vec<Outcome> {
    let ops: Vec<TaskOp> = actions
        .iter()
        .map(|act| TaskOp {
            id: task_id(&act.path, &act.name),
            kind: if act.apply == TaskState::Enabled {
                TaskOpKind::Enable
            } else {
                TaskOpKind::Disable
            },
        })
        .collect();
    return change_many_with(&ops, run);
}

pub fn reset_batch(items: &[TaskReset<'_>]) -> Vec<(Outcome, bool)> {
    return reset_batch_with(items, &|script| {
        sys::run_script(script, sys::TIMEOUT_SCRIPT)
    });
}

fn reset_batch_with(
    items: &[TaskReset<'_>],
    run: &dyn Fn(&str) -> Result<Output, String>,
) -> Vec<(Outcome, bool)> {
    let mut ops = Vec::new();
    let mut slots: Vec<usize> = Vec::new();
    let mut results: Vec<Option<Outcome>> = vec![None; items.len()];
    for (index, item) in items.iter().enumerate() {
        let kind = match item.recorded {
            Some(RecordedTask::Present { enabled }) => Some(if *enabled {
                TaskOpKind::Enable
            } else {
                TaskOpKind::Disable
            }),
            Some(RecordedTask::Absent) => Some(TaskOpKind::Delete),
            None => match item.action.reset {
                Some(TaskState::Enabled) => Some(TaskOpKind::Enable),
                Some(TaskState::Disabled) => Some(TaskOpKind::Disable),
                None => None,
            },
        };
        match kind {
            Some(kind) => {
                ops.push(TaskOp {
                    id: task_id(&item.action.path, &item.action.name),
                    kind,
                });
                slots.push(index);
            }
            None => results[index] = Some(Outcome::Skipped),
        }
    }
    let outcomes = change_many_with(&ops, run);
    for (position, index) in slots.iter().enumerate() {
        results[*index] = Some(outcomes[position].clone());
    }
    return items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            (
                results[index].clone().unwrap_or(Outcome::Skipped),
                item.recorded.is_some(),
            )
        })
        .collect();
}

pub fn capture_batch(actions: &[&TaskAction]) -> Vec<Result<RecordedTask, String>> {
    if actions.len() <= 1 {
        return actions.iter().map(|act| capture(act)).collect();
    }
    return match bulk_query() {
        Ok(map) => capture_states_from_map(&map, actions)
            .into_iter()
            .map(Ok)
            .collect(),
        Err(_) => actions.iter().map(|act| capture(act)).collect(),
    };
}

pub fn capture_states_from_map(map: &TaskMap, actions: &[&TaskAction]) -> Vec<RecordedTask> {
    return actions
        .iter()
        .map(|act| capture_state(map.state(&act.path, &act.name)))
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(path: &str, name: &str) -> TaskAction {
        return TaskAction {
            os: None,
            build: None,
            path: String::from(path),
            name: String::from(name),
            apply: TaskState::Disabled,
            reset: Some(TaskState::Enabled),
        };
    }

    #[test]
    fn capture_state_maps_task_states() {
        assert_eq!(
            capture_state(Some(TaskState::Enabled)),
            RecordedTask::Present { enabled: true }
        );
        assert_eq!(
            capture_state(Some(TaskState::Disabled)),
            RecordedTask::Present { enabled: false }
        );
        assert_eq!(capture_state(None), RecordedTask::Absent);
    }

    #[test]
    fn task_id_joins_path_and_name() {
        assert_eq!(task_id(r"\Microsoft\Windows\X", "Y"), r"\Microsoft\Windows\X\Y");
        assert_eq!(task_id(r"\Microsoft\Windows\", "Y"), r"\Microsoft\Windows\Y");
    }

    #[test]
    fn batch_script_embeds_ops_and_kinds() {
        let ops = vec![
            TaskOp {
                id: String::from(r"\Microsoft\Windows\X\One"),
                kind: TaskOpKind::Disable,
            },
            TaskOp {
                id: String::from(r"\Two"),
                kind: TaskOpKind::Enable,
            },
            TaskOp {
                id: String::from(r"\O'Brien\Three"),
                kind: TaskOpKind::Delete,
            },
        ];
        let script = batch_script(&ops);
        assert!(script.contains(r"i = 0; id = '\Microsoft\Windows\X\One'; kind = 'disable'"), "{script}");
        assert!(script.contains(r"i = 1; id = '\Two'; kind = 'enable'"), "{script}");
        assert!(script.contains(r"i = 2; id = '\O''Brien\Three'; kind = 'delete'"), "{script}");
        assert!(script.contains("New-Object -ComObject Schedule.Service"), "{script}");
        assert!(script.contains("$__wf_task.Enabled ="), "{script}");
        assert!(script.contains("DeleteTask"), "{script}");
    }

    #[test]
    fn parse_batch_maps_ok_absent_and_failed() {
        let ops = vec![
            TaskOp {
                id: String::from(r"\One"),
                kind: TaskOpKind::Disable,
            },
            TaskOp {
                id: String::from(r"\Two"),
                kind: TaskOpKind::Enable,
            },
            TaskOp {
                id: String::from(r"\Three"),
                kind: TaskOpKind::Delete,
            },
        ];
        let text = "noise\n\
            ---WF-TASK---|0|ok|\n\
            ---WF-TASK---|1|absent|\n\
            ---WF-TASK---|2|failed|Access denied\\r\\ndetail\n";
        let outcomes = parse_batch(&ops, text);
        assert_eq!(outcomes[0], Outcome::Done);
        assert_eq!(outcomes[1], Outcome::Skipped);
        assert_eq!(
            outcomes[2],
            Outcome::Failed(String::from(
                "schtasks /Delete \\Three failed: Access denied\r\ndetail"
            ))
        );
    }

    #[test]
    fn parse_batch_change_error_uses_change_prefix() {
        let ops = vec![TaskOp {
            id: String::from(r"\One"),
            kind: TaskOpKind::Enable,
        }];
        let outcomes = parse_batch(&ops, "---WF-TASK---|0|failed|boom\n");
        assert_eq!(
            outcomes,
            vec![Outcome::Failed(String::from(
                "schtasks /Change \\One failed: boom"
            ))]
        );
        assert_eq!(
            parse_batch(&ops, ""),
            vec![Outcome::Failed(String::from("task \\One failed: no result"))]
        );
    }

    #[test]
    fn apply_batch_uses_one_runner_call() {
        let first = action(r"\Microsoft\Windows\X\", "One");
        let second = action(r"\Microsoft\Windows\X\", "Two");
        let actions = vec![&first, &second];
        let calls = std::cell::Cell::new(0);
        let run = |script: &str| {
            calls.set(calls.get() + 1);
            assert!(script.contains(r"id = '\Microsoft\Windows\X\One'; kind = 'disable'"), "{script}");
            assert!(script.contains(r"id = '\Microsoft\Windows\X\Two'; kind = 'disable'"), "{script}");
            Ok(std::process::Output {
                status: std::os::windows::process::ExitStatusExt::from_raw(0),
                stdout: b"---WF-TASK---|0|ok|\n---WF-TASK---|1|absent|\n".to_vec(),
                stderr: Vec::new(),
            })
        };
        let outcomes = apply_batch_with(&actions, &run);
        assert_eq!(calls.get(), 1);
        assert_eq!(outcomes, vec![Outcome::Done, Outcome::Skipped]);
    }

    #[test]
    fn reset_batch_handles_captured_catalog_and_skip() {
        let present = action(r"\P\", "One");
        let absent = action(r"\A\", "Two");
        let catalog = action(r"\C\", "Three");
        let mut no_reset = action(r"\N\", "Four");
        no_reset.reset = None;
        let captured_present = RecordedTask::Present { enabled: true };
        let captured_absent = RecordedTask::Absent;
        let items = vec![
            TaskReset {
                action: &present,
                recorded: Some(&captured_present),
            },
            TaskReset {
                action: &absent,
                recorded: Some(&captured_absent),
            },
            TaskReset {
                action: &catalog,
                recorded: None,
            },
            TaskReset {
                action: &no_reset,
                recorded: None,
            },
        ];
        let calls = std::cell::Cell::new(0);
        let run = |script: &str| {
            calls.set(calls.get() + 1);
            assert!(script.contains(r"id = '\P\One'; kind = 'enable'"), "{script}");
            assert!(script.contains(r"id = '\A\Two'; kind = 'delete'"), "{script}");
            assert!(script.contains(r"id = '\C\Three'; kind = 'enable'"), "{script}");
            assert!(!script.contains(r"Four"), "{script}");
            Ok(std::process::Output {
                status: std::os::windows::process::ExitStatusExt::from_raw(0),
                stdout: b"---WF-TASK---|0|ok|\n---WF-TASK---|1|absent|\n---WF-TASK---|2|ok|\n"
                    .to_vec(),
                stderr: Vec::new(),
            })
        };
        let outcomes = reset_batch_with(&items, &run);
        assert_eq!(calls.get(), 1);
        assert_eq!(
            outcomes,
            vec![
                (Outcome::Done, true),
                (Outcome::Skipped, true),
                (Outcome::Done, false),
                (Outcome::Skipped, false)
            ]
        );
    }

    #[test]
    fn capture_states_from_map_covers_present_and_absent() {
        let bulk = r#"<Tasks>
<!-- \Microsoft\Windows\Maps\MapsUpdateTask -->
<Task><RegistrationInfo><URI>\Microsoft\Windows\Maps\MapsUpdateTask</URI></RegistrationInfo>
<Settings><Enabled>false</Enabled></Settings></Task>
</Tasks>"#;
        let map = TaskMap::from_bulk_xml(bulk.as_bytes()).unwrap();
        let scheduled = action(r"\Microsoft\Windows\Maps\", "MapsUpdateTask");
        let missing = action(r"\Microsoft\Windows\Maps\", "Gone");
        let actions = vec![&scheduled, &missing];
        assert_eq!(
            capture_states_from_map(&map, &actions),
            vec![
                RecordedTask::Present { enabled: false },
                RecordedTask::Absent
            ]
        );
    }
}

#[cfg(test)]
mod tests_current {
    use super::*;

    const BULK: &str = r#"<Tasks>

<!-- \Microsoft\Windows\Maps\MapsUpdateTask -->
<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.6" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <URI>\Microsoft\Windows\Maps\MapsUpdateTask</URI>
  </RegistrationInfo>
  <Settings>
    <DisallowStartIfOnBatteries>true</DisallowStartIfOnBatteries>
    <Enabled>false</Enabled>
    <ExecutionTimeLimit>PT40S</ExecutionTimeLimit>
    <IdleSettings>
      <StopOnIdleEnd>true</StopOnIdleEnd>
    </IdleSettings>
  </Settings>
  <Triggers>
    <TimeTrigger>
      <StartBoundary>2014-10-21T00:00:00</StartBoundary>
    </TimeTrigger>
  </Triggers>
</Task>

<!-- \Microsoft\Windows\.NET Framework\.NET Framework NGEN v4.0.30319 64 Critical -->
<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.6" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <URI>\Microsoft\Windows\.NET Framework\.NET Framework NGEN v4.0.30319 64 Critical</URI>
  </RegistrationInfo>
  <Settings>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <Hidden>true</Hidden>
  </Settings>
  <Triggers>
    <IdleTrigger />
  </Triggers>
</Task>

<!-- \Microsoft\Windows\Active Directory Rights Management Services Client\AD RMS Rights Policy Template Management (Manual) -->
<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.6" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <URI>\Microsoft\Windows\Active Directory Rights Management Services Client\AD RMS Rights Policy Template Management (Manual)</URI>
  </RegistrationInfo>
  <Settings>
    <AllowHardTerminate>false</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
  </Settings>
  <Triggers>
    <LogonTrigger id="06b3f632-87ad-4ac0-9737-48ea5ddbaf11">
      <Enabled>false</Enabled>
      <Delay>PT1H</Delay>
    </LogonTrigger>
  </Triggers>
</Task>

<!-- \wf-job -->
<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <URI>\wf-job</URI>
  </RegistrationInfo>
  <Settings>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
  </Settings>
  <Triggers />
</Task>

</Tasks>
"#;

    fn utf16le(text: &str) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        return bytes;
    }

    #[test]
    fn bulk_parses_nested_root_and_disabled() {
        let map = TaskMap::from_bulk_xml(BULK.as_bytes()).unwrap();
        assert_eq!(map.len(), 4);
        assert_eq!(
            map.state(r"\Microsoft\Windows\Maps\", "MapsUpdateTask"),
            Some(TaskState::Disabled)
        );
        assert_eq!(
            map.state(
                r"\Microsoft\Windows\.NET Framework\",
                ".NET Framework NGEN v4.0.30319 64 Critical"
            ),
            Some(TaskState::Enabled)
        );
        assert_eq!(
            map.state(
                r"\Microsoft\Windows\Active Directory Rights Management Services Client\",
                "AD RMS Rights Policy Template Management (Manual)"
            ),
            Some(TaskState::Enabled)
        );
        assert_eq!(map.state("\\", "wf-job"), Some(TaskState::Enabled));
    }

    #[test]
    fn bulk_ignores_trigger_enabled_flags() {
        let map = TaskMap::from_bulk_xml(BULK.as_bytes()).unwrap();
        assert_eq!(
            map.state(
                r"\Microsoft\Windows\Active Directory Rights Management Services Client\",
                "AD RMS Rights Policy Template Management (Manual)"
            ),
            Some(TaskState::Enabled)
        );
    }

    #[test]
    fn bulk_reads_utf16_with_bom() {
        let map = TaskMap::from_bulk_xml(&utf16le(BULK)).unwrap();
        assert_eq!(map.len(), 4);
        assert_eq!(
            map.state(r"\Microsoft\Windows\Maps\", "MapsUpdateTask"),
            Some(TaskState::Disabled)
        );
    }

    #[test]
    fn bulk_reads_utf16_without_bom() {
        let bytes = utf16le(BULK);
        let map = TaskMap::from_bulk_xml(&bytes[2..]).unwrap();
        assert_eq!(map.len(), 4);
    }

    #[test]
    fn bulk_lookup_is_case_insensitive_and_absent_is_none() {
        let map = TaskMap::from_bulk_xml(BULK.as_bytes()).unwrap();
        assert_eq!(
            map.state(r"\MICROSOFT\WINDOWS\MAPS\", "mapsupdatetask"),
            Some(TaskState::Disabled)
        );
        assert_eq!(map.state(r"\Microsoft\Windows\Maps\", "NotThere"), None);
        assert_eq!(map.state(r"\Nope\", "Nope"), None);
    }

    #[test]
    fn bulk_path_without_trailing_backslash_matches() {
        let map = TaskMap::from_bulk_xml(BULK.as_bytes()).unwrap();
        assert_eq!(
            map.state(r"\Microsoft\Windows\Maps", "MapsUpdateTask"),
            Some(TaskState::Disabled)
        );
    }

    #[test]
    fn bulk_rejects_empty_output() {
        assert!(TaskMap::from_bulk_xml(b"").is_err());
        assert!(TaskMap::from_bulk_xml(b"<Tasks></Tasks>").is_err());
    }

    #[test]
    fn state_text_covers_both_states() {
        assert_eq!(state_text(TaskState::Enabled), "enabled");
        assert_eq!(state_text(TaskState::Disabled), "disabled");
    }

    fn action(path: &str, name: &str) -> TaskAction {
        return TaskAction {
            os: None,
            build: None,
            path: String::from(path),
            name: String::from(name),
            apply: TaskState::Disabled,
            reset: Some(TaskState::Enabled),
        };
    }

    #[test]
    fn current_uses_map_and_rolls_up() {
        let map = TaskMap::from_bulk_xml(BULK.as_bytes()).unwrap();
        let disabled = action(r"\Microsoft\Windows\Maps\", "MapsUpdateTask");
        assert_eq!(
            current_with(Some(&map), &disabled, false),
            (Status::Applied, String::from("disabled"))
        );
        let enabled = action(
            r"\Microsoft\Windows\.NET Framework\",
            ".NET Framework NGEN v4.0.30319 64 Critical",
        );
        assert_eq!(
            current_with(Some(&map), &enabled, false),
            (Status::Default, String::from("enabled"))
        );
        let absent = action(r"\Microsoft\Windows\Maps\", "Gone");
        assert_eq!(
            current_with(Some(&map), &absent, false),
            (Status::Absent, String::from("absent"))
        );
    }

    #[test]
    fn current_treats_equal_apply_and_reset_as_neutral() {
        let map = TaskMap::from_bulk_xml(BULK.as_bytes()).unwrap();
        let mut same = action(r"\Microsoft\Windows\Maps\", "MapsUpdateTask");
        same.apply = TaskState::Disabled;
        same.reset = Some(TaskState::Disabled);
        assert_eq!(
            current_with(Some(&map), &same, false),
            (Status::Neutral, String::from("disabled"))
        );
        let mut flipped = action(r"\Microsoft\Windows\.NET Framework\", ".NET Framework NGEN v4.0.30319 64 Critical");
        flipped.apply = TaskState::Disabled;
        flipped.reset = Some(TaskState::Disabled);
        assert_eq!(
            current_with(Some(&map), &flipped, false),
            (Status::Neutral, String::from("enabled"))
        );
    }

    #[test]
    fn current_oneway_ignores_reset() {
        let map = TaskMap::from_bulk_xml(BULK.as_bytes()).unwrap();
        let disabled = action(r"\Microsoft\Windows\Maps\", "MapsUpdateTask");
        assert_eq!(
            current_with(Some(&map), &disabled, true),
            (Status::Applied, String::from("disabled"))
        );
        let mut flipped = disabled.clone();
        flipped.apply = TaskState::Enabled;
        assert_eq!(
            current_with(Some(&map), &flipped, true),
            (Status::Default, String::from("disabled"))
        );
    }
}


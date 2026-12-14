use std::collections::HashMap;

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
    let apply_hit = act.apply == cur;
    if oneway {
        return if apply_hit {
            (Status::Applied, text)
        } else {
            (Status::Default, text)
        };
    }
    let reset_hit = act.reset == Some(cur);
    let status = match (apply_hit, reset_hit) {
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
            sys::log(&format!("task {id} not found, skipped"));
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
            sys::log(&format!("task {id} not found, skipped"));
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
            sys::log(&format!("task {id} not found, skipped"));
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

#[cfg(test)]
mod tests {
    use super::*;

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


use std::io;

use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE};
use winreg::{RegKey, RegValue};

use super::{Outcome, Status, Which};
use crate::journal::ServiceState;
use crate::schema::{ServiceAction, ServiceStart};
use crate::sys;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    Boot,
    System,
    Auto,
    AutoDelayed,
    Demand,
    Disabled,
}

pub fn current(act: &ServiceAction, oneway: bool) -> (Status, String) {
    let cur = match query_start(&act.name) {
        Ok(Some(cur)) => cur,
        Ok(None) => return (Status::Absent, String::from("absent")),
        Err(_) => return (Status::Unknown, String::from("unknown")),
    };
    let text = start_text(cur);
    let apply_hit = to_start(act.apply) == cur;
    if oneway {
        return if apply_hit {
            (Status::Applied, text)
        } else {
            (Status::Default, text)
        };
    }
    let reset_hit = act.reset.map(to_start) == Some(cur);
    let status = match (apply_hit, reset_hit) {
        (true, _) => Status::Applied,
        (false, true) => Status::Default,
        (false, false) => Status::Mixed,
    };
    return (status, text);
}

fn start_text(start: Start) -> String {
    return match start {
        Start::Boot => String::from("boot"),
        Start::System => String::from("system"),
        Start::Auto => String::from("auto"),
        Start::AutoDelayed => String::from("auto (delayed)"),
        Start::Demand => String::from("manual"),
        Start::Disabled => String::from("disabled"),
    };
}

pub fn apply(act: &ServiceAction) -> Outcome {
    return change(act, Which::Apply);
}

pub fn reset(act: &ServiceAction) -> Outcome {
    return change(act, Which::Reset);
}

fn to_start(word: ServiceStart) -> Start {
    return match word {
        ServiceStart::Auto => Start::Auto,
        ServiceStart::Delayed => Start::AutoDelayed,
        ServiceStart::Manual => Start::Demand,
        ServiceStart::Disabled => Start::Disabled,
        ServiceStart::Boot => Start::Boot,
        ServiceStart::System => Start::System,
    };
}

fn sc_word(start: Start) -> &'static str {
    return match start {
        Start::Boot => "boot",
        Start::System => "system",
        Start::Auto => "auto",
        Start::AutoDelayed => "delayed-auto",
        Start::Demand => "demand",
        Start::Disabled => "disabled",
    };
}

fn query_start(name: &str) -> Result<Option<Start>, String> {
    let key_path = format!(r"SYSTEM\CurrentControlSet\Services\{name}");
    let key = match RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(&key_path, KEY_QUERY_VALUE)
    {
        Ok(key) => key,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(format!("cannot open service key {key_path}: {err}"));
        }
    };
    let image = key.get_raw_value("ImagePath");
    if matches!(&image, Err(err) if err.kind() == io::ErrorKind::NotFound) {
        return Ok(None);
    }
    let start_raw: Result<RegValue, io::Error> = key.get_raw_value("Start");
    let start = match start_raw {
        Ok(value) => match value {
            RegValue { bytes, vtype } if vtype == winreg::enums::REG_DWORD && bytes.len() == 4 => {
                u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
            }
            _ => return Err(format!("service {name} Start is not a dword")),
        },
        Err(err) => return Err(format!("cannot read service {name} Start: {err}")),
    };
    let delayed = key
        .get_raw_value("DelayedAutostart")
        .ok()
        .and_then(|value| match value {
            RegValue { bytes, vtype } if vtype == winreg::enums::REG_DWORD && bytes.len() == 4 => {
                Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            }
            _ => None,
        })
        .unwrap_or(0);
    let parsed = match start {
        0 => Start::Boot,
        1 => Start::System,
        2 if delayed == 1 => Start::AutoDelayed,
        2 => Start::Auto,
        3 => Start::Demand,
        4 => Start::Disabled,
        _ => return Err(format!("service {name} has unknown Start value {start}")),
    };
    return Ok(Some(parsed));
}

fn change(act: &ServiceAction, which: Which) -> Outcome {
    let start = match which {
        Which::Apply => to_start(act.apply),
        Which::Reset => match act.reset.map(to_start) {
            Some(start) => start,
            None => return Outcome::Skipped,
        },
    };
    let current = match query_start(&act.name) {
        Ok(Some(current)) => Some(current),
        Ok(None) => None,
        Err(err) => return Outcome::Failed(err),
    };
    if current.is_none() {
        sys::log(&format!("service {} not found, skipped", act.name));
        return Outcome::Skipped;
    }
    let out = match sys::run(
        &sys::system32("sc.exe"),
        &["config", &act.name, "start=", sc_word(start)],
        sys::TIMEOUT_PROBE,
    ) {
        Ok(out) => out,
        Err(err) => return Outcome::Failed(err),
    };
    if !out.status.success() {
        return Outcome::Failed(format!(
            "sc config {} failed: {}",
            act.name,
            sys::output_text(&out)
        ));
    }
    if start == Start::Demand || start == Start::Disabled {
        match sys::run(
            &sys::system32("sc.exe"),
            &["stop", &act.name],
            sys::TIMEOUT_PROBE,
        ) {
            Ok(stop) if !stop.status.success() => {
                sys::log(&format!("sc stop {} failed, ignored", act.name));
            }
            Err(err) => sys::log(&format!("sc stop {} failed, ignored: {err}", act.name)),
            Ok(_) => {}
        }
    }
    return Outcome::Done;
}

fn stop_quiet(name: &str) {
    match sys::run(
        &sys::system32("sc.exe"),
        &["stop", name],
        sys::TIMEOUT_PROBE,
    ) {
        Ok(stop) if !stop.status.success() => {
            sys::log(&format!("sc stop {name} failed, ignored"));
        }
        Err(err) => sys::log(&format!("sc stop {name} failed, ignored: {err}")),
        Ok(_) => {}
    }
}

pub fn capture(act: &ServiceAction) -> Result<ServiceState, String> {
    let current = query_start(&act.name)?;
    return Ok(capture_state(current));
}

fn capture_state(current: Option<Start>) -> ServiceState {
    return match current {
        Some(start) => ServiceState::Present {
            start: start_word(start),
            delayed: start == Start::AutoDelayed,
        },
        None => ServiceState::Absent,
    };
}

fn start_word(start: Start) -> ServiceStart {
    return match start {
        Start::Boot => ServiceStart::Boot,
        Start::System => ServiceStart::System,
        Start::Auto | Start::AutoDelayed => ServiceStart::Auto,
        Start::Demand => ServiceStart::Manual,
        Start::Disabled => ServiceStart::Disabled,
    };
}

pub fn restore(act: &ServiceAction, state: &ServiceState) -> Outcome {
    return match state {
        ServiceState::Present { start, delayed } => restore_start(act, *start, *delayed),
        ServiceState::Absent => {
            sys::log(&format!(
                "service {} was absent before apply, nothing to restore",
                act.name
            ));
            Outcome::Skipped
        }
    };
}

fn restore_start(act: &ServiceAction, start: ServiceStart, delayed: bool) -> Outcome {
    match query_start(&act.name) {
        Ok(Some(_)) => {}
        Ok(None) => {
            sys::log(&format!("service {} not found, skipped", act.name));
            return Outcome::Skipped;
        }
        Err(err) => return Outcome::Failed(err),
    }
    let word = if delayed {
        "delayed-auto"
    } else {
        sc_word(to_start(start))
    };
    let out = match sys::run(
        &sys::system32("sc.exe"),
        &["config", &act.name, "start=", word],
        sys::TIMEOUT_PROBE,
    ) {
        Ok(out) => out,
        Err(err) => return Outcome::Failed(err),
    };
    if !out.status.success() {
        return Outcome::Failed(format!(
            "sc config {} failed: {}",
            act.name,
            sys::output_text(&out)
        ));
    }
    if !delayed && let Err(err) = clear_delayed(&act.name) {
        return Outcome::Failed(err);
    }
    if matches!(to_start(start), Start::Demand | Start::Disabled) {
        stop_quiet(&act.name);
    }
    return Outcome::Done;
}

fn clear_delayed(name: &str) -> Result<(), String> {
    let key_path = format!(r"SYSTEM\CurrentControlSet\Services\{name}");
    let key = match RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(&key_path, KEY_SET_VALUE)
    {
        Ok(key) => key,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("cannot open service key {key_path}: {err}")),
    };
    return match key.delete_value("DelayedAutostart") {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("cannot clear DelayedAutostart for {name}: {err}")),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_state_maps_every_start_type() {
        assert_eq!(
            capture_state(Some(Start::Boot)),
            ServiceState::Present {
                start: ServiceStart::Boot,
                delayed: false
            }
        );
        assert_eq!(
            capture_state(Some(Start::System)),
            ServiceState::Present {
                start: ServiceStart::System,
                delayed: false
            }
        );
        assert_eq!(
            capture_state(Some(Start::Auto)),
            ServiceState::Present {
                start: ServiceStart::Auto,
                delayed: false
            }
        );
        assert_eq!(
            capture_state(Some(Start::AutoDelayed)),
            ServiceState::Present {
                start: ServiceStart::Auto,
                delayed: true
            }
        );
        assert_eq!(
            capture_state(Some(Start::Demand)),
            ServiceState::Present {
                start: ServiceStart::Manual,
                delayed: false
            }
        );
        assert_eq!(
            capture_state(Some(Start::Disabled)),
            ServiceState::Present {
                start: ServiceStart::Disabled,
                delayed: false
            }
        );
        assert_eq!(capture_state(None), ServiceState::Absent);
    }

    #[test]
    fn captured_start_words_restore_to_the_same_sc_word() {
        for start in [Start::Boot, Start::System, Start::Auto, Start::Demand, Start::Disabled] {
            assert_eq!(to_start(start_word(start)), start);
        }
        assert_eq!(to_start(start_word(Start::AutoDelayed)), Start::Auto);
    }
}

#[cfg(test)]
mod tests_current {
    use super::*;

    #[test]
    fn start_text_covers_every_state() {
        assert_eq!(start_text(Start::Boot), "boot");
        assert_eq!(start_text(Start::System), "system");
        assert_eq!(start_text(Start::Auto), "auto");
        assert_eq!(start_text(Start::AutoDelayed), "auto (delayed)");
        assert_eq!(start_text(Start::Demand), "manual");
        assert_eq!(start_text(Start::Disabled), "disabled");
    }

    #[test]
    fn start_words_map_to_states() {
        assert_eq!(to_start(ServiceStart::Auto), Start::Auto);
        assert_eq!(to_start(ServiceStart::Delayed), Start::AutoDelayed);
        assert_eq!(to_start(ServiceStart::Manual), Start::Demand);
        assert_eq!(to_start(ServiceStart::Disabled), Start::Disabled);
        assert_eq!(to_start(ServiceStart::Boot), Start::Boot);
        assert_eq!(to_start(ServiceStart::System), Start::System);
    }

    #[test]
    fn sc_words_are_stable() {
        assert_eq!(sc_word(Start::AutoDelayed), "delayed-auto");
        assert_eq!(sc_word(Start::Demand), "demand");
    }
}

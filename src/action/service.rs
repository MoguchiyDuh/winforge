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
    let apply_start = to_start(act.apply);
    if oneway {
        return if apply_start == cur {
            (Status::Applied, text)
        } else {
            (Status::Default, text)
        };
    }
    let reset_start = act.reset.map(to_start);
    let status = classify(apply_start, reset_start, cur);
    return (status, text);
}

fn classify(apply: Start, reset: Option<Start>, cur: Start) -> Status {
    let Some(reset) = reset else {
        return Status::Unknown;
    };
    if apply == reset {
        return Status::Neutral;
    }
    return match (apply == cur, reset == cur) {
        (true, _) => Status::Applied,
        (false, true) => Status::Default,
        (false, false) => Status::Mixed,
    };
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

fn query_raw(name: &str) -> Result<Option<(u32, Option<u32>)>, String> {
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
    let delayed = match key.get_raw_value("DelayedAutostart") {
        Ok(RegValue { bytes, vtype })
            if vtype == winreg::enums::REG_DWORD && bytes.len() == 4 =>
        {
            Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        }
        _ => None,
    };
    return Ok(Some((start, delayed)));
}

fn parse_start(start: u32, delayed: Option<u32>) -> Option<Start> {
    return match start {
        0 => Some(Start::Boot),
        1 => Some(Start::System),
        2 if delayed == Some(1) => Some(Start::AutoDelayed),
        2 => Some(Start::Auto),
        3 => Some(Start::Demand),
        4 => Some(Start::Disabled),
        _ => None,
    };
}

fn query_start(name: &str) -> Result<Option<Start>, String> {
    let Some((start, delayed)) = query_raw(name)? else {
        return Ok(None);
    };
    return match parse_start(start, delayed) {
        Some(parsed) => Ok(Some(parsed)),
        None => Err(format!("service {name} has unknown Start value {start}")),
    };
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
        sys::info("service", &format!("service {} not found, skipped", act.name));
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
                sys::warn("service", &format!("sc stop {} failed, ignored", act.name));
            }
            Err(err) => sys::warn("service", &format!("sc stop {} failed, ignored: {err}", act.name)),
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
            sys::warn("service", &format!("sc stop {name} failed, ignored"));
        }
        Err(err) => sys::warn("service", &format!("sc stop {name} failed, ignored: {err}")),
        Ok(_) => {}
    }
}

pub fn capture(act: &ServiceAction) -> Result<ServiceState, String> {
    let raw = query_raw(&act.name)?;
    return capture_state(raw);
}

fn capture_state(raw: Option<(u32, Option<u32>)>) -> Result<ServiceState, String> {
    let Some((start, delayed)) = raw else {
        return Ok(ServiceState::Absent);
    };
    let Some(parsed) = parse_start(start, delayed) else {
        return Err(format!("service has unknown Start value {start}"));
    };
    let delayed = match delayed {
        Some(0) => Some(false),
        Some(_) => Some(true),
        None => None,
    };
    return Ok(ServiceState::Present {
        start: start_word(parsed),
        delayed,
    });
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
        ServiceState::Absent => restore_absent(act),
    };
}

fn restore_absent(act: &ServiceAction) -> Outcome {
    match query_start(&act.name) {
        Ok(None) => {
            sys::info("service", &format!("service {} not found, skipped", act.name));
            return Outcome::Skipped;
        }
        Ok(Some(_)) => {}
        Err(err) => return Outcome::Failed(err),
    }
    stop_quiet(&act.name);
    let out = match sys::run(
        &sys::system32("sc.exe"),
        &["delete", &act.name],
        sys::TIMEOUT_PROBE,
    ) {
        Ok(out) => out,
        Err(err) => return Outcome::Failed(err),
    };
    if !out.status.success() {
        return Outcome::Failed(format!(
            "sc delete {} failed: {}",
            act.name,
            sys::output_text(&out)
        ));
    }
    return Outcome::Done;
}

fn restore_start(act: &ServiceAction, start: ServiceStart, delayed: Option<bool>) -> Outcome {
    match query_start(&act.name) {
        Ok(Some(_)) => {}
        Ok(None) => {
            sys::info("service", &format!("service {} not found, skipped", act.name));
            return Outcome::Skipped;
        }
        Err(err) => return Outcome::Failed(err),
    }
    let word = if start == ServiceStart::Delayed {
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
    if let Err(err) = write_delayed(&act.name, delayed) {
        return Outcome::Failed(err);
    }
    if matches!(to_start(start), Start::Demand | Start::Disabled) {
        stop_quiet(&act.name);
    }
    return Outcome::Done;
}

fn write_delayed(name: &str, delayed: Option<bool>) -> Result<(), String> {
    let key_path = format!(r"SYSTEM\CurrentControlSet\Services\{name}");
    let root = RegKey::predef(HKEY_LOCAL_MACHINE);
    return sync_delayed(&root, name, &key_path, delayed, |root, path| {
        match root.open_subkey_with_flags(path, KEY_SET_VALUE) {
            Ok(key) => Ok(Some(key)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(format!("cannot open service key {path}: {err}")),
        }
    });
}

fn sync_delayed<F>(
    root: &RegKey,
    name: &str,
    key_path: &str,
    delayed: Option<bool>,
    open_write: F,
) -> Result<(), String>
where
    F: FnOnce(&RegKey, &str) -> Result<Option<RegKey>, String>,
{
    let read = match root.open_subkey_with_flags(key_path, KEY_QUERY_VALUE) {
        Ok(key) => key,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("cannot open service key {key_path}: {err}")),
    };
    let current = match read.get_raw_value("DelayedAutostart") {
        Ok(RegValue { bytes, vtype })
            if vtype == winreg::enums::REG_DWORD && bytes.len() == 4 =>
        {
            Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) != 0)
        }
        _ => None,
    };
    if current == delayed {
        return Ok(());
    }
    drop(read);
    let key = match open_write(root, key_path)? {
        Some(key) => key,
        None => return Ok(()),
    };
    return match delayed {
        Some(on) => key
            .set_value("DelayedAutostart", &u32::from(on))
            .map_err(|err| format!("cannot write DelayedAutostart for {name}: {err}")),
        None => match key.delete_value("DelayedAutostart") {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!("cannot clear DelayedAutostart for {name}: {err}")),
        },
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_state_maps_every_start_type() {
        assert_eq!(
            capture_state(Some((0, None))).unwrap(),
            ServiceState::Present {
                start: ServiceStart::Boot,
                delayed: None
            }
        );
        assert_eq!(
            capture_state(Some((1, None))).unwrap(),
            ServiceState::Present {
                start: ServiceStart::System,
                delayed: None
            }
        );
        assert_eq!(
            capture_state(Some((2, None))).unwrap(),
            ServiceState::Present {
                start: ServiceStart::Auto,
                delayed: None
            }
        );
        assert_eq!(
            capture_state(Some((2, Some(1)))).unwrap(),
            ServiceState::Present {
                start: ServiceStart::Auto,
                delayed: Some(true)
            }
        );
        assert_eq!(
            capture_state(Some((2, Some(0)))).unwrap(),
            ServiceState::Present {
                start: ServiceStart::Auto,
                delayed: Some(false)
            }
        );
        assert_eq!(
            capture_state(Some((3, None))).unwrap(),
            ServiceState::Present {
                start: ServiceStart::Manual,
                delayed: None
            }
        );
        assert_eq!(
            capture_state(Some((3, Some(1)))).unwrap(),
            ServiceState::Present {
                start: ServiceStart::Manual,
                delayed: Some(true)
            }
        );
        assert_eq!(
            capture_state(Some((4, None))).unwrap(),
            ServiceState::Present {
                start: ServiceStart::Disabled,
                delayed: None
            }
        );
        assert_eq!(capture_state(None).unwrap(), ServiceState::Absent);
        assert!(capture_state(Some((9, None))).is_err());
    }

    #[test]
    fn delayed_autostart_is_captured_for_any_start_type() {
        let captured = capture_state(Some((3, Some(1)))).unwrap();
        assert_eq!(
            captured,
            ServiceState::Present {
                start: ServiceStart::Manual,
                delayed: Some(true)
            }
        );
        let absent = capture_state(Some((2, None))).unwrap();
        assert_eq!(
            absent,
            ServiceState::Present {
                start: ServiceStart::Auto,
                delayed: None
            }
        );
    }

    #[test]
    fn delayed_autostart_reads_before_opening_for_write() {
        use winreg::enums::HKEY_CURRENT_USER;
        let root = RegKey::predef(HKEY_CURRENT_USER);
        let tree = r"Software\winforge-service-test";
        let path = r"Software\winforge-service-test\delayed";
        let _ = root.delete_subkey_all(tree);
        let open_write = |root: &RegKey, key: &str| {
            return root
                .open_subkey_with_flags(key, KEY_SET_VALUE)
                .map(Some)
                .map_err(|err| format!("cannot open service key {key}: {err}"));
        };
        {
            let (key, _) = root.create_subkey(path).unwrap();
            key.set_value("DelayedAutostart", &0u32).unwrap();
        }
        let mut opened = 0usize;
        sync_delayed(&root, "t", path, Some(false), |root, key| {
            opened += 1;
            return open_write(root, key);
        })
        .unwrap();
        assert_eq!(opened, 0);
        let mut opened = 0usize;
        sync_delayed(&root, "t", path, None, |root, key| {
            opened += 1;
            return open_write(root, key);
        })
        .unwrap();
        assert_eq!(opened, 1);
        let key = root.open_subkey_with_flags(path, KEY_QUERY_VALUE).unwrap();
        assert!(key.get_raw_value("DelayedAutostart").is_err());
        drop(key);
        let mut opened = 0usize;
        sync_delayed(&root, "t", path, None, |root, key| {
            opened += 1;
            return open_write(root, key);
        })
        .unwrap();
        assert_eq!(opened, 0);
        let mut opened = 0usize;
        sync_delayed(&root, "t", path, Some(true), |root, key| {
            opened += 1;
            return open_write(root, key);
        })
        .unwrap();
        assert_eq!(opened, 1);
        let key = root.open_subkey_with_flags(path, KEY_QUERY_VALUE).unwrap();
        let value: u32 = key.get_value("DelayedAutostart").unwrap();
        assert_eq!(value, 1);
        drop(key);
        let mut opened = 0usize;
        sync_delayed(&root, "t", path, Some(true), |root, key| {
            opened += 1;
            return open_write(root, key);
        })
        .unwrap();
        assert_eq!(opened, 0);
        let mut opened = 0usize;
        sync_delayed(&root, "t", path, Some(false), |root, key| {
            opened += 1;
            return open_write(root, key);
        })
        .unwrap();
        assert_eq!(opened, 1);
        let key = root.open_subkey_with_flags(path, KEY_QUERY_VALUE).unwrap();
        let value: u32 = key.get_value("DelayedAutostart").unwrap();
        assert_eq!(value, 0);
        drop(key);
        let _ = root.delete_subkey_all(tree);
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

    #[test]
    fn classify_treats_equal_apply_and_reset_as_neutral() {
        assert_eq!(
            classify(Start::Disabled, Some(Start::Disabled), Start::Auto),
            Status::Neutral
        );
        assert_eq!(
            classify(Start::Disabled, Some(Start::Disabled), Start::Disabled),
            Status::Neutral
        );
        assert_eq!(
            classify(Start::Disabled, Some(Start::Auto), Start::Disabled),
            Status::Applied
        );
        assert_eq!(
            classify(Start::Disabled, Some(Start::Auto), Start::Auto),
            Status::Default
        );
        assert_eq!(
            classify(Start::Disabled, Some(Start::Auto), Start::Demand),
            Status::Mixed
        );
        assert_eq!(classify(Start::Disabled, None, Start::Auto), Status::Unknown);
    }
}

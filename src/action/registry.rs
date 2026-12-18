use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io;

use winreg::enums::{
    HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_QUERY_VALUE,
    KEY_READ, KEY_SET_VALUE, REG_BINARY, REG_DWORD, REG_DWORD_BIG_ENDIAN, REG_EXPAND_SZ,
    REG_FULL_RESOURCE_DESCRIPTOR, REG_LINK, REG_MULTI_SZ, REG_NONE, REG_QWORD,
    REG_RESOURCE_LIST, REG_RESOURCE_REQUIREMENTS_LIST, REG_SZ,
};
use winreg::{HKEY, RegKey, RegValue};

use super::{Outcome, Status, Which};
use crate::journal::RegistryState;
use crate::schema::{DeleteWord, RegType, RegistryAction, RegistryValue, Value};

pub fn current(act: &RegistryAction, oneway: bool) -> (Status, String) {
    let cur = match read_current(&act.path, &act.name) {
        Ok(cur) => cur,
        Err(_) => return (Status::Unknown, String::from("unknown")),
    };
    let text = value_text(cur.as_ref());
    let apply_hit = payload_matches(cur.as_ref(), act.regtype, &act.apply);
    if oneway {
        return if apply_hit {
            (Status::Applied, text)
        } else {
            (Status::Default, text)
        };
    }
    let Some(reset) = act.reset.as_ref() else {
        return (Status::Unknown, text);
    };
    if payloads_equal(act.regtype, &act.apply, reset) {
        return (Status::Neutral, text);
    }
    let reset_hit = payload_matches(cur.as_ref(), act.regtype, reset);
    let status = match (apply_hit, reset_hit) {
        (true, true) => Status::Neutral,
        (true, false) => Status::Applied,
        (false, true) => Status::Default,
        (false, false) if cur.is_none() => Status::Default,
        (false, false) => Status::Mixed,
    };
    return (status, text);
}

pub fn value_text(raw: Option<&RegValue<'_>>) -> String {
    let Some(value) = raw else {
        return String::from("absent");
    };
    let bytes = value.bytes.as_ref();
    if value.vtype == REG_DWORD && bytes.len() == 4 {
        let n = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        return format!("{n} (0x{n:x})");
    }
    if value.vtype == REG_QWORD && bytes.len() == 8 {
        let mut wide = [0u8; 8];
        wide.copy_from_slice(bytes);
        let n = u64::from_le_bytes(wide);
        return format!("{n} (0x{n:x})");
    }
    if value.vtype == REG_SZ || value.vtype == REG_EXPAND_SZ {
        let text = wide_text(bytes);
        if text.is_empty() {
            return String::from("(empty)");
        }
        return text;
    }
    if value.vtype == REG_MULTI_SZ {
        let text = multi_text(bytes);
        if text.is_empty() {
            return String::from("(empty)");
        }
        return text;
    }
    return hex_text(bytes);
}

fn wide_text(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .take_while(|unit| *unit != 0)
        .collect();
    return String::from_utf16_lossy(&units);
}

fn multi_text(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    let mut parts: Vec<String> = Vec::new();
    let mut current: Vec<u16> = Vec::new();
    for unit in units {
        if unit == 0 {
            if current.is_empty() {
                break;
            }
            parts.push(String::from_utf16_lossy(&current));
            current.clear();
            continue;
        }
        current.push(unit);
    }
    if !current.is_empty() {
        parts.push(String::from_utf16_lossy(&current));
    }
    return parts.join("; ");
}

fn hex_text(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::from("(empty)");
    }
    let parts: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    return parts.join(" ");
}

pub fn apply(act: &RegistryAction) -> Outcome {
    return change(act, Which::Apply);
}

pub fn reset(act: &RegistryAction) -> Outcome {
    if act.reset.is_none() {
        return Outcome::Skipped;
    }
    return change(act, Which::Reset);
}

fn change(act: &RegistryAction, which: Which) -> Outcome {
    let payload = match which {
        Which::Apply => &act.apply,
        Which::Reset => match act.reset.as_ref() {
            Some(payload) => payload,
            None => return Outcome::Skipped,
        },
    };
    let (hive, subkey) = match split_path(&act.path) {
        Ok(parts) => parts,
        Err(err) => return Outcome::Failed(err),
    };
    if matches!(payload, Value::Delete(DeleteWord { delete: false })) {
        return Outcome::Failed(String::from("registry payload has delete = false"));
    }
    let deleting = matches!(payload, Value::Delete(DeleteWord { delete: true }));
    let root = RegKey::predef(hive);
    let key = match root.open_subkey_with_flags(subkey, KEY_QUERY_VALUE | KEY_SET_VALUE) {
        Ok(key) => key,
        Err(err) if err.kind() == io::ErrorKind::NotFound && deleting => return Outcome::Done,
        Err(err) if err.kind() == io::ErrorKind::NotFound => match root.create_subkey(subkey) {
            Ok((key, _)) => key,
            Err(err) => {
                return Outcome::Failed(format!("cannot create registry key {}: {err}", act.path));
            }
        },
        Err(err) => {
            return Outcome::Failed(format!("cannot open registry key {}: {err}", act.path));
        }
    };
    match payload {
        Value::Delete(DeleteWord { delete: true }) => match key.delete_value(&act.name) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Outcome::Failed(format!(
                    "cannot delete registry value {}\\{}: {err}",
                    act.path, act.name
                ));
            }
        },
        Value::Delete(_) => {
            return Outcome::Failed(String::from("registry payload has delete = false"));
        }
        Value::Val(item) => {
            let value = match reg_value(act.regtype, item) {
                Ok(value) => value,
                Err(err) => return Outcome::Failed(err),
            };
            if let Err(err) = key.set_raw_value(&act.name, &value) {
                return Outcome::Failed(format!(
                    "cannot set registry value {}\\{}: {err}",
                    act.path, act.name
                ));
            }
        }
    }
    return Outcome::Done;
}

fn split_path(path: &str) -> Result<(HKEY, &str), String> {
    let Some((head, rest)) = path.split_once('\\') else {
        return Err(format!("registry path is missing a hive prefix: {path}"));
    };
    let hive = match head.to_ascii_uppercase().as_str() {
        "HKLM" => HKEY_LOCAL_MACHINE,
        "HKCU" => HKEY_CURRENT_USER,
        "HKU" => HKEY_USERS,
        "HKCR" => HKEY_CLASSES_ROOT,
        other => return Err(format!("unknown registry hive prefix: {other}")),
    };
    return Ok((hive, rest));
}

fn read_current(path: &str, name: &str) -> Result<Option<RegValue<'static>>, String> {
    let (hive, subkey) = split_path(path)?;
    let key = match RegKey::predef(hive).open_subkey_with_flags(subkey, KEY_QUERY_VALUE) {
        Ok(key) => key,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("cannot open registry key {path}: {err}")),
    };
    return match key.get_raw_value(name) {
        Ok(value) => Ok(Some(value)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("cannot read registry value {path}\\{name}: {err}")),
    };
}

fn payloads_equal(regtype: RegType, apply: &Value, reset: &Value) -> bool {
    return match (apply, reset) {
        (Value::Delete(a), Value::Delete(b)) => a.delete && b.delete,
        (Value::Delete(_), _) | (_, Value::Delete(_)) => false,
        (Value::Val(a), Value::Val(b)) => {
            match (reg_value(regtype, a), reg_value(regtype, b)) {
                (Ok(left), Ok(right)) => left == right,
                _ => false,
            }
        }
    };
}

fn payload_matches(cur: Option<&RegValue<'static>>, regtype: RegType, payload: &Value) -> bool {
    let expected = match payload {
        Value::Delete(DeleteWord { delete: true }) => return cur.is_none(),
        Value::Delete(_) => return false,
        Value::Val(item) => match reg_value(regtype, item) {
            Ok(value) => value,
            Err(_) => return false,
        },
    };
    return match cur {
        Some(cur) => *cur == expected,
        None => false,
    };
}

fn reg_value(regtype: RegType, v: &RegistryValue) -> Result<RegValue<'static>, String> {
    return match (regtype, v) {
        (RegType::Dword, RegistryValue::U32(n)) => Ok(dword(*n)),
        (RegType::Dword, RegistryValue::U64(n)) => u32::try_from(*n)
            .map(dword)
            .map_err(|_| format!("dword value out of range: {n}")),
        (RegType::Qword, RegistryValue::U64(n)) => Ok(qword(*n)),
        (RegType::Qword, RegistryValue::U32(n)) => Ok(qword(u64::from(*n))),
        (RegType::Sz, RegistryValue::Str(s)) => Ok(string_value(s, REG_SZ)),
        (RegType::ExpandSz, RegistryValue::Str(s)) => Ok(string_value(s, REG_EXPAND_SZ)),
        (RegType::MultiSz, RegistryValue::Multi(list)) => Ok(RegValue {
            bytes: Cow::Owned(multi_wide_bytes(list)),
            vtype: REG_MULTI_SZ,
        }),
        (RegType::Binary, RegistryValue::Binary(bytes)) => Ok(RegValue {
            bytes: Cow::Owned(bytes.clone()),
            vtype: REG_BINARY,
        }),
        (regtype, other) => Err(format!(
            "registry value {other:?} is not valid for regtype {regtype:?}"
        )),
    };
}

fn string_value(s: &str, vtype: winreg::enums::RegType) -> RegValue<'static> {
    return RegValue {
        bytes: Cow::Owned(wide_bytes(s)),
        vtype,
    };
}

fn dword(n: u32) -> RegValue<'static> {
    return RegValue {
        bytes: Cow::Owned(n.to_le_bytes().to_vec()),
        vtype: REG_DWORD,
    };
}

fn qword(n: u64) -> RegValue<'static> {
    return RegValue {
        bytes: Cow::Owned(n.to_le_bytes().to_vec()),
        vtype: REG_QWORD,
    };
}

fn wide_bytes(s: &str) -> Vec<u8> {
    return s
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
}

fn multi_wide_bytes(list: &[String]) -> Vec<u8> {
    let mut units: Vec<u16> = Vec::new();
    for item in list {
        units.extend(item.encode_utf16());
        units.push(0);
    }
    units.push(0);
    return units.iter().flat_map(|unit| unit.to_le_bytes()).collect();
}

pub fn capture(act: &RegistryAction) -> Result<RegistryState, String> {
    let (hive, subkey) = split_path(&act.path)?;
    let key = match RegKey::predef(hive).open_subkey_with_flags(subkey, KEY_QUERY_VALUE) {
        Ok(key) => key,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(RegistryState::Absent {
                key_existed: false,
                created: Vec::new(),
            });
        }
        Err(err) => return Err(format!("cannot open registry key {}: {err}", act.path)),
    };
    return match key.get_raw_value(&act.name) {
        Ok(value) => Ok(capture_value(&value)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(RegistryState::Absent {
            key_existed: true,
            created: Vec::new(),
        }),
        Err(err) => Err(format!(
            "cannot read registry value {}\\{}: {err}",
            act.path, act.name
        )),
    };
}

pub fn restore(act: &RegistryAction, state: &RegistryState) -> Outcome {
    return match state {
        RegistryState::Absent { created, .. } => restore_absent(act, created),
        _ => restore_value(act, state),
    };
}

pub fn ensure_key(path: &str) -> Result<Vec<String>, String> {
    let (hive, subkey) = split_path(path)?;
    let root = RegKey::predef(hive);
    let mut created: Vec<String> = Vec::new();
    let mut walked = String::new();
    for segment in subkey.split('\\').filter(|part| !part.is_empty()) {
        if !walked.is_empty() {
            walked.push('\\');
        }
        walked.push_str(segment);
        match root.open_subkey_with_flags(&walked, KEY_QUERY_VALUE) {
            Ok(_) => continue,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("cannot open registry key {path}: {err}")),
        }
        if let Err(err) = root.create_subkey(&walked) {
            return Err(format!("cannot create registry key {path}: {err}"));
        }
        created.push(segment.to_owned());
    }
    return Ok(created);
}

fn capture_value(value: &RegValue<'_>) -> RegistryState {
    let vtype = value.vtype.clone();
    return match vtype {
        REG_DWORD if value.bytes.len() == 4 => RegistryState::Dword {
            data: u32::from_le_bytes([
                value.bytes[0],
                value.bytes[1],
                value.bytes[2],
                value.bytes[3],
            ]),
        },
        REG_QWORD if value.bytes.len() == 8 => RegistryState::Qword {
            data: u64::from_le_bytes([
                value.bytes[0],
                value.bytes[1],
                value.bytes[2],
                value.bytes[3],
                value.bytes[4],
                value.bytes[5],
                value.bytes[6],
                value.bytes[7],
            ]),
        },
        REG_SZ => RegistryState::Sz {
            data: wide_string(&value.bytes),
        },
        REG_EXPAND_SZ => RegistryState::ExpandSz {
            data: wide_string(&value.bytes),
        },
        REG_MULTI_SZ => RegistryState::MultiSz {
            data: wide_list(&value.bytes),
        },
        REG_BINARY => RegistryState::Binary {
            data: value.bytes.to_vec(),
        },
        other => RegistryState::Other {
            vtype: other as u32,
            data: value.bytes.to_vec(),
        },
    };
}

fn wide_string(bytes: &[u8]) -> String {
    let (pairs, _) = bytes.as_chunks::<2>();
    let mut units: Vec<u16> = pairs
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    while units.last() == Some(&0) {
        units.pop();
    }
    return String::from_utf16_lossy(&units);
}

fn wide_list(bytes: &[u8]) -> Vec<String> {
    let (pairs, _) = bytes.as_chunks::<2>();
    let mut units: Vec<u16> = pairs
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    while units.last() == Some(&0) {
        units.pop();
    }
    if units.is_empty() {
        return Vec::new();
    }
    return units
        .split(|unit| *unit == 0)
        .map(String::from_utf16_lossy)
        .collect();
}

fn state_value(state: &RegistryState) -> Option<RegValue<'static>> {
    return match state {
        RegistryState::Dword { data } => Some(dword(*data)),
        RegistryState::Qword { data } => Some(qword(*data)),
        RegistryState::Sz { data } => Some(string_value(data, REG_SZ)),
        RegistryState::ExpandSz { data } => Some(string_value(data, REG_EXPAND_SZ)),
        RegistryState::MultiSz { data } => Some(RegValue {
            bytes: Cow::Owned(multi_wide_bytes(data)),
            vtype: REG_MULTI_SZ,
        }),
        RegistryState::Binary { data } => Some(RegValue {
            bytes: Cow::Owned(data.clone()),
            vtype: REG_BINARY,
        }),
        RegistryState::Other { vtype, data } => Some(RegValue {
            bytes: Cow::Owned(data.clone()),
            vtype: vtype_from(*vtype),
        }),
        RegistryState::Absent { .. } => None,
    };
}

fn vtype_from(raw: u32) -> winreg::enums::RegType {
    return match raw {
        0 => REG_NONE,
        1 => REG_SZ,
        2 => REG_EXPAND_SZ,
        3 => REG_BINARY,
        4 => REG_DWORD,
        5 => REG_DWORD_BIG_ENDIAN,
        6 => REG_LINK,
        7 => REG_MULTI_SZ,
        8 => REG_RESOURCE_LIST,
        9 => REG_FULL_RESOURCE_DESCRIPTOR,
        10 => REG_RESOURCE_REQUIREMENTS_LIST,
        _ => REG_QWORD,
    };
}

fn restore_value(act: &RegistryAction, state: &RegistryState) -> Outcome {
    let Some(value) = state_value(state) else {
        return Outcome::Failed(String::from("journal entry has no registry value"));
    };
    let (hive, subkey) = match split_path(&act.path) {
        Ok(parts) => parts,
        Err(err) => return Outcome::Failed(err),
    };
    let root = RegKey::predef(hive);
    let key = match root.open_subkey_with_flags(subkey, KEY_QUERY_VALUE | KEY_SET_VALUE) {
        Ok(key) => key,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            crate::sys::info("registry", &format!("registry key {} not found, skipped", act.path));
            return Outcome::Skipped;
        }
        Err(err) => {
            return Outcome::Failed(format!("cannot open registry key {}: {err}", act.path));
        }
    };
    if let Err(err) = key.set_raw_value(&act.name, &value) {
        return Outcome::Failed(format!(
            "cannot restore registry value {}\\{}: {err}",
            act.path, act.name
        ));
    }
    return Outcome::Done;
}

fn restore_absent(act: &RegistryAction, created: &[String]) -> Outcome {
    let (hive, subkey) = match split_path(&act.path) {
        Ok(parts) => parts,
        Err(err) => return Outcome::Failed(err),
    };
    let root = RegKey::predef(hive);
    match root.open_subkey_with_flags(subkey, KEY_QUERY_VALUE | KEY_SET_VALUE) {
        Ok(key) => match key.delete_value(&act.name) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Outcome::Failed(format!(
                    "cannot delete registry value {}\\{}: {err}",
                    act.path, act.name
                ));
            }
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Outcome::Failed(format!("cannot open registry key {}: {err}", act.path));
        }
    }
    if let Err(err) = remove_created(&root, subkey, created) {
        return Outcome::Failed(err);
    }
    return Outcome::Done;
}

fn remove_created(root: &RegKey, subkey: &str, created: &[String]) -> Result<(), String> {
    if created.is_empty() {
        return Ok(());
    }
    let Some((start, segments)) = created_range(subkey, created) else {
        return Ok(());
    };
    for depth in (1..=created.len()).rev() {
        let path = segments[..start + depth].join("\\");
        delete_if_empty(root, &path)?;
    }
    return Ok(());
}

fn created_range<'a>(subkey: &'a str, created: &[String]) -> Option<(usize, Vec<&'a str>)> {
    if created.is_empty() {
        return None;
    }
    let segments: Vec<&str> = subkey.split('\\').filter(|part| !part.is_empty()).collect();
    if segments.len() < created.len() {
        return None;
    }
    let start = segments.len() - created.len();
    for (offset, segment) in created.iter().enumerate() {
        if !segments[start + offset].eq_ignore_ascii_case(segment) {
            return None;
        }
    }
    return Some((start, segments));
}

pub fn created_paths(path: &str, created: &[String]) -> Vec<String> {
    if created.is_empty() {
        return Vec::new();
    }
    let Some((head, subkey)) = path.split_once('\\') else {
        return Vec::new();
    };
    let Some((start, segments)) = created_range(subkey, created) else {
        return Vec::new();
    };
    let mut paths = Vec::with_capacity(created.len());
    for depth in 1..=created.len() {
        paths.push(format!("{head}\\{}", segments[..start + depth].join("\\")));
    }
    return paths;
}

fn key_depth(path: &str) -> usize {
    return path.bytes().filter(|byte| *byte == b'\\').count();
}

pub fn sweep_created(paths: &[String]) -> Vec<String> {
    let mut unique: BTreeMap<String, String> = BTreeMap::new();
    for path in paths {
        let key = path.to_lowercase();
        unique.entry(key).or_insert_with(|| path.clone());
    }
    let mut ordered: Vec<String> = unique.into_values().collect();
    ordered.sort_by(|left, right| {
        key_depth(right)
            .cmp(&key_depth(left))
            .then_with(|| right.len().cmp(&left.len()))
            .then_with(|| left.cmp(right))
    });
    let mut removed = Vec::new();
    for path in ordered {
        match delete_empty_path(&path) {
            Ok(true) => removed.push(path),
            Ok(false) => {}
            Err(err) => crate::sys::warn("registry", &format!("created key sweep failed: {err}")),
        }
    }
    return removed;
}

fn delete_empty_path(path: &str) -> Result<bool, String> {
    let (hive, subkey) = split_path(path)?;
    let root = RegKey::predef(hive);
    let key = match root.open_subkey_with_flags(subkey, KEY_READ) {
        Ok(key) => key,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(format!("cannot open registry key {path}: {err}")),
    };
    if key.enum_keys().next().is_some() || key.enum_values().next().is_some() {
        return Ok(false);
    }
    return match root.delete_subkey(subkey) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("cannot delete registry key {path}: {err}")),
    };
}

fn delete_if_empty(root: &RegKey, path: &str) -> Result<(), String> {
    let key = match root.open_subkey_with_flags(path, KEY_READ) {
        Ok(key) => key,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("cannot open registry key {path}: {err}")),
    };
    if key.enum_keys().next().is_some() || key.enum_values().next().is_some() {
        return Ok(());
    }
    return match root.delete_subkey(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("cannot delete registry key {path}: {err}")),
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    const TEST_ROOT: &str = r"Software\winforge-test";

    static LOCK: Mutex<()> = Mutex::new(());

    fn guard() -> MutexGuard<'static, ()> {
        let held = LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(TEST_ROOT);
        return held;
    }

    fn cleanup() {
        let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(TEST_ROOT);
    }

    fn sz_act(sub: &str, name: &str) -> RegistryAction {
        return RegistryAction {
            os: None,
            build: None,
            path: format!(r"HKCU\{TEST_ROOT}\{sub}"),
            name: name.to_owned(),
            regtype: RegType::Sz,
            apply: Value::Val(RegistryValue::Str(String::from("applied"))),
            reset: None,
            elevation: None,
        };
    }

    fn key_exists(path: &str) -> bool {
        return RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(path, KEY_QUERY_VALUE)
            .is_ok();
    }

    #[test]
    fn ensure_key_reports_created_segments() {
        let _held = guard();
        let path = format!(r"HKCU\{TEST_ROOT}\Sub\Deep");
        let created = ensure_key(&path).unwrap();
        assert_eq!(created, vec!["winforge-test", "Sub", "Deep"]);
        assert!(key_exists(&format!(r"{TEST_ROOT}\Sub\Deep")));
        let again = ensure_key(&path).unwrap();
        assert!(again.is_empty());
        cleanup();
        assert!(!key_exists(TEST_ROOT));
    }

    #[test]
    fn capture_absent_key_then_restore_removes_created_keys() {
        let _held = guard();
        let act = sz_act(r"Sub\Deep", "Value");
        let mut state = capture(&act).unwrap();
        assert_eq!(
            state,
            RegistryState::Absent {
                key_existed: false,
                created: Vec::new()
            }
        );
        let created = ensure_key(&act.path).unwrap();
        *state.created_mut().unwrap() = created;
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(format!(r"{TEST_ROOT}\Sub\Deep"))
            .unwrap()
            .0;
        key.set_value("Value", &String::from("applied")).unwrap();
        assert_eq!(restore(&act, &state), Outcome::Done);
        assert!(!key_exists(&format!(r"{TEST_ROOT}\Sub\Deep")));
        assert!(!key_exists(&format!(r"{TEST_ROOT}\Sub")));
        assert!(!key_exists(TEST_ROOT));
        cleanup();
    }

    #[test]
    fn capture_absent_value_keeps_existing_key() {
        let _held = guard();
        let act = sz_act("Sub", "Value");
        RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(format!(r"{TEST_ROOT}\Sub"))
            .unwrap();
        let state = capture(&act).unwrap();
        assert_eq!(
            state,
            RegistryState::Absent {
                key_existed: true,
                created: Vec::new()
            }
        );
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(format!(r"{TEST_ROOT}\Sub"), KEY_SET_VALUE)
            .unwrap();
        key.set_value("Value", &String::from("applied")).unwrap();
        assert_eq!(restore(&act, &state), Outcome::Done);
        assert!(key_exists(&format!(r"{TEST_ROOT}\Sub")));
        assert!(key.get_raw_value("Value").is_err());
        cleanup();
    }

    #[test]
    fn capture_and_restore_string_value() {
        let _held = guard();
        let act = sz_act("Sub", "Value");
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(format!(r"{TEST_ROOT}\Sub"))
            .unwrap()
            .0;
        key.set_value("Value", &String::from("stock text")).unwrap();
        let state = capture(&act).unwrap();
        assert_eq!(
            state,
            RegistryState::Sz {
                data: String::from("stock text")
            }
        );
        key.set_value("Value", &String::from("applied")).unwrap();
        assert_eq!(restore(&act, &state), Outcome::Done);
        let restored: String = key.get_value("Value").unwrap();
        assert_eq!(restored, "stock text");
        cleanup();
    }

    #[test]
    fn capture_and_restore_dword_and_multi_sz() {
        let _held = guard();
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(format!(r"{TEST_ROOT}\Types"))
            .unwrap()
            .0;
        key.set_value("Num", &7u32).unwrap();
        let mut act = sz_act("Types", "Num");
        act.regtype = RegType::Dword;
        let state = capture(&act).unwrap();
        assert_eq!(state, RegistryState::Dword { data: 7 });
        key.set_value("Num", &9u32).unwrap();
        assert_eq!(restore(&act, &state), Outcome::Done);
        let num: u32 = key.get_value("Num").unwrap();
        assert_eq!(num, 7);
        key.set_value("List", &vec![String::from("a"), String::from("b")])
            .unwrap();
        let mut list_act = sz_act("Types", "List");
        list_act.regtype = RegType::MultiSz;
        let list_state = capture(&list_act).unwrap();
        assert_eq!(
            list_state,
            RegistryState::MultiSz {
                data: vec![String::from("a"), String::from("b")]
            }
        );
        key.set_value("List", &vec![String::from("z")]).unwrap();
        assert_eq!(restore(&list_act, &list_state), Outcome::Done);
        let restored: Vec<String> = key.get_value("List").unwrap();
        assert_eq!(restored, vec![String::from("a"), String::from("b")]);
        cleanup();
    }

    #[test]
    fn ensure_key_never_reports_existing_segments() {
        let _held = guard();
        RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(format!(r"{TEST_ROOT}\Owned"))
            .unwrap();
        let created = ensure_key(&format!(r"HKCU\{TEST_ROOT}\Owned\Fresh")).unwrap();
        assert_eq!(created, vec!["Fresh"]);
        cleanup();
    }

    #[test]
    fn created_paths_reconstruct_the_tail() {
        let created = vec![
            String::from("winforge-test"),
            String::from("Sub"),
            String::from("Deep"),
        ];
        assert_eq!(
            created_paths(r"HKCU\Software\winforge-test\Sub\Deep", &created),
            vec![
                String::from(r"HKCU\Software\winforge-test"),
                String::from(r"HKCU\Software\winforge-test\Sub"),
                String::from(r"HKCU\Software\winforge-test\Sub\Deep"),
            ]
        );
        assert!(created_paths(r"HKCU\Software\Other\Sub\Deep", &created).is_empty());
        assert!(created_paths(r"HKCU\Software\winforge-test\Sub\Deep", &[]).is_empty());
    }

    #[test]
    fn sweep_created_removes_only_empty_keys_deepest_first() {
        let _held = guard();
        let root = RegKey::predef(HKEY_CURRENT_USER);
        let shared = root
            .create_subkey(format!(r"{TEST_ROOT}\Shared"))
            .unwrap()
            .0;
        let leaf1 = root
            .create_subkey(format!(r"{TEST_ROOT}\Shared\Leaf1"))
            .unwrap()
            .0;
        root.create_subkey(format!(r"{TEST_ROOT}\Shared\Leaf2"))
            .unwrap();
        leaf1.set_value("V", &String::from("x")).unwrap();
        let shared_path = format!(r"HKCU\{TEST_ROOT}\Shared");
        let leaf1_path = format!(r"HKCU\{TEST_ROOT}\Shared\Leaf1");
        let leaf2_path = format!(r"HKCU\{TEST_ROOT}\Shared\Leaf2");
        let paths = vec![
            leaf1_path.clone(),
            shared_path.clone(),
            leaf2_path.clone(),
            shared_path.clone(),
        ];
        let removed = sweep_created(&paths);
        assert_eq!(removed, vec![leaf2_path.clone()]);
        assert!(!key_exists(&format!(r"{TEST_ROOT}\Shared\Leaf2")));
        assert!(key_exists(&format!(r"{TEST_ROOT}\Shared\Leaf1")));
        assert!(key_exists(&format!(r"{TEST_ROOT}\Shared")));
        leaf1.delete_value("V").unwrap();
        drop(leaf1);
        drop(shared);
        let removed = sweep_created(&paths);
        assert!(removed.contains(&leaf1_path));
        assert!(removed.contains(&shared_path));
        assert_eq!(
            removed.iter().filter(|path| *path == &shared_path).count(),
            1
        );
        assert!(!key_exists(&format!(r"{TEST_ROOT}\Shared")));
        cleanup();
    }

    #[test]
    fn restore_value_skips_when_the_key_vanished() {
        let _held = guard();
        let act = sz_act("Gone", "Value");
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(format!(r"{TEST_ROOT}\Gone"))
            .unwrap()
            .0;
        key.set_value("Value", &String::from("stock")).unwrap();
        let state = capture(&act).unwrap();
        drop(key);
        RegKey::predef(HKEY_CURRENT_USER)
            .delete_subkey_all(format!(r"{TEST_ROOT}\Gone"))
            .unwrap();
        assert_eq!(restore(&act, &state), Outcome::Skipped);
        assert!(!key_exists(&format!(r"{TEST_ROOT}\Gone")));
        cleanup();
    }

    #[test]
    fn delete_on_missing_key_does_not_create_it() {
        let _held = guard();
        let mut act = sz_act("Missing", "Value");
        act.apply = Value::Delete(crate::schema::DeleteWord { delete: true });
        assert_eq!(apply(&act), Outcome::Done);
        assert!(!key_exists(&format!(r"{TEST_ROOT}\Missing")));
        cleanup();
    }

    #[test]
    fn current_treats_equal_apply_and_reset_as_neutral() {
        let _held = guard();
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(format!(r"{TEST_ROOT}\Neutral"))
            .unwrap()
            .0;
        key.set_value("Num", &1u32).unwrap();
        let mut act = sz_act("Neutral", "Num");
        act.regtype = RegType::Dword;
        act.apply = Value::Val(RegistryValue::U32(0));
        act.reset = Some(Value::Val(RegistryValue::U32(0)));
        assert_eq!(
            current(&act, false),
            (Status::Neutral, String::from("1 (0x1)"))
        );
        key.set_value("Num", &0u32).unwrap();
        assert_eq!(
            current(&act, false),
            (Status::Neutral, String::from("0 (0x0)"))
        );
        act.reset = Some(Value::Val(RegistryValue::U32(2)));
        assert_eq!(
            current(&act, false),
            (Status::Applied, String::from("0 (0x0)"))
        );
        key.set_value("Num", &1u32).unwrap();
        assert_eq!(
            current(&act, false),
            (Status::Mixed, String::from("1 (0x1)"))
        );
        key.set_value("Num", &2u32).unwrap();
        assert_eq!(
            current(&act, false),
            (Status::Default, String::from("2 (0x2)"))
        );
        cleanup();
    }
}

#[cfg(test)]
mod tests_current {
    use winreg::enums::REG_NONE;

    use super::*;

    fn raw(vtype: winreg::enums::RegType, bytes: Vec<u8>) -> RegValue<'static> {
        return RegValue {
            bytes: Cow::Owned(bytes),
            vtype,
        };
    }

    fn wide(text: &str) -> Vec<u8> {
        return text
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
    }

    #[test]
    fn absent_value_text() {
        assert_eq!(value_text(None), "absent");
    }

    #[test]
    fn dword_text_has_decimal_and_hex() {
        let value = raw(REG_DWORD, 32u32.to_le_bytes().to_vec());
        assert_eq!(value_text(Some(&value)), "32 (0x20)");
        let value = raw(REG_DWORD, 0u32.to_le_bytes().to_vec());
        assert_eq!(value_text(Some(&value)), "0 (0x0)");
        let value = raw(REG_DWORD, u32::MAX.to_le_bytes().to_vec());
        assert_eq!(value_text(Some(&value)), "4294967295 (0xffffffff)");
    }

    #[test]
    fn qword_text_has_decimal_and_hex() {
        let value = raw(REG_QWORD, 64u64.to_le_bytes().to_vec());
        assert_eq!(value_text(Some(&value)), "64 (0x40)");
    }

    #[test]
    fn sz_text_is_plain() {
        let value = raw(REG_SZ, wide("C:\\Windows"));
        assert_eq!(value_text(Some(&value)), "C:\\Windows");
    }

    #[test]
    fn sz_empty_text() {
        let value = raw(REG_SZ, wide(""));
        assert_eq!(value_text(Some(&value)), "(empty)");
    }

    #[test]
    fn expand_sz_text_is_plain() {
        let value = raw(REG_EXPAND_SZ, wide("%SystemRoot%\\System32"));
        assert_eq!(value_text(Some(&value)), "%SystemRoot%\\System32");
    }

    #[test]
    fn multi_sz_text_is_joined() {
        let mut bytes = Vec::new();
        for item in ["one", "two", "three"] {
            bytes.extend(wide(item));
        }
        bytes.extend_from_slice(&[0, 0]);
        let value = raw(REG_MULTI_SZ, bytes);
        assert_eq!(value_text(Some(&value)), "one; two; three");
    }

    #[test]
    fn multi_sz_empty_text() {
        let value = raw(REG_MULTI_SZ, vec![0, 0]);
        assert_eq!(value_text(Some(&value)), "(empty)");
    }

    #[test]
    fn binary_text_is_hex_bytes() {
        let value = raw(REG_BINARY, vec![0x00, 0x01, 0xAB, 0xFF]);
        assert_eq!(value_text(Some(&value)), "00 01 ab ff");
    }

    #[test]
    fn binary_empty_text() {
        let value = raw(REG_BINARY, Vec::new());
        assert_eq!(value_text(Some(&value)), "(empty)");
    }

    #[test]
    fn unknown_type_falls_back_to_hex() {
        let value = raw(REG_NONE, vec![0xDE, 0xAD]);
        assert_eq!(value_text(Some(&value)), "de ad");
    }

    #[test]
    fn mismatched_dword_length_falls_back_to_hex() {
        let value = raw(REG_DWORD, vec![0x01, 0x02]);
        assert_eq!(value_text(Some(&value)), "01 02");
    }

    #[test]
    fn current_reports_absent_value() {
        let act = RegistryAction {
            os: None,
            build: None,
            path: String::from("HKCU\\Software\\winforge-test-absent"),
            name: String::from("Nothing"),
            regtype: RegType::Dword,
            apply: Value::Val(RegistryValue::U32(1)),
            reset: Some(Value::Val(RegistryValue::U32(0))),
            elevation: None,
        };
        assert_eq!(
            current(&act, false),
            (Status::Default, String::from("absent"))
        );
    }

    #[test]
    fn reg_value_round_trips_for_every_type() {
        assert!(reg_value(RegType::Dword, &RegistryValue::U32(7)).is_ok());
        assert!(reg_value(RegType::Qword, &RegistryValue::U64(7)).is_ok());
        assert!(reg_value(RegType::Sz, &RegistryValue::Str(String::from("x"))).is_ok());
        assert!(reg_value(RegType::ExpandSz, &RegistryValue::Str(String::from("x"))).is_ok());
        assert!(reg_value(RegType::MultiSz, &RegistryValue::Multi(vec![String::from("x")])).is_ok());
        assert!(reg_value(RegType::Binary, &RegistryValue::Binary(vec![1, 2])).is_ok());
        assert!(reg_value(RegType::Dword, &RegistryValue::Str(String::from("x"))).is_err());
    }
}

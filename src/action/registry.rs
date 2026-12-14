use std::borrow::Cow;
use std::io;

use winreg::enums::{
    HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_QUERY_VALUE,
    KEY_SET_VALUE, REG_BINARY, REG_DWORD, REG_EXPAND_SZ, REG_MULTI_SZ, REG_QWORD, REG_SZ,
};
use winreg::{HKEY, RegKey, RegValue};

use super::{Outcome, Status, Which};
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
    let root = RegKey::predef(hive);
    let key = match root.open_subkey_with_flags(subkey, KEY_QUERY_VALUE | KEY_SET_VALUE) {
        Ok(key) => key,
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

#[cfg(test)]
mod tests {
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
            path: String::from("HKCU\\Software\\winforge-test-absent"),
            name: String::from("Nothing"),
            regtype: RegType::Dword,
            apply: Value::Val(RegistryValue::U32(1)),
            reset: Some(Value::Val(RegistryValue::U32(0))),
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

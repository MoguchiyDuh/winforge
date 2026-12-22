use crate::action::Which;
use crate::journal::RegistryState;
use crate::schema::{RegType, RegistryAction, RegistryValue, ServiceAction, ServiceStart, Value};

use super::command::{CommandSpec, Tool};
use super::hive::{OfflineHive, OfflineImage, map_offline_path};

pub fn load_hive_command(image: &OfflineImage, hive: OfflineHive) -> CommandSpec {
    return CommandSpec::new(
        Tool::Reg,
        vec![
            String::from("load"),
            hive.mount_key().to_owned(),
            image.hive_file(hive),
        ],
    );
}

pub fn unload_hive_command(hive: OfflineHive) -> CommandSpec {
    return CommandSpec::new(
        Tool::Reg,
        vec![String::from("unload"), hive.mount_key().to_owned()],
    );
}

pub fn set_value_command(
    key: &str,
    name: &str,
    regtype: RegType,
    value: &RegistryValue,
) -> Result<CommandSpec, String> {
    let (type_name, data, _) = convert_value(regtype, value)?;
    let mut args = vec![String::from("add"), key.to_owned()];
    if name.is_empty() {
        args.push(String::from("/ve"));
    } else {
        args.push(String::from("/v"));
        args.push(name.to_owned());
    }
    args.push(String::from("/t"));
    args.push(type_name.to_owned());
    args.push(String::from("/d"));
    args.push(data);
    args.push(String::from("/f"));
    return Ok(CommandSpec::new(Tool::Reg, args));
}

pub fn delete_value_command(key: &str, name: &str) -> CommandSpec {
    let mut args = vec![String::from("delete"), key.to_owned()];
    if name.is_empty() {
        args.push(String::from("/ve"));
    } else {
        args.push(String::from("/v"));
        args.push(name.to_owned());
    }
    args.push(String::from("/f"));
    return CommandSpec::new(Tool::Reg, args);
}

pub fn registry_commands(act: &RegistryAction, which: Which) -> Result<Vec<CommandSpec>, String> {
    let payload = match which {
        Which::Apply => Some(&act.apply),
        Which::Reset => act.reset.as_ref(),
    };
    let Some(payload) = payload else {
        return Ok(Vec::new());
    };
    let mapped = map_offline_path(&act.path)?;
    return match payload {
        Value::Delete(word) => {
            if !word.delete {
                return Err(String::from("The registry change has delete = false."));
            }
            Ok(vec![delete_value_command(&mapped.key, &act.name)])
        }
        Value::Val(value) => Ok(vec![set_value_command(
            &mapped.key,
            &act.name,
            act.regtype,
            value,
        )?]),
    };
}

pub fn registry_state(regtype: RegType, value: &RegistryValue) -> Result<RegistryState, String> {
    let (_, _, state) = convert_value(regtype, value)?;
    return Ok(state);
}

pub fn service_start_value(start: ServiceStart) -> u32 {
    return match start {
        ServiceStart::Boot => 0,
        ServiceStart::System => 1,
        ServiceStart::Auto | ServiceStart::Delayed => 2,
        ServiceStart::Manual => 3,
        ServiceStart::Disabled => 4,
    };
}

pub fn service_commands(act: &ServiceAction, which: Which) -> Result<Vec<CommandSpec>, String> {
    let start = match which {
        Which::Apply => Some(act.apply),
        Which::Reset => act.reset,
    };
    let Some(start) = start else {
        return Ok(Vec::new());
    };
    if act.name.trim().is_empty() || act.name.contains(['\\', '/']) {
        return Err(format!("Invalid service name: '{}'.", act.name));
    }
    let live_key = format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{}", act.name);
    let mapped = map_offline_path(&live_key)?;
    let value = service_start_value(start);
    let mut commands = vec![set_value_command(
        &mapped.key,
        "Start",
        RegType::Dword,
        &RegistryValue::U32(value),
    )?];
    let delayed = match start {
        ServiceStart::Delayed => Some(1u32),
        ServiceStart::Auto => Some(0u32),
        _ => None,
    };
    if let Some(delayed) = delayed {
        commands.push(set_value_command(
            &mapped.key,
            "DelayedAutostart",
            RegType::Dword,
            &RegistryValue::U32(delayed),
        )?);
    }
    return Ok(commands);
}

fn convert_value(
    regtype: RegType,
    value: &RegistryValue,
) -> Result<(&'static str, String, RegistryState), String> {
    return match (regtype, value) {
        (RegType::Dword, RegistryValue::U32(n)) => Ok((
            "REG_DWORD",
            n.to_string(),
            RegistryState::Dword { data: *n },
        )),
        (RegType::Dword, RegistryValue::U64(n)) => {
            let n =
                u32::try_from(*n).map_err(|_| format!("The 32-bit value is out of range: {n}."))?;
            Ok(("REG_DWORD", n.to_string(), RegistryState::Dword { data: n }))
        }
        (RegType::Qword, RegistryValue::U64(n)) => Ok((
            "REG_QWORD",
            n.to_string(),
            RegistryState::Qword { data: *n },
        )),
        (RegType::Qword, RegistryValue::U32(n)) => {
            let wide = u64::from(*n);
            Ok((
                "REG_QWORD",
                wide.to_string(),
                RegistryState::Qword { data: wide },
            ))
        }
        (RegType::Sz, RegistryValue::Str(text)) => Ok((
            "REG_SZ",
            text.clone(),
            RegistryState::Sz { data: text.clone() },
        )),
        (RegType::ExpandSz, RegistryValue::Str(text)) => Ok((
            "REG_EXPAND_SZ",
            text.clone(),
            RegistryState::ExpandSz { data: text.clone() },
        )),
        (RegType::MultiSz, RegistryValue::Multi(list)) => Ok((
            "REG_MULTI_SZ",
            list.join("\\0"),
            RegistryState::MultiSz { data: list.clone() },
        )),
        (RegType::Binary, RegistryValue::Binary(bytes)) => {
            let hex = bytes
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            Ok((
                "REG_BINARY",
                hex,
                RegistryState::Binary {
                    data: bytes.clone(),
                },
            ))
        }
        (regtype, other) => Err(format!(
            "The registry value {other:?} can't be used with type {regtype:?}."
        )),
    };
}

#[cfg(test)]
mod tests {
    use crate::schema::{DeleteWord, RegistryValue, ServiceAction, ServiceStart};

    use super::*;

    fn image() -> OfflineImage {
        return OfflineImage::new(r"W:\").unwrap();
    }

    fn reg_action(
        path: &str,
        name: &str,
        regtype: RegType,
        apply: Value,
        reset: Option<Value>,
    ) -> RegistryAction {
        return RegistryAction {
            os: None,
            build: None,
            path: path.to_owned(),
            name: name.to_owned(),
            regtype,
            apply,
            reset,
            elevation: None,
        };
    }

    fn service_action(
        name: &str,
        apply: ServiceStart,
        reset: Option<ServiceStart>,
    ) -> ServiceAction {
        return ServiceAction {
            os: None,
            build: None,
            name: name.to_owned(),
            apply,
            reset,
        };
    }

    #[test]
    fn load_and_unload_commands_match_mounted_hive_forms() {
        assert_eq!(
            load_hive_command(&image(), OfflineHive::System).render(),
            r"reg load HKLM\WF-SYS W:\Windows\System32\config\SYSTEM"
        );
        assert_eq!(
            load_hive_command(&image(), OfflineHive::Software).render(),
            r"reg load HKLM\WF-SOFTWARE W:\Windows\System32\config\SOFTWARE"
        );
        assert_eq!(
            load_hive_command(&image(), OfflineHive::DefaultUser).render(),
            r"reg load HKLM\WF-DEFAULT W:\Users\Default\NTUSER.DAT"
        );
        assert_eq!(
            unload_hive_command(OfflineHive::System).render(),
            r"reg unload HKLM\WF-SYS"
        );
        assert_eq!(
            unload_hive_command(OfflineHive::Software).render(),
            r"reg unload HKLM\WF-SOFTWARE"
        );
        assert_eq!(
            unload_hive_command(OfflineHive::DefaultUser).render(),
            r"reg unload HKLM\WF-DEFAULT"
        );
    }

    #[test]
    fn registry_commands_rewrite_paths_for_every_hive() {
        let act = reg_action(
            r"HKLM\SYSTEM\CurrentControlSet\Services\WinDefend",
            "Start",
            RegType::Dword,
            Value::Val(RegistryValue::U32(4)),
            Some(Value::Val(RegistryValue::U32(2))),
        );
        let apply = registry_commands(&act, Which::Apply).unwrap();
        assert_eq!(
            apply[0].render(),
            r"reg add HKLM\WF-SYS\ControlSet001\Services\WinDefend /v Start /t REG_DWORD /d 4 /f"
        );
        let reset = registry_commands(&act, Which::Reset).unwrap();
        assert_eq!(
            reset[0].render(),
            r"reg add HKLM\WF-SYS\ControlSet001\Services\WinDefend /v Start /t REG_DWORD /d 2 /f"
        );

        let act = reg_action(
            r"HKLM\SOFTWARE\Microsoft\Windows Defender\Features",
            "TamperProtection",
            RegType::Dword,
            Value::Val(RegistryValue::U32(0)),
            None,
        );
        assert_eq!(
            registry_commands(&act, Which::Apply).unwrap()[0].render(),
            r#"reg add "HKLM\WF-SOFTWARE\Microsoft\Windows Defender\Features" /v TamperProtection /t REG_DWORD /d 0 /f"#
        );
        assert!(registry_commands(&act, Which::Reset).unwrap().is_empty());

        let act = reg_action(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer",
            "Enable",
            RegType::Dword,
            Value::Val(RegistryValue::U32(1)),
            None,
        );
        assert_eq!(
            registry_commands(&act, Which::Apply).unwrap()[0].render(),
            r"reg add HKLM\WF-DEFAULT\Software\Microsoft\Windows\CurrentVersion\Explorer /v Enable /t REG_DWORD /d 1 /f"
        );

        let act = reg_action(
            r"HKCR\CLSID\{00000000-0000-0000-0000-000000000000}",
            "Value",
            RegType::Sz,
            Value::Val(RegistryValue::Str(String::from("x"))),
            None,
        );
        assert_eq!(
            registry_commands(&act, Which::Apply).unwrap()[0].render(),
            r"reg add HKLM\WF-SOFTWARE\Classes\CLSID\{00000000-0000-0000-0000-000000000000} /v Value /t REG_SZ /d x /f"
        );
    }

    #[test]
    fn registry_commands_handle_delete_payloads() {
        let act = reg_action(
            r"HKLM\SOFTWARE\Test",
            "Gone",
            RegType::Sz,
            Value::Delete(DeleteWord { delete: true }),
            Some(Value::Val(RegistryValue::Str(String::from("stock")))),
        );
        assert_eq!(
            registry_commands(&act, Which::Apply).unwrap()[0].render(),
            r"reg delete HKLM\WF-SOFTWARE\Test /v Gone /f"
        );
        assert_eq!(
            registry_commands(&act, Which::Reset).unwrap()[0].render(),
            r"reg add HKLM\WF-SOFTWARE\Test /v Gone /t REG_SZ /d stock /f"
        );
        let bad = reg_action(
            r"HKLM\SOFTWARE\Test",
            "Gone",
            RegType::Sz,
            Value::Delete(DeleteWord { delete: false }),
            None,
        );
        assert!(registry_commands(&bad, Which::Apply).is_err());
    }

    #[test]
    fn registry_commands_format_every_value_type() {
        assert_eq!(
            set_value_command(
                r"HKLM\WF-SOFTWARE\T",
                "Q",
                RegType::Qword,
                &RegistryValue::U64(18446744073709551615)
            )
            .unwrap()
            .render(),
            r"reg add HKLM\WF-SOFTWARE\T /v Q /t REG_QWORD /d 18446744073709551615 /f"
        );
        assert_eq!(
            set_value_command(
                r"HKLM\WF-SOFTWARE\T",
                "D",
                RegType::Dword,
                &RegistryValue::U64(7)
            )
            .unwrap()
            .render(),
            r"reg add HKLM\WF-SOFTWARE\T /v D /t REG_DWORD /d 7 /f"
        );
        assert_eq!(
            set_value_command(
                r"HKLM\WF-SOFTWARE\T",
                "S",
                RegType::Sz,
                &RegistryValue::Str(String::from("hello world"))
            )
            .unwrap()
            .render(),
            r#"reg add HKLM\WF-SOFTWARE\T /v S /t REG_SZ /d "hello world" /f"#
        );
        assert_eq!(
            set_value_command(
                r"HKLM\WF-SOFTWARE\T",
                "E",
                RegType::ExpandSz,
                &RegistryValue::Str(String::from("%SystemRoot%\\System32"))
            )
            .unwrap()
            .render(),
            r"reg add HKLM\WF-SOFTWARE\T /v E /t REG_EXPAND_SZ /d %SystemRoot%\System32 /f"
        );
        assert_eq!(
            set_value_command(
                r"HKLM\WF-SOFTWARE\T",
                "M",
                RegType::MultiSz,
                &RegistryValue::Multi(vec![String::from("one"), String::from("two")])
            )
            .unwrap()
            .render(),
            r"reg add HKLM\WF-SOFTWARE\T /v M /t REG_MULTI_SZ /d one\0two /f"
        );
        assert_eq!(
            set_value_command(
                r"HKLM\WF-SOFTWARE\T",
                "B",
                RegType::Binary,
                &RegistryValue::Binary(vec![0xfe, 0x34, 0x0e, 0xad])
            )
            .unwrap()
            .render(),
            r"reg add HKLM\WF-SOFTWARE\T /v B /t REG_BINARY /d fe340ead /f"
        );
        assert_eq!(
            set_value_command(
                r"HKLM\WF-SOFTWARE\T",
                "",
                RegType::Sz,
                &RegistryValue::Str(String::from("default"))
            )
            .unwrap()
            .render(),
            r"reg add HKLM\WF-SOFTWARE\T /ve /t REG_SZ /d default /f"
        );
        assert_eq!(
            delete_value_command(r"HKLM\WF-SOFTWARE\T", "").render(),
            r"reg delete HKLM\WF-SOFTWARE\T /ve /f"
        );
    }

    #[test]
    fn registry_commands_reject_invalid_values_and_paths() {
        assert!(
            set_value_command(
                r"HKLM\WF-SOFTWARE\T",
                "X",
                RegType::Dword,
                &RegistryValue::Str(String::from("x"))
            )
            .is_err()
        );
        assert!(
            set_value_command(
                r"HKLM\WF-SOFTWARE\T",
                "X",
                RegType::Dword,
                &RegistryValue::U64(u64::from(u32::MAX) + 1)
            )
            .is_err()
        );
        let act = reg_action(
            r"HKU\S-1-5-18\Software\X",
            "V",
            RegType::Dword,
            Value::Val(RegistryValue::U32(1)),
            None,
        );
        assert!(registry_commands(&act, Which::Apply).is_err());
    }

    #[test]
    fn registry_states_match_reset_values() {
        assert_eq!(
            registry_state(RegType::Dword, &RegistryValue::U32(42)).unwrap(),
            RegistryState::Dword { data: 42 }
        );
        assert_eq!(
            registry_state(RegType::Qword, &RegistryValue::U32(42)).unwrap(),
            RegistryState::Qword { data: 42 }
        );
        assert_eq!(
            registry_state(RegType::Sz, &RegistryValue::Str(String::from("x"))).unwrap(),
            RegistryState::Sz {
                data: String::from("x")
            }
        );
        assert_eq!(
            registry_state(RegType::ExpandSz, &RegistryValue::Str(String::from("%x%"))).unwrap(),
            RegistryState::ExpandSz {
                data: String::from("%x%")
            }
        );
        assert_eq!(
            registry_state(
                RegType::MultiSz,
                &RegistryValue::Multi(vec![String::from("a"), String::from("b")])
            )
            .unwrap(),
            RegistryState::MultiSz {
                data: vec![String::from("a"), String::from("b")]
            }
        );
        assert_eq!(
            registry_state(RegType::Binary, &RegistryValue::Binary(vec![1, 2, 255])).unwrap(),
            RegistryState::Binary {
                data: vec![1, 2, 255]
            }
        );
        assert!(registry_state(RegType::Sz, &RegistryValue::U32(1)).is_err());
    }

    #[test]
    fn service_start_values_cover_every_schema_variant() {
        assert_eq!(service_start_value(ServiceStart::Boot), 0);
        assert_eq!(service_start_value(ServiceStart::System), 1);
        assert_eq!(service_start_value(ServiceStart::Auto), 2);
        assert_eq!(service_start_value(ServiceStart::Delayed), 2);
        assert_eq!(service_start_value(ServiceStart::Manual), 3);
        assert_eq!(service_start_value(ServiceStart::Disabled), 4);
    }

    #[test]
    fn service_commands_write_start_in_system_hive() {
        let act = service_action(
            "WinDefend",
            ServiceStart::Disabled,
            Some(ServiceStart::Auto),
        );
        let apply = service_commands(&act, Which::Apply).unwrap();
        assert_eq!(apply.len(), 1);
        assert_eq!(
            apply[0].render(),
            r"reg add HKLM\WF-SYS\ControlSet001\Services\WinDefend /v Start /t REG_DWORD /d 4 /f"
        );
        let reset = service_commands(&act, Which::Reset).unwrap();
        assert_eq!(
            reset[0].render(),
            r"reg add HKLM\WF-SYS\ControlSet001\Services\WinDefend /v Start /t REG_DWORD /d 2 /f"
        );
        assert_eq!(
            reset[1].render(),
            r"reg add HKLM\WF-SYS\ControlSet001\Services\WinDefend /v DelayedAutostart /t REG_DWORD /d 0 /f"
        );
    }

    #[test]
    fn service_delayed_start_sets_delayed_autostart() {
        let act = service_action("X", ServiceStart::Delayed, Some(ServiceStart::Manual));
        let apply = service_commands(&act, Which::Apply).unwrap();
        assert_eq!(apply.len(), 2);
        assert_eq!(
            apply[1].render(),
            r"reg add HKLM\WF-SYS\ControlSet001\Services\X /v DelayedAutostart /t REG_DWORD /d 1 /f"
        );
        let reset = service_commands(&act, Which::Reset).unwrap();
        assert_eq!(reset.len(), 1);
        assert_eq!(
            reset[0].render(),
            r"reg add HKLM\WF-SYS\ControlSet001\Services\X /v Start /t REG_DWORD /d 3 /f"
        );
        let boot = service_action("Y", ServiceStart::Boot, Some(ServiceStart::System));
        assert_eq!(
            service_commands(&boot, Which::Apply).unwrap()[0].render(),
            r"reg add HKLM\WF-SYS\ControlSet001\Services\Y /v Start /t REG_DWORD /d 0 /f"
        );
        assert_eq!(
            service_commands(&boot, Which::Reset).unwrap()[0].render(),
            r"reg add HKLM\WF-SYS\ControlSet001\Services\Y /v Start /t REG_DWORD /d 1 /f"
        );
    }

    #[test]
    fn service_commands_skip_missing_reset_and_reject_bad_names() {
        let act = service_action("Svc", ServiceStart::Disabled, None);
        assert!(service_commands(&act, Which::Reset).unwrap().is_empty());
        assert!(
            service_commands(&service_action("", ServiceStart::Auto, None), Which::Apply).is_err()
        );
        assert!(
            service_commands(
                &service_action(r"A\B", ServiceStart::Auto, None),
                Which::Apply
            )
            .is_err()
        );
    }
}

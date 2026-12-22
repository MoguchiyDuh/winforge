use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::journal::{self, Entry, Journal, JournalFile, RegistryState, ServiceState, State};
use crate::schema::{Action, ServiceStart, Tweak, Value};

use super::hive::OfflineImage;
use super::reg::registry_state;

pub fn seed_action(action: &Action) -> Result<Option<State>, String> {
    return match action {
        Action::Registry(act) => match act.reset.as_ref() {
            None => Ok(None),
            Some(Value::Delete(word)) => {
                if !word.delete {
                    return Err(String::from("The registry reset has delete = false."));
                }
                Ok(Some(State::Registry(RegistryState::Absent {
                    key_existed: true,
                    created: Vec::new(),
                })))
            }
            Some(Value::Val(value)) => {
                Ok(Some(State::Registry(registry_state(act.regtype, value)?)))
            }
        },
        Action::Service(act) => match act.reset {
            None => Ok(None),
            Some(start) => Ok(Some(State::Service(ServiceState::Present {
                start,
                delayed: match start {
                    ServiceStart::Delayed => Some(true),
                    _ => None,
                },
            }))),
        },
        Action::Task(_) | Action::Appx(_) | Action::File(_) | Action::Command(_) => Ok(None),
    };
}

pub fn seed_tweaks(tweaks: &[Tweak], sid: Option<&str>) -> Result<JournalFile, String> {
    let captured = journal::now_rfc3339();
    return seed_tweaks_at(tweaks, sid, &captured);
}

pub fn seed_tweaks_at(
    tweaks: &[Tweak],
    sid: Option<&str>,
    captured: &str,
) -> Result<JournalFile, String> {
    let mut entries: BTreeMap<String, Entry> = BTreeMap::new();
    for tweak in tweaks {
        for action in &tweak.action {
            let Some(state) = seed_action(action)? else {
                continue;
            };
            let Some(key) = journal::key_for_sid(action, sid) else {
                continue;
            };
            entries.entry(key).or_insert_with(|| Entry {
                tweak: tweak.id.clone(),
                captured: captured.to_owned(),
                state,
            });
        }
    }
    return Ok(JournalFile {
        version: journal::VERSION,
        entries,
    });
}

pub fn write_seed_journal(
    image: &OfflineImage,
    tweaks: &[Tweak],
    sid: Option<&str>,
) -> Result<String, String> {
    let seeded = seed_tweaks(tweaks, sid)?;
    let path = image.journal_path();
    let mut journal = Journal::open(PathBuf::from(&path))?;
    for (key, entry) in seeded.entries {
        journal.capture_at(key, &entry.tweak, entry.state, entry.captured);
    }
    journal.save()?;
    return Ok(path);
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use crate::schema::{
        AppxAction, AppxMode, DeleteWord, Preset, RegType, RegistryAction, RegistryValue,
        ServiceAction, Tweak,
    };

    use super::*;

    fn tweak(id: &str, actions: Vec<Action>) -> Tweak {
        return Tweak {
            id: id.to_owned(),
            name: id.to_owned(),
            group: String::from("group"),
            desc: String::from("desc"),
            needs: None,
            preset: Preset::Min,
            os: None,
            build: None,
            oneway: None,
            danger: None,
            conflicts: Vec::new(),
            action: actions,
            stage: None,
            offline: Vec::new(),
        };
    }

    fn reg_action(
        path: &str,
        name: &str,
        regtype: RegType,
        reset: Option<Value>,
    ) -> RegistryAction {
        return RegistryAction {
            os: None,
            build: None,
            path: path.to_owned(),
            name: name.to_owned(),
            regtype,
            apply: Value::Val(RegistryValue::U32(1)),
            reset,
            elevation: None,
        };
    }

    fn service_action(name: &str, reset: Option<ServiceStart>) -> ServiceAction {
        return ServiceAction {
            os: None,
            build: None,
            name: name.to_owned(),
            apply: ServiceStart::Disabled,
            reset,
        };
    }

    #[test]
    fn registry_reset_seeds_journal_state_for_every_type() {
        let dword = Action::Registry(reg_action(
            r"HKLM\SOFTWARE\Test",
            "D",
            RegType::Dword,
            Some(Value::Val(RegistryValue::U32(2))),
        ));
        assert_eq!(
            seed_action(&dword).unwrap(),
            Some(State::Registry(RegistryState::Dword { data: 2 }))
        );
        let qword = reg_action(
            r"HKLM\SOFTWARE\Test",
            "Q",
            RegType::Qword,
            Some(Value::Val(RegistryValue::U64(9))),
        );
        assert_eq!(
            seed_action(&Action::Registry(qword)).unwrap(),
            Some(State::Registry(RegistryState::Qword { data: 9 }))
        );
        let sz = reg_action(
            r"HKLM\SOFTWARE\Test",
            "S",
            RegType::Sz,
            Some(Value::Val(RegistryValue::Str(String::from("stock")))),
        );
        assert_eq!(
            seed_action(&Action::Registry(sz)).unwrap(),
            Some(State::Registry(RegistryState::Sz {
                data: String::from("stock")
            }))
        );
        let expand = reg_action(
            r"HKLM\SOFTWARE\Test",
            "E",
            RegType::ExpandSz,
            Some(Value::Val(RegistryValue::Str(String::from("%stock%")))),
        );
        assert_eq!(
            seed_action(&Action::Registry(expand)).unwrap(),
            Some(State::Registry(RegistryState::ExpandSz {
                data: String::from("%stock%")
            }))
        );
        let multi = reg_action(
            r"HKLM\SOFTWARE\Test",
            "M",
            RegType::MultiSz,
            Some(Value::Val(RegistryValue::Multi(vec![
                String::from("a"),
                String::from("b"),
            ]))),
        );
        assert_eq!(
            seed_action(&Action::Registry(multi)).unwrap(),
            Some(State::Registry(RegistryState::MultiSz {
                data: vec![String::from("a"), String::from("b")]
            }))
        );
        let binary = reg_action(
            r"HKLM\SOFTWARE\Test",
            "B",
            RegType::Binary,
            Some(Value::Val(RegistryValue::Binary(vec![1, 2, 3]))),
        );
        assert_eq!(
            seed_action(&Action::Registry(binary)).unwrap(),
            Some(State::Registry(RegistryState::Binary {
                data: vec![1, 2, 3]
            }))
        );
    }

    #[test]
    fn registry_delete_reset_seeds_absent_value() {
        let act = Action::Registry(reg_action(
            r"HKLM\SOFTWARE\Test",
            "V",
            RegType::Sz,
            Some(Value::Delete(DeleteWord { delete: true })),
        ));
        assert_eq!(
            seed_action(&act).unwrap(),
            Some(State::Registry(RegistryState::Absent {
                key_existed: true,
                created: Vec::new()
            }))
        );
        let bad = Action::Registry(reg_action(
            r"HKLM\SOFTWARE\Test",
            "V",
            RegType::Sz,
            Some(Value::Delete(DeleteWord { delete: false })),
        ));
        assert!(seed_action(&bad).is_err());
        let no_reset =
            Action::Registry(reg_action(r"HKLM\SOFTWARE\Test", "V", RegType::Dword, None));
        assert_eq!(seed_action(&no_reset).unwrap(), None);
        let bad_type = Action::Registry(reg_action(
            r"HKLM\SOFTWARE\Test",
            "V",
            RegType::Dword,
            Some(Value::Val(RegistryValue::Str(String::from("x")))),
        ));
        assert!(seed_action(&bad_type).is_err());
    }

    #[test]
    fn service_reset_seeds_present_start() {
        let auto = Action::Service(service_action("WinDefend", Some(ServiceStart::Auto)));
        assert_eq!(
            seed_action(&auto).unwrap(),
            Some(State::Service(ServiceState::Present {
                start: ServiceStart::Auto,
                delayed: None
            }))
        );
        let delayed = Action::Service(service_action("Svc", Some(ServiceStart::Delayed)));
        assert_eq!(
            seed_action(&delayed).unwrap(),
            Some(State::Service(ServiceState::Present {
                start: ServiceStart::Delayed,
                delayed: Some(true)
            }))
        );
        for start in [
            ServiceStart::Boot,
            ServiceStart::System,
            ServiceStart::Manual,
            ServiceStart::Disabled,
        ] {
            let act = Action::Service(service_action("Svc", Some(start)));
            assert_eq!(
                seed_action(&act).unwrap(),
                Some(State::Service(ServiceState::Present {
                    start,
                    delayed: None
                }))
            );
        }
        let none = Action::Service(service_action("Svc", None));
        assert_eq!(seed_action(&none).unwrap(), None);
    }

    #[test]
    fn non_capturable_actions_seed_nothing() {
        let appx = Action::Appx(AppxAction {
            os: None,
            build: None,
            pattern: String::from("Microsoft.Bing*"),
            apply: AppxMode::Both,
        });
        assert_eq!(seed_action(&appx).unwrap(), None);
    }

    #[test]
    fn seed_tweaks_keys_entries_and_first_capture_wins() {
        let first = tweak(
            "tweak-a",
            vec![
                Action::Registry(reg_action(
                    r"HKLM\SOFTWARE\Test",
                    "D",
                    RegType::Dword,
                    Some(Value::Val(RegistryValue::U32(2))),
                )),
                Action::Service(service_action("WinDefend", Some(ServiceStart::Auto))),
            ],
        );
        let second = tweak(
            "tweak-b",
            vec![
                Action::Registry(reg_action(
                    r"HKLM\SOFTWARE\Test",
                    "D",
                    RegType::Dword,
                    Some(Value::Val(RegistryValue::U32(9))),
                )),
                Action::Registry(reg_action(
                    r"HKCU\Software\Test",
                    "V",
                    RegType::Sz,
                    Some(Value::Val(RegistryValue::Str(String::from("stock")))),
                )),
            ],
        );
        let journal = seed_tweaks_at(&[first, second], None, "2026-12-15T10:00:00Z").unwrap();
        assert_eq!(journal.version, journal::VERSION);
        assert_eq!(journal.entries.len(), 3);
        let reg = journal.entries.get(r"reg:hklm\software\test\d").unwrap();
        assert_eq!(reg.tweak, "tweak-a");
        assert_eq!(reg.captured, "2026-12-15T10:00:00Z");
        assert_eq!(reg.state, State::Registry(RegistryState::Dword { data: 2 }));
        let svc = journal.entries.get("svc:windefend").unwrap();
        assert_eq!(svc.tweak, "tweak-a");
        assert_eq!(
            svc.state,
            State::Service(ServiceState::Present {
                start: ServiceStart::Auto,
                delayed: None
            })
        );
        let hkcu = journal.entries.get(r"reg:hkcu\software\test\v").unwrap();
        assert_eq!(hkcu.tweak, "tweak-b");
        assert_eq!(
            hkcu.state,
            State::Registry(RegistryState::Sz {
                data: String::from("stock")
            })
        );
    }

    #[test]
    fn seed_tweaks_uses_sid_for_hkcu_when_given() {
        let item = tweak(
            "tweak-a",
            vec![Action::Registry(reg_action(
                r"HKCU\Software\Test",
                "V",
                RegType::Dword,
                Some(Value::Val(RegistryValue::U32(0))),
            ))],
        );
        let journal = seed_tweaks_at(&[item], Some("S-1-5-21-1"), "2026-12-15T10:00:00Z").unwrap();
        assert!(
            journal
                .entries
                .contains_key(r"reg:hku\s-1-5-21-1\software\test\v")
        );
        assert!(!journal.entries.contains_key(r"reg:hkcu\software\test\v"));
    }

    #[test]
    fn seed_tweaks_skips_resetless_and_json_round_trips() {
        let item = tweak(
            "tweak-a",
            vec![Action::Registry(reg_action(
                r"HKLM\SOFTWARE\Test",
                "V",
                RegType::Dword,
                None,
            ))],
        );
        let journal = seed_tweaks_at(&[item], None, "2026-12-15T10:00:00Z").unwrap();
        assert!(journal.entries.is_empty());
        let item = tweak(
            "tweak-b",
            vec![Action::Registry(reg_action(
                r"HKLM\SOFTWARE\Test",
                "V",
                RegType::Dword,
                Some(Value::Val(RegistryValue::U32(3))),
            ))],
        );
        let journal = seed_tweaks_at(&[item], None, "2026-12-15T10:00:00Z").unwrap();
        let text = serde_json::to_string(&journal).unwrap();
        let parsed: JournalFile = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, journal);
        assert_eq!(
            serde_json::to_value(&parsed).unwrap()["entries"][r"reg:hklm\software\test\v"]["state"],
            serde_json::json!({"kind": "registry", "type": "dword", "data": 3})
        );
    }

    #[test]
    fn write_seed_journal_writes_into_image_program_data() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |diff| diff.as_nanos());
        let base = std::env::temp_dir().join(format!(
            "winforge-offline-seed-{}-{nanos}",
            std::process::id()
        ));
        let image = OfflineImage::new(&base.to_string_lossy()).unwrap();
        let tweak = tweak(
            "tweak-a",
            vec![Action::Service(service_action(
                "WinDefend",
                Some(ServiceStart::Auto),
            ))],
        );
        let path = write_seed_journal(&image, &[tweak], None).unwrap();
        assert_eq!(path, image.journal_path());
        let loaded = Journal::open(PathBuf::from(&path)).unwrap();
        let entry = loaded.get("svc:windefend").unwrap();
        assert_eq!(entry.tweak, "tweak-a");
        assert_eq!(
            entry.state,
            State::Service(ServiceState::Present {
                start: ServiceStart::Auto,
                delayed: None
            })
        );
        let _ = fs::remove_dir_all(&base);
    }
}

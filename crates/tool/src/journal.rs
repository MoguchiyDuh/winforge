use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use serde::{Deserialize, Serialize};
use winreg::RegKey;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE};

use crate::action::{Outcome, Status, command, registry, service, task};
use crate::schema::{Action, ServiceStart, Tweak};
use shared::paths;
use shared::storage;

pub use shared::time::{now_rfc3339, rfc3339_from_unix};

pub const VERSION: u32 = 1;
pub const FILE_NAME: &str = "journal.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JournalFile {
    pub version: u32,
    #[serde(default)]
    pub entries: BTreeMap<String, Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub tweak: String,
    pub captured: String,
    pub state: State,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum State {
    Registry(RegistryState),
    Service(ServiceState),
    Task(TaskState),
    Command(CommandState),
}

impl State {
    pub fn restorable(&self) -> bool {
        return !matches!(
            self,
            State::Service(ServiceState::Absent) | State::Task(TaskState::Absent)
        );
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum RegistryState {
    Dword {
        data: u32,
    },
    Qword {
        data: u64,
    },
    Sz {
        data: String,
    },
    ExpandSz {
        data: String,
    },
    MultiSz {
        data: Vec<String>,
    },
    Binary {
        data: Vec<u8>,
    },
    Other {
        vtype: u32,
        data: Vec<u8>,
    },
    Absent {
        key_existed: bool,
        #[serde(default)]
        created: Vec<String>,
    },
}

impl RegistryState {
    pub fn created_mut(&mut self) -> Option<&mut Vec<String>> {
        return match self {
            RegistryState::Absent { created, .. } => Some(created),
            _ => None,
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ServiceState {
    Present {
        start: ServiceStart,
        delayed: Option<bool>,
    },
    Absent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum TaskState {
    Present { enabled: bool },
    Absent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandState {
    pub applied: bool,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Capture {
        key: String,
        tweak: String,
        state: State,
    },
    Restored {
        key: String,
    },
    Flush,
    Sync(Sender<Result<(), String>>),
}

#[derive(Debug)]
pub struct Journal {
    path: PathBuf,
    data: JournalFile,
}

impl Journal {
    pub fn open(path: PathBuf) -> Result<Journal, String> {
        let mut data = match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str::<JournalFile>(&text)
                .map_err(|err| format!("journal {} is corrupt: {err}", path.display()))?,
            Err(err) if err.kind() == ErrorKind::NotFound => JournalFile {
                version: VERSION,
                entries: BTreeMap::new(),
            },
            Err(err) => {
                return Err(format!("cannot read journal {}: {err}", path.display()));
            }
        };
        if data.version != VERSION {
            return Err(format!(
                "journal {} has unsupported version {}",
                path.display(),
                data.version
            ));
        }
        data.entries.retain(|_, entry| entry.state.restorable());
        return Ok(Journal { path, data });
    }

    pub fn open_default() -> Result<Journal, String> {
        return Journal::open(default_path());
    }

    pub fn path(&self) -> &Path {
        return &self.path;
    }

    pub fn entries(&self) -> &BTreeMap<String, Entry> {
        return &self.data.entries;
    }

    pub fn len(&self) -> usize {
        return self.data.entries.len();
    }

    pub fn is_empty(&self) -> bool {
        return self.data.entries.is_empty();
    }

    pub fn contains(&self, key: &str) -> bool {
        return self.data.entries.contains_key(key);
    }

    pub fn get(&self, key: &str) -> Option<&Entry> {
        return self.data.entries.get(key);
    }

    pub fn capture(&mut self, key: String, tweak: &str, state: State) -> bool {
        return self.capture_at(key, tweak, state, now_rfc3339());
    }

    pub fn capture_at(&mut self, key: String, tweak: &str, state: State, captured: String) -> bool {
        if self.data.entries.contains_key(&key) {
            return false;
        }
        self.data.entries.insert(
            key,
            Entry {
                tweak: tweak.to_owned(),
                captured,
                state,
            },
        );
        return true;
    }

    pub fn insert_entry(&mut self, key: String, entry: Entry) -> bool {
        if self.data.entries.contains_key(&key) {
            return false;
        }
        self.data.entries.insert(key, entry);
        return true;
    }

    pub fn adopt_default_user(&mut self, sid: &str) -> bool {
        let prefix = "reg:hkcu\\";
        let seeded: Vec<String> = self
            .data
            .entries
            .keys()
            .filter(|key| key.starts_with(prefix))
            .cloned()
            .collect();
        for key in &seeded {
            if let Some(entry) = self.data.entries.remove(key) {
                let owned = format!("reg:hku\\{}\\{}", sid.to_lowercase(), &key[prefix.len()..]);
                self.data.entries.entry(owned).or_insert(entry);
            }
        }
        return !seeded.is_empty();
    }

    pub fn take(&mut self, key: &str) -> Option<Entry> {
        return self.data.entries.remove(key);
    }

    pub fn apply(&mut self, msg: &Msg) -> bool {
        return match msg {
            Msg::Capture { key, tweak, state } => self.capture(key.clone(), tweak, state.clone()),
            Msg::Restored { key } => self.take(key).is_some(),
            Msg::Flush | Msg::Sync(_) => false,
        };
    }

    pub fn save(&self) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&self.data)
            .map_err(|err| format!("cannot serialize journal: {err}"))?;
        storage::save_atomic(&self.path, text.as_bytes())?;
        return Ok(());
    }
}

pub struct Writer {
    tx: Sender<Msg>,
    handle: JoinHandle<()>,
}

impl Writer {
    pub fn spawn(path: PathBuf) -> Result<Writer, String> {
        let journal = Journal::open(path)?;
        let (tx, rx) = mpsc::channel();
        let handle = thread::spawn(move || run(journal, rx));
        return Ok(Writer { tx, handle });
    }

    pub fn spawn_default() -> Result<Writer, String> {
        return Writer::spawn(default_path());
    }

    pub fn sender(&self) -> Sender<Msg> {
        return self.tx.clone();
    }

    pub fn capture(&self, key: String, tweak: &str, state: State) {
        let _ = self.tx.send(Msg::Capture {
            key,
            tweak: tweak.to_owned(),
            state,
        });
    }

    pub fn restored(&self, key: &str) {
        let _ = self.tx.send(Msg::Restored {
            key: key.to_owned(),
        });
    }

    pub fn flush(&self) {
        let _ = self.tx.send(Msg::Flush);
    }

    pub fn finish(self) -> Result<(), String> {
        drop(self.tx);
        return self
            .handle
            .join()
            .map_err(|_| String::from("journal writer thread panicked"));
    }
}

pub fn run(mut journal: Journal, rx: Receiver<Msg>) {
    loop {
        let Ok(msg) = rx.recv() else {
            return;
        };
        let mut waiting = Vec::new();
        for msg in std::iter::once(msg).chain(rx.try_iter()) {
            journal.apply(&msg);
            if let Msg::Sync(reply) = msg {
                waiting.push(reply);
            }
        }
        let saved = journal.save();
        if let Err(err) = &saved {
            log::error!(target: "journal", "journal save failed: {err}");
        }
        for reply in waiting {
            let _ = reply.send(saved.clone());
        }
    }
}

pub fn default_path() -> PathBuf {
    return paths::winforge_dir().join(FILE_NAME);
}

pub fn user_path() -> PathBuf {
    let base = env::var_os("LOCALAPPDATA").map_or_else(
        || {
            env::var_os("USERPROFILE").map_or_else(
                || paths::system_drive_path(r"Users\Default\AppData\Local"),
                |profile| PathBuf::from(profile).join("AppData").join("Local"),
            )
        },
        PathBuf::from,
    );
    return base.join("winforge").join(FILE_NAME);
}

pub fn user_path_for_sid(sid: &str) -> Option<PathBuf> {
    if let Some(current) = crate::sys::current_user_sid()
        && sid.eq_ignore_ascii_case(&current)
    {
        return Some(user_path());
    }
    let subkey = format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{sid}");
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(subkey, KEY_QUERY_VALUE)
        .ok()?;
    let raw: String = key.get_value("ProfileImagePath").ok()?;
    let profile = PathBuf::from(crate::winget::expand_percent(&raw, &|name| {
        env::var(name).ok()
    }));
    return Some(
        profile
            .join("AppData")
            .join("Local")
            .join("winforge")
            .join(FILE_NAME),
    );
}

pub fn current_user_sid() -> Option<String> {
    return crate::sys::current_user_sid();
}

pub fn key_for(action: &Action) -> Option<String> {
    let sid = match action {
        Action::Registry(_) => current_user_sid(),
        _ => None,
    };
    return key_for_sid(action, sid.as_deref());
}

pub fn key_for_sid(action: &Action, sid: Option<&str>) -> Option<String> {
    return match action {
        Action::Registry(act) => Some(registry_key(&act.path, &act.name, sid)),
        Action::Service(act) => Some(service_key(&act.name)),
        Action::Task(act) => Some(task_key(&act.path, &act.name)),
        Action::Appx(_) | Action::File(_) | Action::Command(_) => None,
    };
}

pub fn registry_key(path: &str, name: &str, sid: Option<&str>) -> String {
    let mut full = match path.split_once('\\') {
        Some((head, rest)) if head.eq_ignore_ascii_case("HKCU") => match sid {
            Some(sid) => format!("HKU\\{sid}\\{rest}"),
            None => format!("HKCU\\{rest}"),
        },
        Some((head, rest)) => format!("{head}\\{rest}"),
        None => path.to_owned(),
    };
    full.push('\\');
    full.push_str(name);
    return format!("reg:{full}").to_lowercase();
}

pub fn service_key(name: &str) -> String {
    return format!("svc:{name}").to_lowercase();
}

pub fn command_key(tweak: &Tweak, index: usize) -> Option<String> {
    if !matches!(tweak.action.get(index), Some(Action::Command(_))) {
        return None;
    }
    let position = tweak.action[..index]
        .iter()
        .filter(|action| matches!(action, Action::Command(_)))
        .count();
    return Some(format!("cmd:{}:{position}", tweak.id).to_lowercase());
}

pub fn capture_action(action: &Action) -> Result<Option<State>, String> {
    return match action {
        Action::Registry(act) => Ok(Some(State::Registry(registry::capture(act)?))),
        Action::Service(act) => Ok(Some(State::Service(service::capture(act)?))),
        Action::Task(act) => Ok(Some(State::Task(task::capture(act)?))),
        Action::Command(act) if act.reset.is_some() => Ok(Some(State::Command(CommandState {
            applied: command::current(act).0 == Status::Applied,
        }))),
        Action::Appx(_) | Action::File(_) | Action::Command(_) => Ok(None),
    };
}

pub fn ensure_target(action: &Action) -> Result<Option<Vec<String>>, String> {
    return match action {
        Action::Registry(act) => registry::ensure_key(&act.path).map(Some),
        _ => Ok(None),
    };
}

pub fn restore_action(action: &Action, state: &State) -> Option<Outcome> {
    return match (action, state) {
        (Action::Registry(act), State::Registry(record)) => Some(registry::restore(act, record)),
        (Action::Service(act), State::Service(record)) => Some(service::restore(act, record)),
        (Action::Task(act), State::Task(record)) => Some(task::restore(act, record)),
        _ => None,
    };
}

pub fn created_key_paths(action: &Action, state: &State) -> Vec<String> {
    return match (action, state) {
        (Action::Registry(act), State::Registry(RegistryState::Absent { created, .. })) => {
            registry::created_paths(&act.path, created)
        }
        _ => Vec::new(),
    };
}

pub fn created_prefixes(key: &str, state: &State) -> Vec<String> {
    let State::Registry(RegistryState::Absent { created, .. }) = state else {
        return Vec::new();
    };
    return key
        .rsplit_once('\\')
        .map(|(path, _)| shared::registry::created_paths(path, created))
        .unwrap_or_default();
}

pub fn sweep_created(paths: &[String]) -> Vec<String> {
    return registry::sweep_created(paths);
}
pub fn task_key(path: &str, name: &str) -> String {
    let full = if path.ends_with('\\') {
        format!("{path}{name}")
    } else {
        format!("{path}\\{name}")
    };
    return format!("task:{full}").to_lowercase();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{RegistryAction, ServiceAction, TaskAction};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn nanos() -> u128 {
        return SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |diff| diff.as_nanos());
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "winforge-journal-{tag}-{}-{}",
            std::process::id(),
            nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        return dir;
    }

    fn sample_states() -> Vec<State> {
        return vec![
            State::Registry(RegistryState::Dword { data: 42 }),
            State::Registry(RegistryState::Qword {
                data: 0x1122_3344_5566_7788,
            }),
            State::Registry(RegistryState::Sz {
                data: String::from("hello"),
            }),
            State::Registry(RegistryState::ExpandSz {
                data: String::from("%SystemRoot%\\x"),
            }),
            State::Registry(RegistryState::MultiSz {
                data: vec![String::from("a"), String::from("b")],
            }),
            State::Registry(RegistryState::Binary {
                data: vec![0, 1, 255],
            }),
            State::Registry(RegistryState::Other {
                vtype: 5,
                data: vec![1, 2, 3, 4],
            }),
            State::Registry(RegistryState::Absent {
                key_existed: false,
                created: vec![String::from("Winforge"), String::from("Sub")],
            }),
            State::Service(ServiceState::Present {
                start: ServiceStart::Auto,
                delayed: Some(true),
            }),
            State::Service(ServiceState::Present {
                start: ServiceStart::Disabled,
                delayed: Some(false),
            }),
            State::Service(ServiceState::Absent),
            State::Task(TaskState::Present { enabled: false }),
            State::Task(TaskState::Absent),
        ];
    }

    #[test]
    fn rfc3339_formats_utc() {
        assert_eq!(rfc3339_from_unix(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339_from_unix(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(rfc3339_from_unix(1_767_225_599), "2025-12-31T23:59:59Z");
    }

    #[test]
    fn now_is_rfc3339_shaped() {
        let stamp = now_rfc3339();
        assert_eq!(stamp.len(), 20);
        assert!(stamp.ends_with('Z'));
        assert_eq!(&stamp[4..5], "-");
        assert_eq!(&stamp[10..11], "T");
    }

    #[test]
    fn hkcu_is_normalised_to_hku_sid() {
        let key = registry_key(r"HKCU\Software\Winforge\Test", "Value", Some("S-1-5-21-1"));
        assert_eq!(key, r"reg:hku\s-1-5-21-1\software\winforge\test\value");
    }

    #[test]
    fn hkcu_without_sid_keeps_hkcu() {
        assert_eq!(
            registry_key(r"HKCU\Software\X", "Y", None),
            r"reg:hkcu\software\x\y"
        );
    }

    #[test]
    fn hkcu_prefix_is_case_insensitive() {
        let key = registry_key(r"hkcu\Software\X", "Y", Some("S-1-5-21-9"));
        assert_eq!(key, r"reg:hku\s-1-5-21-9\software\x\y");
    }

    #[test]
    fn other_hives_are_lowercased() {
        assert_eq!(
            registry_key(
                r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion",
                "UBR",
                Some("S-1-5-21-1")
            ),
            r"reg:hklm\software\microsoft\windows nt\currentversion\ubr"
        );
        assert_eq!(
            registry_key(r"HKU\S-1-5-18\Software\X", "Y", Some("S-1-5-21-1")),
            r"reg:hku\s-1-5-18\software\x\y"
        );
    }

    #[test]
    fn service_and_task_keys_are_lowercased() {
        assert_eq!(service_key("DiagTrack"), "svc:diagtrack");
        assert_eq!(
            task_key(r"\Microsoft\Windows\Foo", "Bar"),
            r"task:\microsoft\windows\foo\bar"
        );
        assert_eq!(
            task_key(r"\Microsoft\Windows\", "Bar"),
            r"task:\microsoft\windows\bar"
        );
    }

    #[test]
    fn key_for_covers_only_capturable_actions() {
        let reg = Action::Registry(RegistryAction {
            os: None,
            build: None,
            path: String::from(r"HKCU\Software\X"),
            name: String::from("Y"),
            regtype: crate::schema::RegType::Dword,
            apply: crate::schema::Value::Val(crate::schema::RegistryValue::U32(1)),
            reset: None,
            elevation: None,
        });
        let svc = Action::Service(ServiceAction {
            os: None,
            build: None,
            name: String::from("Svc"),
            apply: ServiceStart::Manual,
            reset: None,
        });
        let task = Action::Task(TaskAction {
            os: None,
            build: None,
            path: String::from(r"\Microsoft\Windows\X"),
            name: String::from("Y"),
            apply: crate::schema::TaskState::Disabled,
            reset: None,
        });
        let command = Action::Command(crate::schema::CommandAction {
            apps: Vec::new(),
            os: None,
            build: None,
            apply: String::from("echo"),
            reset: None,
            check: String::from("echo"),
        });
        assert_eq!(
            key_for_sid(&reg, Some("S-1-5-21-2")),
            Some(String::from(r"reg:hku\s-1-5-21-2\software\x\y"))
        );
        assert_eq!(key_for_sid(&svc, None), Some(String::from("svc:svc")));
        assert_eq!(
            key_for_sid(&task, None),
            Some(String::from(r"task:\microsoft\windows\x\y"))
        );
        assert_eq!(key_for_sid(&command, None), None);
    }

    #[test]
    fn every_state_variant_round_trips() {
        let mut entries = BTreeMap::new();
        for (index, state) in sample_states().into_iter().enumerate() {
            entries.insert(
                format!("key{index}"),
                Entry {
                    tweak: String::from("tweak"),
                    captured: String::from("2026-12-14T10:00:00Z"),
                    state,
                },
            );
        }
        let file = JournalFile {
            version: VERSION,
            entries,
        };
        let text = serde_json::to_string(&file).unwrap();
        let parsed: JournalFile = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed, file);
    }

    #[test]
    fn json_shape_matches_spec() {
        let value =
            serde_json::to_value(State::Registry(RegistryState::Dword { data: 5 })).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"kind": "registry", "type": "dword", "data": 5})
        );
        let absent = serde_json::to_value(State::Registry(RegistryState::Absent {
            key_existed: true,
            created: vec![String::from("A")],
        }))
        .unwrap();
        assert_eq!(
            absent,
            serde_json::json!({
                "kind": "registry",
                "type": "absent",
                "key_existed": true,
                "created": ["A"]
            })
        );
        let service = serde_json::to_value(State::Service(ServiceState::Present {
            start: ServiceStart::Auto,
            delayed: Some(true),
        }))
        .unwrap();
        assert_eq!(
            service,
            serde_json::json!({
                "kind": "service",
                "type": "present",
                "start": "auto",
                "delayed": true
            })
        );
        let absent_service = serde_json::to_value(State::Service(ServiceState::Absent)).unwrap();
        assert_eq!(
            absent_service,
            serde_json::json!({"kind": "service", "type": "absent"})
        );
        let task =
            serde_json::to_value(State::Task(TaskState::Present { enabled: false })).unwrap();
        assert_eq!(
            task,
            serde_json::json!({"kind": "task", "type": "present", "enabled": false})
        );
    }

    #[test]
    fn service_delayed_absent_is_preserved_as_null() {
        let value = serde_json::to_value(State::Service(ServiceState::Present {
            start: ServiceStart::Manual,
            delayed: None,
        }))
        .unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "kind": "service",
                "type": "present",
                "start": "manual",
                "delayed": null
            })
        );
    }

    #[test]
    fn legacy_bool_delayed_still_loads() {
        let state: State = serde_json::from_value(serde_json::json!({
            "kind": "service",
            "type": "present",
            "start": "auto",
            "delayed": true
        }))
        .unwrap();
        assert_eq!(
            state,
            State::Service(ServiceState::Present {
                start: ServiceStart::Auto,
                delayed: Some(true)
            })
        );
    }

    #[test]
    fn created_key_paths_cover_every_created_segment() {
        let action = Action::Registry(RegistryAction {
            os: None,
            build: None,
            path: String::from(r"HKCU\Software\winforge-test\Sub\Deep"),
            name: String::from("V"),
            regtype: crate::schema::RegType::Dword,
            apply: crate::schema::Value::Val(crate::schema::RegistryValue::U32(1)),
            reset: None,
            elevation: None,
        });
        let state = State::Registry(RegistryState::Absent {
            key_existed: false,
            created: vec![
                String::from("winforge-test"),
                String::from("Sub"),
                String::from("Deep"),
            ],
        });
        assert_eq!(
            created_key_paths(&action, &state),
            vec![
                String::from(r"HKCU\Software\winforge-test"),
                String::from(r"HKCU\Software\winforge-test\Sub"),
                String::from(r"HKCU\Software\winforge-test\Sub\Deep"),
            ]
        );
    }

    #[test]
    fn first_capture_wins() {
        let dir = temp_dir("wins");
        let mut journal = Journal::open(dir.join(FILE_NAME)).unwrap();
        assert!(journal.capture_at(
            String::from("svc:x"),
            "tweak-a",
            State::Service(ServiceState::Present {
                start: ServiceStart::Auto,
                delayed: Some(false),
            }),
            String::from("2026-12-14T10:00:00Z"),
        ));
        assert!(!journal.capture_at(
            String::from("svc:x"),
            "tweak-b",
            State::Service(ServiceState::Absent),
            String::from("2026-12-14T11:00:00Z"),
        ));
        let entry = journal.get("svc:x").unwrap();
        assert_eq!(entry.tweak, "tweak-a");
        assert_eq!(entry.captured, "2026-12-14T10:00:00Z");
        assert_eq!(
            entry.state,
            State::Service(ServiceState::Present {
                start: ServiceStart::Auto,
                delayed: Some(false)
            })
        );
        assert_eq!(journal.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn take_removes_entry() {
        let dir = temp_dir("take");
        let mut journal = Journal::open(dir.join(FILE_NAME)).unwrap();
        journal.capture(
            String::from("svc:x"),
            "tweak",
            State::Service(ServiceState::Absent),
        );
        assert!(journal.take("svc:x").is_some());
        assert!(journal.take("svc:x").is_none());
        assert!(journal.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_handles_messages() {
        let dir = temp_dir("apply");
        let mut journal = Journal::open(dir.join(FILE_NAME)).unwrap();
        assert!(journal.apply(&Msg::Capture {
            key: String::from("task:a"),
            tweak: String::from("t"),
            state: State::Task(TaskState::Present { enabled: true }),
        }));
        assert!(!journal.apply(&Msg::Capture {
            key: String::from("task:a"),
            tweak: String::from("u"),
            state: State::Task(TaskState::Absent),
        }));
        assert!(!journal.apply(&Msg::Flush));
        assert!(journal.apply(&Msg::Restored {
            key: String::from("task:a"),
        }));
        assert!(!journal.apply(&Msg::Restored {
            key: String::from("task:a"),
        }));
        assert!(journal.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = temp_dir("round");
        let path = dir.join("nested").join(FILE_NAME);
        let mut journal = Journal::open(path.clone()).unwrap();
        assert!(journal.is_empty());
        for (index, state) in sample_states().into_iter().enumerate() {
            journal.capture_at(
                format!("key{index}"),
                "tweak",
                state,
                String::from("2026-12-14T10:00:00Z"),
            );
        }
        journal.save().unwrap();
        assert!(path.exists());
        assert!(!storage::temp_path(&path).exists());
        let loaded = Journal::open(path.clone()).unwrap();
        let restorable: BTreeMap<String, Entry> = journal
            .entries()
            .iter()
            .filter(|(_, entry)| entry.state.restorable())
            .map(|(key, entry)| (key.clone(), entry.clone()))
            .collect();
        assert_eq!(loaded.entries(), &restorable);
        assert_eq!(loaded.path(), path.as_path());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_loads_empty() {
        let dir = temp_dir("missing");
        let journal = Journal::open(dir.join(FILE_NAME)).unwrap();
        assert!(journal.is_empty());
        assert_eq!(journal.len(), 0);
        assert!(!journal.contains("svc:x"));
        assert!(!dir.exists());
    }

    #[test]
    fn corrupt_file_is_an_error() {
        let dir = temp_dir("corrupt");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        fs::write(&path, b"not json at all").unwrap();
        let err = Journal::open(path.clone()).unwrap_err();
        assert!(err.contains("corrupt"), "{err}");
        fs::write(&path, br#"{"version": 2, "entries": {}}"#).unwrap();
        let err = Journal::open(path.clone()).unwrap_err();
        assert!(err.contains("unsupported version"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_path_is_program_data() {
        let path = default_path();
        assert_eq!(path.file_name().unwrap(), FILE_NAME);
        assert_eq!(path.parent().unwrap().file_name().unwrap(), "winforge");
    }

    #[test]
    fn writer_processes_message_sequence() {
        let dir = temp_dir("writer");
        let path = dir.join(FILE_NAME);
        let writer = Writer::spawn(path.clone()).unwrap();
        writer.capture(
            String::from("svc:one"),
            "tweak-a",
            State::Service(ServiceState::Present {
                start: ServiceStart::Disabled,
                delayed: Some(false),
            }),
        );
        writer.capture(
            String::from("svc:one"),
            "tweak-b",
            State::Service(ServiceState::Present {
                start: ServiceStart::Manual,
                delayed: Some(false),
            }),
        );
        writer.capture(
            String::from("task:two"),
            "tweak-a",
            State::Task(TaskState::Present { enabled: true }),
        );
        writer.restored("task:two");
        writer.flush();
        writer.finish().unwrap();
        let journal = Journal::open(path.clone()).unwrap();
        assert_eq!(journal.len(), 1);
        let entry = journal.get("svc:one").unwrap();
        assert_eq!(entry.tweak, "tweak-a");
        assert_eq!(
            entry.state,
            State::Service(ServiceState::Present {
                start: ServiceStart::Disabled,
                delayed: Some(false),
            })
        );
        assert!(!journal.contains("task:two"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dispatchers_ignore_uncapturable_actions() {
        let command = Action::Command(crate::schema::CommandAction {
            apps: Vec::new(),
            os: None,
            build: None,
            apply: String::from("echo"),
            reset: None,
            check: String::from("echo"),
        });
        assert!(capture_action(&command).unwrap().is_none());
        assert!(ensure_target(&command).unwrap().is_none());
        assert!(restore_action(&command, &State::Task(TaskState::Absent)).is_none());
        let file = Action::File(crate::schema::FileAction {
            os: None,
            build: None,
            from: String::from("a"),
            to: String::from("b"),
        });
        assert!(capture_action(&file).unwrap().is_none());
        assert!(ensure_target(&file).unwrap().is_none());
    }

    #[test]
    fn writer_sender_accepts_messages() {
        let dir = temp_dir("sender");
        let path = dir.join(FILE_NAME);
        let writer = Writer::spawn(path.clone()).unwrap();
        let tx = writer.sender();
        tx.send(Msg::Capture {
            key: String::from("reg:x"),
            tweak: String::from("t"),
            state: State::Registry(RegistryState::Binary { data: vec![9] }),
        })
        .unwrap();
        drop(tx);
        writer.finish().unwrap();
        let journal = Journal::open(path.clone()).unwrap();
        assert!(journal.contains("reg:x"));
        let _ = fs::remove_dir_all(&dir);
    }
}

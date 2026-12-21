use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::logger::paths;

#[path = "../../../shared/storage.rs"]
mod storage;

pub const VERSION: u32 = 1;
pub const FILE_NAME: &str = "live-killer-journal.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalFile {
    pub version: u32,
    #[serde(default)]
    pub irreversible: bool,
    #[serde(default)]
    pub entries: BTreeMap<String, Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawValue {
    pub vtype: u32,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RegistryState {
    Value { vtype: u32, data: Vec<u8> },
    Absent {
        key_existed: bool,
        #[serde(default)]
        created: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceState {
    pub start: u32,
    pub running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IfeoState {
    pub key_existed: bool,
    pub debugger: Option<RawValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskState {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Entry {
    Registry {
        path: String,
        name: String,
        state: RegistryState,
    },
    RegistryKey {
        path: String,
        existed: bool,
    },
    Service {
        name: String,
        state: ServiceState,
    },
    Ifeo {
        target: String,
        state: IfeoState,
    },
    Task {
        path: String,
        name: String,
        state: TaskState,
    },
}

#[derive(Debug)]
pub struct Journal {
    path: PathBuf,
    data: JournalFile,
}

impl Journal {
    pub fn open(path: PathBuf) -> Result<Journal, String> {
        let data = match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str::<JournalFile>(&text)
                .map_err(|err| format!("journal {} is corrupt: {err}", path.display()))?,
            Err(err) if err.kind() == ErrorKind::NotFound => JournalFile {
                version: VERSION,
                irreversible: false,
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
        return Ok(Journal { path, data });
    }

    pub fn open_default() -> Result<Journal, String> {
        return Journal::open(default_path());
    }

    pub fn path(&self) -> &Path {
        return &self.path;
    }

    pub fn keys(&self) -> Vec<String> {
        return self.data.entries.keys().cloned().collect();
    }

    pub fn get(&self, key: &str) -> Option<&Entry> {
        return self.data.entries.get(key);
    }

    pub fn contains(&self, key: &str) -> bool {
        return self.data.entries.contains_key(key);
    }

    pub fn is_empty(&self) -> bool {
        return self.data.entries.is_empty();
    }

    pub fn len(&self) -> usize {
        return self.data.entries.len();
    }

    pub fn is_irreversible(&self) -> bool {
        return self.data.irreversible;
    }

    pub fn mark_irreversible(&mut self) {
        self.data.irreversible = true;
        return;
    }

    pub fn clear_entries(&mut self) {
        self.data.entries.clear();
        return;
    }

    pub fn capture(&mut self, key: String, entry: Entry) -> bool {
        if self.data.entries.contains_key(&key) {
            return false;
        }
        self.data.entries.insert(key, entry);
        return true;
    }

    pub fn record_created(&mut self, key: &str, created: &[String]) -> bool {
        if created.is_empty() {
            return false;
        }
        let Some(entry) = self.data.entries.get_mut(key) else {
            return false;
        };
        if let Entry::Registry {
            state: RegistryState::Absent {
                created: recorded, ..
            },
            ..
        } = entry
        {
            if recorded.is_empty() {
                *recorded = created.to_vec();
                return true;
            }
        }
        return false;
    }

    pub fn take(&mut self, key: &str) -> Option<Entry> {
        return self.data.entries.remove(key);
    }

    pub fn save(&self) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&self.data)
            .map_err(|err| format!("cannot serialize journal: {err}"))?;
        storage::save_atomic(&self.path, text.as_bytes())?;
        return Ok(());
    }
}

pub fn default_path() -> PathBuf {
    return paths::winforge_dir().join(FILE_NAME);
}

pub fn registry_key(path: &str, name: &str) -> String {
    return format!("reg:{path}\\{name}").to_lowercase();
}

pub fn registry_path_key(path: &str) -> String {
    return format!("key:{path}").to_lowercase();
}

pub fn service_key(name: &str) -> String {
    return format!("svc:{name}").to_lowercase();
}

pub fn ifeo_key(target: &str) -> String {
    return format!("ifeo:{target}").to_lowercase();
}

pub fn task_key(path: &str, name: &str) -> String {
    return format!("task:{path}{name}").to_lowercase();
}

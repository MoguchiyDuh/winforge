use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};

use crate::executor::{Target, lock};
use crate::journal::{self, Entry, State};
use crate::schema::{Action, Pack, Tweak};
use crate::sys;

pub(super) struct Store {
    sid: Option<String>,
    entries: Mutex<BTreeMap<String, Entry>>,
    owned: Mutex<BTreeSet<String>>,
    tx: Mutex<Option<Sender<journal::Msg>>>,
}

pub(super) fn elevated_user_path() -> Option<PathBuf> {
    let sid = sys::origin_sid().or_else(journal::current_user_sid)?;
    return journal::user_path_for_sid(&sid);
}

fn adopt_user_journal(
    shared: &mut journal::Journal,
    user_path: &std::path::Path,
    owner: &str,
) -> Result<(), String> {
    if !user_path.exists() {
        return Ok(());
    }
    let mut user = journal::Journal::open(user_path.to_path_buf())?;
    let own_hive = format!("reg:hku\\{}\\", owner.to_lowercase());
    let foreign: Vec<String> = user
        .entries()
        .keys()
        .filter(|key| !key.starts_with(&own_hive))
        .cloned()
        .collect();
    for key in &foreign {
        log::warn!(target: "journal", "ignored {key} in {}: not a setting of this user", user_path.display());
        let _ = user.take(key);
    }
    let moved: Vec<String> = user
        .entries()
        .keys()
        .filter(|key| !shared.contains(key))
        .cloned()
        .collect();
    let mut inserted: Vec<String> = Vec::new();
    for key in &moved {
        let Some(entry) = user.take(key) else {
            continue;
        };
        if shared.insert_entry(key.clone(), entry) {
            inserted.push(key.clone());
        }
    }
    if !moved.is_empty()
        && let Err(err) = shared.save()
    {
        for key in &inserted {
            let _ = shared.take(key);
        }
        return Err(err);
    }
    if user.is_empty() {
        match std::fs::remove_file(user_path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(format!(
                    "cannot remove journal {}: {err}",
                    user_path.display()
                ));
            }
        }
    } else if !moved.is_empty() || !foreign.is_empty() {
        user.save()?;
    }
    return Ok(());
}

impl Store {
    pub(super) fn open_single(path: PathBuf) -> Result<(Arc<Store>, journal::Writer), String> {
        let mut shared = journal::Journal::open(path.clone())?;
        let sid = journal::current_user_sid();
        if let Some(sid) = sid.as_deref()
            && shared.adopt_default_user(sid)
        {
            shared.save()?;
        }
        let owned = shared.entries().keys().cloned().collect();
        let writer = journal::Writer::spawn(path)?;
        let store = Store {
            sid,
            entries: Mutex::new(shared.entries().clone()),
            owned: Mutex::new(owned),
            tx: Mutex::new(Some(writer.sender())),
        };
        return Ok((Arc::new(store), writer));
    }

    pub(super) fn open(
        shared_path: PathBuf,
        user_path: Option<PathBuf>,
        elevated: bool,
    ) -> Result<(Arc<Store>, journal::Writer), String> {
        let sid = journal::current_user_sid();
        if elevated {
            let mut shared = journal::Journal::open(shared_path.clone())?;
            if let Some(sid) = sid.as_deref()
                && shared.adopt_default_user(sid)
            {
                shared.save()?;
            }
            if let Some(user_path) = user_path.as_deref()
                && let Some(owner) = sys::origin_sid().or_else(|| sid.clone())
                && let Err(err) = adopt_user_journal(&mut shared, user_path, &owner)
            {
                log::warn!(target: "journal", "per-user journal {}: {err}", user_path.display());
            }
            let owned = shared.entries().keys().cloned().collect();
            let writer = journal::Writer::spawn(shared_path)?;
            let store = Store {
                sid,
                entries: Mutex::new(shared.entries().clone()),
                owned: Mutex::new(owned),
                tx: Mutex::new(Some(writer.sender())),
            };
            return Ok((Arc::new(store), writer));
        }
        let shared_entries = journal::Journal::open(shared_path)
            .map(|journal| journal.entries().clone())
            .unwrap_or_default();
        let user_path = user_path.unwrap_or_else(journal::user_path);
        let user = journal::Journal::open(user_path.clone())?;
        let owned: BTreeSet<String> = user.entries().keys().cloned().collect();
        let mut entries = shared_entries;
        for (key, entry) in user.entries() {
            entries.entry(key.clone()).or_insert_with(|| entry.clone());
        }
        let writer = journal::Writer::spawn(user_path)?;
        let store = Store {
            sid,
            entries: Mutex::new(entries),
            owned: Mutex::new(owned),
            tx: Mutex::new(Some(writer.sender())),
        };
        return Ok((Arc::new(store), writer));
    }

    pub(super) fn key(&self, action: &Action) -> Option<String> {
        return journal::key_for_sid(action, self.sid.as_deref());
    }

    pub(super) fn action_key(&self, tweak: &Tweak, index: usize) -> Option<String> {
        return self
            .key(tweak.action.get(index)?)
            .or_else(|| journal::command_key(tweak, index));
    }

    pub(super) fn targets(&self, packs: &[Pack]) -> Vec<Target> {
        let entries = lock(&self.entries);
        let mut owners: BTreeMap<String, Target> = BTreeMap::new();
        for (pack, entry) in packs.iter().enumerate() {
            for (index, tweak) in entry.tweak.iter().enumerate() {
                if tweak.oneway() {
                    continue;
                }
                let target = Target { pack, tweak: index };
                for key in (0..tweak.action.len()).filter_map(|at| self.action_key(tweak, at)) {
                    let Some(captured) = entries.get(&key) else {
                        continue;
                    };
                    if captured.tweak == tweak.id {
                        owners.insert(key, target);
                    } else {
                        owners.entry(key).or_insert(target);
                    }
                }
            }
        }
        let targets: BTreeSet<Target> = owners.into_values().collect();
        return targets.into_iter().collect();
    }

    pub(super) fn contains(&self, key: &str) -> bool {
        return lock(&self.entries).contains_key(key);
    }

    pub(super) fn state(&self, key: &str) -> Option<State> {
        return lock(&self.entries)
            .get(key)
            .map(|entry| entry.state.clone());
    }

    pub(super) fn sync(&self) -> Result<(), String> {
        let (reply, saved) = mpsc::channel();
        self.send(journal::Msg::Sync(reply));
        return saved
            .recv()
            .unwrap_or_else(|_| Err(String::from("the journal writer stopped")));
    }

    pub(super) fn owned_segments(&self, key: &str, name: &str) -> Vec<String> {
        let Some(path) = key
            .strip_suffix(&name.to_lowercase())
            .and_then(|path| path.strip_suffix('\\'))
        else {
            return Vec::new();
        };
        let owned: BTreeSet<String> = lock(&self.entries)
            .iter()
            .flat_map(|(key, entry)| journal::created_prefixes(key, &entry.state))
            .map(|path| path.to_lowercase())
            .collect();
        let segments: Vec<&str> = path.split('\\').collect();
        return (1..=segments.len())
            .find(|depth| owned.contains(&segments[..*depth].join("\\")))
            .map(|depth| {
                segments[depth - 1..]
                    .iter()
                    .map(|part| (*part).to_owned())
                    .collect()
            })
            .unwrap_or_default();
    }

    pub(super) fn capture(&self, key: String, tweak: &str, state: State) {
        let inserted = {
            let mut entries = lock(&self.entries);
            if entries.contains_key(&key) {
                false
            } else {
                entries.insert(
                    key.clone(),
                    Entry {
                        tweak: tweak.to_owned(),
                        captured: journal::now_rfc3339(),
                        state: state.clone(),
                    },
                );
                true
            }
        };
        if inserted {
            lock(&self.owned).insert(key.clone());
            self.send(journal::Msg::Capture {
                key,
                tweak: tweak.to_owned(),
                state,
            });
        }
    }

    pub(super) fn restored(&self, key: &str) {
        let removed = lock(&self.entries).remove(key).is_some();
        if removed && lock(&self.owned).remove(key) {
            self.send(journal::Msg::Restored {
                key: key.to_owned(),
            });
        }
    }

    fn send(&self, msg: journal::Msg) {
        if let Some(tx) = lock(&self.tx).as_ref() {
            let _ = tx.send(msg);
        }
    }

    pub(super) fn close(&self) {
        *lock(&self.tx) = None;
    }
}

#[derive(Default)]
pub(super) struct Locks {
    held: Mutex<BTreeSet<String>>,
    free: Condvar,
}

impl Locks {
    pub(super) fn hold<'a>(&'a self, keys: &'a [String]) -> Held<'a> {
        if !keys.is_empty() {
            let mut held = lock(&self.held);
            loop {
                if !keys.iter().any(|key| held.contains(key)) {
                    break;
                }
                held = self
                    .free
                    .wait(held)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            for key in keys {
                held.insert(key.clone());
            }
        }
        return Held { locks: self, keys };
    }
}

pub(super) struct Held<'a> {
    locks: &'a Locks,
    keys: &'a [String],
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if self.keys.is_empty() {
            return;
        }
        {
            let mut held = lock(&self.locks.held);
            for key in self.keys {
                held.remove(key);
            }
        }
        self.locks.free.notify_all();
    }
}

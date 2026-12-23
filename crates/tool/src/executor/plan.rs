use std::collections::{BTreeMap, BTreeSet};

use crate::executor::{Lane, Mode, Target};
use crate::schema::{Action, Needs, Pack, Tweak, Value};

const SERVICING_MARKERS: [&str; 8] = [
    "dism",
    "enable-windowsoptionalfeature",
    "disable-windowsoptionalfeature",
    "add-windowscapability",
    "remove-windowscapability",
    "winget",
    "msiexec",
    "get-mpcomputerstatus",
];

const HIVES: [&[u8]; 4] = [b"hklm", b"hkcu", b"hku", b"hkcr"];

pub fn lane_of(tweak: &Tweak) -> Lane {
    for action in &tweak.action {
        let servicing = match action {
            Action::Appx(_) => true,
            Action::Command(act) => {
                !act.apps.is_empty()
                    || has_marker(&act.apply)
                    || act.reset.as_deref().is_some_and(has_marker)
            }
            _ => false,
        };
        if servicing {
            return Lane::Servicing;
        }
    }
    return Lane::Pool;
}

fn has_marker(script: &str) -> bool {
    let text = script.to_lowercase();
    return SERVICING_MARKERS.iter().any(|marker| text.contains(marker));
}

fn sets_safeboot(tweak: &Tweak) -> bool {
    for action in &tweak.action {
        if let Action::Command(act) = action {
            let text = act.apply.to_lowercase();
            if text.contains("bcdedit") && text.contains("safeboot") {
                return true;
            }
        }
    }
    return false;
}

fn cleans_component_store(tweak: &Tweak) -> bool {
    return tweak.action.iter().any(|action| match action {
        Action::Command(act) => act.apply.to_lowercase().contains("/startcomponentcleanup"),
        _ => false,
    });
}

const REFRESH_SUBKEYS: [&str; 10] = [
    r"software\microsoft\windows\currentversion\explorer",
    r"software\microsoft\windows\currentversion\themes",
    r"software\microsoft\windows\currentversion\shell",
    r"software\classes",
    r"control panel\desktop",
    r"control panel\mouse",
    r"control panel\keyboard",
    r"control panel\cursors",
    r"control panel\colors",
    r"control panel\accessibility",
];

fn hkcu_subpath(path: &str) -> Option<String> {
    let cleaned = path.trim().to_ascii_lowercase().replace(':', "\\");
    let mut parts = cleaned.split('\\').filter(|part| !part.is_empty());
    let hive = parts.next()?;
    if hive != "hkcu" {
        return None;
    }
    return Some(parts.collect::<Vec<_>>().join("\\"));
}

pub(super) fn hkcu_path_needs_refresh(path: &str) -> bool {
    let Some(sub) = hkcu_subpath(path) else {
        return false;
    };
    return REFRESH_SUBKEYS
        .iter()
        .any(|key| sub == *key || sub.starts_with(&format!("{key}\\")));
}

pub(super) fn script_needs_refresh(script: &str) -> bool {
    let lowered = script.to_ascii_lowercase();
    let mut normalized = String::with_capacity(lowered.len());
    let mut previous_slash = false;
    for ch in lowered.chars() {
        let ch = if ch == ':' || ch == '/' { '\\' } else { ch };
        if ch == '\\' {
            if previous_slash {
                continue;
            }
            previous_slash = true;
        } else {
            previous_slash = false;
        }
        normalized.push(ch);
    }
    for key in REFRESH_SUBKEYS {
        let needle = format!("hkcu\\{key}");
        for (index, _) in normalized.match_indices(&needle) {
            let before = normalized[..index].chars().next_back();
            if before.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
                continue;
            }
            let after = normalized[index + needle.len()..].chars().next();
            if after.is_none_or(|ch| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')) {
                return true;
            }
        }
    }
    return false;
}

fn tweak_needs_refresh(tweak: &Tweak) -> bool {
    if tweak.needs == Some(Needs::Explorer) {
        return true;
    }
    return tweak.action.iter().any(|action| match action {
        Action::Registry(act) => hkcu_path_needs_refresh(&act.path),
        Action::Command(act) => {
            script_needs_refresh(&act.apply)
                || act.reset.as_deref().is_some_and(script_needs_refresh)
        }
        _ => false,
    });
}

pub fn needs_refresh(packs: &[Pack], targets: &[Target]) -> bool {
    for target in targets {
        if let Some(tweak) = find_tweak(packs, *target)
            && tweak_needs_refresh(tweak)
        {
            return true;
        }
    }
    return false;
}

pub fn guard_keys(packs: &[Pack], targets: &[Target]) -> Vec<(Target, Vec<String>)> {
    let mut guarded: BTreeSet<String> = BTreeSet::new();
    for target in targets {
        let Some(tweak) = find_tweak(packs, *target) else {
            continue;
        };
        if exclusive(tweak) {
            guarded.extend(prefixes(tweak));
        }
    }
    let mut keys = Vec::with_capacity(targets.len());
    for target in targets {
        let Some(tweak) = find_tweak(packs, *target) else {
            continue;
        };
        let held: Vec<String> = prefixes(tweak)
            .into_iter()
            .filter(|prefix| guarded.contains(prefix))
            .collect();
        keys.push((*target, held));
    }
    return keys;
}

pub fn plan_units(
    packs: &[Pack],
    targets: &[Target],
    mode: Mode,
) -> (Vec<Target>, BTreeMap<Target, Vec<Target>>) {
    let mut info: BTreeMap<Target, (bool, Vec<String>)> = BTreeMap::new();
    for target in targets {
        if let Some(tweak) = find_tweak(packs, *target) {
            info.insert(*target, (exclusive(tweak), prefixes(tweak)));
        }
    }
    let mut owners: Vec<Target> = Vec::new();
    let mut guarded: Vec<Target> = Vec::new();
    for target in targets {
        match info.get(target) {
            Some((true, _)) => owners.push(*target),
            Some((false, _)) => guarded.push(*target),
            None => {}
        }
    }
    let mut wait_for: BTreeMap<Target, Vec<Target>> = BTreeMap::new();
    return match mode {
        Mode::Apply => {
            for target in &guarded {
                let Some((_, guarded_prefixes)) = info.get(target) else {
                    continue;
                };
                let waits: Vec<Target> = owners
                    .iter()
                    .copied()
                    .filter(|owner| {
                        info.get(owner).is_some_and(|(_, owner_prefixes)| {
                            shares_prefix(owner_prefixes, guarded_prefixes)
                        })
                    })
                    .collect();
                wait_for.insert(*target, waits);
            }
            let safeboot: Vec<Target> = targets
                .iter()
                .copied()
                .filter(|target| find_tweak(packs, *target).is_some_and(sets_safeboot))
                .collect();
            let servicing: Vec<Target> = targets
                .iter()
                .copied()
                .filter(|target| {
                    find_tweak(packs, *target)
                        .is_some_and(|tweak| lane_of(tweak) == Lane::Servicing)
                })
                .collect();
            for target in &safeboot {
                let waits = wait_for.entry(*target).or_default();
                for service in &servicing {
                    if service != target && !waits.contains(service) {
                        waits.push(*service);
                    }
                }
            }
            for target in &servicing {
                if let Some(waits) = wait_for.get_mut(target) {
                    waits.retain(|item| !safeboot.contains(item));
                }
            }
            let cleanup: Vec<Target> = servicing
                .iter()
                .copied()
                .filter(|target| find_tweak(packs, *target).is_some_and(cleans_component_store))
                .collect();
            for target in servicing.iter().filter(|target| !cleanup.contains(target)) {
                wait_for.entry(*target).or_default().extend(&cleanup);
            }
            let mut ordered = owners;
            ordered.extend(guarded);
            let ordered = order_by_waits(ordered, &mut wait_for);
            (ordered, wait_for)
        }
        Mode::Reset | Mode::Rollback => {
            for target in &owners {
                let Some((_, owner_prefixes)) = info.get(target) else {
                    continue;
                };
                let waits: Vec<Target> = guarded
                    .iter()
                    .copied()
                    .filter(|guarded_target| {
                        info.get(guarded_target)
                            .is_some_and(|(_, guarded_prefixes)| {
                                shares_prefix(owner_prefixes, guarded_prefixes)
                            })
                    })
                    .collect();
                wait_for.insert(*target, waits);
            }
            let mut ordered = guarded;
            ordered.extend(owners);
            let ordered = order_by_waits(ordered, &mut wait_for);
            (ordered, wait_for)
        }
    };
}

fn order_by_waits(
    pending: Vec<Target>,
    wait_for: &mut BTreeMap<Target, Vec<Target>>,
) -> Vec<Target> {
    let mut pending = pending;
    let mut ordered: Vec<Target> = Vec::with_capacity(pending.len());
    while !pending.is_empty() {
        let ready = pending.iter().position(|target| {
            wait_for
                .get(target)
                .is_none_or(|waits| waits.iter().all(|item| !pending.contains(item)))
        });
        let index = if let Some(index) = ready {
            index
        } else {
            if let Some(waits) = wait_for.get_mut(&pending[0]) {
                waits.retain(|item| ordered.contains(item));
            }
            0
        };
        ordered.push(pending.remove(index));
    }
    return ordered;
}

fn shares_prefix(left: &[String], right: &[String]) -> bool {
    return left.iter().any(|prefix| right.contains(prefix));
}

fn exclusive(tweak: &Tweak) -> bool {
    if tweak.oneway() {
        return true;
    }
    for action in &tweak.action {
        if let Action::Command(act) = action
            && (recursive_delete(&act.apply) || act.reset.as_deref().is_some_and(recursive_delete))
        {
            return true;
        }
    }
    return false;
}

fn recursive_delete(script: &str) -> bool {
    let text = script.to_lowercase();
    return text
        .lines()
        .any(|line| line.contains("remove-item") && line.contains("-recurse"));
}

fn prefixes(tweak: &Tweak) -> Vec<String> {
    let mut out: BTreeSet<String> = BTreeSet::new();
    for action in &tweak.action {
        match action {
            Action::Registry(act) => {
                if let Some(prefix) = prefix_of(&act.path) {
                    out.insert(prefix);
                }
            }
            Action::Command(act) => {
                out.extend(script_prefixes(&act.apply));
                if let Some(reset) = act.reset.as_deref() {
                    out.extend(script_prefixes(reset));
                }
            }
            _ => {}
        }
    }
    return out.into_iter().collect();
}

pub(super) fn prefix_of(path: &str) -> Option<String> {
    let cleaned = path.replace(':', "\\");
    let mut parts = cleaned.split('\\').filter(|part| !part.is_empty());
    let hive = parts.next()?;
    let mut prefix = hive.to_lowercase();
    for _ in 0..2 {
        let Some(part) = parts.next() else {
            break;
        };
        prefix.push('\\');
        prefix.push_str(&part.to_lowercase());
    }
    return Some(prefix);
}

pub(super) fn script_prefixes(script: &str) -> Vec<String> {
    let text = script.to_lowercase().into_bytes();
    let mut out = Vec::new();
    let mut index = 0usize;
    while index < text.len() {
        let Some(hive) = HIVES.iter().find(|hive| text[index..].starts_with(hive)) else {
            index += 1;
            continue;
        };
        let mut end = index + hive.len();
        if end < text.len() && (text[end] == b':' || text[end] == b'\\') {
            end += 1;
        }
        let mut separators = 0usize;
        while end < text.len() {
            let byte = text[end];
            if byte == b'\\' || byte == b':' {
                separators += 1;
            }
            if separators > 2 {
                break;
            }
            let plain = byte.is_ascii_alphanumeric()
                || matches!(byte, b' ' | b'_' | b'{' | b'}' | b'-' | b'.' | b'\\' | b':');
            if !plain {
                break;
            }
            end += 1;
        }
        let path = String::from_utf8_lossy(&text[index..end]).into_owned();
        if let Some(prefix) = prefix_of(&path) {
            out.push(prefix);
        }
        index = end.max(index + hive.len());
    }
    return out;
}

pub(super) fn needs_key(action: &Action) -> bool {
    return match action {
        Action::Registry(act) => !matches!(act.apply, Value::Delete(_)),
        _ => false,
    };
}

pub(super) fn uses_appx_worker(tweak: &Tweak) -> bool {
    return tweak.action.iter().any(|action| match action {
        Action::Command(act) => act.apply.contains("winforge-appx-"),
        _ => false,
    });
}

pub(super) fn find_tweak(packs: &[Pack], target: Target) -> Option<&Tweak> {
    return packs.get(target.pack)?.tweak.get(target.tweak);
}

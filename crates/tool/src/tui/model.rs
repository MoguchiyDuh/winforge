use crate::action::Status;
use crate::schema::{
    Action, AppxMode, Build, Needs, Os, Pack, RegistryValue, ServiceStart, TaskState, Tweak, Value,
};
use crate::select::{self, Selection, Tier};
use crate::status::TweakEval;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TweakRef {
    pub pack: usize,
    pub tweak: usize,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Group(String),
    Tweak(usize),
}

pub fn rows(pack: &Pack) -> Vec<Row> {
    let mut rows = Vec::with_capacity(pack.tweak.len() + 8);
    let mut group: Option<&str> = None;
    for (index, tweak) in pack.tweak.iter().enumerate() {
        if group != Some(tweak.group.as_str()) {
            rows.push(Row::Group(tweak.group.clone()));
            group = Some(tweak.group.as_str());
        }
        rows.push(Row::Tweak(index));
    }
    return rows;
}

pub fn na_reason(
    tweak: &Tweak,
    os: Option<Os>,
    build: Option<Build>,
    eval: Option<&TweakEval>,
) -> Option<String> {
    if let Some(reason) = gate_reason(tweak, os, build) {
        return Some(reason);
    }
    if eval.is_some_and(|eval| eval.status == Status::Absent) {
        return Some(String::from("n/a: not installed"));
    }
    return None;
}

pub fn gate_reason(tweak: &Tweak, os: Option<Os>, build: Option<Build>) -> Option<String> {
    if let (Some(want), Some(current)) = (tweak.os, os)
        && want != current
    {
        return Some(format!("n/a: {} only", os_label(want)));
    }
    if let (Some(want), Some(current)) = (tweak.min_build(), build)
        && current < want
    {
        return Some(format!("n/a: needs build {}", build_label(want)));
    }
    return None;
}

pub fn os_label(os: Os) -> &'static str {
    return match os {
        Os::Win10 => "Windows 10",
        Os::Win11 => "Windows 11",
    };
}

pub fn build_label(build: Build) -> String {
    if build.ubr == 0 {
        return build.number.to_string();
    }
    return format!("{}.{}", build.number, build.ubr);
}

pub fn selectable(tweak: &Tweak, os: Option<Os>, build: Option<Build>) -> bool {
    return gate_reason(tweak, os, build).is_none();
}

pub fn danger(tweak: &Tweak, category: &str) -> bool {
    return tweak.danger == Some(true) || category == "security";
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub on: usize,
    pub off: usize,
    pub partly: usize,
    pub unknown: usize,
    pub na: usize,
    pub checking: usize,
}

impl Counts {
    pub fn total(&self) -> usize {
        return self.on + self.off + self.partly + self.unknown + self.na + self.checking;
    }
}

pub fn counts(
    pack: &Pack,
    os: Option<Os>,
    build: Option<Build>,
    eval: impl Fn(&Tweak) -> Option<Status>,
) -> Counts {
    let mut gated = 0usize;
    let mut statuses: Vec<Status> = Vec::new();
    for tweak in &pack.tweak {
        if gate_reason(tweak, os, build).is_some() {
            gated += 1;
            continue;
        }
        if let Some(status) = eval(tweak) {
            statuses.push(status);
        }
    }
    let summary = crate::engine::summarize(&statuses);
    return Counts {
        on: summary.applied,
        off: summary.counts[1],
        partly: summary.counts[2],
        unknown: summary.counts[3],
        na: gated + summary.counts[4],
        checking: pack.tweak.len().saturating_sub(gated + summary.total),
    };
}

pub fn active_tier(
    packs: &[Pack],
    selection: &Selection,
    os: Option<Os>,
    build: Option<Build>,
) -> Option<Tier> {
    let selected = selection.ids();
    for tier in [Tier::Min, Tier::Std, Tier::Max] {
        let mut wanted: Vec<String> = Vec::new();
        for pack in packs {
            for tweak in &pack.tweak {
                if !selectable(tweak, os, build) {
                    continue;
                }
                if select::tier_includes(tier, tweak.preset) {
                    wanted.push(tweak.id.clone());
                }
            }
        }
        if wanted.is_empty() {
            continue;
        }
        wanted.sort();
        wanted.dedup();
        let mut selected = selected.clone();
        selected.sort();
        selected.dedup();
        if wanted == selected {
            return Some(tier);
        }
    }
    return None;
}

pub fn tier_button(tier: Tier) -> &'static str {
    return match tier {
        Tier::Min => "Minimal",
        Tier::Std => "Standard",
        Tier::Max => "Maximum",
    };
}

pub fn targets(
    packs: &[Pack],
    selection: &Selection,
    os: Option<Os>,
    build: Option<Build>,
    apply: bool,
) -> Vec<TweakRef> {
    let chosen = selection.ids();
    let mut out = Vec::new();
    for (pack_index, pack) in packs.iter().enumerate() {
        for (tweak_index, tweak) in pack.tweak.iter().enumerate() {
            if !chosen.contains(&tweak.id) {
                continue;
            }
            if !selectable(tweak, os, build) {
                continue;
            }
            if !apply && tweak.oneway() {
                continue;
            }
            out.push(TweakRef {
                pack: pack_index,
                tweak: tweak_index,
                id: tweak.id.clone(),
            });
        }
    }
    return out;
}

pub fn hovered_target(
    packs: &[Pack],
    pack: usize,
    tweak: usize,
    os: Option<Os>,
    build: Option<Build>,
    apply: bool,
) -> Option<TweakRef> {
    let entry = packs.get(pack)?.tweak.get(tweak)?;
    if !selectable(entry, os, build) {
        return None;
    }
    if !apply && entry.oneway() {
        return None;
    }
    return Some(TweakRef {
        pack,
        tweak,
        id: entry.id.clone(),
    });
}

pub fn needs_counts(packs: &[Pack], ids: &[String]) -> [usize; 3] {
    let mut counts = [0usize; 3];
    for pack in packs {
        for tweak in &pack.tweak {
            if !ids.iter().any(|id| id == &tweak.id) {
                continue;
            }
            match tweak.needs {
                Some(Needs::Reboot) => counts[0] += 1,
                Some(Needs::Logoff) => counts[1] += 1,
                Some(Needs::Explorer) => counts[2] += 1,
                None => {}
            }
        }
    }
    return counts;
}

pub fn needs_text(counts: [usize; 3]) -> String {
    let mut parts = Vec::new();
    for (count, label) in [
        (counts[0], "reboot"),
        (counts[1], "sign out"),
        (counts[2], "File Explorer restart"),
    ] {
        if count > 0 {
            parts.push(format!("{count} {label}"));
        }
    }
    if parts.is_empty() {
        return String::from("nothing to restart");
    }
    return parts.join(", ");
}

pub fn system_label(os: Option<Os>, build: Option<Build>, edition: &str) -> String {
    let name = match os {
        Some(Os::Win11) => "Windows 11",
        Some(Os::Win10) => "Windows 10",
        None => "Windows",
    };
    let mut label = name.to_string();
    if !edition.is_empty() {
        label.push(' ');
        label.push_str(edition);
    }
    if let Some(build) = build {
        label.push(' ');
        label.push_str(&build_label(build));
    }
    return label;
}

pub fn service_start_text(start: ServiceStart) -> &'static str {
    return match start {
        ServiceStart::Auto => "auto",
        ServiceStart::Delayed => "auto (delayed)",
        ServiceStart::Manual => "manual",
        ServiceStart::Disabled => "disabled",
        ServiceStart::Boot => "boot",
        ServiceStart::System => "system",
    };
}

pub fn task_state_text(state: TaskState) -> &'static str {
    return match state {
        TaskState::Enabled => "enabled",
        TaskState::Disabled => "disabled",
    };
}

pub fn registry_value_text(value: &RegistryValue) -> String {
    return match value {
        RegistryValue::U32(number) => format!("{number} (0x{number:x})"),
        RegistryValue::U64(number) => format!("{number} (0x{number:x})"),
        RegistryValue::Str(text) => {
            if text.is_empty() {
                String::from("(empty)")
            } else {
                text.clone()
            }
        }
        RegistryValue::Multi(list) => {
            if list.is_empty() {
                String::from("(empty)")
            } else {
                list.join("; ")
            }
        }
        RegistryValue::Binary(bytes) => bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<Vec<_>>()
            .join(" "),
    };
}

pub fn payload_text(action: &Action) -> String {
    return match action {
        Action::Registry(act) => match &act.apply {
            Value::Delete(_) => String::from("delete"),
            Value::Val(value) => registry_value_text(value),
        },
        Action::Service(act) => service_start_text(act.apply).to_string(),
        Action::Task(act) => task_state_text(act.apply).to_string(),
        Action::Appx(act) => match act.apply {
            AppxMode::Remove => String::from("remove"),
            AppxMode::Deprovision => String::from("deprovision"),
            AppxMode::Both => String::from("remove+deprovision"),
        },
        Action::File(act) => file_name(&act.to).to_string(),
        Action::Command(act) => first_line(&act.apply).to_string(),
    };
}

#[cfg(test)]
pub fn short_target(action: &Action) -> String {
    return match action {
        Action::Registry(act) => act.name.clone(),
        Action::Service(act) => act.name.clone(),
        Action::Task(act) => act.name.clone(),
        Action::Appx(act) => act.pattern.clone(),
        Action::File(act) => file_name(&act.to).to_string(),
        Action::Command(_) => String::from("check"),
    };
}

fn file_name(path: &str) -> &str {
    return path.rsplit(['\\', '/']).next().unwrap_or(path);
}

fn first_line(text: &str) -> &str {
    return text.lines().next().unwrap_or(text).trim();
}

pub fn width(text: &str) -> usize {
    return ratatui::text::Line::from(text).width();
}

pub fn char_width(ch: char) -> usize {
    if ch.is_control() {
        return 0;
    }
    return ratatui::text::Line::from(ch.to_string()).width();
}

pub fn compact(text: &str) -> String {
    let mut out = text.to_string();
    for (long, short) in [
        ("HKEY_LOCAL_MACHINE", "HKLM"),
        ("HKEY_CURRENT_USER", "HKCU"),
        ("HKEY_CLASSES_ROOT", "HKCR"),
        ("HKEY_CURRENT_CONFIG", "HKCC"),
        ("HKEY_USERS", "HKU"),
    ] {
        if out.contains(long) {
            out = out.replace(long, short);
        }
    }
    return out;
}

pub fn padded(left: &str, right: &str, width: usize) -> String {
    let left_width = self::width(left);
    let right_width = self::width(right);
    if right.is_empty() {
        return elide_pad(left, width);
    }
    if left_width + right_width + 1 > width {
        let room = width.saturating_sub(right_width + 1);
        return format!("{} {}", elide_pad(left, room), right);
    }
    return format!(
        "{left}{}{right}",
        " ".repeat(width - left_width - right_width)
    );
}

fn elide_pad(text: &str, width: usize) -> String {
    let elided = elide(text, width);
    let used = self::width(&elided);
    return format!("{elided}{}", " ".repeat(width.saturating_sub(used)));
}

pub fn select_all_mode(selected: usize, total: usize) -> bool {
    return total > 0 && selected < total;
}

pub fn elide(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if self::width(text) <= width {
        return text.to_string();
    }
    if width == 1 {
        return String::from("…");
    }
    let limit = width - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let step = char_width(ch);
        if step > 0 && used + step > limit {
            break;
        }
        if step == 0 && out.is_empty() {
            continue;
        }
        out.push(ch);
        used += step;
    }
    out.push('…');
    return out;
}

pub fn preset_counts(
    packs: &[Pack],
    os: Option<Os>,
    build: Option<Build>,
    tier: Tier,
) -> (usize, usize) {
    let mut total = 0usize;
    let mut oneway = 0usize;
    for pack in packs {
        for tweak in &pack.tweak {
            if !selectable(tweak, os, build) || !select::tier_includes(tier, tweak.preset) {
                continue;
            }
            total += 1;
            if tweak.oneway() {
                oneway += 1;
            }
        }
    }
    return (total, oneway);
}

pub fn preset_hint(packs: &[Pack], os: Option<Os>, build: Option<Build>, tier: Tier) -> String {
    let (total, oneway) = preset_counts(packs, os, build, tier);
    let mut text = format!("{}: {total} tweaks", tier_button(tier));
    if oneway > 0 {
        text.push_str(&format!(", {oneway} one-way"));
    }
    return text;
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACK: &str = r#"
meta = { id = "security", title = "Security", description = "security" }

[[tweak]]
id = "both-os"
name = "Both"
group = "First"
desc = "d"
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Both"
regtype = "dword"
apply = 3
reset = 0

[[tweak]]
id = "ten-only"
name = "Ten"
group = "First"
desc = "d"
preset = "max"
os = "10"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Ten"
regtype = "dword"
apply = 1

[[tweak]]
id = "new-build"
name = "New"
group = "Second"
desc = "d"
preset = "manual"
build = "26100.3915"
danger = true

[[tweak.action]]
type = "service"
name = "DiagTrack"
apply = "disabled"

[[tweak]]
id = "std-row"
name = "Std"
group = "Second"
desc = "d"
preset = "std"
oneway = true
needs = "reboot"

[[tweak.action]]
type = "appx"
pattern = "Microsoft.Edge"
apply = "both"
"#;

    fn pack() -> Pack {
        return toml::from_str::<Pack>(PACK).expect("pack parses");
    }

    fn packs() -> Vec<Pack> {
        return vec![pack()];
    }

    fn eval(status: Status) -> TweakEval {
        return TweakEval {
            status,
            actions: Vec::new(),
        };
    }

    #[test]
    fn rows_split_on_group_changes() {
        let pack = pack();
        let rows = rows(&pack);
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0], Row::Group(String::from("First")));
        assert_eq!(rows[1], Row::Tweak(0));
        assert_eq!(rows[2], Row::Tweak(1));
        assert_eq!(rows[3], Row::Group(String::from("Second")));
        assert_eq!(rows[4], Row::Tweak(2));
        assert_eq!(rows[5], Row::Tweak(3));
    }

    #[test]
    fn os_gate_reason() {
        let pack = pack();
        let ten = &pack.tweak[1];
        assert_eq!(
            gate_reason(ten, Some(Os::Win11), None),
            Some(String::from("n/a: Windows 10 only"))
        );
        assert_eq!(gate_reason(ten, Some(Os::Win10), None), None);
        assert_eq!(gate_reason(ten, None, None), None);
    }

    #[test]
    fn build_gate_reason() {
        let pack = pack();
        let newer = &pack.tweak[2];
        let below = Build::parse("26100.1000").unwrap();
        let above = Build::parse("26100.4000").unwrap();
        assert_eq!(
            gate_reason(newer, None, Some(below)),
            Some(String::from("n/a: needs build 26100.3915"))
        );
        assert_eq!(gate_reason(newer, None, Some(above)), None);
        assert_eq!(gate_reason(newer, None, None), None);
    }

    #[test]
    fn absent_status_becomes_not_installed() {
        let pack = pack();
        let both = &pack.tweak[0];
        assert_eq!(
            na_reason(both, Some(Os::Win11), None, Some(&eval(Status::Absent))),
            Some(String::from("n/a: not installed"))
        );
        assert_eq!(
            na_reason(both, Some(Os::Win11), None, Some(&eval(Status::Default))),
            None
        );
        assert_eq!(na_reason(both, Some(Os::Win11), None, None), None);
    }

    #[test]
    fn gate_beats_evaluation() {
        let pack = pack();
        let ten = &pack.tweak[1];
        assert_eq!(
            na_reason(ten, Some(Os::Win11), None, Some(&eval(Status::Applied))),
            Some(String::from("n/a: Windows 10 only"))
        );
    }

    #[test]
    fn count_summary() {
        let pack = pack();
        let counts = counts(&pack, Some(Os::Win11), None, |tweak| {
            return match tweak.id.as_str() {
                "both-os" => Some(Status::Applied),
                "std-row" => Some(Status::Absent),
                "new-build" => None,
                _ => Some(Status::Default),
            };
        });
        assert_eq!(counts.on, 1);
        assert_eq!(counts.off, 0);
        assert_eq!(counts.na, 2);
        assert_eq!(counts.checking, 1);
        assert_eq!(counts.total(), 4);
    }

    #[test]
    fn danger_from_flag_or_category() {
        let pack = pack();
        assert!(danger(&pack.tweak[2], "security"));
        assert!(danger(&pack.tweak[2], "privacy"));
        assert!(danger(&pack.tweak[0], "security"));
        assert!(!danger(&pack.tweak[0], "privacy"));
    }

    const MAXPACK: &str = r#"
meta = { id = "power", title = "Power", description = "power" }

[[tweak]]
id = "min-power"
name = "Min"
group = "g"
desc = "d"
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "MinPower"
regtype = "dword"
apply = 1
reset = 0

[[tweak]]
id = "max-power"
name = "Max"
group = "g"
desc = "d"
preset = "max"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "MaxPower"
regtype = "dword"
apply = 1
reset = 0
"#;

    fn preset_selection(packs: &[Pack], tier: Tier, os: Option<Os>) -> Selection {
        let mut selection = Selection::new();
        selection.apply_preset(packs, tier, true);
        for pack in packs {
            for tweak in &pack.tweak {
                if !selectable(tweak, os, None) {
                    selection.select_tweak(&tweak.id, false);
                }
            }
        }
        return selection;
    }

    #[test]
    fn active_tier_matches_only_an_exact_selection() {
        let packs = packs();
        let min_selection = preset_selection(&packs, Tier::Min, Some(Os::Win11));
        assert_eq!(
            active_tier(&packs, &min_selection, Some(Os::Win11), None),
            Some(Tier::Min)
        );
        let std_selection = preset_selection(&packs, Tier::Std, Some(Os::Win11));
        assert_eq!(
            active_tier(&packs, &std_selection, Some(Os::Win11), None),
            Some(Tier::Std)
        );
        let max_pack = toml::from_str::<Pack>(MAXPACK).unwrap();
        let max_selection = preset_selection(&[max_pack], Tier::Max, Some(Os::Win11));
        assert_eq!(
            active_tier(
                &[toml::from_str::<Pack>(MAXPACK).unwrap()],
                &max_selection,
                Some(Os::Win11),
                None
            ),
            Some(Tier::Max)
        );
        let mut partial = Selection::new();
        partial.select_tweak("both-os", true);
        assert_eq!(
            active_tier(&packs, &partial, Some(Os::Win11), None),
            Some(Tier::Min)
        );
        partial.select_tweak("new-build", true);
        assert_eq!(active_tier(&packs, &partial, Some(Os::Win11), None), None);
        let mut std_only = Selection::new();
        std_only.select_tweak("both-os", true);
        std_only.select_tweak("std-row", true);
        assert_eq!(
            active_tier(&packs, &std_only, Some(Os::Win11), None),
            Some(Tier::Std)
        );
    }

    #[test]
    fn preset_button_state_ignores_na_rows() {
        let packs = vec![pack(), toml::from_str::<Pack>(MAXPACK).unwrap()];
        let max = preset_selection(&packs, Tier::Max, Some(Os::Win11));
        assert_eq!(
            active_tier(&packs, &max, Some(Os::Win11), None),
            Some(Tier::Max)
        );
        let min = preset_selection(&packs, Tier::Min, Some(Os::Win10));
        assert_eq!(
            active_tier(&packs, &min, Some(Os::Win10), None),
            Some(Tier::Min)
        );
        assert_eq!(
            active_tier(&packs, &min, Some(Os::Win11), None),
            Some(Tier::Min)
        );
        let std = preset_selection(&packs, Tier::Std, Some(Os::Win11));
        assert_eq!(
            active_tier(&packs, &std, Some(Os::Win11), None),
            Some(Tier::Std)
        );
    }

    #[test]
    fn targets_skip_na_and_oneway_on_reset() {
        let packs = packs();
        let mut selection = Selection::new();
        selection.select_all(&packs, true);
        let apply = targets(&packs, &selection, Some(Os::Win11), None, true);
        assert_eq!(apply.len(), 3);
        let reset = targets(&packs, &selection, Some(Os::Win11), None, false);
        assert!(!reset.iter().any(|item| item.id == "std-row"));
        assert_eq!(reset.len(), 2);
    }

    #[test]
    fn hovered_target_respects_gates() {
        let packs = packs();
        assert_eq!(
            hovered_target(&packs, 0, 1, Some(Os::Win11), None, true),
            None
        );
        assert!(hovered_target(&packs, 0, 0, Some(Os::Win11), None, true).is_some());
        assert!(hovered_target(&packs, 0, 3, Some(Os::Win11), None, false).is_none());
        assert!(hovered_target(&packs, 5, 0, None, None, true).is_none());
    }

    #[test]
    fn needs_summary_counts_by_kind() {
        let packs = packs();
        let counts = needs_counts(&packs, &[String::from("std-row"), String::from("both-os")]);
        assert_eq!(counts, [1, 0, 0]);
        assert_eq!(needs_text([0, 0, 0]), "nothing to restart");
        assert_eq!(
            needs_text([2, 1, 3]),
            "2 reboot, 1 sign out, 3 File Explorer restart"
        );
    }

    #[test]
    fn system_label_combines_edition_and_build() {
        let build = Build::parse("26100.3915").unwrap();
        assert_eq!(
            system_label(Some(Os::Win11), Some(build), "Pro"),
            "Windows 11 Pro 26100.3915"
        );
        assert_eq!(system_label(None, None, ""), "Windows");
    }

    #[test]
    fn payload_rendering() {
        let pack = pack();
        assert_eq!(payload_text(&pack.tweak[0].action[0]), "3 (0x3)");
        assert_eq!(payload_text(&pack.tweak[2].action[0]), "disabled");
        assert_eq!(payload_text(&pack.tweak[3].action[0]), "remove+deprovision");
        assert_eq!(short_target(&pack.tweak[2].action[0]), "DiagTrack");
        assert_eq!(short_target(&pack.tweak[3].action[0]), "Microsoft.Edge");
    }

    #[test]
    fn payload_rendering_covers_every_action_kind() {
        let actions: Vec<Action> = vec![
            Action::Registry(crate::schema::RegistryAction {
                os: None,
                build: None,
                path: String::from(r"HKCU\X"),
                name: String::from("V"),
                regtype: crate::schema::RegType::Sz,
                apply: Value::Val(RegistryValue::Str(String::from("hello"))),
                reset: Some(Value::Val(RegistryValue::U32(0))),
                elevation: None,
            }),
            Action::Registry(crate::schema::RegistryAction {
                os: None,
                build: None,
                path: String::from(r"HKCU\X"),
                name: String::from("V"),
                regtype: crate::schema::RegType::Dword,
                apply: Value::Delete(crate::schema::DeleteWord { delete: true }),
                reset: None,
                elevation: None,
            }),
            Action::Task(crate::schema::TaskAction {
                os: None,
                build: None,
                path: String::from("\\Microsoft\\X\\"),
                name: String::from("T"),
                apply: TaskState::Disabled,
                reset: Some(TaskState::Enabled),
            }),
            Action::File(crate::schema::FileAction {
                os: None,
                build: None,
                from: String::from("a.ps1"),
                to: String::from(r"C:\Temp\b.ps1"),
            }),
            Action::Command(crate::schema::CommandAction {
                apps: Vec::new(),
                os: None,
                build: None,
                apply: String::from("do it\nmore"),
                reset: None,
                check: String::from("exit 1"),
            }),
        ];
        assert_eq!(payload_text(&actions[0]), "hello");
        assert_eq!(payload_text(&actions[1]), "delete");
        assert_eq!(payload_text(&actions[2]), "disabled");
        assert_eq!(payload_text(&actions[3]), "b.ps1");
        assert_eq!(payload_text(&actions[4]), "do it");
        assert_eq!(short_target(&actions[2]), "T");
        assert_eq!(short_target(&actions[3]), "b.ps1");
        assert_eq!(short_target(&actions[4]), "check");
    }

    #[test]
    fn padded_right_aligns_and_trims() {
        assert_eq!(padded("Privacy", "12/25", 15), "Privacy   12/25");
        assert_eq!(padded("Security !", "3/9", 15), "Security !  3/9");
        let tight = padded("A very long category name", "12/25", 20);
        assert_eq!(tight.chars().count(), 20);
        assert!(tight.ends_with("12/25"));
        assert_eq!(padded("x", "", 4), "x   ");
        assert_eq!(padded("toolong", "", 3), "to…");
    }

    #[test]
    fn select_all_toggles_on_until_everything_is_selected() {
        assert!(select_all_mode(0, 5));
        assert!(select_all_mode(4, 5));
        assert!(!select_all_mode(5, 5));
        assert!(!select_all_mode(0, 0));
    }

    #[test]
    fn elide_truncates_with_an_ellipsis() {
        assert_eq!(elide("abcdef", 6), "abcdef");
        assert_eq!(elide("abcdef", 3), "ab…");
        assert_eq!(elide("abcdef", 1), "…");
        assert_eq!(elide("abcdef", 0), "");
        assert_eq!(elide("üñî", 3), "üñî");
    }

    #[test]
    fn preset_hint_counts_oneway_rows() {
        let packs = packs();
        let hint = preset_hint(&packs, Some(Os::Win11), None, Tier::Std);
        assert!(hint.starts_with("Standard: 2 tweaks"));
        assert!(hint.contains("1 one-way"));
    }
}

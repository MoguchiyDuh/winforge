use std::collections::HashMap;

use crate::schema::{
    Action, Build, OfflineAction, Os, Pack, RegType, RegistryValue, Stage, Tweak, Value,
};

pub struct PackFile<'a> {
    pub name: &'a str,
    pub pack: &'a Pack,
}

pub fn load(name: &str, text: &str) -> Result<Pack, String> {
    return toml::from_str::<Pack>(text).map_err(|err| format!("{name}: {err}"));
}

pub fn file_name_ok(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".toml") else {
        return false;
    };
    let Some((number, slug)) = stem.split_once('-') else {
        return false;
    };
    if number.len() != 2 || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let Ok(number) = number.parse::<u8>() else {
        return false;
    };
    if !(1..=11).contains(&number) {
        return false;
    }
    return !slug.is_empty() && slug.bytes().all(|byte| byte.is_ascii_lowercase());
}

pub fn id_ok(id: &str) -> bool {
    let mut segment_len = 0usize;
    for byte in id.bytes() {
        if byte == b'-' {
            if segment_len == 0 {
                return false;
            }
            segment_len = 0;
            continue;
        }
        if !byte.is_ascii_lowercase() && !byte.is_ascii_digit() {
            return false;
        }
        segment_len += 1;
    }
    return segment_len > 0;
}

pub fn validate(files: &[PackFile<'_>], asset_exists: &dyn Fn(&str) -> bool) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();
    let mut pack_ids: HashMap<&str, &str> = HashMap::new();
    let mut tweaks: HashMap<&str, &Tweak> = HashMap::new();
    let mut tweak_files: HashMap<&str, &str> = HashMap::new();
    let mut ordered: Vec<(&str, &Tweak)> = Vec::new();
    for file in files {
        if !file_name_ok(file.name) {
            errors.push(format!(
                "{}: file name must be NN-slug.toml with NN 01..11",
                file.name
            ));
        }
        let pack_id = file.pack.meta.id.as_str();
        if pack_ids.insert(pack_id, file.name).is_some() {
            errors.push(format!(
                "{}: duplicate pack id '{pack_id}' (also in {})",
                file.name,
                pack_ids.get(pack_id).copied().unwrap_or("?")
            ));
        }
        if file.pack.tweak.is_empty() {
            errors.push(format!("{}: pack has no tweaks", file.name));
        }
        for tweak in &file.pack.tweak {
            let id = tweak.id.as_str();
            if tweaks.insert(id, tweak).is_some() {
                errors.push(format!(
                    "{} tweak '{id}': duplicate tweak id (also in {})",
                    file.name,
                    tweak_files.get(id).copied().unwrap_or("?")
                ));
            }
            tweak_files.insert(id, file.name);
            ordered.push((file.name, tweak));
            validate_tweak(file.name, tweak, asset_exists, &mut errors);
        }
    }
    validate_refs(&ordered, &tweaks, &mut errors);
    return errors;
}

fn validate_tweak(
    file: &str,
    tweak: &Tweak,
    asset_exists: &dyn Fn(&str) -> bool,
    errors: &mut Vec<String>,
) {
    let where_ = format!("{file} tweak '{}'", tweak.id);
    let mut fail = |message: String| errors.push(format!("{where_}: {message}"));
    for (key, value) in [
        ("id", tweak.id.trim()),
        ("name", tweak.name.trim()),
        ("group", tweak.group.trim()),
        ("desc", tweak.desc.trim()),
    ] {
        if value.is_empty() {
            fail(format!("missing {key}"));
        }
    }
    if !id_ok(&tweak.id) {
        fail(String::from(
            "id must be lowercase words joined by single dashes",
        ));
    }
    let desc_len = tweak.desc.chars().count();
    if desc_len == 0 || desc_len > 300 || tweak.desc.contains('\n') || tweak.desc.contains('\r') {
        fail(String::from("desc must be one line of 1-300 characters"));
    }
    if let Some(raw) = tweak.build.as_deref()
        && Build::parse(raw).is_none()
    {
        fail(format!(
            "build must look like \"26100\" or \"26100.3915\", got \"{raw}\""
        ));
    }
    if tweak.action.is_empty() {
        fail(String::from("tweak has no actions"));
    }
    for action in &tweak.action {
        if let (Some(tweak_os), Some(action_os)) = (tweak.os, action.os())
            && tweak_os != action_os
        {
            fail(String::from("action os contradicts tweak os"));
        }
        if let Some(raw) = action_build_raw(action)
            && Build::parse(raw).is_none()
        {
            fail(format!(
                "action build must look like \"26100\" or \"26100.3915\", got \"{raw}\""
            ));
        }
        validate_action(action, tweak.oneway(), asset_exists, &mut fail);
    }
    if let Some(stage) = tweak.stage
        && stage != Stage::Offline
        && !tweak.offline.is_empty()
    {
        fail(String::from("offline actions require stage = \"offline\""));
    }
    if tweak.stage == Some(Stage::Offline) {
        if tweak.action.iter().any(|action| matches!(action, Action::Task(_))) {
            fail(String::from("offline tweak must not use task actions"));
        }
        if tweak.offline.is_empty() {
            for action in &tweak.action {
                validate_offline_capable(action, &mut fail);
            }
        }
    }
    for action in &tweak.offline {
        if let (Some(tweak_os), Some(action_os)) = (tweak.os, offline_action_os(action))
            && tweak_os != action_os
        {
            fail(String::from("action os contradicts tweak os"));
        }
        if let Some(raw) = offline_action_build_raw(action)
            && Build::parse(raw).is_none()
        {
            fail(format!(
                "action build must look like \"26100\" or \"26100.3915\", got \"{raw}\""
            ));
        }
        validate_offline_action(action, tweak.oneway(), &mut fail);
    }
}

fn offline_action_os(action: &OfflineAction) -> Option<Os> {
    return match action {
        OfflineAction::Registry(act) => act.os,
        OfflineAction::Service(act) => act.os,
        OfflineAction::Appx(act) => act.os,
        OfflineAction::Feature(act) => act.os,
        OfflineAction::Capability(act) => act.os,
        OfflineAction::Command(act) => act.os,
    };
}

fn offline_action_build_raw(action: &OfflineAction) -> Option<&str> {
    return match action {
        OfflineAction::Registry(act) => act.build.as_deref(),
        OfflineAction::Service(act) => act.build.as_deref(),
        OfflineAction::Appx(act) => act.build.as_deref(),
        OfflineAction::Feature(act) => act.build.as_deref(),
        OfflineAction::Capability(act) => act.build.as_deref(),
        OfflineAction::Command(act) => act.build.as_deref(),
    };
}

fn powershell_dependent(script: &str) -> bool {
    let lowered = script.to_lowercase();
    return [
        "powershell",
        "pwsh",
        "set-mppreference",
        "get-mp",
        "add-mppreference",
        "remove-mppreference",
        "get-scheduledtask",
        "register-scheduledtask",
        "unregister-scheduledtask",
        "disable-scheduledtask",
        "enable-scheduledtask",
        "get-windowsoptionalfeature",
        "enable-windowsoptionalfeature",
        "disable-windowsoptionalfeature",
        "get-windowscapability",
        "add-windowscapability",
        "remove-windowscapability",
        "new-netfirewallrule",
        "set-netfirewallprofile",
        "disable-netfirewallrule",
        "enable-netfirewallrule",
        "remove-item",
        "new-item",
        "set-itemproperty",
        "get-itemproperty",
    ]
    .iter()
    .any(|marker| lowered.contains(marker));
}

fn offline_command_ok(script: &str) -> bool {
    if powershell_dependent(script) {
        return false;
    }
    let lowered = script.to_ascii_lowercase();
    if lowered.contains('|')
        || lowered.contains(';')
        || lowered.contains('`')
        || lowered.contains("$(")
        || lowered.contains("&&")
        || lowered.contains("||")
    {
        return false;
    }
    let mut saw = false;
    for line in script.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let word = trimmed
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches('"')
            .to_ascii_lowercase();
        if !matches!(word.as_str(), "reg" | "reg.exe" | "dism" | "dism.exe") {
            return false;
        }
        saw = true;
    }
    return saw;
}

fn validate_offline_capable(action: &Action, fail: &mut dyn FnMut(String)) {
    match action {
        Action::Registry(_) | Action::Service(_) | Action::Appx(_) => {}
        Action::Task(_) => fail(String::from("offline tweak must not use task actions")),
        Action::File(_) => fail(String::from("offline tweak must not use file actions")),
        Action::Command(act) => {
            let scripts = [
                Some(act.apply.as_str()),
                act.reset.as_deref(),
                Some(act.check.as_str()),
            ];
            if scripts
                .iter()
                .flatten()
                .any(|script| powershell_dependent(script))
            {
                fail(String::from(
                    "offline tweak uses a PowerShell-dependent command; use a reg/dism offline action",
                ));
            } else {
                fail(String::from(
                    "offline tweak command action needs an offline-safe reg/dism form in [[tweak.offline]]",
                ));
            }
        }
    }
}

fn validate_offline_action(
    action: &OfflineAction,
    oneway: bool,
    fail: &mut dyn FnMut(String),
) {
    let (kind, has_reset) = match action {
        OfflineAction::Registry(act) => {
            for (field, payload) in [("apply", Some(&act.apply)), ("reset", act.reset.as_ref())] {
                let Some(Value::Val(value)) = payload else {
                    continue;
                };
                if !reg_ok(act.regtype, value) {
                    fail(format!(
                        "registry {field} value does not match regtype {:?}",
                        act.regtype
                    ));
                }
            }
            ("registry", act.reset.is_some())
        }
        OfflineAction::Service(act) => ("service", act.reset.is_some()),
        OfflineAction::Appx(act) => {
            if !oneway {
                fail(String::from("appx action requires oneway = true"));
            }
            if act.apply != crate::schema::AppxMode::Both {
                fail(String::from("appx apply must be \"both\""));
            }
            return;
        }
        OfflineAction::Feature(act) => {
            if act.name.trim().is_empty() {
                fail(String::from("feature action needs a name"));
            }
            if act.apply == crate::schema::FeatureOp::Enable {
                fail(String::from(
                    "offline feature enable needs online payloads; use stage = \"firstboot\" with a live action",
                ));
            }
            ("feature", act.reset.is_some())
        }
        OfflineAction::Capability(act) => {
            if act.name.trim().is_empty() {
                fail(String::from("capability action needs a name"));
            }
            if act.apply == crate::schema::CapabilityOp::Add {
                fail(String::from(
                    "offline capability add needs online payloads; use stage = \"firstboot\" with a live action",
                ));
            }
            ("capability", act.reset.is_some())
        }
        OfflineAction::Command(act) => {
            if !act.offline_safe {
                fail(String::from(
                    "offline command action must set offline_safe = true",
                ));
            }
            for (field, script) in [
                ("apply", Some(&act.apply)),
                ("reset", act.reset.as_ref()),
                ("check", Some(&act.check)),
            ] {
                let Some(script) = script else {
                    continue;
                };
                if !offline_command_ok(script) {
                    fail(format!(
                        "offline command {field} must be a reg or dism invocation without PowerShell"
                    ));
                }
                if crate::schema::offline_command_requires_online(script) {
                    fail(format!(
                        "offline command {field} installs online content; use stage = \"firstboot\" with a live action"
                    ));
                }
            }
            ("command", act.reset.is_some())
        }
    };
    if oneway && has_reset {
        fail(format!(
            "{kind} action must not have reset (tweak is oneway)"
        ));
    }
    if !oneway && !has_reset {
        fail(format!("{kind} action needs reset (tweak is not oneway)"));
    }
}

fn action_build_raw(action: &Action) -> Option<&str> {
    return match action {
        Action::Registry(act) => act.build.as_deref(),
        Action::Service(act) => act.build.as_deref(),
        Action::Task(act) => act.build.as_deref(),
        Action::Appx(act) => act.build.as_deref(),
        Action::File(act) => act.build.as_deref(),
        Action::Command(act) => act.build.as_deref(),
    };
}

fn reg_ok(regtype: RegType, value: &RegistryValue) -> bool {
    return match (regtype, value) {
        (RegType::Dword, RegistryValue::U32(_)) => true,
        (RegType::Dword, RegistryValue::U64(number)) => *number <= u32::MAX as u64,
        (RegType::Qword, RegistryValue::U32(_) | RegistryValue::U64(_)) => true,
        (RegType::Sz | RegType::ExpandSz, RegistryValue::Str(_)) => true,
        (RegType::MultiSz, RegistryValue::Multi(_)) => true,
        (RegType::Binary, RegistryValue::Binary(_)) => true,
        _ => false,
    };
}

fn validate_action(
    action: &Action,
    oneway: bool,
    asset_exists: &dyn Fn(&str) -> bool,
    fail: &mut dyn FnMut(String),
) {
    let (kind, has_reset) = match action {
        Action::Registry(act) => {
            for (field, payload) in [("apply", Some(&act.apply)), ("reset", act.reset.as_ref())] {
                let Some(Value::Val(value)) = payload else {
                    continue;
                };
                if !reg_ok(act.regtype, value) {
                    fail(format!(
                        "registry {field} value does not match regtype {:?}",
                        act.regtype
                    ));
                }
            }
            ("registry", act.reset.is_some())
        }
        Action::Service(act) => ("service", act.reset.is_some()),
        Action::Task(act) => ("task", act.reset.is_some()),
        Action::Command(act) => ("command", act.reset.is_some()),
        Action::Appx(act) => {
            if !oneway {
                fail(String::from("appx action requires oneway = true"));
            }
            if act.apply != crate::schema::AppxMode::Both {
                fail(String::from("appx apply must be \"both\""));
            }
            return;
        }
        Action::File(act) => {
            if !asset_exists(&act.from) {
                fail(format!(
                    "file from '{}' does not exist in assets/",
                    act.from
                ));
            }
            return;
        }
    };
    if oneway && has_reset {
        fail(format!(
            "{kind} action must not have reset (tweak is oneway)"
        ));
    }
    if !oneway && !has_reset {
        fail(format!("{kind} action needs reset (tweak is not oneway)"));
    }
}

fn validate_refs(
    ordered: &[(&str, &Tweak)],
    tweaks: &HashMap<&str, &Tweak>,
    errors: &mut Vec<String>,
) {
    let mut owners: HashMap<String, &str> = HashMap::new();
    for (file, tweak) in ordered {
        let id = tweak.id.as_str();
        for other in &tweak.conflicts {
            match tweaks.get(other.as_str()) {
                None => errors.push(format!(
                    "{file} tweak '{id}': conflicts lists unknown id '{other}'"
                )),
                Some(target) => {
                    if !target.conflicts.iter().any(|listed| listed == id) {
                        errors.push(format!(
                            "{file} tweak '{id}': conflict with '{other}' is not symmetric"
                        ));
                    }
                }
            }
        }
        let keys = tweak
            .action
            .iter()
            .filter_map(owner_key)
            .chain(tweak.offline.iter().filter_map(owner_key_offline));
        for key in keys {
            match owners.get(&key) {
                Some(owner) if *owner != id => {
                    let mutual = tweaks
                        .get(owner)
                        .is_some_and(|first| first.conflicts.iter().any(|listed| listed == id));
                    if !mutual {
                        errors.push(format!(
                            "{file} tweak '{id}': target {key} already owned by '{owner}'"
                        ));
                    }
                }
                Some(_) => {}
                None => {
                    owners.insert(key, id);
                }
            }
        }
    }
}

fn os_key(os: Option<Os>) -> &'static str {
    return match os {
        Some(Os::Win10) => "10",
        Some(Os::Win11) => "11",
        None => "*",
    };
}

fn registry_key(path: &str, name: &str, os: Option<Os>) -> String {
    return format!("reg:{path}\\{name}|{}", os_key(os)).to_lowercase();
}

fn service_key(name: &str, os: Option<Os>) -> String {
    return format!("svc:{name}|{}", os_key(os)).to_lowercase();
}

fn owner_key(action: &Action) -> Option<String> {
    return match action {
        Action::Registry(act) => Some(registry_key(&act.path, &act.name, act.os)),
        Action::Service(act) => Some(service_key(&act.name, act.os)),
        Action::Task(act) => Some(
            format!("task:{}{}|{}", act.path, act.name, os_key(act.os)).to_lowercase(),
        ),
        _ => None,
    };
}

fn owner_key_offline(action: &OfflineAction) -> Option<String> {
    return match action {
        OfflineAction::Registry(act) => Some(registry_key(&act.path, &act.name, act.os)),
        OfflineAction::Service(act) => Some(service_key(&act.name, act.os)),
        _ => None,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGISTRY_TWEAK: &str = r#"
meta = { id = "privacy", title = "Privacy", description = "privacy tweaks" }

[[tweak]]
id = "telemetry"
name = "Telemetry"
group = "Diagnostic data"
desc = "Turns telemetry off."
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Enabled"
regtype = "dword"
apply = 0
reset = { delete = true }
"#;

    fn pack_of(text: &str) -> Pack {
        return toml::from_str::<Pack>(text).expect("test pack must parse");
    }

    fn check_with(name: &str, text: &str, asset_exists: &dyn Fn(&str) -> bool) -> Vec<String> {
        let pack = match load(name, text) {
            Ok(pack) => pack,
            Err(err) => return vec![err],
        };
        return validate(&[PackFile { name, pack: &pack }], asset_exists);
    }

    fn check(name: &str, text: &str) -> Vec<String> {
        return check_with(name, text, &|_| true);
    }

    fn joined(errors: &[String]) -> String {
        return errors.join("\n");
    }

    #[test]
    fn good_pack_passes() {
        assert_eq!(
            check("01-privacy.toml", REGISTRY_TWEAK),
            Vec::<String>::new()
        );
    }

    #[test]
    fn file_names() {
        assert!(file_name_ok("01-privacy.toml"));
        assert!(file_name_ok("11-dev.toml"));
        assert!(!file_name_ok("12-dev.toml"));
        assert!(!file_name_ok("00-dev.toml"));
        assert!(!file_name_ok("1-dev.toml"));
        assert!(!file_name_ok("01-DEV.toml"));
        assert!(!file_name_ok("01-.toml"));
        assert!(!file_name_ok("01-dev.yaml"));
        assert!(!file_name_ok("01-dev-extra.toml"));
        assert!(!file_name_ok("dev.toml"));
    }

    #[test]
    fn ids() {
        assert!(id_ok("telemetry"));
        assert!(id_ok("svc-xblauthmanager"));
        assert!(id_ok("appx-inbox-max"));
        assert!(!id_ok(""));
        assert!(!id_ok("-telemetry"));
        assert!(!id_ok("telemetry-"));
        assert!(!id_ok("telemetry--off"));
        assert!(!id_ok("Telemetry"));
        assert!(!id_ok("telemetry_off"));
    }

    #[test]
    fn bad_file_name_rejected() {
        let errors = check("privacy.toml", REGISTRY_TWEAK);
        assert!(joined(&errors).contains("NN-slug.toml"), "{errors:?}");
    }

    #[test]
    fn missing_required_keys() {
        for (field, text) in [
            (
                "group",
                REGISTRY_TWEAK.replace("group = \"Diagnostic data\"\n", ""),
            ),
            ("preset", REGISTRY_TWEAK.replace("preset = \"min\"\n", "")),
            (
                "desc",
                REGISTRY_TWEAK.replace("desc = \"Turns telemetry off.\"\n", ""),
            ),
            ("name", REGISTRY_TWEAK.replace("name = \"Telemetry\"\n", "")),
            ("id", REGISTRY_TWEAK.replace("id = \"telemetry\"\n", "")),
        ] {
            let errors = check("01-privacy.toml", &text);
            assert!(
                joined(&errors).contains(field),
                "missing {field}: {errors:?}"
            );
        }
    }

    #[test]
    fn empty_action_list_rejected() {
        let text = REGISTRY_TWEAK.split("[[tweak.action]]").next().unwrap();
        let errors = check("01-privacy.toml", text);
        assert!(
            joined(&errors).contains("tweak has no actions"),
            "{errors:?}"
        );
    }

    #[test]
    fn desc_rules() {
        let long = "x".repeat(301);
        for (label, desc) in [
            ("empty", String::from("")),
            ("long", long),
            ("multi", String::from("one line\\ntwo lines")),
        ] {
            let text = REGISTRY_TWEAK.replace("Turns telemetry off.", &desc);
            let errors = check("01-privacy.toml", &text);
            assert!(
                joined(&errors).contains("desc must be one line of 1-300 characters"),
                "{label}: {errors:?}"
            );
        }
        let text = REGISTRY_TWEAK.replace("Turns telemetry off.", &"y".repeat(300));
        assert_eq!(check("01-privacy.toml", &text), Vec::<String>::new());
    }

    #[test]
    fn unknown_keys_rejected() {
        let cases = [
            REGISTRY_TWEAK.replace("preset = \"min\"", "preset = \"min\"\nrisk = \"high\""),
            REGISTRY_TWEAK.replace(
                "regtype = \"dword\"",
                "regtype = \"dword\"\nhive = \"HKLM\"",
            ),
            REGISTRY_TWEAK.replace(
                "description = \"privacy tweaks\"",
                "description = \"privacy tweaks\"\noneway = true",
            ),
        ];
        for text in cases {
            assert!(!check("01-privacy.toml", &text).is_empty());
        }
        let toplevel = format!("{REGISTRY_TWEAK}\n[[extra]]\nid = \"x\"\n");
        assert!(!check("01-privacy.toml", &toplevel).is_empty());
    }

    #[test]
    fn bad_preset_and_needs_rejected() {
        let preset = REGISTRY_TWEAK.replace("preset = \"min\"", "preset = \"recommended\"");
        assert!(!check("01-privacy.toml", &preset).is_empty());
        let needs =
            REGISTRY_TWEAK.replace("preset = \"min\"", "preset = \"min\"\nneeds = \"reboot\"");
        assert_eq!(check("01-privacy.toml", &needs), Vec::<String>::new());
        let bad = REGISTRY_TWEAK.replace(
            "preset = \"min\"",
            "preset = \"min\"\nneeds = \"eventually\"",
        );
        assert!(!check("01-privacy.toml", &bad).is_empty());
    }

    #[test]
    fn build_gate_format() {
        for raw in ["26100", "26100.3915", "17763.1"] {
            let text = REGISTRY_TWEAK.replace(
                "preset = \"min\"",
                &format!("preset = \"min\"\nbuild = \"{raw}\""),
            );
            assert_eq!(check("01-privacy.toml", &text), Vec::<String>::new());
        }
        for raw in ["2610", "26100.", "26a00", "26100.39.15", ""] {
            let text = REGISTRY_TWEAK.replace(
                "preset = \"min\"",
                &format!("preset = \"min\"\nbuild = \"{raw}\""),
            );
            assert!(
                joined(&check("01-privacy.toml", &text)).contains("build"),
                "{raw}"
            );
        }
        let action = REGISTRY_TWEAK.replace(
            "regtype = \"dword\"",
            "build = \"26x00\"\nregtype = \"dword\"",
        );
        assert!(joined(&check("01-privacy.toml", &action)).contains("action build"));
    }

    #[test]
    fn unquoted_build_is_accepted() {
        let text = REGISTRY_TWEAK.replace("preset = \"min\"", "preset = \"min\"\nbuild = 26100");
        let pack = pack_of(&text);
        assert_eq!(pack.tweak[0].build.as_deref(), Some("26100"));
        assert_eq!(check("01-privacy.toml", &text), Vec::<String>::new());
    }

    #[test]
    fn regtype_value_mismatch() {
        let text = REGISTRY_TWEAK.replace("apply = 0", "apply = \"zero\"");
        let errors = check("01-privacy.toml", &text);
        assert!(
            joined(&errors).contains("does not match regtype"),
            "{errors:?}"
        );
    }

    #[test]
    fn appx_rules() {
        let appx = r#"
meta = { id = "apps", title = "Apps", description = "appx" }

[[tweak]]
id = "appx-bing"
name = "Bing"
group = "Store apps"
desc = "Removes Bing."
preset = "min"

[[tweak.action]]
type = "appx"
pattern = "Microsoft.BingNews"
apply = "remove"
"#;
        let errors = check("03-apps.toml", appx);
        let text = joined(&errors);
        assert!(
            text.contains("appx action requires oneway = true"),
            "{text}"
        );
        assert!(text.contains("appx apply must be \"both\""), "{text}");

        let oneway = appx
            .replace("preset = \"min\"", "preset = \"min\"\noneway = true")
            .replace("apply = \"remove\"", "apply = \"both\"");
        assert_eq!(check("03-apps.toml", &oneway), Vec::<String>::new());

        let reset = format!("{oneway}reset = \"none\"\n");
        assert!(!check("03-apps.toml", &reset).is_empty());
    }

    #[test]
    fn reset_presence_rules() {
        let oneway = REGISTRY_TWEAK.replace("preset = \"min\"", "preset = \"min\"\noneway = true");
        let errors = check("01-privacy.toml", &oneway);
        assert!(
            joined(&errors).contains("must not have reset (tweak is oneway)"),
            "{errors:?}"
        );
        let missing = REGISTRY_TWEAK.replace("reset = { delete = true }\n", "");
        let errors = check("01-privacy.toml", &missing);
        assert!(
            joined(&errors).contains("needs reset (tweak is not oneway)"),
            "{errors:?}"
        );
        let command = r#"
meta = { id = "dev", title = "Dev", description = "dev" }

[[tweak]]
id = "wsl2-features"
name = "WSL2"
group = "Dev setup"
desc = "Enables WSL2."
preset = "manual"

[[tweak.action]]
type = "command"
apply = "dism /online /enable-feature /featurename:Microsoft-Windows-Subsystem-Linux"
check = "dism /online /get-featureinfo /featurename:Microsoft-Windows-Subsystem-Linux"
"#;
        let errors = check("11-dev.toml", command);
        assert!(
            joined(&errors).contains("command action needs reset"),
            "{errors:?}"
        );
    }

    #[test]
    fn elevation_rules() {
        let valid = REGISTRY_TWEAK.replace(
            "regtype = \"dword\"",
            "regtype = \"dword\"\nelevation = \"trustedinstaller\"",
        );
        assert_eq!(check("01-privacy.toml", &valid), Vec::<String>::new());
        let invalid = REGISTRY_TWEAK.replace(
            "regtype = \"dword\"",
            "regtype = \"dword\"\nelevation = \"administrator\"",
        );
        let errors = check("01-privacy.toml", &invalid);
        assert!(
            joined(&errors).contains("trustedinstaller"),
            "{errors:?}"
        );
        for (name, oneway, action) in [
            (
                "service",
                false,
                "type = \"service\"\nname = \"S\"\napply = \"disabled\"\nreset = \"auto\"\nelevation = \"trustedinstaller\"",
            ),
            (
                "task",
                false,
                "type = \"task\"\npath = '\\X\\'\nname = \"T\"\napply = \"disabled\"\nreset = \"enabled\"\nelevation = \"trustedinstaller\"",
            ),
            (
                "command",
                false,
                "type = \"command\"\napply = \"exit 0\"\nreset = \"exit 0\"\ncheck = \"exit 0\"\nelevation = \"trustedinstaller\"",
            ),
            (
                "file",
                false,
                "type = \"file\"\nfrom = \"a.bmp\"\nto = 'C:\\a.bmp'\nelevation = \"trustedinstaller\"",
            ),
            (
                "appx",
                true,
                "type = \"appx\"\npattern = \"X\"\napply = \"both\"\nelevation = \"trustedinstaller\"",
            ),
        ] {
            let flag = if oneway { "oneway = true\n" } else { "" };
            let text = format!(
                r#"
meta = {{ id = "p", title = "P", description = "p" }}

[[tweak]]
id = "t"
name = "T"
group = "g"
desc = "d"
preset = "manual"
{flag}
[[tweak.action]]
{action}
"#
            );
            let errors = check("01-privacy.toml", &text);
            let text = joined(&errors);
            assert!(
                text.contains("elevation") || text.contains("unknown field"),
                "{name}: {text}"
            );
        }
    }

    #[test]
    fn os_contradiction() {
        let text = REGISTRY_TWEAK
            .replace("preset = \"min\"", "preset = \"min\"\nos = \"10\"")
            .replace("type = \"registry\"", "type = \"registry\"\nos = \"11\"");
        let errors = check("01-privacy.toml", &text);
        assert!(
            joined(&errors).contains("action os contradicts tweak os"),
            "{errors:?}"
        );
    }

    #[test]
    fn file_action_needs_asset() {
        let text = r#"
meta = { id = "personal", title = "Personal", description = "personal" }

[[tweak]]
id = "wallpaper-black"
name = "Wallpaper"
group = "Wallpaper"
desc = "Black wallpaper."
preset = "manual"

[[tweak.action]]
type = "file"
from = "black.bmp"
to = 'C:\Windows\Web\Wallpaper\winforge\black.bmp'
"#;
        let errors = check_with("10-personal.toml", text, &|name| name == "black.bmp");
        assert_eq!(errors, Vec::<String>::new());
        let errors = check_with("10-personal.toml", text, &|_| false);
        assert!(
            joined(&errors).contains("does not exist in assets/"),
            "{errors:?}"
        );
    }

    fn two_tweaks(first_extra: &str, second_extra: &str) -> String {
        return four_tweaks(first_extra, "", second_extra, "");
    }

    fn four_tweaks(
        first_extra: &str,
        first_os: &str,
        second_extra: &str,
        second_os: &str,
    ) -> String {
        let first_gate = if first_os.is_empty() {
            String::new()
        } else {
            format!("os = \"{first_os}\"\n")
        };
        let second_gate = if second_os.is_empty() {
            String::new()
        } else {
            format!("os = \"{second_os}\"\n")
        };
        return format!(
            r#"
meta = {{ id = "shell", title = "Shell", description = "shell" }}

[[tweak]]
id = "taskbar-search-box"
name = "Search box"
group = "Taskbar"
desc = "Hides the search box."
preset = "manual"
{first_extra}

[[tweak.action]]
{first_gate}type = "registry"
path = 'HKCU\Software\Microsoft\Windows\CurrentVersion\Search'
name = "SearchboxTaskbarMode"
regtype = "dword"
apply = 0
reset = 2

[[tweak]]
id = "taskbar-search-icon"
name = "Search icon"
group = "Taskbar"
desc = "Shrinks search to an icon."
preset = "manual"
{second_extra}

[[tweak.action]]
{second_gate}type = "registry"
path = 'HKCU\Software\Microsoft\Windows\CurrentVersion\Search'
name = "SearchboxTaskbarMode"
regtype = "dword"
apply = 1
reset = 2
"#
        );
    }

    #[test]
    fn duplicate_owner_rejected() {
        let errors = check("04-shell.toml", &two_tweaks("", ""));
        assert!(joined(&errors).contains("already owned by"), "{errors:?}");
    }

    #[test]
    fn mutual_conflicts_allow_duplicate_owner() {
        let text = two_tweaks(
            "conflicts = [\"taskbar-search-icon\"]",
            "conflicts = [\"taskbar-search-box\"]",
        );
        assert_eq!(check("04-shell.toml", &text), Vec::<String>::new());
    }

    #[test]
    fn one_sided_conflict_rejected() {
        let errors = check(
            "04-shell.toml",
            &two_tweaks("conflicts = [\"taskbar-search-icon\"]", ""),
        );
        assert!(joined(&errors).contains("not symmetric"), "{errors:?}");
    }

    #[test]
    fn unknown_conflict_rejected() {
        let errors = check(
            "04-shell.toml",
            &two_tweaks("conflicts = [\"nope\"]", "conflicts = [\"nope\"]"),
        );
        assert!(joined(&errors).contains("unknown id"), "{errors:?}");
    }

    #[test]
    fn different_os_may_share_target() {
        let text = four_tweaks("", "10", "", "11");
        assert_eq!(check("04-shell.toml", &text), Vec::<String>::new());
    }

    #[test]
    fn duplicate_ids_rejected() {
        let text = format!(
            "{}{}",
            REGISTRY_TWEAK,
            REGISTRY_TWEAK
                .split("meta = { id = \"privacy\", title = \"Privacy\", description = \"privacy tweaks\" }")
                .nth(1)
                .unwrap()
        );
        let errors = check("01-privacy.toml", &text);
        assert!(joined(&errors).contains("duplicate tweak id"), "{errors:?}");
    }

    #[test]
    fn duplicate_pack_ids_rejected() {
        let first = pack_of(REGISTRY_TWEAK);
        let second = pack_of(&REGISTRY_TWEAK.replace("telemetry", "telemetry-two"));
        let errors = validate(
            &[
                PackFile {
                    name: "01-privacy.toml",
                    pack: &first,
                },
                PackFile {
                    name: "01-privacy-two.toml",
                    pack: &second,
                },
            ],
            &|_| true,
        );
        assert!(joined(&errors).contains("duplicate pack id"), "{errors:?}");
    }

    #[test]
    fn empty_pack_rejected() {
        let text = "meta = { id = \"privacy\", title = \"Privacy\", description = \"none\" }\n";
        let errors = check("01-privacy.toml", text);
        assert!(joined(&errors).contains("pack has no tweaks"), "{errors:?}");
    }

    fn offline_tweak(extra: &str, action: &str, offline: &str) -> String {
        return format!(
            r#"
meta = {{ id = "privacy", title = "Privacy", description = "privacy" }}

[[tweak]]
id = "offline-row"
name = "Offline row"
group = "g"
desc = "d"
preset = "manual"
{extra}

[[tweak.action]]
{action}
{offline}
"#
        );
    }

    #[test]
    fn offline_stage_accepts_registry_service_appx() {
        let text = offline_tweak(
            "stage = \"offline\"",
            "type = \"registry\"\npath = 'HKLM\\SOFTWARE\\Test'\nname = \"A\"\nregtype = \"dword\"\napply = 1\nreset = 0",
            "",
        );
        assert_eq!(check("01-privacy.toml", &text), Vec::<String>::new());
        let text = offline_tweak(
            "stage = \"offline\"",
            "type = \"service\"\nname = \"Svc\"\napply = \"disabled\"\nreset = \"auto\"",
            "",
        );
        assert_eq!(check("01-privacy.toml", &text), Vec::<String>::new());
        let text = offline_tweak(
            "stage = \"offline\"\noneway = true",
            "type = \"appx\"\npattern = \"Microsoft.BingNews\"\napply = \"both\"",
            "",
        );
        assert_eq!(check("03-apps.toml", &text), Vec::<String>::new());
        return;
    }

    #[test]
    fn offline_stage_rejects_powershell_commands() {
        for script in [
            "apply = \"Set-MpPreference -DisableRealtimeMonitoring $true\"\nreset = \"Set-MpPreference -DisableRealtimeMonitoring $false\"\ncheck = \"Get-MpPreference\"",
            "apply = \"Get-MpComputerStatus\"\nreset = \"exit 0\"\ncheck = \"Get-MpComputerStatus\"",
            "apply = \"Get-ScheduledTask -TaskName X\"\nreset = \"exit 0\"\ncheck = \"Get-ScheduledTask -TaskName X\"",
            "apply = \"Register-ScheduledTask -TaskName X\"\nreset = \"exit 0\"\ncheck = \"Get-ScheduledTask -TaskName X\"",
            "apply = \"powershell.exe -NoProfile -Command 'exit 0'\"\nreset = \"exit 0\"\ncheck = \"exit 0\"",
        ] {
            let action = format!("type = \"command\"\n{script}");
            let text = offline_tweak("stage = \"offline\"", &action, "");
            let errors = check("01-privacy.toml", &text);
            assert!(
                joined(&errors).contains("PowerShell-dependent"),
                "{script}: {errors:?}"
            );
        }
        return;
    }

    #[test]
    fn offline_stage_rejects_task_file_and_bad_override() {
        let task = offline_tweak(
            "stage = \"offline\"",
            "type = \"task\"\npath = '\\X\\'\nname = \"T\"\napply = \"disabled\"\nreset = \"enabled\"",
            "",
        );
        assert!(joined(&check("01-privacy.toml", &task)).contains("task"));
        let task_override = offline_tweak(
            "stage = \"offline\"",
            "type = \"task\"\npath = '\\X\\'\nname = \"T\"\napply = \"disabled\"\nreset = \"enabled\"",
            "[[tweak.offline]]\ntype = \"registry\"\npath = 'HKLM\\SOFTWARE\\Test'\nname = \"A\"\nregtype = \"dword\"\napply = 1\nreset = 0",
        );
        assert!(
            joined(&check("01-privacy.toml", &task_override)).contains("task")
        );
        let file = offline_tweak(
            "stage = \"offline\"",
            "type = \"file\"\nfrom = \"a.bmp\"\nto = 'C:\\a.bmp'",
            "",
        );
        assert!(joined(&check("01-privacy.toml", &file)).contains("file"));
        let no_stage = offline_tweak(
            "stage = \"firstboot\"",
            "type = \"registry\"\npath = 'HKLM\\SOFTWARE\\Test'\nname = \"A\"\nregtype = \"dword\"\napply = 1\nreset = 0",
            "[[tweak.offline]]\ntype = \"registry\"\npath = 'HKLM\\SOFTWARE\\Test'\nname = \"B\"\nregtype = \"dword\"\napply = 1\nreset = 0",
        );
        assert!(
            joined(&check("01-privacy.toml", &no_stage))
                .contains("offline actions require stage")
        );
        return;
    }

    #[test]
    fn offline_live_ps_with_offline_override_passes() {
        let text = offline_tweak(
            "stage = \"offline\"",
            "type = \"command\"\napply = \"Set-MpPreference -DisableRealtimeMonitoring $true\"\nreset = \"Set-MpPreference -DisableRealtimeMonitoring $false\"\ncheck = \"Get-MpPreference\"",
            "[[tweak.offline]]\ntype = \"registry\"\npath = 'HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows Defender'\nname = \"DisableAntiSpyware\"\nregtype = \"dword\"\napply = 1\nreset = { delete = true }",
        );
        assert_eq!(check("01-privacy.toml", &text), Vec::<String>::new());
        return;
    }

    #[test]
    fn offline_feature_and_capability_actions() {
        let feature = offline_tweak(
            "stage = \"offline\"",
            "type = \"registry\"\npath = 'HKLM\\SOFTWARE\\Test'\nname = \"A\"\nregtype = \"dword\"\napply = 1\nreset = 0",
            "[[tweak.offline]]\ntype = \"feature\"\nname = \"Microsoft-Windows-Subsystem-Linux\"\napply = \"enable\"\nreset = \"disable\"\nall = true",
        );
        assert!(
            joined(&check("01-privacy.toml", &feature))
                .contains("offline feature enable needs online payloads")
        );
        let capability_add = offline_tweak(
            "stage = \"offline\"\noneway = true",
            "type = \"registry\"\npath = 'HKLM\\SOFTWARE\\Test'\nname = \"A\"\nregtype = \"dword\"\napply = 1",
            "[[tweak.offline]]\ntype = \"capability\"\nname = \"X\"\napply = \"add\"",
        );
        assert!(
            joined(&check("01-privacy.toml", &capability_add))
                .contains("offline capability add needs online payloads")
        );
        let feature_remove = offline_tweak(
            "stage = \"offline\"\noneway = true",
            "type = \"registry\"\npath = 'HKLM\\SOFTWARE\\Test'\nname = \"A\"\nregtype = \"dword\"\napply = 1",
            "[[tweak.offline]]\ntype = \"feature\"\nname = \"Recall\"\napply = \"remove\"",
        );
        assert_eq!(
            check("01-privacy.toml", &feature_remove),
            Vec::<String>::new()
        );
        let capability_oneway = offline_tweak(
            "stage = \"offline\"\noneway = true",
            "type = \"registry\"\npath = 'HKLM\\SOFTWARE\\Test'\nname = \"A\"\nregtype = \"dword\"\napply = 1",
            "[[tweak.offline]]\ntype = \"capability\"\nname = \"Browser.InternetExplorer~~~~0.0.11.0\"\napply = \"remove\"",
        );
        assert_eq!(
            check("01-privacy.toml", &capability_oneway),
            Vec::<String>::new()
        );
        let missing_reset = offline_tweak(
            "stage = \"offline\"",
            "type = \"registry\"\npath = 'HKLM\\SOFTWARE\\Test'\nname = \"A\"\nregtype = \"dword\"\napply = 1\nreset = 0",
            "[[tweak.offline]]\ntype = \"feature\"\nname = \"X\"\napply = \"enable\"",
        );
        assert!(
            joined(&check("01-privacy.toml", &missing_reset))
                .contains("feature action needs reset")
        );
        let reset_on_oneway = offline_tweak(
            "stage = \"offline\"\noneway = true",
            "type = \"registry\"\npath = 'HKLM\\SOFTWARE\\Test'\nname = \"A\"\nregtype = \"dword\"\napply = 1",
            "[[tweak.offline]]\ntype = \"capability\"\nname = \"X\"\napply = \"remove\"\nreset = \"add\"",
        );
        assert!(
            joined(&check("01-privacy.toml", &reset_on_oneway))
                .contains("must not have reset")
        );
        return;
    }

    #[test]
    fn offline_reg_dism_command_rules() {
        let good = offline_tweak(
            "stage = \"offline\"",
            "type = \"command\"\napply = \"Set-MpPreference -DisableRealtimeMonitoring $true\"\nreset = \"Set-MpPreference -DisableRealtimeMonitoring $false\"\ncheck = \"Get-MpPreference\"",
            "[[tweak.offline]]\ntype = \"command\"\napply = \"reg add HKLM\\\\SOFTWARE\\\\Test /v X /t REG_DWORD /d 1 /f\"\nreset = \"reg delete HKLM\\\\SOFTWARE\\\\Test /v X /f\"\ncheck = \"reg query HKLM\\\\SOFTWARE\\\\Test /v X\"\noffline_safe = true",
        );
        assert_eq!(check("01-privacy.toml", &good), Vec::<String>::new());
        let dism = offline_tweak(
            "stage = \"offline\"\noneway = true",
            "type = \"command\"\napply = \"exit 0\"\ncheck = \"exit 0\"",
            "[[tweak.offline]]\ntype = \"command\"\napply = \"dism.exe /Disable-Feature /FeatureName:X /Remove /NoRestart\"\ncheck = \"dism.exe /Get-FeatureInfo /FeatureName:X\"\noffline_safe = true",
        );
        assert_eq!(check("01-privacy.toml", &dism), Vec::<String>::new());
        let dism_enable = offline_tweak(
            "stage = \"offline\"\noneway = true",
            "type = \"command\"\napply = \"exit 0\"\ncheck = \"exit 0\"",
            "[[tweak.offline]]\ntype = \"command\"\napply = \"dism.exe /Enable-Feature /FeatureName:X /All /NoRestart\"\ncheck = \"dism.exe /Get-FeatureInfo /FeatureName:X\"\noffline_safe = true",
        );
        assert!(
            joined(&check("01-privacy.toml", &dism_enable))
                .contains("installs online content")
        );
        let unmarked = offline_tweak(
            "stage = \"offline\"",
            "type = \"registry\"\npath = 'HKLM\\SOFTWARE\\Test'\nname = \"A\"\nregtype = \"dword\"\napply = 1\nreset = 0",
            "[[tweak.offline]]\ntype = \"command\"\napply = \"reg add HKLM\\\\SOFTWARE\\\\Test /v X /t REG_DWORD /d 1 /f\"\nreset = \"reg delete HKLM\\\\SOFTWARE\\\\Test /v X /f\"\ncheck = \"reg query HKLM\\\\SOFTWARE\\\\Test /v X\"",
        );
        assert!(
            joined(&check("01-privacy.toml", &unmarked))
                .contains("offline_safe = true")
        );
        let ps_in_offline = offline_tweak(
            "stage = \"offline\"",
            "type = \"registry\"\npath = 'HKLM\\SOFTWARE\\Test'\nname = \"A\"\nregtype = \"dword\"\napply = 1\nreset = 0",
            "[[tweak.offline]]\ntype = \"command\"\napply = \"powershell.exe -Command exit 0\"\nreset = \"exit 0\"\ncheck = \"exit 0\"\noffline_safe = true",
        );
        assert!(
            joined(&check("01-privacy.toml", &ps_in_offline))
                .contains("reg or dism invocation")
        );
        let not_offline = offline_tweak(
            "stage = \"offline\"",
            "type = \"registry\"\npath = 'HKLM\\SOFTWARE\\Test'\nname = \"A\"\nregtype = \"dword\"\napply = 1\nreset = 0",
            "[[tweak.offline]]\ntype = \"command\"\napply = \"cmd.exe /c echo hi\"\nreset = \"exit 0\"\ncheck = \"exit 0\"\noffline_safe = true",
        );
        assert!(
            joined(&check("01-privacy.toml", &not_offline))
                .contains("reg or dism invocation")
        );
        return;
    }
}

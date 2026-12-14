use std::collections::HashMap;

use crate::schema::{Action, Build, Os, Pack, RegType, RegistryValue, Tweak, Value};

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
        for action in &tweak.action {
            let Some(key) = owner_key(action) else {
                continue;
            };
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

fn owner_key(action: &Action) -> Option<String> {
    let (key, os) = match action {
        Action::Registry(act) => (
            format!("reg:{}\\{}", act.path, act.name).to_lowercase(),
            act.os,
        ),
        Action::Service(act) => (format!("svc:{}", act.name).to_lowercase(), act.os),
        Action::Task(act) => (
            format!("task:{}{}", act.path, act.name).to_lowercase(),
            act.os,
        ),
        _ => return None,
    };
    let os = match os {
        Some(Os::Win10) => "10",
        Some(Os::Win11) => "11",
        None => "*",
    };
    return Some(format!("{key}|{os}"));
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
}

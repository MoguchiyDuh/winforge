use std::collections::BTreeSet;

use crate::action::Which;
use crate::deploy::backend::DeployBackend;
use crate::deploy::driver::DriverOptions;
use crate::deploy::run::{Run, RunLog};
use crate::deploy::extras::{FVE_PIN_POLICY, FVE_POLICY_PATH};
use crate::offline::{self, CommandSpec, OfflineHive, OfflineImage, Tool};
use crate::schema::{
    Action, AppxAction, Build, CapabilityOp, FeatureOp, Needs, OfflineAction, Os, Pack, RegType,
    RegistryAction, RegistryValue, ServiceAction, Stage, Tweak, Value,
};
use crate::sys;

#[derive(Debug, Clone, Default)]
pub(super) struct StagedTweaks {
    pub(super) offline: Vec<Tweak>,
    pub(super) logon: Vec<String>,
    pub(super) reboot: bool,
}

pub(crate) fn resolve_tweak_selection(
    packs: &[Pack],
    selection: &crate::deploy::config::TweakSelection,
) -> Result<Vec<String>, String> {
    let mut wanted: BTreeSet<String> = BTreeSet::new();
    for pack_id in &selection.packs {
        let pack = packs
            .iter()
            .find(|pack| &pack.meta.id == pack_id)
            .ok_or_else(|| format!("Unknown category '{pack_id}' in config tweaks.packs."))?;
        for tweak in &pack.tweak {
            wanted.insert(tweak.id.clone());
        }
    }
    for id in &selection.ids {
        let known = packs
            .iter()
            .flat_map(|pack| pack.tweak.iter())
            .any(|tweak| &tweak.id == id);
        if !known {
            return Err(format!("Unknown tweak '{id}' in config tweaks.ids."));
        }
        wanted.insert(id.clone());
    }
    let mut ordered: Vec<String> = Vec::new();
    for tweak in packs.iter().flat_map(|pack| pack.tweak.iter()) {
        if wanted.remove(&tweak.id) {
            ordered.push(tweak.id.clone());
        }
    }
    let mut selected = crate::select::Selection::new();
    for id in &ordered {
        selected.select_tweak(id, true);
    }
    if let Some((first, second)) = crate::select::selected_conflicts(packs, &selected).first() {
        return Err(format!(
            "'{first}' and '{second}' conflict. Select only one of them."
        ));
    }
    return Ok(ordered);
}

pub(super) fn route_tweaks(
    packs: &[Pack],
    ids: &[String],
    os: Option<Os>,
    build: Option<Build>,
) -> Result<StagedTweaks, String> {
    let mut staged = StagedTweaks::default();
    for id in ids {
        let tweak = packs
            .iter()
            .flat_map(|pack| pack.tweak.iter())
            .find(|tweak| &tweak.id == id);
        let Some(tweak) = tweak else {
            return Err(format!("Unknown tweak '{id}'."));
        };
        if !tweak.applies(os, build) {
            continue;
        }
        let mut complete = false;
        if tweak.stage == Some(Stage::Offline) {
            let mut filtered = tweak.clone();
            let had_offline = !filtered.offline.is_empty();
            filtered.action.retain(|action| action.applies(os, build));
            filtered.offline.retain(|action| action.applies(os, build));
            if had_offline && filtered.offline.is_empty() {
                continue;
            }
            if filtered.offline.iter().any(|action| action.requires_online()) {
                if filtered.action.is_empty() {
                    return Err(format!(
                        "Tweak '{id}' needs internet access during Windows setup and has no action winforge can run before Windows starts."
                    ));
                }
            } else {
                complete = strip_user_classes(&mut filtered);
                if !filtered.offline.is_empty() || !filtered.action.is_empty() {
                    staged.offline.push(filtered);
                }
            }
        }
        if !complete && matches!(tweak.needs, Some(Needs::Reboot | Needs::Logoff)) {
            staged.reboot = true;
        }
        staged.logon.push(id.clone());
    }
    return Ok(staged);
}

fn user_classes_path(path: &str) -> bool {
    let lowered = path.to_ascii_lowercase();
    return lowered == r"hkcu\software\classes" || lowered.starts_with(r"hkcu\software\classes\");
}

fn strip_user_classes(tweak: &mut Tweak) -> bool {
    if !tweak.offline.is_empty() {
        let before = tweak.offline.len();
        tweak.offline.retain(|action| {
            !matches!(action, OfflineAction::Registry(act) if user_classes_path(&act.path))
        });
        return tweak.offline.len() == before;
    }
    let before = tweak.action.len();
    tweak.action.retain(|action| {
        !matches!(action, Action::Registry(act) if user_classes_path(&act.path))
    });
    let stripped = tweak.action.len() != before;
    let offline_only = tweak.action.iter().all(|action| {
        matches!(action, Action::Registry(_) | Action::Service(_) | Action::Appx(_))
    });
    return !stripped && offline_only;
}

pub(super) fn journal_seed_tweaks(offline_tweaks: &[Tweak]) -> Vec<Tweak> {
    let mut seeds = Vec::with_capacity(offline_tweaks.len());
    for tweak in offline_tweaks {
        let mut copy = tweak.clone();
        if !tweak.offline.is_empty() {
            let mut actions = Vec::new();
            for action in &tweak.offline {
                match action {
                    OfflineAction::Registry(act) => actions.push(Action::Registry(act.clone())),
                    OfflineAction::Service(act) => actions.push(Action::Service(act.clone())),
                    OfflineAction::Appx(_)
                    | OfflineAction::Feature(_)
                    | OfflineAction::Capability(_)
                    | OfflineAction::Command(_) => {}
                }
            }
            copy.action = actions;
        }
        seeds.push(copy);
    }
    return seeds;
}

enum OfflineRef<'a> {
    Registry(&'a RegistryAction),
    Service(&'a ServiceAction),
    Appx(&'a AppxAction),
    Feature(&'a crate::schema::FeatureAction),
    Capability(&'a crate::schema::CapabilityAction),
    Command(&'a crate::schema::OfflineCommandAction),
}

enum OfflineBatch<'a> {
    Registry(Vec<(usize, &'a RegistryAction)>),
    Service(Vec<(usize, &'a ServiceAction)>),
    Appx(Vec<(usize, &'a AppxAction)>),
    Feature(usize, &'a crate::schema::FeatureAction),
    Capability(usize, &'a crate::schema::CapabilityAction),
    Command(usize, &'a crate::schema::OfflineCommandAction),
}

fn effective_offline_actions<'a>(tweak: &'a Tweak) -> Vec<OfflineRef<'a>> {
    let mut actions = Vec::new();
    if !tweak.offline.is_empty() {
        for action in &tweak.offline {
            match action {
                OfflineAction::Registry(act) => actions.push(OfflineRef::Registry(act)),
                OfflineAction::Service(act) => actions.push(OfflineRef::Service(act)),
                OfflineAction::Appx(act) => actions.push(OfflineRef::Appx(act)),
                OfflineAction::Feature(act) => actions.push(OfflineRef::Feature(act)),
                OfflineAction::Capability(act) => actions.push(OfflineRef::Capability(act)),
                OfflineAction::Command(act) => actions.push(OfflineRef::Command(act)),
            }
        }
        return actions;
    }
    for action in &tweak.action {
        match action {
            Action::Registry(act) => actions.push(OfflineRef::Registry(act)),
            Action::Service(act) => actions.push(OfflineRef::Service(act)),
            Action::Appx(act) => actions.push(OfflineRef::Appx(act)),
            Action::Task(_) | Action::File(_) | Action::Command(_) => {}
        }
    }
    return actions;
}

fn plan_offline_batches<'a>(tweaks: &'a [Tweak]) -> Vec<OfflineBatch<'a>> {
    let mut batches: Vec<OfflineBatch<'a>> = Vec::new();
    for (index, tweak) in tweaks.iter().enumerate() {
        for action in effective_offline_actions(tweak) {
            match action {
                OfflineRef::Registry(act) => {
                    let mut merged = false;
                    if let Some(OfflineBatch::Registry(items)) = batches.last_mut() {
                        items.push((index, act));
                        merged = true;
                    }
                    if !merged {
                        batches.push(OfflineBatch::Registry(vec![(index, act)]));
                    }
                }
                OfflineRef::Service(act) => {
                    let mut merged = false;
                    if let Some(OfflineBatch::Service(items)) = batches.last_mut() {
                        items.push((index, act));
                        merged = true;
                    }
                    if !merged {
                        batches.push(OfflineBatch::Service(vec![(index, act)]));
                    }
                }
                OfflineRef::Appx(act) => {
                    let mut merged = false;
                    if let Some(OfflineBatch::Appx(items)) = batches.last_mut() {
                        items.push((index, act));
                        merged = true;
                    }
                    if !merged {
                        batches.push(OfflineBatch::Appx(vec![(index, act)]));
                    }
                }
                OfflineRef::Feature(act) => batches.push(OfflineBatch::Feature(index, act)),
                OfflineRef::Capability(act) => {
                    batches.push(OfflineBatch::Capability(index, act))
                }
                OfflineRef::Command(act) => batches.push(OfflineBatch::Command(index, act)),
            }
        }
    }
    return batches;
}

fn announce_offline_tweak(
    index: usize,
    tweaks: &[Tweak],
    announced: &mut [bool],
    run: &mut Run,
) {
    if announced[index] {
        return;
    }
    announced[index] = true;
    run.note(&format!(
        "Applying tweak {}/{}: {}",
        index + 1,
        tweaks.len(),
        tweaks[index].id
    ));
    run.log.info(format!("  tweak {}", tweaks[index].id));
    return;
}

pub(super) fn execute_offline_batches(
    image: &OfflineImage,
    tweaks: &[Tweak],
    run: &mut Run,
) -> Result<(), String> {
    let batches = plan_offline_batches(tweaks);
    let mut announced = vec![false; tweaks.len()];
    for batch in batches {
        match batch {
            OfflineBatch::Registry(items) => {
                for (index, _) in &items {
                    announce_offline_tweak(*index, tweaks, &mut announced, run);
                }
                let actions: Vec<&RegistryAction> =
                    items.iter().map(|(_, act)| *act).collect();
                apply_registry_batch(image, &actions, &mut *run.backend, &mut run.log)?;
            }
            OfflineBatch::Service(items) => {
                for (index, _) in &items {
                    announce_offline_tweak(*index, tweaks, &mut announced, run);
                }
                let actions: Vec<&ServiceAction> = items.iter().map(|(_, act)| *act).collect();
                apply_service_batch(image, &actions, &mut *run.backend, &mut run.log)?;
            }
            OfflineBatch::Appx(items) => {
                for (index, _) in &items {
                    announce_offline_tweak(*index, tweaks, &mut announced, run);
                }
                let actions: Vec<&AppxAction> = items.iter().map(|(_, act)| *act).collect();
                apply_appx_batch(image, &actions, &mut *run.backend, &mut run.log)?;
            }
            OfflineBatch::Feature(index, act) => {
                announce_offline_tweak(index, tweaks, &mut announced, run);
                if act.apply == FeatureOp::Enable {
                    return Err(String::from(
                        "This Windows feature can only be turned on after Windows starts, because it needs internet access.",
                    ));
                }
                let command = offline::feature_command(image, &act.name, act.apply)?;
                run.log.command(&command);
                run.backend.apply_feature(image, &act.name, act.apply)?;
            }
            OfflineBatch::Capability(index, act) => {
                announce_offline_tweak(index, tweaks, &mut announced, run);
                if act.apply == CapabilityOp::Add {
                    return Err(String::from(
                        "This Windows capability can only be added after Windows starts, because it needs internet access.",
                    ));
                }
                let command = offline::capability_command(image, &act.name, act.apply)?;
                run.log.command(&command);
                run.backend.apply_capability(image, &act.name, act.apply)?;
            }
            OfflineBatch::Command(index, act) => {
                announce_offline_tweak(index, tweaks, &mut announced, run);
                if crate::schema::offline_command_requires_online(&act.apply) {
                    return Err(String::from(
                        "This tweak installs online content, so it can only run after Windows starts.",
                    ));
                }
                for line in act.apply.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let spec = parse_offline_command(trimmed)?;
                    run.log.command(&spec);
                    run.backend.run_offline_command(image, &spec)?;
                }
            }
        }
    }
    return Ok(());
}

fn apply_registry_batch(
    image: &OfflineImage,
    actions: &[&RegistryAction],
    backend: &mut dyn DeployBackend,
    log: &mut RunLog,
) -> Result<(), String> {
    if actions.is_empty() {
        return Ok(());
    }
    let mut hives: BTreeSet<OfflineHive> = BTreeSet::new();
    let mut commands: Vec<CommandSpec> = Vec::new();
    for act in actions {
        let mapped = offline::map_offline_path(&act.path)?;
        hives.insert(mapped.hive);
        commands.extend(offline::registry_commands(act, Which::Apply)?);
    }
    for hive in &hives {
        log.command(&offline::load_hive_command(image, *hive));
    }
    for command in &commands {
        log.command(command);
    }
    for hive in hives.iter().rev() {
        log.command(&offline::unload_hive_command(*hive));
    }
    backend.apply_registry(image, actions)?;
    return Ok(());
}

fn apply_service_batch(
    image: &OfflineImage,
    actions: &[&ServiceAction],
    backend: &mut dyn DeployBackend,
    log: &mut RunLog,
) -> Result<(), String> {
    if actions.is_empty() {
        return Ok(());
    }
    let mut commands: Vec<CommandSpec> = Vec::new();
    for act in actions {
        commands.extend(offline::service_commands(act, Which::Apply)?);
    }
    if commands.is_empty() {
        return Ok(());
    }
    log.command(&offline::load_hive_command(image, OfflineHive::System));
    for command in &commands {
        log.command(command);
    }
    log.command(&offline::unload_hive_command(OfflineHive::System));
    backend.apply_services(image, actions)?;
    return Ok(());
}

fn apply_appx_batch(
    image: &OfflineImage,
    actions: &[&AppxAction],
    backend: &mut dyn DeployBackend,
    log: &mut RunLog,
) -> Result<(), String> {
    if actions.is_empty() {
        return Ok(());
    }
    log.command(&offline::get_provisioned_appx_command(image));
    let executed = backend.apply_appx(image, actions)?;
    if executed.is_empty() {
        log.info(String::from("  No matching installed app packages."));
    }
    for command in executed {
        log.command_text(&command);
    }
    return Ok(());
}

fn apply_u32_registry_values(
    image: &OfflineImage,
    path: &str,
    values: &[(&str, u32)],
    backend: &mut dyn DeployBackend,
    log: &mut RunLog,
) -> Result<(), String> {
    let actions = values
        .iter()
        .map(|(name, value)| RegistryAction {
            os: None,
            build: None,
            path: path.to_owned(),
            name: (*name).to_owned(),
            regtype: RegType::Dword,
            apply: Value::Val(RegistryValue::U32(*value)),
            reset: None,
            elevation: None,
        })
        .collect::<Vec<RegistryAction>>();
    let refs = actions.iter().collect::<Vec<&RegistryAction>>();
    apply_registry_batch(image, &refs, backend, log)?;
    return Ok(());
}

pub(super) fn bitlocker_pin_enabled(options: &DriverOptions) -> bool {
    return options
        .bitlocker_pin
        .as_deref()
        .map(str::trim)
        .is_some_and(|pin| !pin.is_empty());
}

pub(super) fn apply_fve_pin_policy(
    image: &OfflineImage,
    backend: &mut dyn DeployBackend,
    log: &mut RunLog,
) -> Result<(), String> {
    return apply_u32_registry_values(image, FVE_POLICY_PATH, &FVE_PIN_POLICY, backend, log);
}

fn parse_offline_command(line: &str) -> Result<CommandSpec, String> {
    let tokens = sys::split_args(line);
    let Some(first) = tokens.first() else {
        return Err(String::from("The offline command is empty."));
    };
    let tool = match first.trim_matches('"').to_ascii_lowercase().as_str() {
        "reg" | "reg.exe" => Tool::Reg,
        "dism" | "dism.exe" => Tool::Dism,
        other => return Err(format!("Unsupported offline command tool '{other}'. Use reg or dism.")),
    };
    return Ok(CommandSpec::new(tool, tokens[1..].to_vec()));
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACK: &str = r#"
meta = { id = "test", title = "Test", description = "test" }

[[tweak]]
id = "off-reg"
name = "Offline reg"
group = "g"
desc = "d"
preset = "min"
stage = "offline"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Old"
regtype = "dword"
apply = 1
reset = 0

[[tweak.offline]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "New"
regtype = "dword"
apply = 2
reset = 1

[[tweak]]
id = "off-svc"
name = "Offline service"
group = "g"
desc = "d"
preset = "min"
stage = "offline"

[[tweak.action]]
type = "service"
name = "WinDefend"
apply = "disabled"
reset = "auto"

[[tweak]]
id = "off-feature"
name = "Offline feature"
group = "g"
desc = "d"
preset = "min"
stage = "offline"
oneway = true

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "FeatureHolder"
regtype = "dword"
apply = 1

[[tweak.offline]]
type = "feature"
name = "Microsoft-Windows-Subsystem-Linux"
apply = "remove"

[[tweak.offline]]
type = "capability"
name = "OpenSSH.Server~~~~0.0.1.0"
apply = "remove"

[[tweak]]
id = "boot-one"
name = "Firstboot"
group = "g"
desc = "d"
preset = "min"
stage = "firstboot"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Boot"
regtype = "dword"
apply = 1

[[tweak]]
id = "user-one"
name = "User"
group = "g"
desc = "d"
preset = "min"
stage = "user"

[[tweak.action]]
type = "registry"
path = 'HKCU\SOFTWARE\Test'
name = "User"
regtype = "dword"
apply = 1
"#;

    fn packs() -> Vec<Pack> {
        return vec![toml::from_str::<Pack>(PACK).expect("test pack parses")];
    }

    #[test]
    fn routing_applies_offline_in_winpe_and_everything_at_logon() {
        let ids = vec![
            String::from("user-one"),
            String::from("off-reg"),
            String::from("boot-one"),
            String::from("off-svc"),
        ];
        let staged = route_tweaks(&packs(), &ids, None, None).unwrap();
        let offline_ids = staged
            .offline
            .iter()
            .map(|tweak| tweak.id.clone())
            .collect::<Vec<String>>();
        assert_eq!(offline_ids, vec!["off-reg", "off-svc"]);
        assert_eq!(staged.logon, vec!["user-one", "off-reg", "boot-one", "off-svc"]);
        let missing = route_tweaks(&packs(), &[String::from("nope")], None, None).unwrap_err();
        assert!(missing.contains("nope"), "{missing}");
        return;
    }

    #[test]
    fn route_tweaks_defers_online_offline_actions_to_firstboot() {
        let pack = toml::from_str::<Pack>(
            r#"
meta = { id = "test", title = "Test", description = "test" }

[[tweak]]
id = "online-cap"
name = "Online capability"
group = "g"
desc = "d"
preset = "manual"
stage = "offline"

[[tweak.action]]
type = "command"
apply = "Add-WindowsCapability -Online -Name X"
check = "Get-WindowsCapability -Online -Name X"

[[tweak.offline]]
type = "capability"
name = "X"
apply = "add"
reset = "remove"

[[tweak]]
id = "online-only"
name = "Online only"
group = "g"
desc = "d"
preset = "manual"
stage = "offline"

[[tweak.offline]]
type = "feature"
name = "VirtualMachinePlatform"
apply = "enable"
reset = "disable"
"#,
        )
        .unwrap();
        let staged = route_tweaks(
            &[pack],
            &[String::from("online-cap"), String::from("online-only")],
            None,
            None,
        )
        .unwrap_err();
        assert!(staged.contains("needs internet access"), "{staged}");
        let pack = toml::from_str::<Pack>(
            r#"
meta = { id = "test", title = "Test", description = "test" }

[[tweak]]
id = "online-cap"
name = "Online capability"
group = "g"
desc = "d"
preset = "manual"
stage = "offline"

[[tweak.action]]
type = "command"
apply = "Add-WindowsCapability -Online -Name X"
check = "Get-WindowsCapability -Online -Name X"

[[tweak.offline]]
type = "capability"
name = "X"
apply = "add"
reset = "remove"
"#,
        )
        .unwrap();
        let staged = route_tweaks(&[pack], &[String::from("online-cap")], None, None).unwrap();
        assert!(staged.offline.is_empty());
        assert_eq!(staged.logon, vec!["online-cap"]);
        return;
    }

    #[test]
    fn resolve_tweak_selection_expands_packs_and_ids_in_catalog_order() {
        use crate::deploy::config::TweakSelection;
        let selection = TweakSelection {
            packs: vec![String::from("test")],
            ids: Vec::new(),
        };
        let ids = resolve_tweak_selection(&packs(), &selection).unwrap();
        assert_eq!(
            ids,
            vec!["off-reg", "off-svc", "off-feature", "boot-one", "user-one"]
        );
        let explicit = TweakSelection {
            packs: Vec::new(),
            ids: vec![String::from("user-one"), String::from("off-reg")],
        };
        let ids = resolve_tweak_selection(&packs(), &explicit).unwrap();
        assert_eq!(ids, vec!["off-reg", "user-one"]);
        let merged = TweakSelection {
            packs: vec![String::from("test")],
            ids: vec![String::from("off-reg")],
        };
        let ids = resolve_tweak_selection(&packs(), &merged).unwrap();
        assert_eq!(ids.iter().filter(|id| *id == "off-reg").count(), 1);
        let bad_pack = TweakSelection {
            packs: vec![String::from("ghost")],
            ids: Vec::new(),
        };
        assert!(
            resolve_tweak_selection(&packs(), &bad_pack)
                .unwrap_err()
                .contains("ghost")
        );
        let bad_id = TweakSelection {
            packs: Vec::new(),
            ids: vec![String::from("nope")],
        };
        assert!(
            resolve_tweak_selection(&packs(), &bad_id)
                .unwrap_err()
                .contains("nope")
        );
        return;
    }

    #[test]
    fn resolve_tweak_selection_rejects_conflicting_tweaks() {
        let pack = toml::from_str::<Pack>(
            r#"
meta = { id = "test", title = "Test", description = "test" }

[[tweak]]
id = "first"
name = "First"
group = "g"
desc = "d"
preset = "manual"
conflicts = ["second"]

[[tweak]]
id = "second"
name = "Second"
group = "g"
desc = "d"
preset = "manual"
conflicts = ["first"]
"#,
        )
        .unwrap();
        let packs = vec![pack];
        let selection = crate::deploy::config::TweakSelection {
            packs: Vec::new(),
            ids: vec![String::from("first"), String::from("second")],
        };
        let err = resolve_tweak_selection(&packs, &selection).unwrap_err();
        assert!(err.contains("conflict"), "{err}");
        let single = crate::deploy::config::TweakSelection {
            packs: Vec::new(),
            ids: vec![String::from("first")],
        };
        assert_eq!(
            resolve_tweak_selection(&packs, &single).unwrap(),
            vec![String::from("first")]
        );
        return;
    }

    #[test]
    fn untagged_tweak_routes_to_user_stage() {
        let pack = toml::from_str::<Pack>(
            r#"
meta = { id = "test", title = "Test", description = "test" }

[[tweak]]
id = "plain"
name = "Plain"
group = "g"
desc = "d"
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "A"
regtype = "dword"
apply = 1
"#,
        )
        .unwrap();
        let staged = route_tweaks(&[pack], &[String::from("plain")], None, None).unwrap();
        assert!(staged.offline.is_empty());
        assert_eq!(staged.logon, vec!["plain"]);
        return;
    }
}

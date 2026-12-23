use serde::{Deserialize, Deserializer, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pack {
    pub meta: PackMeta,
    #[serde(default)]
    pub tweak: Vec<Tweak>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackMeta {
    pub id: String,
    pub title: String,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Build {
    pub number: u32,
    pub ubr: u32,
}

impl Build {
    pub fn parse(raw: &str) -> Option<Build> {
        let (number, ubr) = match raw.split_once('.') {
            Some((number, ubr)) => (number, ubr),
            None => (raw, "0"),
        };
        if number.len() != 5 || !number.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        if ubr.is_empty() || !ubr.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let number = number.parse::<u32>().ok()?;
        let ubr = ubr.parse::<u32>().ok()?;
        return Some(Build { number, ubr });
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tweak {
    pub id: String,
    pub name: String,
    pub group: String,
    pub desc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<Needs>,
    pub preset: Preset,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<Stage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    #[serde(
        default,
        deserialize_with = "de_build",
        skip_serializing_if = "Option::is_none"
    )]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oneway: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub danger: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(default)]
    pub action: Vec<Action>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offline: Vec<OfflineAction>,
}

impl Tweak {
    pub fn oneway(&self) -> bool {
        return self.oneway.unwrap_or(false);
    }

    pub fn min_build(&self) -> Option<Build> {
        return self.build.as_deref().and_then(Build::parse);
    }

    pub fn applies(&self, os: Option<Os>, build: Option<Build>) -> bool {
        if !os_matches(self.os, os) {
            return false;
        }
        return build_matches(self.min_build(), build);
    }

    pub fn needs_admin(&self, os: Option<Os>, build: Option<Build>) -> bool {
        if !self.applies(os, build) {
            return false;
        }
        return self
            .action
            .iter()
            .filter(|action| action.applies(os, build))
            .any(Action::needs_admin);
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum RawBuild {
    Text(String),
    Int(i64),
    Float(f64),
}

fn de_build<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    let raw = Option::<RawBuild>::deserialize(deserializer)?;
    return Ok(raw.map(|value| match value {
        RawBuild::Text(text) => text,
        RawBuild::Int(number) => number.to_string(),
        RawBuild::Float(number) => format!("{number}"),
    }));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Needs {
    Reboot,
    Logoff,
    Explorer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    Min,
    Std,
    Max,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Offline,
    Firstboot,
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Os {
    #[serde(rename = "10")]
    Win10,
    #[serde(rename = "11")]
    Win11,
}

impl Os {
    pub fn from_build(build: u32) -> Os {
        if build >= 22000 {
            return Os::Win11;
        }
        return Os::Win10;
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Action {
    Registry(RegistryAction),
    Service(ServiceAction),
    Task(TaskAction),
    Appx(AppxAction),
    File(FileAction),
    Command(CommandAction),
}

impl Action {
    pub fn os(&self) -> Option<Os> {
        return match self {
            Action::Registry(act) => act.os,
            Action::Service(act) => act.os,
            Action::Task(act) => act.os,
            Action::Appx(act) => act.os,
            Action::File(act) => act.os,
            Action::Command(act) => act.os,
        };
    }

    pub fn build(&self) -> Option<Build> {
        let raw = match self {
            Action::Registry(act) => act.build.as_deref(),
            Action::Service(act) => act.build.as_deref(),
            Action::Task(act) => act.build.as_deref(),
            Action::Appx(act) => act.build.as_deref(),
            Action::File(act) => act.build.as_deref(),
            Action::Command(act) => act.build.as_deref(),
        };
        return raw.and_then(Build::parse);
    }

    pub fn applies(&self, os: Option<Os>, build: Option<Build>) -> bool {
        if !os_matches(self.os(), os) {
            return false;
        }
        return build_matches(self.build(), build);
    }

    pub fn elevation(&self) -> Option<Elevation> {
        return match self {
            Action::Registry(act) => act.elevation,
            _ => None,
        };
    }

    pub fn needs_admin(&self) -> bool {
        return match self {
            Action::Registry(act) => registry_needs_admin(act),
            Action::Service(_) | Action::Task(_) | Action::Appx(_) | Action::Command(_) => true,
            Action::File(act) => file_needs_admin(&act.to),
        };
    }
}

fn registry_needs_admin(act: &RegistryAction) -> bool {
    if act.elevation.is_some() {
        return true;
    }
    let path = act.path.to_ascii_lowercase();
    if !path.starts_with("hkcu\\") {
        return true;
    }
    return path.starts_with("hkcu\\software\\policies\\");
}

fn file_needs_admin(to: &str) -> bool {
    let path = to.to_ascii_lowercase();
    return !["%userprofile%", "%appdata%", "%localappdata%", "%temp%"]
        .iter()
        .any(|prefix| path.starts_with(prefix));
}

pub fn os_matches(want: Option<Os>, current: Option<Os>) -> bool {
    let Some(current) = current else {
        return true;
    };
    return want.is_none_or(|os| os == current);
}

pub fn build_matches(want: Option<Build>, current: Option<Build>) -> bool {
    let (Some(want), Some(current)) = (want, current) else {
        return true;
    };
    return current >= want;
}

impl Pack {
    pub fn for_target(mut self, os: Option<Os>, build: Option<Build>) -> Option<Pack> {
        self.tweak.retain_mut(|tweak| {
            if !tweak.applies(os, build) {
                return false;
            }
            tweak.action.retain(|action| action.applies(os, build));
            return !tweak.action.is_empty();
        });
        if self.tweak.is_empty() {
            return None;
        }
        return Some(self);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteWord {
    pub delete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Delete(DeleteWord),
    Val(RegistryValue),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Elevation {
    TrustedInstaller,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RegType {
    Dword,
    Qword,
    Sz,
    ExpandSz,
    MultiSz,
    Binary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryAction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    #[serde(
        default,
        deserialize_with = "de_build",
        skip_serializing_if = "Option::is_none"
    )]
    pub build: Option<String>,
    pub path: String,
    pub name: String,
    pub regtype: RegType,
    pub apply: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elevation: Option<Elevation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceStart {
    Auto,
    Delayed,
    Manual,
    Disabled,
    Boot,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceAction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    #[serde(
        default,
        deserialize_with = "de_build",
        skip_serializing_if = "Option::is_none"
    )]
    pub build: Option<String>,
    pub name: String,
    pub apply: ServiceStart,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<ServiceStart>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskState {
    Enabled,
    Disabled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskAction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    #[serde(
        default,
        deserialize_with = "de_build",
        skip_serializing_if = "Option::is_none"
    )]
    pub build: Option<String>,
    pub path: String,
    pub name: String,
    pub apply: TaskState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<TaskState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppxMode {
    Remove,
    Deprovision,
    Both,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppxAction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    #[serde(
        default,
        deserialize_with = "de_build",
        skip_serializing_if = "Option::is_none"
    )]
    pub build: Option<String>,
    pub pattern: String,
    pub apply: AppxMode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileAction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    #[serde(
        default,
        deserialize_with = "de_build",
        skip_serializing_if = "Option::is_none"
    )]
    pub build: Option<String>,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandAction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    #[serde(
        default,
        deserialize_with = "de_build",
        skip_serializing_if = "Option::is_none"
    )]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<RequiredApp>,
    pub apply: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<String>,
    pub check: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequiredApp {
    pub id: String,
    pub file: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FeatureOp {
    Enable,
    Disable,
    Remove,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeatureAction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    #[serde(
        default,
        deserialize_with = "de_build",
        skip_serializing_if = "Option::is_none"
    )]
    pub build: Option<String>,
    pub name: String,
    pub apply: FeatureOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<FeatureOp>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CapabilityOp {
    Add,
    Remove,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityAction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    #[serde(
        default,
        deserialize_with = "de_build",
        skip_serializing_if = "Option::is_none"
    )]
    pub build: Option<String>,
    pub name: String,
    pub apply: CapabilityOp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<CapabilityOp>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfflineCommandAction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    #[serde(
        default,
        deserialize_with = "de_build",
        skip_serializing_if = "Option::is_none"
    )]
    pub build: Option<String>,
    pub apply: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<String>,
    pub check: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub offline_safe: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum OfflineAction {
    Registry(RegistryAction),
    Service(ServiceAction),
    Appx(AppxAction),
    Feature(FeatureAction),
    Capability(CapabilityAction),
    Command(OfflineCommandAction),
}

pub fn offline_command_requires_online(script: &str) -> bool {
    let lowered = script.to_ascii_lowercase();
    return [
        "/enable-feature",
        "-enable-feature",
        "/add-capability",
        "-add-capability",
        "/add-package",
        "-add-package",
    ]
    .iter()
    .any(|marker| lowered.contains(marker));
}

impl OfflineAction {
    pub fn requires_online(&self) -> bool {
        return match self {
            OfflineAction::Feature(act) => act.apply == FeatureOp::Enable,
            OfflineAction::Capability(act) => act.apply == CapabilityOp::Add,
            OfflineAction::Command(act) => offline_command_requires_online(&act.apply),
            OfflineAction::Registry(_) | OfflineAction::Service(_) | OfflineAction::Appx(_) => {
                false
            }
        };
    }

    pub fn os(&self) -> Option<Os> {
        return match self {
            OfflineAction::Registry(act) => act.os,
            OfflineAction::Service(act) => act.os,
            OfflineAction::Appx(act) => act.os,
            OfflineAction::Feature(act) => act.os,
            OfflineAction::Capability(act) => act.os,
            OfflineAction::Command(act) => act.os,
        };
    }

    pub fn build(&self) -> Option<Build> {
        let raw = match self {
            OfflineAction::Registry(act) => act.build.as_deref(),
            OfflineAction::Service(act) => act.build.as_deref(),
            OfflineAction::Appx(act) => act.build.as_deref(),
            OfflineAction::Feature(act) => act.build.as_deref(),
            OfflineAction::Capability(act) => act.build.as_deref(),
            OfflineAction::Command(act) => act.build.as_deref(),
        };
        return raw.and_then(Build::parse);
    }

    pub fn applies(&self, os: Option<Os>, build: Option<Build>) -> bool {
        if !os_matches(self.os(), os) {
            return false;
        }
        return build_matches(self.build(), build);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RegistryValue {
    U32(u32),
    U64(u64),
    Str(String),
    Multi(Vec<String>),
    Binary(Vec<u8>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppGroup {
    pub meta: AppMeta,
    #[serde(default)]
    pub app: Vec<App>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppMeta {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppSource {
    Winget,
    Msstore,
    Github,
}

impl AppSource {
    pub fn label(self) -> &'static str {
        return match self {
            AppSource::Winget => "winget",
            AppSource::Msstore => "msstore",
            AppSource::Github => "github",
        };
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AppFallback {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<AppSource>,
    #[serde(default, rename = "override", skip_serializing_if = "Option::is_none")]
    pub override_: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<String>,
    #[serde(default, rename = "match", skip_serializing_if = "Option::is_none")]
    pub match_: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_exclude: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub post: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub portable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct App {
    pub name: String,
    pub desc: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<AppSource>,
    #[serde(rename = "override", skip_serializing_if = "Option::is_none")]
    pub override_: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<String>,
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    pub match_: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_exclude: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub post: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub portable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bin_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<AppFallback>,
    #[serde(skip)]
    pub package_override: Option<String>,
    #[serde(skip)]
    pub via_fallback: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AppDef {
    name: String,
    desc: String,
    id: String,
    #[serde(default)]
    source: Option<AppSource>,
    #[serde(default, rename = "override")]
    override_: Option<String>,
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    asset: Option<String>,
    #[serde(default)]
    args: Option<String>,
    #[serde(default, rename = "match")]
    match_: Option<String>,
    #[serde(default)]
    asset_exclude: Option<String>,
    #[serde(default)]
    post: Vec<String>,
    #[serde(default)]
    portable: bool,
    #[serde(default)]
    bin: Option<String>,
    #[serde(default)]
    bin_name: Option<String>,
    #[serde(default)]
    fallback: Option<AppFallback>,
}

impl<'de> Deserialize<'de> for App {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let def = AppDef::deserialize(deserializer)?;
        let app = App {
            name: def.name,
            desc: def.desc,
            id: def.id,
            source: def.source,
            override_: def.override_,
            repo: def.repo,
            asset: def.asset,
            args: def.args,
            match_: def.match_,
            asset_exclude: def.asset_exclude,
            post: def.post,
            portable: def.portable,
            bin: def.bin,
            bin_name: def.bin_name,
            fallback: def.fallback,
            package_override: None,
            via_fallback: false,
        };
        if let Some(problem) = app.source_problem() {
            return Err(serde::de::Error::custom(problem));
        }
        return Ok(app);
    }
}

struct SourceSpec<'a> {
    source: Option<AppSource>,
    repo: Option<&'a str>,
    asset: Option<&'a str>,
    args: Option<&'a str>,
    match_: Option<&'a str>,
    asset_exclude: Option<&'a str>,
    post: &'a [String],
    portable: bool,
    bin: Option<&'a str>,
    bin_name: Option<&'a str>,
}

impl<'a> From<&'a App> for SourceSpec<'a> {
    fn from(def: &'a App) -> SourceSpec<'a> {
        return SourceSpec {
            source: def.source,
            repo: def.repo.as_deref(),
            asset: def.asset.as_deref(),
            args: def.args.as_deref(),
            match_: def.match_.as_deref(),
            asset_exclude: def.asset_exclude.as_deref(),
            post: &def.post,
            portable: def.portable,
            bin: def.bin.as_deref(),
            bin_name: def.bin_name.as_deref(),
        };
    }
}

impl<'a> From<&'a AppFallback> for SourceSpec<'a> {
    fn from(def: &'a AppFallback) -> SourceSpec<'a> {
        return SourceSpec {
            source: def.source,
            repo: def.repo.as_deref(),
            asset: def.asset.as_deref(),
            args: def.args.as_deref(),
            match_: def.match_.as_deref(),
            asset_exclude: def.asset_exclude.as_deref(),
            post: &def.post,
            portable: def.portable,
            bin: def.bin.as_deref(),
            bin_name: def.bin_name.as_deref(),
        };
    }
}

fn spec_problem(spec: &SourceSpec) -> Option<String> {
    let SourceSpec {
        source,
        repo,
        asset,
        args,
        match_,
        asset_exclude,
        post,
        portable,
        bin,
        bin_name,
    } = *spec;
    for command in post {
        if command.trim().is_empty() || command.contains('\n') || command.contains('\r') {
            return Some(format!(
                "post command must be one non-empty line: '{command}'"
            ));
        }
    }
    let github = source == Some(AppSource::Github);
    if !github {
        for (field, value) in [
            ("repo", repo),
            ("asset", asset),
            ("asset_exclude", asset_exclude),
            ("args", args),
            ("match", match_),
        ] {
            if value.is_some() {
                return Some(format!("{field} is only allowed with source = \"github\""));
            }
        }
        if portable || bin.is_some() || bin_name.is_some() {
            return Some(String::from(
                "portable, bin and bin_name are only allowed with source = \"github\"",
            ));
        }
        return None;
    }
    let Some(repo) = repo else {
        return Some(String::from("source = \"github\" requires repo"));
    };
    if repo.split('/').count() != 2
        || repo.split('/').any(|part| part.trim().is_empty())
        || repo.chars().any(char::is_whitespace)
    {
        return Some(format!("repo must be owner/name, got '{repo}'"));
    }
    let Some(asset) = asset else {
        return Some(String::from("source = \"github\" requires asset"));
    };
    if asset.trim().is_empty() || asset.chars().any(char::is_whitespace) {
        return Some(String::from(
            "asset must be a non-empty glob without spaces",
        ));
    }
    if let Some(exclude) = asset_exclude
        && (exclude.trim().is_empty() || exclude.chars().any(char::is_whitespace))
    {
        return Some(String::from(
            "asset_exclude must be a non-empty glob without spaces",
        ));
    }
    if !portable {
        if bin.is_some() || bin_name.is_some() {
            return Some(String::from("bin and bin_name require portable = true"));
        }
        return None;
    }
    if args.is_some() {
        return Some(String::from("args cannot be combined with portable = true"));
    }
    if match_.is_some() {
        return Some(String::from(
            "match cannot be combined with portable = true",
        ));
    }
    if let Some(bin) = bin {
        if bin.trim().is_empty() || bin.split(['/', '\\']).any(|part| part == "..") {
            return Some(format!("bin must be a relative subdirectory, got '{bin}'"));
        }
        if bin.starts_with(['/', '\\']) || bin.contains(':') {
            return Some(format!("bin must be a relative subdirectory, got '{bin}'"));
        }
    }
    if let Some(bin_name) = bin_name
        && (bin_name.trim().is_empty() || bin_name.contains(['/', '\\']) || bin_name.contains(':'))
    {
        return Some(format!("bin_name must be a file name, got '{bin_name}'"));
    }
    return None;
}

impl App {
    pub fn source_problem(&self) -> Option<String> {
        if let Some(problem) = spec_problem(&SourceSpec::from(self)) {
            return Some(problem);
        }
        let fallback = self.fallback.as_ref()?;
        let primary = self.source.unwrap_or(AppSource::Winget);
        let alt = fallback.source.unwrap_or(AppSource::Winget);
        if primary == alt {
            return Some(String::from(
                "fallback source must differ from the primary source",
            ));
        }
        if alt != AppSource::Github
            && fallback
                .id
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
        {
            return Some(String::from("fallback requires id"));
        }
        if let Some(problem) = spec_problem(&SourceSpec::from(fallback)) {
            return Some(format!("fallback: {problem}"));
        }
        return None;
    }

    pub fn package_id(&self) -> &str {
        return self.package_override.as_deref().unwrap_or(&self.id);
    }

    pub fn fallback_source(&self) -> Option<AppSource> {
        return self
            .fallback
            .as_ref()
            .map(|fallback| fallback.source.unwrap_or(AppSource::Winget));
    }

    pub fn fallback_variant(&self) -> Option<App> {
        let fallback = self.fallback.as_ref()?;
        let source = fallback.source.unwrap_or(AppSource::Winget);
        let package_override = if source == AppSource::Github {
            None
        } else {
            Some(fallback.id.clone().unwrap_or_else(|| self.id.clone()))
        };
        let post = if fallback.post.is_empty() {
            self.post.clone()
        } else {
            fallback.post.clone()
        };
        return Some(App {
            name: self.name.clone(),
            desc: self.desc.clone(),
            id: self.id.clone(),
            source: fallback.source,
            override_: fallback.override_.clone(),
            repo: fallback.repo.clone(),
            asset: fallback.asset.clone(),
            args: fallback.args.clone(),
            match_: fallback.match_.clone(),
            asset_exclude: fallback.asset_exclude.clone(),
            post,
            portable: fallback.portable,
            bin: fallback.bin.clone(),
            bin_name: fallback.bin_name.clone(),
            fallback: None,
            package_override,
            via_fallback: true,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACK: &str = r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

[[tweak]]
id = "every-os"
name = "Every os"
group = "Diagnostic data"
desc = "Applies on both systems."
preset = "min"

[[tweak.action]]
type = "registry"
os = "10"
path = 'HKLM\SOFTWARE\Test'
name = "Ten"
regtype = "dword"
apply = 1
reset = 0

[[tweak.action]]
type = "registry"
os = "11"
path = 'HKLM\SOFTWARE\Test'
name = "Eleven"
regtype = "dword"
apply = 1
reset = 0

[[tweak]]
id = "newer-build"
name = "Newer build"
group = "Diagnostic data"
desc = "Needs a newer build."
preset = "min"
build = "26100.3915"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Gated"
regtype = "dword"
apply = 1
reset = 0

[[tweak]]
id = "only-10"
name = "Only 10"
group = "Diagnostic data"
desc = "Windows 10 only."
preset = "manual"
os = "10"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "TenOnly"
regtype = "dword"
apply = 1
reset = 0

[[tweak]]
id = "action-gate"
name = "Action gate"
group = "Diagnostic data"
desc = "One action gated."
preset = "max"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Free"
regtype = "dword"
apply = 1
reset = 0

[[tweak.action]]
type = "registry"
build = "26100.5000"
path = 'HKLM\SOFTWARE\Test'
name = "Later"
regtype = "dword"
apply = 1
reset = 0
"#;

    fn pack() -> Pack {
        return toml::from_str::<Pack>(PACK).expect("test pack must parse");
    }

    fn ids(pack: &Pack) -> Vec<String> {
        return pack.tweak.iter().map(|tweak| tweak.id.clone()).collect();
    }

    fn action_names(pack: &Pack, id: &str) -> Vec<String> {
        let tweak = pack.tweak.iter().find(|tweak| tweak.id == id).unwrap();
        return tweak
            .action
            .iter()
            .map(|action| match action {
                Action::Registry(act) => act.name.clone(),
                _ => String::from("?"),
            })
            .collect();
    }

    #[test]
    fn build_parse() {
        assert_eq!(
            Build::parse("26100"),
            Some(Build {
                number: 26100,
                ubr: 0
            })
        );
        assert_eq!(
            Build::parse("26100.3915"),
            Some(Build {
                number: 26100,
                ubr: 3915
            })
        );
        assert_eq!(
            Build::parse("17763.1"),
            Some(Build {
                number: 17763,
                ubr: 1
            })
        );
        for raw in [
            "",
            "2610",
            "261000",
            "26100.",
            "26100.x",
            " 26100",
            "26100.39.15",
            "-2610",
        ] {
            assert_eq!(Build::parse(raw), None, "{raw}");
        }
    }

    #[test]
    fn build_compare() {
        let newer = Build::parse("26100.3915").unwrap();
        let current = Build::parse("26100.3915").unwrap();
        assert_eq!(current, newer);
        assert!(current >= newer);
        assert!(Build::parse("26100.4000").unwrap() > newer);
        assert!(Build::parse("26100").unwrap() < newer);
        assert!(Build::parse("26120").unwrap() > newer);
    }

    #[test]
    fn no_target_keeps_everything() {
        let pack = pack().for_target(None, None).unwrap();
        assert_eq!(ids(&pack).len(), 4);
        assert_eq!(action_names(&pack, "every-os").len(), 2);
        assert_eq!(action_names(&pack, "action-gate").len(), 2);
    }

    #[test]
    fn os_filtering() {
        let win11 = pack().for_target(Some(Os::Win11), None).unwrap();
        assert_eq!(ids(&win11), vec!["every-os", "newer-build", "action-gate"]);
        assert_eq!(action_names(&win11, "every-os"), vec!["Eleven"]);
        let win10 = pack().for_target(Some(Os::Win10), None).unwrap();
        assert_eq!(
            ids(&win10),
            vec!["every-os", "newer-build", "only-10", "action-gate"]
        );
        assert_eq!(action_names(&win10, "every-os"), vec!["Ten"]);
    }

    #[test]
    fn build_filtering() {
        let current = Build::parse("26100.1000").unwrap();
        let pack = pack().for_target(Some(Os::Win11), Some(current)).unwrap();
        assert_eq!(ids(&pack), vec!["every-os", "action-gate"]);
        assert_eq!(action_names(&pack, "action-gate"), vec!["Free"]);
    }

    #[test]
    fn build_filtering_at_threshold() {
        let current = Build::parse("26100.3915").unwrap();
        let at_threshold = pack().for_target(Some(Os::Win11), Some(current)).unwrap();
        assert_eq!(
            ids(&at_threshold),
            vec!["every-os", "newer-build", "action-gate"]
        );
        let later = Build::parse("26100.5000").unwrap();
        let after = pack().for_target(Some(Os::Win11), Some(later)).unwrap();
        assert_eq!(action_names(&after, "action-gate"), vec!["Free", "Later"]);
    }

    #[test]
    fn empty_pack_is_dropped() {
        let empty = r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

[[tweak]]
id = "only-10"
name = "Only 10"
group = "Diagnostic data"
desc = "Windows 10 only."
preset = "manual"
os = "10"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "TenOnly"
regtype = "dword"
apply = 1
reset = 0
"#;
        let pack = toml::from_str::<Pack>(empty).unwrap();
        assert!(pack.for_target(Some(Os::Win11), None).is_none());
    }

    #[test]
    fn elevation_parses_and_serializes() {
        let text = r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

[[tweak]]
id = "protected"
name = "Protected"
group = "Diagnostic data"
desc = "Writes a protected value."
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Value"
regtype = "dword"
apply = 0
reset = 1
elevation = "trustedinstaller"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Plain"
regtype = "dword"
apply = 0
reset = 1
"#;
        let pack = toml::from_str::<Pack>(text).unwrap();
        let elevated = &pack.tweak[0].action[0];
        let plain = &pack.tweak[0].action[1];
        assert_eq!(elevated.elevation(), Some(Elevation::TrustedInstaller));
        assert_eq!(plain.elevation(), None);
        let value = serde_json::to_value(elevated).unwrap();
        assert_eq!(value["elevation"], "trustedinstaller");
        let value = serde_json::to_value(plain).unwrap();
        assert!(value.get("elevation").is_none());
    }

    #[test]
    fn tweak_flags() {
        let text = r#"
meta = { id = "apps", title = "Apps", description = "apps" }

[[tweak]]
id = "edge-uninstall"
name = "Edge uninstall"
group = "Edge updates & removal"
desc = "Removes Edge."
preset = "max"
oneway = true
danger = true
conflicts = ["edge-registration"]

[[tweak.action]]
type = "command"
apply = "setup.exe --uninstall"
check = "exit 1"
"#;
        let pack = toml::from_str::<Pack>(text).unwrap();
        let tweak = &pack.tweak[0];
        assert!(tweak.oneway());
        assert_eq!(tweak.danger, Some(true));
        assert_eq!(tweak.conflicts, vec!["edge-registration"]);
        assert_eq!(tweak.min_build(), None);
    }

    #[test]
    fn stage_parses_and_defaults_to_untagged() {
        let text = r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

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
reset = 0

[[tweak]]
id = "offline"
name = "Offline"
group = "g"
desc = "d"
preset = "min"
stage = "offline"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "B"
regtype = "dword"
apply = 1
reset = 0

[[tweak]]
id = "firstboot"
name = "Firstboot"
group = "g"
desc = "d"
preset = "min"
stage = "firstboot"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "C"
regtype = "dword"
apply = 1
reset = 0

[[tweak]]
id = "user"
name = "User"
group = "g"
desc = "d"
preset = "min"
stage = "user"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "D"
regtype = "dword"
apply = 1
reset = 0
"#;
        let pack = toml::from_str::<Pack>(text).unwrap();
        assert_eq!(pack.tweak[0].stage, None);
        assert_eq!(pack.tweak[1].stage, Some(Stage::Offline));
        assert_eq!(pack.tweak[2].stage, Some(Stage::Firstboot));
        assert_eq!(pack.tweak[3].stage, Some(Stage::User));
        let json = serde_json::to_value(&pack.tweak[0]).unwrap();
        assert!(json.get("stage").is_none());
        let json = serde_json::to_value(&pack.tweak[1]).unwrap();
        assert_eq!(json["stage"], "offline");
        let bad = text.replace("stage = \"user\"", "stage = \"boot\"");
        assert!(toml::from_str::<Pack>(&bad).is_err());
        return;
    }

    #[test]
    fn offline_actions_parse() {
        let text = r#"
meta = { id = "dev", title = "Dev", description = "dev" }

[[tweak]]
id = "mixed"
name = "Mixed"
group = "g"
desc = "d"
preset = "manual"
stage = "offline"

[[tweak.action]]
type = "command"
apply = "Set-MpPreference -DisableRealtimeMonitoring $true"
check = "Get-MpPreference"

[[tweak.offline]]
type = "registry"
path = 'HKLM\SOFTWARE\Policies\Microsoft\Windows Defender'
name = "DisableAntiSpyware"
regtype = "dword"
apply = 1
reset = { delete = true }

[[tweak.offline]]
type = "feature"
name = "Microsoft-Windows-Subsystem-Linux"
apply = "enable"
reset = "disable"
all = true

[[tweak.offline]]
type = "capability"
name = "OpenSSH.Server~~~~0.0.1.0"
apply = "add"
reset = "remove"

[[tweak.offline]]
type = "command"
apply = "reg add HKLM\\SOFTWARE\\Test /v X /t REG_DWORD /d 1 /f"
reset = "reg delete HKLM\\SOFTWARE\\Test /v X /f"
check = "reg query HKLM\\SOFTWARE\\Test /v X"
offline_safe = true
"#;
        let pack = toml::from_str::<Pack>(text).unwrap();
        let tweak = &pack.tweak[0];
        assert_eq!(tweak.stage, Some(Stage::Offline));
        assert_eq!(tweak.offline.len(), 4);
        match &tweak.offline[1] {
            OfflineAction::Feature(act) => {
                assert_eq!(act.name, "Microsoft-Windows-Subsystem-Linux");
                assert_eq!(act.apply, FeatureOp::Enable);
                assert_eq!(act.reset, Some(FeatureOp::Disable));
                assert!(act.all);
            }
            _ => panic!("expected feature action"),
        }
        match &tweak.offline[2] {
            OfflineAction::Capability(act) => {
                assert_eq!(act.apply, CapabilityOp::Add);
                assert_eq!(act.reset, Some(CapabilityOp::Remove));
            }
            _ => panic!("expected capability action"),
        }
        match &tweak.offline[3] {
            OfflineAction::Command(act) => assert!(act.offline_safe),
            _ => panic!("expected command action"),
        }
        let json = serde_json::to_value(&pack.tweak[0]).unwrap();
        assert_eq!(json["offline"][1]["type"], "feature");
        assert_eq!(json["offline"][1]["apply"], "enable");
        assert_eq!(json["offline"][2]["type"], "capability");
        assert_eq!(json["offline"][3]["offline_safe"], true);
        return;
    }

    fn tweak_with(actions: Vec<Action>) -> Tweak {
        return Tweak {
            id: String::from("t"),
            name: String::from("T"),
            group: String::from("g"),
            desc: String::from("d"),
            needs: None,
            preset: Preset::Manual,
            stage: None,
            os: None,
            build: None,
            oneway: None,
            danger: None,
            conflicts: Vec::new(),
            action: actions,
            offline: Vec::new(),
        };
    }

    fn registry_action(
        path: &str,
        elevation: Option<Elevation>,
        os: Option<Os>,
        build: Option<&str>,
    ) -> Action {
        return Action::Registry(RegistryAction {
            os,
            build: build.map(str::to_owned),
            path: path.to_owned(),
            name: String::from("V"),
            regtype: RegType::Dword,
            apply: Value::Val(RegistryValue::U32(1)),
            reset: None,
            elevation,
        });
    }

    #[test]
    fn needs_admin_registry_rules() {
        let os = Some(Os::Win11);
        let build = Some(Build {
            number: 26100,
            ubr: 0,
        });
        let cases = [
            (r"HKCU\Software\Test", None, false),
            (r"hkcu\software\test", None, false),
            (r"HKCU\Software\Policies\Microsoft\Windows", None, true),
            (r"hkcu\SOFTWARE\POLICIES\Microsoft", None, true),
            (r"HKLM\SOFTWARE\Test", None, true),
            (
                r"HKCU\Software\Test",
                Some(Elevation::TrustedInstaller),
                true,
            ),
        ];
        for (path, elevation, expected) in cases {
            let tweak = tweak_with(vec![registry_action(path, elevation, None, None)]);
            assert_eq!(tweak.needs_admin(os, build), expected, "{path}");
        }
        return;
    }

    #[test]
    fn needs_admin_service_task_appx_and_command_rules() {
        let actions = vec![
            Action::Service(ServiceAction {
                os: None,
                build: None,
                name: String::from("Svc"),
                apply: ServiceStart::Manual,
                reset: None,
            }),
            Action::Task(TaskAction {
                os: None,
                build: None,
                path: String::from(r"\Microsoft\Windows\X"),
                name: String::from("Y"),
                apply: TaskState::Disabled,
                reset: None,
            }),
            Action::Appx(AppxAction {
                os: None,
                build: None,
                pattern: String::from("Microsoft.Edge"),
                apply: AppxMode::Both,
            }),
            Action::Command(CommandAction {
                apps: Vec::new(),
                os: None,
                build: None,
                apply: String::from("echo"),
                reset: None,
                check: String::from("echo"),
            }),
        ];
        for action in actions {
            let tweak = tweak_with(vec![action]);
            assert!(tweak.needs_admin(None, None));
        }
        return;
    }

    #[test]
    fn needs_admin_file_rules() {
        let cases = [
            (r"%USERPROFILE%\file.txt", false),
            (r"%userprofile%\file.txt", false),
            (r"%APPDATA%\Roaming\file.txt", false),
            (r"%AppData%\Roaming\file.txt", false),
            (r"%LOCALAPPDATA%\file.txt", false),
            (r"%localappdata%\file.txt", false),
            (r"%TEMP%\file.txt", false),
            (r"%temp%\file.txt", false),
            (r"C:\Users\me\file.txt", true),
            (r"%ProgramData%\winforge", true),
            (r"%ProgramFiles%\winforge", true),
        ];
        for (to, expected) in cases {
            let tweak = tweak_with(vec![Action::File(FileAction {
                os: None,
                build: None,
                from: String::from("source.bin"),
                to: to.to_owned(),
            })]);
            assert_eq!(tweak.needs_admin(None, None), expected, "{to}");
        }
        return;
    }

    #[test]
    fn needs_admin_ignores_actions_that_do_not_apply() {
        let os_tweak = tweak_with(vec![
            registry_action(r"HKLM\SOFTWARE\Test", None, Some(Os::Win10), None),
            registry_action(r"HKCU\Software\Test", None, Some(Os::Win11), None),
        ]);
        assert!(!os_tweak.needs_admin(Some(Os::Win11), None));
        assert!(os_tweak.needs_admin(Some(Os::Win10), None));
        let build_tweak = tweak_with(vec![
            registry_action(r"HKLM\SOFTWARE\Test", None, None, Some("26100.5000")),
            registry_action(r"HKCU\Software\Test", None, None, None),
        ]);
        let older = Build {
            number: 26100,
            ubr: 1000,
        };
        let newer = Build {
            number: 26100,
            ubr: 5000,
        };
        assert!(!build_tweak.needs_admin(Some(Os::Win11), Some(older)));
        assert!(build_tweak.needs_admin(Some(Os::Win11), Some(newer)));
        let mut gated = os_tweak;
        gated.os = Some(Os::Win10);
        assert!(!gated.needs_admin(Some(Os::Win11), None));
        assert!(gated.needs_admin(Some(Os::Win10), None));
        return;
    }
}

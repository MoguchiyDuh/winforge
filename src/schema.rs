use serde::{Deserialize, Serialize};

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oneway: Option<bool>,
}

impl PackMeta {
    pub fn oneway(&self) -> bool {
        return self.oneway.unwrap_or(false);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tweak {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub desc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<Needs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<Preset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    #[serde(default)]
    pub action: Vec<Action>,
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
}

pub fn os_matches(want: Option<Os>, current: Os) -> bool {
    return want.is_none_or(|os| os == current);
}

impl Pack {
    pub fn for_os(mut self, current: Os) -> Option<Pack> {
        self.tweak.retain_mut(|tweak| {
            if !os_matches(tweak.os, current) {
                return false;
            }
            tweak.action.retain(|action| os_matches(action.os(), current));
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
    pub path: String,
    pub name: String,
    pub regtype: RegType,
    pub apply: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<Value>,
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
    pub pattern: String,
    pub apply: AppxMode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileAction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandAction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<Os>,
    pub apply: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset: Option<String>,
    pub check: String,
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
        };
        if let Some(problem) = app.source_problem() {
            return Err(serde::de::Error::custom(problem));
        }
        return Ok(app);
    }
}

impl App {
    pub fn source_problem(&self) -> Option<String> {
        let github = self.source == Some(AppSource::Github);
        if !github {
            for (field, value) in [
                ("repo", self.repo.as_deref()),
                ("asset", self.asset.as_deref()),
                ("args", self.args.as_deref()),
                ("match", self.match_.as_deref()),
            ] {
                if value.is_some() {
                    return Some(format!("{field} is only allowed with source = \"github\""));
                }
            }
            return None;
        }
        let Some(repo) = self.repo.as_deref() else {
            return Some(String::from("source = \"github\" requires repo"));
        };
        if repo.split('/').count() != 2
            || repo.split('/').any(|part| part.trim().is_empty())
            || repo.chars().any(char::is_whitespace)
        {
            return Some(format!("repo must be owner/name, got '{repo}'"));
        }
        let Some(asset) = self.asset.as_deref() else {
            return Some(String::from("source = \"github\" requires asset"));
        };
        if asset.trim().is_empty() || asset.chars().any(char::is_whitespace) {
            return Some(String::from("asset must be a non-empty glob without spaces"));
        }
        return None;
    }
}

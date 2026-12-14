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
        };
        if let Some(problem) = app.source_problem() {
            return Err(serde::de::Error::custom(problem));
        }
        return Ok(app);
    }
}

impl App {
    pub fn source_problem(&self) -> Option<String> {
        for command in &self.post {
            if command.trim().is_empty() || command.contains('\n') || command.contains('\r') {
                return Some(format!("post command must be one non-empty line: '{command}'"));
            }
        }
        let github = self.source == Some(AppSource::Github);
        if !github {
            for (field, value) in [
                ("repo", self.repo.as_deref()),
                ("asset", self.asset.as_deref()),
                ("asset_exclude", self.asset_exclude.as_deref()),
                ("args", self.args.as_deref()),
                ("match", self.match_.as_deref()),
            ] {
                if value.is_some() {
                    return Some(format!("{field} is only allowed with source = \"github\""));
                }
            }
            if self.portable || self.bin.is_some() || self.bin_name.is_some() {
                return Some(String::from(
                    "portable, bin and bin_name are only allowed with source = \"github\"",
                ));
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
        if let Some(exclude) = self.asset_exclude.as_deref()
            && (exclude.trim().is_empty() || exclude.chars().any(char::is_whitespace))
        {
            return Some(String::from(
                "asset_exclude must be a non-empty glob without spaces",
            ));
        }
        if !self.portable {
            if self.bin.is_some() || self.bin_name.is_some() {
                return Some(String::from("bin and bin_name require portable = true"));
            }
            return None;
        }
        if self.args.is_some() {
            return Some(String::from("args cannot be combined with portable = true"));
        }
        if self.match_.is_some() {
            return Some(String::from(
                "match cannot be combined with portable = true",
            ));
        }
        if let Some(bin) = self.bin.as_deref() {
            if bin.trim().is_empty() || bin.split(['/', '\\']).any(|part| part == "..") {
                return Some(format!("bin must be a relative subdirectory, got '{bin}'"));
            }
            if bin.starts_with(['/', '\\']) || bin.contains(':') {
                return Some(format!("bin must be a relative subdirectory, got '{bin}'"));
            }
        }
        if let Some(bin_name) = self.bin_name.as_deref()
            && (bin_name.trim().is_empty()
                || bin_name.contains(['/', '\\'])
                || bin_name.contains(':'))
        {
            return Some(format!("bin_name must be a file name, got '{bin_name}'"));
        }
        return None;
    }
}

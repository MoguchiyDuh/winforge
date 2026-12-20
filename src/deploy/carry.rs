use crate::deploy::extras::{validate_recovery_key_path, validate_recovery_password};
use crate::sys;

pub const PERSONAL_FOLDERS: [&str; 11] = [
    "Desktop",
    "Documents",
    "Downloads",
    "Pictures",
    "Music",
    "Videos",
    "Favorites",
    "Links",
    "Saved Games",
    "Contacts",
    "Searches",
];

pub const LOCAL_JUNK_DIRS: [&str; 7] = [
    "Temp",
    "CrashDumps",
    "Microsoft\\Windows\\INetCache",
    "Microsoft\\Windows\\Explorer",
    "Microsoft\\Windows\\WebCache",
    "Packages\\*\\TempState",
    "Packages\\*\\AC",
];

pub const DROPPED_FILES: [&str; 5] = [
    "NTUSER.DAT*",
    "ntuser.*",
    "pagefile.sys",
    "hiberfil.sys",
    "swapfile.sys",
];

pub const SYSTEM_DROP_DIRS: [&str; 10] = [
    "Windows",
    "Program Files",
    "Program Files (x86)",
    "ProgramData",
    "$Recycle.Bin",
    "System Volume Information",
    "$WinREAgent",
    "Config.Msi",
    "Recovery",
    "PerfLogs",
];

pub const ROBOCOPY_RETRIES: u32 = 3;
pub const ROBOCOPY_WAIT_SECONDS: u32 = 5;
pub const STAGING_HEADROOM_MIN_BYTES: u64 = 256 * 1024 * 1024;
pub const STAGING_HEADROOM_DIVISOR: u64 = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarryFilter {
    pub profiles: Vec<String>,
    pub personal_folders: bool,
    pub roaming: bool,
    pub local_allowlist: Vec<String>,
    pub program_data_allowlist: Vec<String>,
}

impl CarryFilter {
    pub fn new(profiles: &[String]) -> CarryFilter {
        return CarryFilter {
            profiles: profiles.to_vec(),
            personal_folders: true,
            roaming: true,
            local_allowlist: Vec::new(),
            program_data_allowlist: Vec::new(),
        };
    }

    pub fn include(&self, path: &str) -> bool {
        let Some(parts) = split_components(path) else {
            return false;
        };
        if parts.is_empty() {
            return false;
        }
        if parts
            .iter()
            .any(|part| part.eq_ignore_ascii_case("Windows.old"))
        {
            return false;
        }
        if let Some(last) = parts.last()
            && is_excluded_file_name(last)
        {
            return false;
        }
        if parts.len() >= 2 && parts[0].eq_ignore_ascii_case("Users") {
            let profile = &parts[1];
            if !self
                .profiles
                .iter()
                .any(|selected| selected.eq_ignore_ascii_case(profile))
            {
                return false;
            }
            if parts.len() == 2 {
                return false;
            }
            return self.include_profile_parts(&parts[2..]);
        }
        if parts.len() >= 2 && parts[0].eq_ignore_ascii_case("ProgramData") {
            return self.include_program_data_parts(&parts[1..]);
        }
        return false;
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.profiles.is_empty() {
            return Err(String::from("No user profiles were selected to keep."));
        }
        for profile in &self.profiles {
            validate_profile_name(profile)?;
        }
        for entry in &self.local_allowlist {
            let parts = validate_allowlist_entry(entry, "local")?;
            if is_local_junk(&parts) {
                return Err(format!(
                    "The local keep-list entry '{entry}' is a cache folder and can't be added."
                ));
            }
        }
        for entry in &self.program_data_allowlist {
            validate_allowlist_entry(entry, "program-data")?;
        }
        return Ok(());
    }

    fn include_profile_parts(&self, parts: &[String]) -> bool {
        if parts.is_empty() {
            return false;
        }
        if parts[0].eq_ignore_ascii_case("AppData") {
            if parts.len() < 2 {
                return false;
            }
            if parts[1].eq_ignore_ascii_case("Roaming") {
                return self.roaming;
            }
            if parts[1].eq_ignore_ascii_case("LocalLow") {
                return false;
            }
            if parts[1].eq_ignore_ascii_case("Local") {
                if parts.len() == 2 {
                    return false;
                }
                let local_parts = &parts[2..];
                if is_local_junk(local_parts) {
                    return false;
                }
                return self
                    .local_allowlist
                    .iter()
                    .filter_map(|entry| split_components(entry))
                    .any(|entry_parts| starts_with_parts(local_parts, &entry_parts));
            }
            return false;
        }
        if PERSONAL_FOLDERS
            .iter()
            .any(|folder| folder.eq_ignore_ascii_case(&parts[0]))
        {
            return self.personal_folders;
        }
        if parts.len() == 1 {
            return self.personal_folders;
        }
        return false;
    }

    fn include_program_data_parts(&self, parts: &[String]) -> bool {
        if parts.is_empty() {
            return false;
        }
        return self
            .program_data_allowlist
            .iter()
            .filter_map(|entry| split_components(entry))
            .any(|entry_parts| starts_with_parts(parts, &entry_parts));
    }
}

fn split_components(path: &str) -> Option<Vec<String>> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut text = trimmed.replace('/', "\\");
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        text = text[2..].to_owned();
    }
    let text = text.trim_start_matches('\\');
    let mut parts = Vec::new();
    for part in text.split('\\') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return None;
        }
        parts.push(part.to_owned());
    }
    return Some(parts);
}

fn starts_with_parts(parts: &[String], prefix: &[String]) -> bool {
    if prefix.is_empty() || parts.len() < prefix.len() {
        return false;
    }
    return parts
        .iter()
        .zip(prefix.iter())
        .all(|(left, right)| left.eq_ignore_ascii_case(right));
}

fn is_excluded_file_name(name: &str) -> bool {
    return DROPPED_FILES
        .iter()
        .any(|pattern| sys::glob_match(pattern, name));
}

fn is_local_junk(parts: &[String]) -> bool {
    return LOCAL_JUNK_DIRS
        .iter()
        .any(|pattern| junk_pattern_matches(pattern, parts));
}

fn junk_pattern_matches(pattern: &str, parts: &[String]) -> bool {
    let mut index = 0usize;
    for pattern_part in pattern.split('\\') {
        let Some(part) = parts.get(index) else {
            return false;
        };
        if pattern_part != "*" && !part.eq_ignore_ascii_case(pattern_part) {
            return false;
        }
        index += 1;
    }
    return true;
}

fn validate_profile_name(profile: &str) -> Result<(), String> {
    if profile.trim().is_empty() || profile.trim() != profile {
        return Err(format!("Invalid profile name '{profile}' in the keep list."));
    }
    if profile == "." || profile == ".." {
        return Err(format!("Invalid profile name '{profile}' in the keep list."));
    }
    if profile.chars().any(|ch| {
        ch.is_control()
            || matches!(
                ch,
                '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            )
    }) {
        return Err(format!("Invalid profile name '{profile}' in the keep list."));
    }
    return Ok(());
}

fn validate_allowlist_entry(entry: &str, label: &str) -> Result<Vec<String>, String> {
    let trimmed = entry.trim();
    if trimmed.is_empty() || trimmed != entry {
        return Err(format!("Invalid {label} keep-list entry: '{entry}'."));
    }
    if trimmed.contains(':') {
        return Err(format!(
            "The {label} keep-list entry must be a relative path: '{entry}'."
        ));
    }
    let Some(parts) = split_components(trimmed) else {
        return Err(format!("Invalid {label} keep-list entry: '{entry}'."));
    };
    if parts.is_empty() {
        return Err(format!("Invalid {label} keep-list entry: '{entry}'."));
    }
    return Ok(parts);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarryCommand {
    pub program: String,
    pub args: Vec<String>,
}

impl CarryCommand {
    pub fn new(program: &str, args: Vec<String>) -> CarryCommand {
        return CarryCommand {
            program: program.to_owned(),
            args,
        };
    }

    pub fn arg_refs(&self) -> Vec<&str> {
        return self.args.iter().map(String::as_str).collect();
    }

    pub fn render(&self) -> String {
        return sys::render_command(&self.program, &self.args);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RobocopyMode {
    Copy,
    Move,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RobocopyJob {
    pub source: String,
    pub destination: String,
    pub mode: RobocopyMode,
    pub root_files_only: bool,
    pub excluded_dirs: Vec<String>,
    pub excluded_files: Vec<String>,
    pub retries: u32,
    pub wait_seconds: u32,
}

impl RobocopyJob {
    pub fn args(&self) -> Vec<String> {
        let mut args = vec![self.source.clone(), self.destination.clone()];
        if self.root_files_only {
            args.push(String::from("/LEV:1"));
        } else {
            args.push(String::from("/E"));
        }
        if self.mode == RobocopyMode::Move {
            args.push(String::from("/MOVE"));
        }
        args.push(String::from("/COPYALL"));
        args.push(String::from("/DCOPY:DAT"));
        args.push(format!("/R:{}", self.retries));
        args.push(format!("/W:{}", self.wait_seconds));
        args.push(String::from("/XJ"));
        args.push(String::from("/NP"));
        args.push(String::from("/NFL"));
        args.push(String::from("/NDL"));
        args.push(String::from("/NJH"));
        args.push(String::from("/NJS"));
        if !self.excluded_dirs.is_empty() {
            args.push(String::from("/XD"));
            args.extend(self.excluded_dirs.clone());
        }
        if !self.excluded_files.is_empty() {
            args.push(String::from("/XF"));
            args.extend(self.excluded_files.clone());
        }
        return args;
    }

    pub fn command(&self) -> CarryCommand {
        return CarryCommand::new("robocopy", self.args());
    }
}

pub fn robocopy_jobs(
    filter: &CarryFilter,
    source_root: &str,
    destination_root: &str,
    mode: RobocopyMode,
) -> Result<Vec<RobocopyJob>, String> {
    filter.validate()?;
    validate_root(source_root, "source folder")?;
    validate_root(destination_root, "destination folder")?;
    let files = DROPPED_FILES
        .iter()
        .map(|name| (*name).to_owned())
        .collect::<Vec<String>>();
    let mut jobs = Vec::new();
    for profile in &filter.profiles {
        if filter.personal_folders {
            for folder in PERSONAL_FOLDERS {
                let relative = format!("Users\\{profile}\\{folder}");
                jobs.push(carry_job(
                    source_root,
                    destination_root,
                    &relative,
                    mode,
                    false,
                    vec![String::from("Windows.old")],
                    files.clone(),
                ));
            }
            let profile_relative = format!("Users\\{profile}");
            jobs.push(carry_job(
                source_root,
                destination_root,
                &profile_relative,
                mode,
                true,
                Vec::new(),
                files.clone(),
            ));
        }
        if filter.roaming {
            let relative = format!("Users\\{profile}\\AppData\\Roaming");
            jobs.push(carry_job(
                source_root,
                destination_root,
                &relative,
                mode,
                false,
                vec![String::from("Windows.old")],
                files.clone(),
            ));
        }
        for entry in &filter.local_allowlist {
            let relative = format!("Users\\{profile}\\AppData\\Local\\{entry}");
            let local_base = join_root(
                source_root,
                &format!("Users\\{profile}\\AppData\\Local"),
            );
            let mut dirs = LOCAL_JUNK_DIRS
                .iter()
                .map(|junk| join_root(&local_base, junk))
                .collect::<Vec<String>>();
            dirs.push(String::from("Windows.old"));
            jobs.push(carry_job(
                source_root,
                destination_root,
                &relative,
                mode,
                false,
                dirs,
                files.clone(),
            ));
        }
    }
    for entry in &filter.program_data_allowlist {
        let relative = format!("ProgramData\\{entry}");
        jobs.push(carry_job(
            source_root,
            destination_root,
            &relative,
            mode,
            false,
            vec![String::from("Windows.old")],
            files.clone(),
        ));
    }
    return Ok(jobs);
}

fn carry_job(
    source_root: &str,
    destination_root: &str,
    relative: &str,
    mode: RobocopyMode,
    root_files_only: bool,
    excluded_dirs: Vec<String>,
    excluded_files: Vec<String>,
) -> RobocopyJob {
    return RobocopyJob {
        source: join_root(source_root, relative),
        destination: join_root(destination_root, relative),
        mode,
        root_files_only,
        excluded_dirs,
        excluded_files,
        retries: ROBOCOPY_RETRIES,
        wait_seconds: ROBOCOPY_WAIT_SECONDS,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mechanism {
    KeepPartitionMovePrune,
    FormatStageRestore,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagingSpace {
    pub volume: String,
    pub free_bytes: u64,
    pub formatted_by_layout: bool,
}

impl StagingSpace {
    pub fn usable(&self, filtered_bytes: u64) -> bool {
        if self.formatted_by_layout {
            return false;
        }
        return self.free_bytes >= staging_required_bytes(filtered_bytes);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MechanismInputs {
    pub source_volume_formatted: bool,
    pub source_on_target: bool,
    pub filtered_bytes: u64,
    pub staging: Option<StagingSpace>,
    pub allow_keep_partition_fallback: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarryDecision {
    pub mechanism: Mechanism,
    pub warning: Option<String>,
    pub staging: Option<StagingSpace>,
}

pub fn staging_required_bytes(filtered_bytes: u64) -> u64 {
    let headroom = (filtered_bytes / STAGING_HEADROOM_DIVISOR).max(STAGING_HEADROOM_MIN_BYTES);
    return filtered_bytes.saturating_add(headroom);
}

pub fn decide_mechanism(inputs: &MechanismInputs) -> Result<CarryDecision, String> {
    if !inputs.source_volume_formatted {
        return Ok(CarryDecision {
            mechanism: Mechanism::KeepPartitionMovePrune,
            warning: None,
            staging: None,
        });
    }
    if let Some(staging) = &inputs.staging
        && staging.usable(inputs.filtered_bytes)
    {
        return Ok(CarryDecision {
            mechanism: Mechanism::FormatStageRestore,
            warning: None,
            staging: Some(staging.clone()),
        });
    }
    if inputs.allow_keep_partition_fallback && inputs.source_on_target {
        let reason = match &inputs.staging {
            None => String::from(
                "No spare disk space is available to format the old Windows drive. Keeping your old files in place instead.",
            ),
            Some(staging) if staging.formatted_by_layout => format!(
                "Drive {} is also formatted by this layout. Keeping your old files in place instead.",
                staging.volume
            ),
            Some(staging) => format!(
                "Drive {} has {} bytes free, but {} bytes are needed. Keeping your old files in place instead.",
                staging.volume,
                staging.free_bytes,
                staging_required_bytes(inputs.filtered_bytes)
            ),
        };
        return Ok(CarryDecision {
            mechanism: Mechanism::KeepPartitionMovePrune,
            warning: Some(reason),
            staging: None,
        });
    }
    let needed = staging_required_bytes(inputs.filtered_bytes);
    return Err(match &inputs.staging {
        None => format!(
            "Can't keep your old files: formatting the old Windows drive needs {needed} free bytes on another drive, and none is available. Choose another layout or wipe method."
        ),
        Some(staging) if staging.formatted_by_layout => format!(
            "Can't keep your old files: drive {} is also formatted by this layout. Free {needed} bytes on another drive or choose another layout.",
            staging.volume
        ),
        Some(staging) => format!(
            "Can't keep your old files: drive {} has {} bytes free, but {needed} bytes are needed. Free up space or choose another layout.",
            staging.volume, staging.free_bytes
        ),
    });
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BitLockerKey {
    RecoveryPassword(String),
    RecoveryKeyFile(String),
}

pub fn bitlocker_unlock_command(drive: &str, key: &BitLockerKey) -> Result<CarryCommand, String> {
    let volume = normalize_drive(drive)?;
    return match key {
        BitLockerKey::RecoveryPassword(password) => {
            let password = validate_recovery_password(password)?;
            Ok(CarryCommand::new(
                "manage-bde",
                vec![
                    String::from("-unlock"),
                    volume,
                    String::from("-recoverypassword"),
                    password,
                ],
            ))
        }
        BitLockerKey::RecoveryKeyFile(path) => {
            let path = validate_recovery_key_path(path)?;
            Ok(CarryCommand::new(
                "manage-bde",
                vec![
                    String::from("-unlock"),
                    volume,
                    String::from("-recoverykey"),
                    path,
                ],
            ))
        }
    };
}

pub fn require_source_unlocked(
    locked: bool,
    unlock: Option<&BitLockerKey>,
    drive: &str,
) -> Result<Option<CarryCommand>, String> {
    if !locked {
        return Ok(None);
    }
    let Some(key) = unlock else {
        return Err(format!(
            "Drive {drive} is locked by BitLocker. Provide a recovery password or a .bek recovery key file before keeping your old files."
        ));
    };
    return Ok(Some(bitlocker_unlock_command(drive, key)?));
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReownPlan {
    pub root: String,
    pub account: String,
    pub commands: Vec<CarryCommand>,
}

impl ReownPlan {
    pub fn render_lines(&self) -> Vec<String> {
        return self
            .commands
            .iter()
            .map(CarryCommand::render)
            .collect::<Vec<String>>();
    }
}

pub fn reown_plan(windows_old_root: &str, account: &str) -> Result<ReownPlan, String> {
    validate_booted_windows_old_root(windows_old_root)?;
    validate_account_name(account)?;
    let root = windows_old_root.trim().trim_end_matches(['\\', '/']).to_owned();
    let grant = format!("{account}:(OI)(CI)F");
    let commands = vec![
        CarryCommand::new(
            "takeown",
            vec![
                String::from("/f"),
                root.clone(),
                String::from("/r"),
                String::from("/d"),
                String::from("y"),
                String::from("/a"),
            ],
        ),
        CarryCommand::new(
            "icacls",
            vec![
                root.clone(),
                String::from("/reset"),
                String::from("/t"),
                String::from("/c"),
                String::from("/q"),
            ],
        ),
        CarryCommand::new(
            "icacls",
            vec![
                root.clone(),
                String::from("/setowner"),
                account.to_owned(),
                String::from("/t"),
                String::from("/c"),
                String::from("/q"),
            ],
        ),
        CarryCommand::new(
            "icacls",
            vec![
                root.clone(),
                String::from("/grant"),
                grant,
                String::from("/t"),
                String::from("/c"),
                String::from("/q"),
            ],
        ),
    ];
    return Ok(ReownPlan {
        root,
        account: account.to_owned(),
        commands,
    });
}

fn validate_account_name(account: &str) -> Result<(), String> {
    if account.trim().is_empty() || account.trim() != account {
        return Err(format!("Invalid account name '{account}' for taking ownership of old files."));
    }
    if account.chars().count() > 20 {
        return Err(format!("Invalid account name '{account}' for taking ownership of old files."));
    }
    if account.ends_with('.') {
        return Err(format!("Invalid account name '{account}' for taking ownership of old files."));
    }
    if account.chars().any(|ch| {
        ch.is_control()
            || matches!(
                ch,
                '"' | '/'
                    | '\\'
                    | '['
                    | ']'
                    | ':'
                    | ';'
                    | '|'
                    | '='
                    | ','
                    | '+'
                    | '*'
                    | '?'
            )
    }) {
        return Err(format!("Invalid account name '{account}' for taking ownership of old files."));
    }
    return Ok(());
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarryRoots {
    pub source_root: String,
    pub destination_root: String,
    pub staging_root: Option<String>,
    pub booted_windows_old_root: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarryPlanRequest {
    pub roots: CarryRoots,
    pub filter: CarryFilter,
    pub decision: CarryDecision,
    pub source_drive: String,
    pub source_locked: bool,
    pub unlock: Option<BitLockerKey>,
    pub account: String,
    pub reown: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarryPlan {
    pub mechanism: Mechanism,
    pub warning: Option<String>,
    pub unlock_command: Option<CarryCommand>,
    pub pre_commands: Vec<CarryCommand>,
    pub carry_out_jobs: Vec<RobocopyJob>,
    pub restore_jobs: Vec<RobocopyJob>,
    pub prune_commands: Vec<CarryCommand>,
    pub post_commands: Vec<CarryCommand>,
    pub firstboot: Option<ReownPlan>,
}

pub fn build_plan(request: &CarryPlanRequest) -> Result<CarryPlan, String> {
    request.filter.validate()?;
    validate_root(&request.roots.source_root, "source folder")?;
    validate_root(&request.roots.destination_root, "destination folder")?;
    validate_booted_windows_old_root(&request.roots.booted_windows_old_root)?;
    let unlock_command =
        require_source_unlocked(request.source_locked, request.unlock.as_ref(), &request.source_drive)?;
    let firstboot = if request.reown {
        Some(reown_plan(
            &request.roots.booted_windows_old_root,
            &request.account,
        )?)
    } else {
        None
    };
    return match request.decision.mechanism {
        Mechanism::KeepPartitionMovePrune => {
            let pre_commands = vec![delete_dir_if_exists(&request.roots.destination_root)];
            let carry_out_jobs = robocopy_jobs(
                &request.filter,
                &request.roots.source_root,
                &request.roots.destination_root,
                RobocopyMode::Move,
            )?;
            let mut prune_commands = Vec::new();
            for dir in SYSTEM_DROP_DIRS {
                prune_commands.push(delete_dir_if_exists(&join_root(
                    &request.roots.source_root,
                    dir,
                )));
            }
            prune_commands.push(delete_dir_if_exists(&join_root(
                &request.roots.source_root,
                "Users",
            )));
            for pattern in DROPPED_FILES {
                if pattern.contains('*') {
                    continue;
                }
                prune_commands.push(delete_file_if_exists(&join_root(
                    &request.roots.source_root,
                    pattern,
                )));
            }
            Ok(CarryPlan {
                mechanism: Mechanism::KeepPartitionMovePrune,
                warning: request.decision.warning.clone(),
                unlock_command,
                pre_commands,
                carry_out_jobs,
                restore_jobs: Vec::new(),
                prune_commands,
                post_commands: Vec::new(),
                firstboot,
            })
        }
        Mechanism::FormatStageRestore => {
            let Some(staging_root) = request.roots.staging_root.as_deref() else {
                return Err(String::from(
                    "A temporary folder on another drive is needed to save your old files while the Windows drive is formatted.",
                ));
            };
            validate_root(staging_root, "temporary folder")?;
            if same_volume(staging_root, &request.roots.source_root)
                || same_volume(staging_root, &request.roots.destination_root)
            {
                return Err(String::from(
                    "The temporary folder must be on a different drive than the old Windows drive and the new Windows drive.",
                ));
            }
            let pre_commands = vec![delete_dir_if_exists(staging_root)];
            let carry_out_jobs = robocopy_jobs(
                &request.filter,
                &request.roots.source_root,
                staging_root,
                RobocopyMode::Copy,
            )?;
            let restore_jobs = robocopy_jobs(
                &request.filter,
                staging_root,
                &request.roots.destination_root,
                RobocopyMode::Move,
            )?;
            let post_commands = vec![delete_dir_if_exists(staging_root)];
            Ok(CarryPlan {
                mechanism: Mechanism::FormatStageRestore,
                warning: request.decision.warning.clone(),
                unlock_command,
                pre_commands,
                carry_out_jobs,
                restore_jobs,
                prune_commands: Vec::new(),
                post_commands,
                firstboot,
            })
        }
    };
}

fn delete_dir_if_exists(path: &str) -> CarryCommand {
    return CarryCommand::new(
        "cmd",
        vec![
            String::from("/c"),
            String::from("if"),
            String::from("exist"),
            path.to_owned(),
            String::from("rd"),
            String::from("/s"),
            String::from("/q"),
            path.to_owned(),
        ],
    );
}

fn delete_file_if_exists(path: &str) -> CarryCommand {
    return CarryCommand::new(
        "cmd",
        vec![
            String::from("/c"),
            String::from("if"),
            String::from("exist"),
            path.to_owned(),
            String::from("del"),
            String::from("/f"),
            String::from("/q"),
            String::from("/a"),
            path.to_owned(),
        ],
    );
}

fn join_root(root: &str, relative: &str) -> String {
    let mut base = root.trim().replace('/', "\\");
    while base.ends_with('\\') {
        base.pop();
    }
    let rel = relative.trim().trim_start_matches(['\\', '/']);
    if base.is_empty() {
        return rel.replace('/', "\\");
    }
    return format!("{base}\\{}", rel.replace('/', "\\"));
}

fn validate_booted_windows_old_root(root: &str) -> Result<(), String> {
    let trimmed = root.trim();
    let prefix = r"%SystemDrive%\";
    if trimmed == root
        && trimmed.len() > prefix.len()
        && trimmed.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        && !trimmed.contains("..")
    {
        return Ok(());
    }
    return validate_root(root, "existing Windows.old folder");
}

fn validate_root(root: &str, label: &str) -> Result<(), String> {
    let trimmed = root.trim();
    if trimmed.is_empty() || trimmed != root {
        return Err(format!("Invalid {label}: '{root}'."));
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return Err(format!("The {label} must be a full path with a drive letter: '{root}'."));
    }
    if trimmed.contains("..") {
        return Err(format!("The {label} can't contain '..': '{root}'."));
    }
    return Ok(());
}

fn same_volume(left: &str, right: &str) -> bool {
    return left
        .trim()
        .chars()
        .next()
        .zip(right.trim().chars().next())
        .map(|(a, b)| a.eq_ignore_ascii_case(&b))
        .unwrap_or(false);
}

fn normalize_drive(drive: &str) -> Result<String, String> {
    let trimmed = drive.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() == 1 && bytes[0].is_ascii_alphabetic() {
        return Ok(format!("{}:", trimmed.to_ascii_uppercase()));
    }
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Ok(format!("{}:", trimmed[..1].to_ascii_uppercase()));
    }
    return Err(format!("Invalid drive letter: '{drive}'."));
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn filter() -> CarryFilter {
        return CarryFilter::new(&[String::from("alice")]);
    }

    #[test]
    fn filter_includes_personal_folders_roaming_and_loose_files() {
        let filter = filter();
        for folder in PERSONAL_FOLDERS {
            let path = format!(r"C:\Users\alice\{folder}\sample.bin");
            assert!(filter.include(&path), "{path}");
        }
        assert!(filter.include(r"Users\alice\Desktop\nested\file.txt"));
        assert!(filter.include(r"Users\alice\important.txt"));
        assert!(filter.include(r"C:\Users\alice\AppData\Roaming\App\config.json"));
        assert!(!filter.include(r"Users\alice"));
        assert!(!filter.include(r"Users\alice\AppData"));
    }

    #[test]
    fn filter_excludes_os_junk_caches_and_profile_hives() {
        let mut filter = filter();
        let excluded = [
            r"Windows\System32\ntoskrnl.exe",
            r"Windows\System32\DriverStore\FileRepository\x",
            r"Windows\WinSxS\manifest",
            r"Program Files\App\app.exe",
            r"Program Files (x86)\Old\old.exe",
            r"ProgramData\Microsoft\Windows\Start Menu",
            r"Recovery\custom.wim",
            r"PerfLogs\perf.etl",
            r"$Recycle.Bin\S-1-5-21\desktop.ini",
            r"System Volume Information\index",
            r"$WinREAgent\backup",
            r"Config.Msi\abc.rbs",
            r"pagefile.sys",
            r"hiberfil.sys",
            r"swapfile.sys",
            r"Users\alice\NTUSER.DAT",
            r"Users\alice\NTUSER.DAT.LOG1",
            r"Users\alice\ntuser.ini",
            r"Users\alice\AppData\Local\Temp\a.tmp",
            r"Users\alice\AppData\Local\Temp\nested\b.tmp",
            r"Users\alice\AppData\Local\CrashDumps\app.dmp",
            r"Users\alice\AppData\Local\Microsoft\Windows\INetCache\a",
            r"Users\alice\AppData\Local\Microsoft\Windows\Explorer\thumbcache.db",
            r"Users\alice\AppData\Local\Microsoft\Windows\WebCache\a",
            r"Users\alice\AppData\Local\Packages\Pkg_123\TempState\x",
            r"Users\alice\AppData\Local\Packages\Pkg_123\AC\a",
            r"Users\alice\AppData\LocalLow\shared\data",
            r"Users\alice\AppData\Local\Google\Chrome\User Data\Default\Bookmarks",
            r"Users\alice\Documents\old\Windows.old\Users\bob\Desktop\x",
            r"Users\alice\UnknownDir\data.bin",
            r"Users\bob\Documents\secret.docx",
        ];
        for path in excluded {
            assert!(!filter.include(path), "{path}");
        }
        assert!(!filter.include(r"Users\alice\..\bob\Desktop\a"));
        filter.local_allowlist = vec![String::from(r"Google\Chrome\User Data")];
        assert!(filter.include(r"Users\alice\AppData\Local\Google\Chrome\User Data\Default\Bookmarks"));
        assert!(filter.include(r"Users\alice\AppData\Local\Google\Chrome\User Data\Default\Cache\data"));
        assert!(!filter.include(r"Users\alice\AppData\Local\Temp\x"));
        assert!(!filter.include(r"Users\alice\AppData\Local\Microsoft\Windows\INetCache\x"));
        assert!(!filter.include(r"Users\alice\AppData\Local\Other\config"));
        filter.program_data_allowlist = vec![String::from(r"Vendor\App")];
        assert!(filter.include(r"C:\ProgramData\Vendor\App\settings.json"));
        assert!(!filter.include(r"C:\ProgramData\Vendor\Other\settings.json"));
    }

    #[test]
    fn filter_toggles_and_validation() {
        let mut filter = filter();
        filter.personal_folders = false;
        assert!(!filter.include(r"Users\alice\Desktop\a.txt"));
        assert!(!filter.include(r"Users\alice\loose.txt"));
        assert!(filter.include(r"Users\alice\AppData\Roaming\a"));
        filter.roaming = false;
        assert!(!filter.include(r"Users\alice\AppData\Roaming\a"));
        assert!(filter.validate().is_ok());
        let empty = CarryFilter::new(&[]);
        assert!(empty.validate().is_err());
        let bad_profile = CarryFilter::new(&[String::from(r"a\b")]);
        assert!(bad_profile.validate().is_err());
        let mut bad_local = filter.clone();
        bad_local.local_allowlist = vec![String::from(r"Temp")];
        assert!(bad_local.validate().is_err());
        let mut bad_abs = filter.clone();
        bad_abs.local_allowlist = vec![String::from(r"C:\Users\alice\AppData\Local\X")];
        assert!(bad_abs.validate().is_err());
        let mut bad_parent = filter.clone();
        bad_parent.program_data_allowlist = vec![String::from(r"Vendor\..\Secret")];
        assert!(bad_parent.validate().is_err());
        return;
    }

    #[test]
    fn robocopy_jobs_generate_move_commands_with_excludes() {
        let mut filter = filter();
        filter.local_allowlist = vec![String::from(r"Google\Chrome")];
        let jobs = robocopy_jobs(
            &filter,
            r"C:\",
            r"C:\Windows.old",
            RobocopyMode::Move,
        )
        .unwrap();
        assert_eq!(jobs.len(), PERSONAL_FOLDERS.len() + 1 + 1 + 1);
        let desktop = &jobs[0];
        assert_eq!(desktop.source, r"C:\Users\alice\Desktop");
        assert_eq!(desktop.destination, r"C:\Windows.old\Users\alice\Desktop");
        let args = desktop.args();
        assert_eq!(args[0], r"C:\Users\alice\Desktop");
        assert_eq!(args[1], r"C:\Windows.old\Users\alice\Desktop");
        assert!(args.contains(&String::from("/E")));
        assert!(args.contains(&String::from("/MOVE")));
        assert!(args.contains(&String::from("/COPYALL")));
        assert!(args.contains(&String::from("/DCOPY:DAT")));
        assert!(args.contains(&String::from("/R:3")));
        assert!(args.contains(&String::from("/W:5")));
        assert!(args.contains(&String::from("/XJ")));
        let xd = args.iter().position(|arg| arg == "/XD").unwrap();
        assert_eq!(args[xd + 1], "Windows.old");
        let xf = args.iter().position(|arg| arg == "/XF").unwrap();
        let xf_args = &args[xf + 1..];
        assert!(xf_args.contains(&String::from("NTUSER.DAT*")));
        assert!(xf_args.contains(&String::from("ntuser.*")));
        assert!(xf_args.contains(&String::from("pagefile.sys")));
        let loose = &jobs[PERSONAL_FOLDERS.len()];
        assert_eq!(loose.source, r"C:\Users\alice");
        assert_eq!(loose.destination, r"C:\Windows.old\Users\alice");
        assert!(loose.root_files_only);
        let loose_args = loose.args();
        assert!(loose_args.contains(&String::from("/LEV:1")));
        assert!(!loose_args.contains(&String::from("/E")));
        assert!(loose_args.contains(&String::from("/MOVE")));
        let roaming = &jobs[PERSONAL_FOLDERS.len() + 1];
        assert_eq!(roaming.source, r"C:\Users\alice\AppData\Roaming");
        let local = &jobs[PERSONAL_FOLDERS.len() + 2];
        assert_eq!(local.source, r"C:\Users\alice\AppData\Local\Google\Chrome");
        let local_args = local.args();
        let local_xd = local_args.iter().position(|arg| arg == "/XD").unwrap();
        assert!(local_args[local_xd + 1..].contains(&String::from(
            r"C:\Users\alice\AppData\Local\Temp"
        )));
        assert!(local_args[local_xd + 1..].contains(&String::from(
            r"C:\Users\alice\AppData\Local\Microsoft\Windows\INetCache"
        )));
        assert!(local_args[local_xd + 1..].contains(&String::from(
            r"C:\Users\alice\AppData\Local\Packages\*\TempState"
        )));
        return;
    }

    #[test]
    fn robocopy_stage_jobs_copy_and_include_program_data_allowlist_once() {
        let mut filter = filter();
        filter.program_data_allowlist = vec![String::from(r"Vendor\App")];
        let jobs = robocopy_jobs(
            &filter,
            r"C:\",
            r"D:\winforge-carry",
            RobocopyMode::Copy,
        )
        .unwrap();
        assert_eq!(jobs.len(), PERSONAL_FOLDERS.len() + 2 + 1);
        let first_args = jobs[0].args();
        assert!(first_args.contains(&String::from("/E")));
        assert!(!first_args.contains(&String::from("/MOVE")));
        let last = jobs.last().unwrap();
        assert_eq!(last.source, r"C:\ProgramData\Vendor\App");
        assert_eq!(last.destination, r"D:\winforge-carry\ProgramData\Vendor\App");
        assert!(robocopy_jobs(&filter, r"C:\", r"D:\stage", RobocopyMode::Copy).is_ok());
        assert!(robocopy_jobs(&CarryFilter::new(&[]), r"C:\", r"D:\stage", RobocopyMode::Copy).is_err());
        assert!(robocopy_jobs(&filter, "relative", r"D:\stage", RobocopyMode::Copy).is_err());
        return;
    }

    #[test]
    fn mechanism_decision_covers_space_and_fallback_scenarios() {
        let base = MechanismInputs {
            source_volume_formatted: false,
            source_on_target: true,
            filtered_bytes: 10 * GIB,
            staging: None,
            allow_keep_partition_fallback: true,
        };
        let decision = decide_mechanism(&base).unwrap();
        assert_eq!(decision.mechanism, Mechanism::KeepPartitionMovePrune);
        assert!(decision.warning.is_none());
        assert_eq!(staging_required_bytes(10 * GIB), 10 * GIB + GIB / 2);
        assert_eq!(staging_required_bytes(0), STAGING_HEADROOM_MIN_BYTES);

        let formatted = MechanismInputs {
            source_volume_formatted: true,
            ..base.clone()
        };
        let single_partition = decide_mechanism(&formatted).unwrap();
        assert_eq!(
            single_partition.mechanism,
            Mechanism::KeepPartitionMovePrune
        );
        assert!(single_partition.warning.unwrap().contains("No spare disk space"));

        let no_fallback = MechanismInputs {
            allow_keep_partition_fallback: false,
            ..formatted.clone()
        };
        let err = decide_mechanism(&no_fallback).unwrap_err();
        assert!(err.contains("none is available"), "{err}");

        let enough = MechanismInputs {
            staging: Some(StagingSpace {
                volume: String::from("D:"),
                free_bytes: staging_required_bytes(10 * GIB),
                formatted_by_layout: false,
            }),
            ..formatted.clone()
        };
        let decision = decide_mechanism(&enough).unwrap();
        assert_eq!(decision.mechanism, Mechanism::FormatStageRestore);
        assert_eq!(decision.staging.unwrap().volume, "D:");

        let too_small = MechanismInputs {
            staging: Some(StagingSpace {
                volume: String::from("D:"),
                free_bytes: staging_required_bytes(10 * GIB) - 1,
                formatted_by_layout: false,
            }),
            ..formatted.clone()
        };
        let decision = decide_mechanism(&too_small).unwrap();
        assert_eq!(decision.mechanism, Mechanism::KeepPartitionMovePrune);
        assert!(decision.warning.unwrap().contains("need"));

        let formatted_staging = MechanismInputs {
            staging: Some(StagingSpace {
                volume: String::from("D:"),
                free_bytes: 500 * GIB,
                formatted_by_layout: true,
            }),
            ..formatted.clone()
        };
        let decision = decide_mechanism(&formatted_staging).unwrap();
        assert_eq!(decision.mechanism, Mechanism::KeepPartitionMovePrune);
        assert!(decision.warning.unwrap().contains("formatted by this layout"));

        let not_on_target = MechanismInputs {
            source_on_target: false,
            ..formatted.clone()
        };
        assert!(decide_mechanism(&not_on_target).is_err());
        return;
    }

    #[test]
    fn bitlocker_unlock_commands_and_precondition() {
        let command = bitlocker_unlock_command(
            "c:",
            &BitLockerKey::RecoveryPassword(String::from(
                "668976-510873-597465-719598-358666-463518-550462-075460",
            )),
        )
        .unwrap();
        assert_eq!(
            command.render(),
            "manage-bde -unlock C: -recoverypassword 668976-510873-597465-719598-358666-463518-550462-075460"
        );
        let command = bitlocker_unlock_command(
            r"E:",
            &BitLockerKey::RecoveryKeyFile(String::from(r"F:\keys\recovery.bek")),
        )
        .unwrap();
        assert_eq!(
            command.render(),
            r"manage-bde -unlock E: -recoverykey F:\keys\recovery.bek"
        );
        assert!(bitlocker_unlock_command("bad", &BitLockerKey::RecoveryPassword(String::from("x"))).is_err());
        assert!(bitlocker_unlock_command("C:", &BitLockerKey::RecoveryPassword(String::new())).is_err());
        assert!(bitlocker_unlock_command(
            "E:",
            &BitLockerKey::RecoveryPassword(String::from("abc"))
        )
        .is_err());
        assert!(bitlocker_unlock_command(
            "E:",
            &BitLockerKey::RecoveryKeyFile(String::from("F:\\bad\npath"))
        )
        .is_err());
        assert!(require_source_unlocked(false, None, "C:").unwrap().is_none());
        let err = require_source_unlocked(true, None, "C:").unwrap_err();
        assert!(err.contains("BitLocker"), "{err}");
        let password = String::from("668976-510873-597465-719598-358666-463518-550462-075460");
        assert!(
            require_source_unlocked(true, Some(&BitLockerKey::RecoveryPassword(String::from("abc"))), "C:")
                .is_err()
        );
        assert!(
            require_source_unlocked(
                true,
                Some(&BitLockerKey::RecoveryPassword(String::from(
                    "111111-222222-333333-444444-555555-666666-777777-888888"
                ))),
                "C:"
            )
            .is_err()
        );
        let unlock = require_source_unlocked(
            true,
            Some(&BitLockerKey::RecoveryPassword(password.clone())),
            "C:",
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            unlock.render(),
            format!("manage-bde -unlock C: -recoverypassword {password}")
        );
        return;
    }

    #[test]
    fn reown_plan_generates_takeown_and_icacls_lines() {
        let plan = reown_plan(r"C:\Windows.old", "alice").unwrap();
        assert_eq!(
            plan.render_lines(),
            vec![
                r#"takeown /f C:\Windows.old /r /d y /a"#,
                r#"icacls C:\Windows.old /reset /t /c /q"#,
                r#"icacls C:\Windows.old /setowner alice /t /c /q"#,
                r#"icacls C:\Windows.old /grant alice:(OI)(CI)F /t /c /q"#,
            ]
        );
        let spaced = reown_plan(r"C:\Windows.old", "Alice Smith").unwrap();
        assert_eq!(
            spaced.render_lines()[2],
            r#"icacls C:\Windows.old /setowner "Alice Smith" /t /c /q"#
        );
        assert!(reown_plan(r"C:\Windows.old", "bad/name").is_err());
        assert!(reown_plan("Windows.old", "alice").is_err());
        return;
    }

    fn request(mechanism: CarryDecision) -> CarryPlanRequest {
        return CarryPlanRequest {
            roots: CarryRoots {
                source_root: String::from(r"C:\"),
                destination_root: String::from(r"C:\Windows.old"),
                staging_root: Some(String::from(r"D:\winforge-carry")),
                booted_windows_old_root: String::from(r"C:\Windows.old"),
            },
            filter: filter(),
            decision: mechanism,
            source_drive: String::from("C:"),
            source_locked: false,
            unlock: None,
            account: String::from("alice"),
            reown: true,
        };
    }

    #[test]
    fn keep_partition_plan_moves_prunes_and_schedules_reown() {
        let decision = decide_mechanism(&MechanismInputs {
            source_volume_formatted: false,
            source_on_target: true,
            filtered_bytes: GIB,
            staging: None,
            allow_keep_partition_fallback: true,
        })
        .unwrap();
        let plan = build_plan(&request(decision)).unwrap();
        assert_eq!(plan.mechanism, Mechanism::KeepPartitionMovePrune);
        assert!(plan.unlock_command.is_none());
        assert_eq!(plan.pre_commands.len(), 1);
        assert_eq!(
            plan.pre_commands[0].render(),
            r#"cmd /c if exist C:\Windows.old rd /s /q C:\Windows.old"#
        );
        assert!(!plan.carry_out_jobs.is_empty());
        assert!(plan.carry_out_jobs.iter().all(|job| job.mode == RobocopyMode::Move));
        assert!(plan.restore_jobs.is_empty());
        let prune = plan
            .prune_commands
            .iter()
            .map(CarryCommand::render)
            .collect::<Vec<String>>();
        assert!(prune.iter().any(|line| line.contains(r"C:\Windows rd /s /q C:\Windows")));
        assert!(prune.iter().any(|line| line.contains(r#""C:\Program Files" rd /s /q"#)));
        assert!(prune.iter().any(|line| line.contains(r"C:\Users rd /s /q C:\Users")));
        assert!(prune.iter().any(|line| line.contains(r"C:\pagefile.sys del /f /q /a")));
        let firstboot = plan.firstboot.unwrap();
        assert_eq!(firstboot.render_lines().len(), 4);
        return;
    }

    #[test]
    fn format_stage_restore_plan_copies_to_stage_and_restores_after_apply() {
        let decision = decide_mechanism(&MechanismInputs {
            source_volume_formatted: true,
            source_on_target: true,
            filtered_bytes: 2 * GIB,
            staging: Some(StagingSpace {
                volume: String::from("D:"),
                free_bytes: 100 * GIB,
                formatted_by_layout: false,
            }),
            allow_keep_partition_fallback: true,
        })
        .unwrap();
        let mut req = request(decision);
        req.roots.destination_root = String::from(r"W:\Windows.old");
        let plan = build_plan(&req).unwrap();
        assert_eq!(plan.mechanism, Mechanism::FormatStageRestore);
        assert!(plan.prune_commands.is_empty());
        assert_eq!(
            plan.pre_commands[0].render(),
            r#"cmd /c if exist D:\winforge-carry rd /s /q D:\winforge-carry"#
        );
        assert_eq!(
            plan.post_commands[0].render(),
            r#"cmd /c if exist D:\winforge-carry rd /s /q D:\winforge-carry"#
        );
        assert!(plan.carry_out_jobs.iter().all(|job| job.mode == RobocopyMode::Copy
            && job.destination.starts_with(r"D:\winforge-carry\Users\alice")));
        assert!(plan.restore_jobs.iter().all(|job| job.mode == RobocopyMode::Move
            && job.source.starts_with(r"D:\winforge-carry\Users\alice")
            && job.destination.starts_with(r"W:\Windows.old\Users\alice")));
        assert!(plan.firstboot.is_some());
        req.reown = false;
        assert!(build_plan(&req).unwrap().firstboot.is_none());
        req.roots.staging_root = Some(String::from(r"C:\winforge-carry"));
        assert!(build_plan(&req).is_err());
        req.roots.staging_root = None;
        assert!(build_plan(&req).is_err());
        return;
    }

    #[test]
    fn plan_requires_unlock_for_locked_source_and_places_unlock_first() {
        let decision = decide_mechanism(&MechanismInputs {
            source_volume_formatted: false,
            source_on_target: true,
            filtered_bytes: GIB,
            staging: None,
            allow_keep_partition_fallback: true,
        })
        .unwrap();
        let mut req = request(decision);
        req.source_locked = true;
        let err = build_plan(&req).unwrap_err();
        assert!(err.contains("BitLocker"), "{err}");
        req.unlock = Some(BitLockerKey::RecoveryKeyFile(String::from(
            r"E:\recovery.bek",
        )));
        let plan = build_plan(&req).unwrap();
        assert_eq!(
            plan.unlock_command.unwrap().render(),
            r"manage-bde -unlock C: -recoverykey E:\recovery.bek"
        );
        return;
    }
}

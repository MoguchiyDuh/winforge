use std::borrow::Cow;

use crate::deploy::carry::{
    BitLockerKey, bitlocker_protected_command, bitlocker_unlock_command, require_source_unlocked,
};
use crate::deploy::config::{EncryptionMode, WipeMode};
use crate::deploy::driver::{
    DriverOptions, effective_wipe_mode, manage_bde_missing_message, offline_partition_plan,
    required_deploy_tools,
};
use crate::deploy::extras::{
    BitLockerPlan, BitLockerProtector, DEFAULT_SYSTEM_VOLUME, ExtraCommand, WIFI_FOLDER_RELATIVE,
    bitlocker_plan, driver_injection_commands,
};
use crate::deploy::intl;
use crate::deploy::layout::Role;
use crate::deploy::letters::{
    allocate_runtime_letters, keep_partition_effective_letters, volume_root, volume_with_colon,
};
use crate::deploy::offline_tweaks::{StagedTweaks, route_tweaks};
use crate::deploy::old_settings::OldSettings;
use crate::deploy::plan::{DeployPlan, WipeChoice};
use crate::deploy::preserve::{
    CarryProbe, ResolvedCarry, export_with_volume_identity, log_carry_output, resolve_carry,
};
use crate::deploy::run::Run;
use crate::offline::{self, VolumeLetters};
use crate::schema::Pack;

const FALLBACK_LANGUAGE: &str = "en-US";
const DEFAULT_RECOVERY_FILE: &str = "winforge-bitlocker-recovery.txt";
const NO_TPM_WARNING: &str = "This PC has no TPM, so BitLocker won't be turned on. The install goes on without it; an already encrypted drive stays as it was.";

pub(super) struct Prepared {
    pub(super) offline_plan: offline::PartitionPlan,
    pub(super) letters: VolumeLetters,
    pub(super) apply_root: String,
    pub(super) windows_volume: String,
    pub(super) esp_volume: String,
    pub(super) recovery_letter: String,
    pub(super) recovery_partition_number: Option<u32>,
    pub(super) identity: Identity,
    pub(super) carry: Option<ResolvedCarry>,
    pub(super) staged: StagedTweaks,
    pub(super) bitlocker: Option<BitLockerPlan>,
    pub(super) driver_commands: Vec<ExtraCommand>,
    pub(super) wipe_mode: Option<WipeMode>,
    pub(super) image_path: std::path::PathBuf,
    pub(super) image_file: String,
}

#[derive(Default)]
pub(super) struct Identity {
    pub(super) username: String,
    pub(super) computer_name: Option<String>,
    pub(super) timezone: Option<String>,
    pub(super) locale: Option<String>,
    pub(super) keyboard: Option<String>,
    pub(super) wifi: Vec<(String, String)>,
}

impl Identity {
    fn new(plan: &DeployPlan, options: &DriverOptions) -> Identity {
        let preseed = options.preseed.as_ref();
        return Identity {
            username: plan.username.clone(),
            computer_name: preseed.and_then(|preseed| preseed.computer_name.clone()),
            timezone: preseed.and_then(|preseed| preseed.timezone.clone()),
            locale: plan.locale.clone(),
            keyboard: plan.keyboard.clone(),
            wifi: Vec::new(),
        };
    }

    fn fill_region(&mut self, image_language: Option<String>) {
        let language = image_language
            .filter(|tag| intl::is_locale_tag(tag))
            .unwrap_or_else(|| String::from(FALLBACK_LANGUAGE));
        let locale = self.locale.get_or_insert(language);
        self.keyboard.get_or_insert_with(|| locale.clone());
        return;
    }

    fn adopt(&mut self, old: OldSettings, run: &mut Run) {
        for warning in &old.warnings {
            run.log
                .warn(format!("Couldn't carry over an old setting. {warning}"));
        }
        if self.username.is_empty() {
            self.username = old.username.unwrap_or_default();
        }
        for (label, current, previous) in [
            ("PC name", &mut self.computer_name, old.computer_name),
            ("timezone", &mut self.timezone, old.timezone),
            ("locale", &mut self.locale, old.locale),
            ("keyboard", &mut self.keyboard, old.keyboard),
        ] {
            if current.is_none()
                && let Some(value) = previous
            {
                run.log.info(format!("  Keeping the old {label}: {value}"));
                *current = Some(value);
            }
        }
        for (index, profile) in old.wifi.into_iter().enumerate() {
            if let Some(password) = &profile.password {
                crate::sys::register_secret(password);
            }
            run.log
                .info(format!("  Keeping the Wi-Fi network '{}'", profile.name));
            self.wifi.push((
                format!(r"{WIFI_FOLDER_RELATIVE}\{:02}.xml", index + 1),
                profile.xml,
            ));
        }
        return;
    }
}

pub(super) fn drop_bitlocker_without_tpm<'a>(
    options: &'a DriverOptions,
    run: &mut Run,
) -> Cow<'a, DriverOptions> {
    if options.encryption != EncryptionMode::BitLocker || run.backend.has_tpm() {
        return Cow::Borrowed(options);
    }
    run.backend.progress(NO_TPM_WARNING);
    run.log.warn(NO_TPM_WARNING);
    return Cow::Owned(DriverOptions {
        encryption: EncryptionMode::Auto,
        bitlocker_pin: None,
        ..options.clone()
    });
}

pub(super) fn preflight(
    plan: &DeployPlan,
    packs: &[Pack],
    options: &DriverOptions,
    run: &mut Run,
) -> Result<Prepared, String> {
    let mut failures: Vec<String> = Vec::new();
    let preserve_requested = matches!(plan.wipe_choice, Some(WipeChoice::Preserve));
    let offline_plan = match offline_partition_plan(&plan.partition_plan) {
        Ok(plan) => Some(plan),
        Err(err) => {
            failures.push(err);
            None
        }
    };
    let need_data = plan.partition_plan.partition(Role::Data).is_some();
    let initial_letters = match allocate_runtime_letters(need_data) {
        Ok(letters) => Some(letters),
        Err(err) => {
            failures.push(format!("Couldn't assign drive letters: {err}."));
            None
        }
    };
    let mut apply_root = initial_letters
        .as_ref()
        .map(|letters| volume_root(letters.windows))
        .unwrap_or_default();
    let mut windows_volume = initial_letters
        .as_ref()
        .map(|letters| volume_with_colon(letters.windows))
        .unwrap_or_default();
    let mut esp_volume = initial_letters
        .as_ref()
        .map(|letters| volume_with_colon(letters.esp))
        .unwrap_or_default();
    let mut recovery_letter = initial_letters
        .as_ref()
        .map(|letters| letters.recovery.to_string())
        .unwrap_or_default();
    let mut effective_letters: Option<VolumeLetters> = None;
    let mut recovery_partition_number = Some(offline::RECOVERY_PARTITION_NUMBER);
    let mut identity = Identity::new(plan, options);
    let mut carry_resolved: Option<ResolvedCarry> = None;
    let image_path = plan.image_path.as_ref();
    let tools = required_deploy_tools(options.encryption);
    let wipe_mode_opt = if matches!(plan.wipe_choice, Some(WipeChoice::Wipe)) {
        Some(effective_wipe_mode(plan, options))
    } else {
        None
    };
    if let Some(path) = image_path {
        run.note(&format!("Checking the install image: {}", path.display()));
        if let Err(err) = run.backend.check_image(path) {
            failures.push(err);
        }
    } else {
        run.note("Checking the install image");
        failures.push(String::from("No install image was chosen. Pass --image <path> pointing to install.wim or install.esd."));
    }
    run.note(&format!("Checking disk {}", plan.disk_number));
    if let Err(err) = run
        .backend
        .check_disk(plan.disk_number, &plan.disk_model, plan.disk_bytes)
    {
        failures.push(err);
    }
    run.note("Checking UEFI firmware");
    if let Err(err) = run.backend.check_uefi() {
        failures.push(err);
    }
    for tool in &tools {
        run.note(&format!("Checking tool {tool}"));
        if let Err(err) = run.backend.check_tool(tool) {
            if *tool == "manage-bde" {
                failures.push(manage_bde_missing_message(&err));
            } else {
                failures.push(err);
            }
        }
    }
    if options.encryption == EncryptionMode::BitLocker {
        run.note("Checking WinPE BitLocker components");
        if let Err(err) = run.backend.check_winpe_components() {
            failures.push(err);
        }
    }
    if let Some(mode) = wipe_mode_opt {
        run.note(&format!("Checking the wipe method ({})", mode.label()));
        match run
            .backend
            .precheck_wipe(plan.disk_number, mode, options.disk_bus)
        {
            Ok(method) => run.note(&format!("Wipe method: {method}")),
            Err(err) => failures.push(format!("Wipe check failed: {err}")),
        }
        let sources = image_path
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .chain(options.driver_paths.iter().cloned());
        for source in sources {
            match run.backend.is_on_disk(&source, plan.disk_number) {
                Ok(true) => failures.push(format!(
                    "{source} is on disk {}, which is about to be wiped. Move it to another disk first.",
                    plan.disk_number
                )),
                Ok(false) => {}
                Err(err) => failures.push(err),
            }
        }
    }
    run.note("Checking the install details");
    if plan.edition_index == 0 {
        failures.push(String::from("The Windows edition index must be 1 or more."));
    }
    if let Some(path) = image_path {
        let image_file = path.to_string_lossy().into_owned();
        if let Err(err) = offline::apply_image_command(&image_file, plan.edition_index, &apply_root)
        {
            failures.push(err);
        }
    }
    if let Err(err) = offline::bcdboot_command(&windows_volume, &esp_volume) {
        failures.push(err);
    }
    if let (Some(letters), Some(offline_plan)) = (&initial_letters, &offline_plan)
        && let Err(err) = offline::diskpart_script(plan.disk_number, offline_plan, letters)
    {
        failures.push(format!("Can't build the disk partition script: {err}"));
    }
    let staged = match route_tweaks(packs, &plan.tweak_ids, plan.target_os, plan.target_build) {
        Ok(staged) => Some(staged),
        Err(err) => {
            failures.push(err);
            None
        }
    };
    if !failures.is_empty() {
        return Err(refuse(&failures, run));
    }
    if preserve_requested {
        run.note("Checking the existing Windows install");
        let kept = resolve_preserve(plan, options, &mut identity, run).and_then(|resolved| {
            let volumes = prepare_kept_partition(plan, &resolved, initial_letters.as_ref(), run)?;
            return Ok((resolved, volumes));
        });
        match kept {
            Ok((resolved, (effective, recovery_partition))) => {
                recovery_partition_number = recovery_partition;
                apply_root.clone_from(&resolved.source_root);
                windows_volume = volume_with_colon(effective.windows);
                esp_volume = volume_with_colon(effective.esp);
                recovery_letter = effective.recovery.to_string();
                run.log.rebase(&apply_root);
                effective_letters = Some(effective);
                carry_resolved = Some(resolved);
            }
            Err(err) => failures.push(err),
        }
    }
    if let Some(path) = image_path {
        identity.fill_region(run.backend.image_language(path, plan.edition_index));
    }
    if identity.username.is_empty() && failures.is_empty() {
        failures.push(String::from(
            "No username was given. Set credentials.username in the config.",
        ));
    }
    let bitlocker_plan_opt = match options.encryption {
        EncryptionMode::Auto | EncryptionMode::None => None,
        EncryptionMode::BitLocker => {
            run.note("Checking the BitLocker setup");
            match plan_bitlocker(options, &windows_volume) {
                Ok(bitlocker) => Some(bitlocker),
                Err(err) => {
                    failures.push(format!("BitLocker: {err}"));
                    None
                }
            }
        }
    };
    let driver_commands = if options.driver_paths.is_empty() {
        Vec::new()
    } else {
        let path_count = options.driver_paths.len();
        let path_noun = if path_count == 1 { "path" } else { "paths" };
        run.note(&format!("Checking {path_count} driver {path_noun}"));
        match driver_injection_commands(&apply_root, &options.driver_paths) {
            Ok(commands) => commands,
            Err(err) => {
                failures.push(format!("Drivers: {err}"));
                Vec::new()
            }
        }
    };
    if !failures.is_empty() {
        let message = refuse(&failures, run);
        run.release_letters_best_effort();
        return Err(message);
    }
    let Some(offline_plan) = offline_plan else {
        return Err(String::from(
            "Can't start the install: missing partition layout.",
        ));
    };
    let Some(staged) = staged else {
        return Err(String::from("Can't start the install: missing tweak list."));
    };
    let Some(image_path) = image_path else {
        return Err(String::from(
            "Can't start the install: no install image was chosen.",
        ));
    };
    let Some(initial_letters) = initial_letters else {
        return Err(String::from(
            "Can't start the install: missing drive letters.",
        ));
    };
    let letters = effective_letters.unwrap_or(initial_letters);
    run.log.info(format!(
        "  Drive letters: Windows={}, ESP={}, recovery={}{}",
        volume_with_colon(letters.windows),
        volume_with_colon(letters.esp),
        volume_with_colon(letters.recovery),
        letters
            .data
            .map(|letter| format!(", data={}", volume_with_colon(letter)))
            .unwrap_or_default()
    ));
    if effective_letters.is_none() {
        run.release_volume_letters(&letters);
    }
    if carry_resolved.is_some() {
        run.log.enable_target();
    }
    let image_file = image_path.to_string_lossy().into_owned();
    let offline_ids = staged
        .offline
        .iter()
        .map(|tweak| tweak.id.clone())
        .collect::<Vec<String>>();
    let winpe_list = if offline_ids.is_empty() {
        String::from("none")
    } else {
        offline_ids.join(", ")
    };
    let logon_list = if staged.logon.is_empty() {
        String::from("none")
    } else {
        staged.logon.join(", ")
    };
    run.log.info(format!(
        "Tweaks applied in WinPE: {winpe_list}. Applied again at first sign-in: {logon_list}."
    ));
    return Ok(Prepared {
        offline_plan,
        letters,
        apply_root,
        windows_volume,
        esp_volume,
        recovery_letter,
        recovery_partition_number,
        identity,
        carry: carry_resolved,
        staged,
        bitlocker: bitlocker_plan_opt,
        driver_commands,
        wipe_mode: wipe_mode_opt,
        image_path: image_path.clone(),
        image_file,
    });
}

fn refuse(failures: &[String], run: &mut Run) -> String {
    for failure in failures {
        run.log.error(format!("Can't start the install: {failure}"));
    }
    return format!("Can't start the install: {}", failures.join("; "));
}

fn resolve_preserve(
    plan: &DeployPlan,
    options: &DriverOptions,
    identity: &mut Identity,
    run: &mut Run,
) -> Result<ResolvedCarry, String> {
    let mut probe = run
        .backend
        .detect_carry(plan)
        .map_err(|err| format!("Couldn't check for an existing Windows install: {err}."))?
        .ok_or_else(|| {
            String::from(
                "You asked to keep old files, but no existing Windows install was found on the target disk.",
            )
        })?;
    let mut protected = false;
    if probe.encrypted {
        run.backend
            .check_tool("manage-bde")
            .map_err(|err| manage_bde_missing_message(&err))?;
        run.backend.check_winpe_components()?;
        if probe.source_locked {
            probe = unlock_source(plan, options, probe, run)?;
        }
        let status = bitlocker_protected_command(&probe.source_drive);
        protected = run.backend.run_carry_command(&status)?.code == 0;
        run.log.info(format!(
            "  The old Windows drive {} is encrypted with BitLocker (protection {})",
            probe.source_drive,
            if protected { "on" } else { "off" }
        ));
    }
    let old = run.backend.read_old_settings(&probe.source_root);
    identity.adopt(old, run);
    let old_name = run.backend.free_old_name(&probe.source_root)?;
    return Ok(resolve_carry(&probe, protected, old_name));
}

fn unlock_source(
    plan: &DeployPlan,
    options: &DriverOptions,
    probe: CarryProbe,
    run: &mut Run,
) -> Result<CarryProbe, String> {
    let drive = &probe.source_drive;
    run.log.info(format!("  Unlocking BitLocker drive {drive}"));
    let mut keys: Vec<BitLockerKey> = options.carry_unlock.iter().cloned().collect();
    keys.extend(run.backend.saved_bitlocker_keys(plan.disk_number));
    if keys.is_empty() {
        require_source_unlocked(true, None, drive)?;
    }
    let mut problem = String::new();
    for key in &keys {
        if let BitLockerKey::RecoveryPassword(password) = key {
            crate::sys::register_secret(password);
        }
        let command = bitlocker_unlock_command(drive, key)?;
        run.log.command_text(&command.render());
        let result = run
            .backend
            .run_carry_command(&command)
            .map_err(|err| crate::sys::redact(&err))?;
        log_carry_output(&mut run.log, &result.output);
        if result.code != 0 {
            if problem.is_empty() {
                problem = crate::sys::redact(result.output.trim());
            }
            continue;
        }
        return match run.backend.detect_carry(plan) {
            Ok(Some(unlocked)) if !unlocked.source_locked => Ok(unlocked),
            Ok(Some(_)) => Err(format!("Drive {drive} is still locked by BitLocker.")),
            Ok(None) => Err(format!(
                "Drive {drive} was unlocked, but it holds no Windows install."
            )),
            Err(err) => Err(format!(
                "Couldn't look for your old files after unlocking: {err}."
            )),
        };
    }
    return Err(format!(
        "Couldn't unlock the old Windows drive {drive} with any of {} recovery keys: {problem}",
        keys.len()
    ));
}

fn prepare_kept_partition(
    plan: &DeployPlan,
    resolved: &ResolvedCarry,
    initial: Option<&VolumeLetters>,
    run: &mut Run,
) -> Result<(VolumeLetters, Option<u32>), String> {
    let initial = initial
        .ok_or_else(|| String::from("Couldn't assign drive letters for keeping your old files."))?;
    let effective = keep_partition_effective_letters(&resolved.source_root, initial)?;
    run.set_release_letters(vec![effective.esp, effective.recovery]);
    let recovery_partition = run
        .backend
        .prepare_keep_partition_volumes(plan.disk_number, effective.esp, effective.recovery)
        .map_err(|err| format!("Couldn't prepare the disk for keeping your old files: {err}"))?;
    return Ok((effective, recovery_partition));
}

fn plan_bitlocker(options: &DriverOptions, windows_volume: &str) -> Result<BitLockerPlan, String> {
    let protector = options
        .bitlocker_pin
        .as_deref()
        .map(str::trim)
        .filter(|pin| !pin.is_empty())
        .map_or(BitLockerProtector::Tpm, |pin| {
            BitLockerProtector::TpmPin(pin.to_owned())
        });
    let mut export = options.bitlocker_export.clone();
    if export.file_path.is_none() && !export.show_on_screen {
        export.file_path = Some(String::from(DEFAULT_RECOVERY_FILE));
    }
    let export = export_with_volume_identity(&export);
    let bitlocker = bitlocker_plan(windows_volume, DEFAULT_SYSTEM_VOLUME, &protector, &export)?;
    crate::sys::register_secrets(bitlocker.secrets.iter().map(String::as_str));
    return Ok(bitlocker);
}

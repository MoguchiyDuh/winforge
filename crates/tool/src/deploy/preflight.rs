use crate::deploy::carry::{Mechanism, require_source_unlocked};
use crate::deploy::config::{EncryptionMode, WipeMode};
use crate::deploy::driver::{
    DriverOptions, effective_wipe_mode, manage_bde_missing_message, offline_partition_plan,
    required_deploy_tools, wipe_mode_summary,
};
use crate::deploy::extras::{
    BitLockerPlan, BitLockerProtector, DEFAULT_SYSTEM_VOLUME, ExtraCommand, bitlocker_plan,
    driver_injection_commands,
};
use crate::deploy::layout::Role;
use crate::deploy::letters::{
    allocate_runtime_letters, keep_partition_effective_letters, volume_root, volume_with_colon,
};
use crate::deploy::offline_tweaks::{StagedTweaks, route_tweaks};
use crate::deploy::plan::{DeployPlan, WipeChoice};
use crate::deploy::preserve::{
    ResolvedCarry, carry_failure_message, export_with_volume_identity, log_carry_output,
    resolve_carry,
};
use crate::deploy::run::Run;
use crate::offline::{self, VolumeLetters};
use crate::schema::Pack;

pub(super) struct Prepared {
    pub(super) offline_plan: offline::PartitionPlan,
    pub(super) letters: VolumeLetters,
    pub(super) apply_root: String,
    pub(super) windows_volume: String,
    pub(super) esp_volume: String,
    pub(super) recovery_letter: String,
    pub(super) recovery_partition_number: u32,
    pub(super) keep_carry: bool,
    pub(super) preserve_reinstall: bool,
    pub(super) carry: Option<ResolvedCarry>,
    pub(super) staged: StagedTweaks,
    pub(super) bitlocker: Option<BitLockerPlan>,
    pub(super) driver_commands: Vec<ExtraCommand>,
    pub(super) wipe_mode: Option<WipeMode>,
    pub(super) image_path: std::path::PathBuf,
    pub(super) image_file: String,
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
    let mut recovery_partition_number = offline::RECOVERY_PARTITION_NUMBER;
    let mut preserve_reinstall = false;
    let mut carry_resolved: Option<ResolvedCarry> = None;
    let image_path = plan.image_path.as_ref();
    let mut tools = required_deploy_tools(options.encryption);
    if preserve_requested && !tools.contains(&"manage-bde") {
        tools.push("manage-bde");
    }
    let wipe_mode_opt = if matches!(plan.wipe_choice, Some(WipeChoice::Wipe)) {
        Some(effective_wipe_mode(plan, options))
    } else {
        None
    };
    match image_path {
        Some(path) => {
            run.note(&format!("Checking the install image: {}", path.display()));
            if let Err(err) = run.backend.check_image(path) {
                failures.push(err);
            }
        }
        None => {
            run.note("Checking the install image");
            failures.push(String::from("No install image was chosen. Pass --image <path> pointing to install.wim or install.esd."));
        }
    }
    run.note(&format!("Checking disk {}", plan.disk_number));
    if let Err(err) =
        run.backend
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
    if options.encryption == EncryptionMode::BitLocker || preserve_requested {
        run.note("Checking WinPE BitLocker components");
        if let Err(err) = run.backend.check_winpe_components() {
            failures.push(err);
        }
    }
    if let Some(mode) = wipe_mode_opt {
        run.note(&format!("Checking the wipe method ({})", mode.label()));
        if let Err(err) = run.backend.precheck_wipe(plan.disk_number, mode, options.disk_bus) {
            failures.push(format!("Wipe check failed: {err}"));
        }
    }
    if preserve_requested {
        run.note("Checking the wipe method (quick)");
        if let Err(err) = run.backend.precheck_wipe(plan.disk_number, WipeMode::Quick, options.disk_bus)
        {
            failures.push(format!("Wipe check failed: {err}"));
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
        for failure in &failures {
            run.log.error(format!("Can't start the install: {failure}"));
        }
        let message = failures.join("; ");
        return Err(format!("Can't start the install: {message}"));
    }
    if preserve_requested {
        run.note("Checking the existing Windows install");
        match run.backend.detect_carry(plan) {
            Ok(Some(probe)) => {
                let probe = if probe.source_locked {
                    match require_source_unlocked(
                        true,
                        options.carry_unlock.as_ref(),
                        &probe.source_drive,
                    ) {
                        Ok(Some(unlock)) => {
                            run.log.info(format!(
                                "  Unlocking BitLocker drive {}",
                                probe.source_drive
                            ));
                            run.log.command_text(&unlock.render());
                            match run.backend.run_carry_command(&unlock) {
                                Ok(result) => {
                                    log_carry_output(&mut run.log, &result.output);
                                    if result.code != 0 {
                                        failures.push(carry_failure_message(
                                            &format!(
                                                "Couldn't unlock the old Windows drive: {} failed with exit code {}.",
                                                crate::sys::redact(&unlock.render()),
                                                result.code
                                            ),
                                            &crate::sys::redact(&result.output),
                                        ));
                                        None
                                    } else {
                                        match run.backend.detect_carry(plan) {
                                            Ok(Some(unlocked)) if !unlocked.source_locked => {
                                                Some(unlocked)
                                            }
                                            Ok(Some(_)) => {
                                                failures.push(format!(
                                                    "Drive {} is still locked by BitLocker after unlocking. Check the recovery password or key.",
                                                    probe.source_drive
                                                ));
                                                None
                                            }
                                            Ok(None) => {
                                                failures.push(String::from(
                                                    "No existing Windows install was found on the target disk after unlocking. Choose another disk or don't keep old files.",
                                                ));
                                                None
                                            }
                                            Err(err) => {
                                                failures.push(format!(
                                                    "Couldn't look for your old files after unlocking: {err}."
                                                ));
                                                None
                                            }
                                        }
                                    }
                                }
                                Err(err) => {
                                    failures.push(format!(
                                        "Couldn't unlock the old Windows drive: {}.",
                                        crate::sys::redact(&err)
                                    ));
                                    None
                                }
                            }
                        }
                        Ok(None) => Some(probe),
                        Err(err) => {
                            failures.push(err);
                            None
                        }
                    }
                } else {
                    Some(probe)
                };
                if let Some(probe) = probe {
                    match resolve_carry(plan, options, &probe, &apply_root) {
                        Ok(resolved) => {
                            if resolved.plan.mechanism == Mechanism::KeepPartitionMovePrune {
                                if let Some(initial) = initial_letters.as_ref() {
                                    match keep_partition_effective_letters(&resolved, initial) {
                                        Ok((effective, esp_assign)) => {
                                            let mut assigned = Vec::new();
                                            if let Some(esp) = esp_assign {
                                                assigned.push(esp);
                                            }
                                            assigned.push(effective.recovery);
                                            run.set_release_letters(assigned);
                                            match run.backend.prepare_keep_partition_volumes(
                                                plan.disk_number,
                                                esp_assign,
                                                effective.recovery,
                                            ) {
                                                Ok(recovery_partition) => {
                                                    recovery_partition_number = recovery_partition;
                                                    apply_root = resolved.source_root.clone();
                                                    windows_volume =
                                                        volume_with_colon(effective.windows);
                                                    esp_volume = volume_with_colon(effective.esp);
                                                    recovery_letter =
                                                        effective.recovery.to_string();
                                                    run.log.rebase(apply_root.clone());
                                                    effective_letters = Some(effective);
                                                }
                                                Err(err) => {
                                                    failures.push(format!(
                                                        "Couldn't prepare the disk for keeping your old files: {err}."
                                                    ));
                                                }
                                            }
                                        }
                                        Err(err) => failures.push(err),
                                    }
                                } else {
                                    failures.push(String::from(
                                        "Couldn't assign drive letters for keeping your old files.",
                                    ));
                                }
                            } else {
                                preserve_reinstall = true;
                                run.log.info(format!(
                                    "  To keep your old files, winforge must first clear the old partition layout with a quick wipe: {}",
                                    wipe_mode_summary(WipeMode::Quick)
                                ));
                            }
                            carry_resolved = Some(resolved);
                        }
                        Err(err) => failures.push(err),
                    }
                }
            }
            Ok(None) => failures.push(String::from(
                "You asked to keep old files, but no existing Windows install was found on the target disk.",
            )),
            Err(err) => failures.push(format!("Couldn't check for an existing Windows install: {err}.")),
        }
    }
    let bitlocker_plan_opt = match options.encryption {
        EncryptionMode::None => None,
        EncryptionMode::BitLocker => {
            run.note("Checking the BitLocker setup");
            let protector = match options
                .bitlocker_pin
                .as_deref()
                .map(str::trim)
                .filter(|pin| !pin.is_empty())
            {
                Some(pin) => BitLockerProtector::TpmPin(pin.to_owned()),
                None => BitLockerProtector::Tpm,
            };
            let export = export_with_volume_identity(&options.bitlocker_export);
            match bitlocker_plan(
                &windows_volume,
                DEFAULT_SYSTEM_VOLUME,
                &protector,
                &export,
            ) {
                Ok(bitlocker) => {
                    crate::sys::register_secrets(bitlocker.secrets.iter().map(String::as_str));
                    Some(bitlocker)
                }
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
        for failure in &failures {
            run.log.error(format!("Can't start the install: {failure}"));
        }
        run.release_letters_best_effort();
        let message = failures.join("; ");
        return Err(format!("Can't start the install: {message}"));
    }
    let Some(offline_plan) = offline_plan else {
        return Err(String::from("Can't start the install: missing partition layout."));
    };
    let Some(staged) = staged else {
        return Err(String::from("Can't start the install: missing tweak list."));
    };
    let Some(image_path) = image_path else {
        return Err(String::from("Can't start the install: no install image was chosen."));
    };
    let Some(initial_letters) = initial_letters else {
        return Err(String::from("Can't start the install: missing drive letters."));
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
    let keep_carry = matches!(
        &carry_resolved,
        Some(resolved) if resolved.plan.mechanism == Mechanism::KeepPartitionMovePrune
    );
    if keep_carry {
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
        keep_carry,
        preserve_reinstall,
        carry: carry_resolved,
        staged,
        bitlocker: bitlocker_plan_opt,
        driver_commands,
        wipe_mode: wipe_mode_opt,
        image_path: image_path.to_path_buf(),
        image_file,
    });
}

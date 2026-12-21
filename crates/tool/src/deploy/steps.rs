use crate::deploy::carry::Mechanism;
use crate::deploy::config::WipeMode;
use crate::deploy::driver::{
    DriverOptions, EXE_DEST, EXE_RELATIVE, UNATTEND_RELATIVE, emit_progress, usb_answer_candidates,
    wipe_mode_summary,
};
use crate::deploy::extras::BITLOCKER_FIRSTBOOT_RELATIVE;
use crate::deploy::letters::volume_root;
use crate::deploy::offline_tweaks::{
    apply_fve_pin_policy, bitlocker_pin_enabled, execute_offline_batches, journal_seed_tweaks,
};
use crate::deploy::plan::DeployPlan;
use crate::deploy::preflight::Prepared;
use crate::deploy::preserve::{
    cleanup_bitlocker_preprovision, keep_partition_diskpart_script, run_carry_command_logged,
    run_carry_commands, run_robocopy_jobs,
};
use crate::deploy::run::Run;
use crate::offline::{self, OfflineImage};
use crate::unattend;

pub(super) enum Step {
    CarryOver,
    Wipe(WipeMode),
    ClearOldLayout,
    Partition,
    ApplyImage,
    RestoreCarry,
    InjectDrivers,
    OfflineTweaks,
    SeedUndo,
    SetupFiles,
    BootFiles,
    Recovery,
    HideRecovery,
    BitLocker,
    CleanUsb,
    Restart(bool),
}

#[derive(Default)]
pub(super) struct StepOutput {
    pub(super) journal_path: Option<String>,
}

pub(super) fn plan_steps(prepared: &Prepared, options: &DriverOptions) -> Vec<Step> {
    let mut steps: Vec<Step> = Vec::new();
    if prepared.carry.is_some() {
        steps.push(Step::CarryOver);
    }
    if let Some(mode) = prepared.wipe_mode {
        steps.push(Step::Wipe(mode));
    }
    if !prepared.keep_carry && prepared.preserve_reinstall {
        steps.push(Step::ClearOldLayout);
    }
    if !prepared.keep_carry {
        steps.push(Step::Partition);
    }
    steps.push(Step::ApplyImage);
    if matches!(
        &prepared.carry,
        Some(carry) if carry.plan.mechanism == Mechanism::FormatStageRestore
    ) {
        steps.push(Step::RestoreCarry);
    }
    if !prepared.driver_commands.is_empty() {
        steps.push(Step::InjectDrivers);
    }
    steps.push(Step::OfflineTweaks);
    steps.push(Step::SeedUndo);
    steps.push(Step::SetupFiles);
    steps.push(Step::BootFiles);
    steps.push(Step::Recovery);
    steps.push(Step::HideRecovery);
    if prepared.bitlocker.is_some() {
        steps.push(Step::BitLocker);
    }
    steps.push(Step::CleanUsb);
    steps.push(Step::Restart(options.reboot));
    return steps;
}

pub(super) fn label(step: &Step, plan: &DeployPlan, prepared: &Prepared) -> String {
    return match step {
        Step::CarryOver => String::from("Moving your old files aside"),
        Step::Wipe(mode) => format!("Wiping disk {} ({})", plan.disk_number, mode.label()),
        Step::ClearOldLayout => format!(
            "Clearing the old partitions on disk {}",
            plan.disk_number
        ),
        Step::Partition => format!("Creating partitions on disk {}", plan.disk_number),
        Step::ApplyImage => String::from("Copying Windows to the disk"),
        Step::RestoreCarry => String::from("Putting your old files into Windows.old"),
        Step::InjectDrivers => String::from("Adding drivers"),
        Step::OfflineTweaks => {
            let count = prepared.staged.offline.len();
            let noun = if count == 1 { "tweak" } else { "tweaks" };
            format!("Applying {count} {noun} to the new Windows")
        }
        Step::SeedUndo => String::from("Saving undo information"),
        Step::SetupFiles => String::from("Writing setup files"),
        Step::BootFiles => String::from("Making the disk bootable"),
        Step::Recovery => String::from("Setting up the recovery environment"),
        Step::HideRecovery => String::from("Hiding the recovery partition"),
        Step::BitLocker => String::from("Turning on BitLocker"),
        Step::CleanUsb => String::from("Removing answer files from the USB stick"),
        Step::Restart(true) => String::from("Done, restarting"),
        Step::Restart(false) => String::from("Done (restart skipped)"),
    };
}

pub(super) fn run_step(
    step: &Step,
    plan: &DeployPlan,
    options: &DriverOptions,
    prepared: &mut Prepared,
    run: &mut Run,
    step_index: usize,
    total: usize,
) -> Result<StepOutput, (String, String)> {
    let outcome: Result<StepOutput, (String, String)> = (|| {
        match step {
            Step::CarryOver => {
                let Some(carry) = prepared.carry.as_ref() else {
                    return Ok(StepOutput::default());
                };
                if let Some(warning) = &carry.plan.warning {
                    run.log.warn(format!("  Warning: {warning}"));
                }
                if let Some(unlock) = &carry.plan.unlock_command
                    && let Err(err) = run_carry_command_logged(run.backend, unlock, &mut run.log)
                {
                    return Err((String::from("Couldn't unlock the old Windows drive"), err));
                }
                match carry.plan.mechanism {
                    Mechanism::KeepPartitionMovePrune => {
                        let keep_script = keep_partition_diskpart_script(plan.disk_number);
                        run.log.info(format!(
                            "  Keeping the old partition layout on disk {} without cleaning or formatting it",
                            plan.disk_number
                        ));
                        for line in keep_script.lines() {
                            run.log.info(format!("  diskpart> {line}"));
                        }
                        if let Err(err) = run.backend.run_diskpart_script(&keep_script) {
                            return Err((String::from("Couldn't prepare the old disk layout"), err));
                        }
                        run.log.info(String::from("  Preparing your old files"));
                        if let Err(err) =
                            run_carry_commands(run.backend, &carry.plan.pre_commands, &mut run.log)
                        {
                            return Err((String::from("Couldn't prepare your old files"), err));
                        }
                        run.log.info(String::from("  Moving your old files"));
                        if let Err(err) =
                            run_robocopy_jobs(run.backend, &carry.plan.carry_out_jobs, &mut run.log)
                        {
                            return Err((String::from("Couldn't move your old files"), err));
                        }
                        run.log.info(String::from("  Cleaning up your old files"));
                        if let Err(err) =
                            run_carry_commands(run.backend, &carry.plan.prune_commands, &mut run.log)
                        {
                            return Err((String::from("Couldn't clean up your old files"), err));
                        }
                    }
                    Mechanism::FormatStageRestore => {
                        run.log.info(String::from("  Preparing to copy your old files aside"));
                        if let Err(err) =
                            run_carry_commands(run.backend, &carry.plan.pre_commands, &mut run.log)
                        {
                            return Err((String::from("Couldn't prepare your old files"), err));
                        }
                        run.set_failure_cleanup(carry.plan.post_commands.clone());
                        run.log.info(String::from("  Copying your old files aside"));
                        if let Err(err) =
                            run_robocopy_jobs(run.backend, &carry.plan.carry_out_jobs, &mut run.log)
                        {
                            return Err((String::from("Couldn't copy your old files aside"), err));
                        }
                    }
                }
                return Ok(StepOutput::default());
            }
            Step::Wipe(mode) => {
                let mode = *mode;
                let prefix = format!("[{step_index}/{total}]");
                run.log.info(format!("  {}", wipe_mode_summary(mode)));
                let log = &mut run.log;
                let backend = &mut *run.backend;
                let result = backend.wipe_disk(
                    plan.disk_number,
                    mode,
                    options.disk_bus,
                    &mut |line| {
                        log.info(format!("  Wipe: {line}"));
                        emit_progress(&format!("{prefix} Wipe: {line}"));
                    },
                );
                if let Err(err) = result {
                    return Err((String::from("Couldn't wipe the disk"), err));
                }
                return Ok(StepOutput::default());
            }
            Step::ClearOldLayout => {
                let prefix = format!("[{step_index}/{total}]");
                run.log.info(format!(
                    "  Quick wipe: {}",
                    wipe_mode_summary(WipeMode::Quick)
                ));
                let log = &mut run.log;
                let backend = &mut *run.backend;
                let result = backend.wipe_disk(
                    plan.disk_number,
                    WipeMode::Quick,
                    options.disk_bus,
                    &mut |line| {
                        log.info(format!("  Clear old layout: {line}"));
                        emit_progress(&format!("{prefix} Clear old layout: {line}"));
                    },
                );
                if let Err(err) = result {
                    return Err((String::from("Couldn't clear the old partition layout"), err));
                }
                return Ok(StepOutput::default());
            }
            Step::Partition => {
                let diskpart = match offline::diskpart_script(
                    plan.disk_number,
                    &prepared.offline_plan,
                    &prepared.letters,
                ) {
                    Ok(script) => script,
                    Err(err) => return Err((String::from("Couldn't build the partition script"), err)),
                };
                for line in diskpart.lines() {
                    run.log.info(format!("  diskpart> {line}"));
                }
                if let Err(err) = run.backend.partition_disk(
                    plan.disk_number,
                    &prepared.offline_plan,
                    &prepared.letters,
                ) {
                    return Err((String::from("Couldn't create the partitions"), err));
                }
                let mut roots: Vec<(&str, String)> = vec![
                    ("Windows", volume_root(prepared.letters.windows)),
                    ("ESP", volume_root(prepared.letters.esp)),
                    ("Recovery", volume_root(prepared.letters.recovery)),
                ];
                if let Some(data) = prepared.letters.data {
                    roots.push(("Data", volume_root(data)));
                }
                run.log.info(format!(
                    "  Checking target volumes: {}",
                    roots
                        .iter()
                        .map(|(label, root)| format!("{label}={root}"))
                        .collect::<Vec<String>>()
                        .join(", ")
                ));
                for (label, root) in &roots {
                    match run.backend.path_exists(root) {
                        Ok(true) => {}
                        Ok(false) => {
                            return Err((
                                String::from("Couldn't check the new volumes"),
                                format!(
                                    "Can't find the {label} volume at {root} after partitioning."
                                ),
                            ));
                        }
                        Err(err) => {
                            return Err((
                                String::from("Couldn't check the new volumes"),
                                format!("Can't open the {label} volume at {root}: {err}."),
                            ));
                        }
                    }
                }
                run.log.enable_target();
                return Ok(StepOutput::default());
            }
            Step::ApplyImage => {
                let apply_command = match offline::apply_image_command(
                    &prepared.image_file,
                    plan.edition_index,
                    &prepared.apply_root,
                ) {
                    Ok(command) => command,
                    Err(err) => return Err((String::from("Couldn't build the Windows image copy command"), err)),
                };
                run.log.command(&apply_command);
                if let Err(err) = run.backend.apply_image(
                    &prepared.image_file,
                    plan.edition_index,
                    &prepared.apply_root,
                ) {
                    return Err((String::from("Couldn't copy Windows to the disk"), err));
                }
                return Ok(StepOutput::default());
            }
            Step::RestoreCarry => {
                let Some(carry) = prepared.carry.as_ref() else {
                    return Ok(StepOutput::default());
                };
                if let Err(err) =
                    run_robocopy_jobs(run.backend, &carry.plan.restore_jobs, &mut run.log)
                {
                    return Err((String::from("Couldn't put your old files back"), err));
                }
                if let Err(err) =
                    run_carry_commands(run.backend, &carry.plan.post_commands, &mut run.log)
                {
                    return Err((String::from("Couldn't finish restoring your old files"), err));
                }
                run.clear_failure_cleanup();
                return Ok(StepOutput::default());
            }
            Step::InjectDrivers => {
                for command in &prepared.driver_commands {
                    run.log.command_text(&command.render());
                    if let Err(err) = run.backend.run_extra_command(command) {
                        return Err((String::from("Couldn't add the drivers"), err));
                    }
                }
                return Ok(StepOutput::default());
            }
            Step::OfflineTweaks => {
                let image = match OfflineImage::new(&prepared.apply_root) {
                    Ok(image) => image,
                    Err(err) => return Err((String::from("Couldn't open the installed Windows image"), err)),
                };
                if let Err(err) = execute_offline_batches(&image, &prepared.staged.offline, run) {
                    return Err((String::from("Couldn't apply tweaks to the new Windows"), err));
                }
                return Ok(StepOutput::default());
            }
            Step::SeedUndo => {
                let image = match OfflineImage::new(&prepared.apply_root) {
                    Ok(image) => image,
                    Err(err) => return Err((String::from("Couldn't open the installed Windows image"), err)),
                };
                let seeds = journal_seed_tweaks(&prepared.staged.offline);
                let journal_path = match run.backend.seed_journal(&image, &seeds) {
                    Ok(path) => path,
                    Err(err) => return Err((String::from("Couldn't save undo information"), err)),
                };
                run.log.info(format!("  Undo information saved to {journal_path}"));
                return Ok(StepOutput {
                    journal_path: Some(journal_path),
                });
            }
            Step::SetupFiles => {
                let first_logon = [unattend::firstboot_logon_command()];
                let tweak_count = prepared.staged.logon.len();
                let tweak_noun = if tweak_count == 1 { "tweak" } else { "tweaks" };
                let restart = if prepared.staged.reboot { "yes" } else { "no" };
                run.log.info(format!(
                    "  First sign-in commands: {} ({tweak_count} {tweak_noun}, restart after: {restart})",
                    first_logon.len()
                ));
                let xml = unattend::deploy_answer(&unattend::DeployAnswer {
                    username: &plan.username,
                    password: &plan.password,
                    computer_name: options
                        .preseed
                        .as_ref()
                        .and_then(|plan| plan.computer_name.as_deref()),
                    timezone: options
                        .preseed
                        .as_ref()
                        .and_then(|plan| plan.timezone.as_deref()),
                    input_locale: plan.keyboard.as_deref(),
                    locale: plan.locale.as_deref(),
                    first_logon: &first_logon,
                });
                let unattend_path = format!("{}{}", prepared.apply_root, UNATTEND_RELATIVE);
                if let Err(err) = run.backend.write_file(&unattend_path, xml.as_bytes()) {
                    return Err((String::from("Couldn't write the Windows answer file"), err));
                }
                run.log.info(format!(
                    "  Wrote {unattend_path} ({} bytes)",
                    xml.len()
                ));
                if let Some(preseed) = &options.preseed {
                    for file in &preseed.files {
                        let path = format!("{}{}", prepared.apply_root, file.relative_path);
                        if let Err(err) = run.backend.write_file(&path, file.contents.as_bytes()) {
                            return Err((String::from("Couldn't write the setup files"), err));
                        }
                        run.log.info(format!(
                            "  Wrote setup file {path} ({} bytes)",
                            file.contents.len()
                        ));
                    }
                }
                let mut setup_lines: Vec<String> = Vec::new();
                if let Some(preseed) = &options.preseed {
                    setup_lines.extend(preseed.firstboot_lines());
                }
                if let Some(bitlocker) = &prepared.bitlocker {
                    setup_lines.extend(bitlocker.firstboot_lines.iter().cloned());
                    let script_path =
                        format!("{}{}", prepared.apply_root, BITLOCKER_FIRSTBOOT_RELATIVE);
                    if let Err(err) = run
                        .backend
                        .write_file(&script_path, bitlocker.firstboot_script.as_bytes())
                    {
                        return Err((String::from("Couldn't write the BitLocker first sign-in script"), err));
                    }
                    run.log.info(format!(
                        "  Wrote {script_path} ({} bytes; deletes itself when done)",
                        bitlocker.firstboot_script.len()
                    ));
                }
                if let Some(carry) = &prepared.carry
                    && let Some(reown) = &carry.plan.firstboot
                {
                    setup_lines.extend(reown.render_lines());
                }
                let firstboot_script = unattend::firstboot_script(
                    &setup_lines,
                    &prepared.staged.logon,
                    prepared.staged.reboot,
                    EXE_DEST,
                );
                let firstboot_path = format!(
                    "{}{}",
                    prepared.apply_root,
                    unattend::FIRSTBOOT_SCRIPT_RELATIVE
                );
                if let Err(err) = run
                    .backend
                    .write_file(&firstboot_path, firstboot_script.as_bytes())
                {
                    return Err((String::from("Couldn't write the first sign-in script"), err));
                }
                let tweak_count = prepared.staged.logon.len();
                let tweak_noun = if tweak_count == 1 { "tweak" } else { "tweaks" };
                run.log.info(format!(
                    "  Wrote {firstboot_path} ({} bytes, {tweak_count} {tweak_noun})",
                    firstboot_script.len()
                ));
                for line in &setup_lines {
                    run.log.info(format!("  setup: {line}"));
                }
                let exe_path = format!("{}{}", prepared.apply_root, EXE_RELATIVE);
                if let Err(err) = run.backend.copy_exe(&exe_path) {
                    return Err((String::from("Couldn't copy winforge.exe"), err));
                }
                run.log.info(format!("  Copied winforge.exe to {exe_path}"));
                if prepared.bitlocker.is_some() && bitlocker_pin_enabled(options) {
                    run.log.info(String::from("  Setting the BitLocker startup PIN policy"));
                    let image = match OfflineImage::new(&prepared.apply_root) {
                        Ok(image) => image,
                        Err(err) => return Err((String::from("Couldn't open the installed Windows image"), err)),
                    };
                    if let Err(err) = apply_fve_pin_policy(&image, run.backend, &mut run.log) {
                        return Err((String::from("Couldn't set the BitLocker startup PIN policy"), err));
                    }
                }
                return Ok(StepOutput::default());
            }
            Step::BootFiles => {
                let boot_command =
                    match offline::bcdboot_command(&prepared.windows_volume, &prepared.esp_volume) {
                        Ok(command) => command,
                        Err(err) => return Err((String::from("Couldn't build the boot files command"), err)),
                    };
                run.log.command(&boot_command);
                if let Err(err) =
                    run.backend
                        .install_boot_files(&prepared.windows_volume, &prepared.esp_volume)
                {
                    return Err((String::from("Couldn't make the disk bootable"), err));
                }
                return Ok(StepOutput::default());
            }
            Step::Recovery => {
                let reagentc_path =
                    format!("{}\\Windows\\System32\\Reagentc.exe", prepared.windows_volume);
                run.log
                    .info(format!("  Checking for Reagentc: {reagentc_path}"));
                let reagentc_ok = match run.backend.path_exists(&reagentc_path) {
                    Ok(true) => true,
                    Ok(false) => {
                        run.log.warn(format!(
                            "Recovery environment not set up: {reagentc_path} was not found. Windows still installs and boots."
                        ));
                        false
                    }
                    Err(err) => {
                        run.log.warn(format!(
                            "Recovery environment not set up: could not check {reagentc_path}: {err}. Windows still installs and boots."
                        ));
                        false
                    }
                };
                if reagentc_ok {
                    let esp_letter = prepared.letters.esp.to_string();
                    match run.backend.setup_winre(
                        &prepared.recovery_letter,
                        &prepared.windows_volume,
                        &esp_letter,
                    ) {
                        Ok(true) => run.log.info(format!(
                            "  Recovery environment set up on {}:\\Recovery\\WindowsRE",
                            prepared.recovery_letter
                        )),
                        Ok(false) => run.log.warn(String::from(
                            "Recovery environment not set up: winre.wim is missing from the Windows image. Windows still installs and boots.",
                        )),
                        Err(err) => run.log.warn(format!(
                            "Recovery environment not set up: {err}. Windows still installs and boots."
                        )),
                    }
                }
                return Ok(StepOutput::default());
            }
            Step::HideRecovery => {
                let hide_script = offline::hide_recovery_script(
                    plan.disk_number,
                    prepared.recovery_partition_number,
                    prepared.letters.recovery,
                );
                for line in hide_script.lines() {
                    run.log.info(format!("  diskpart> {line}"));
                }
                if let Err(err) = run.backend.run_diskpart_script(&hide_script) {
                    return Err((String::from("Couldn't hide the recovery partition"), err));
                }
                return Ok(StepOutput::default());
            }
            Step::BitLocker => {
                let Some(bitlocker) = prepared.bitlocker.as_ref() else {
                    return Ok(StepOutput::default());
                };
                for info in &bitlocker.info {
                    run.log.info(format!("  {info}"));
                }
                run.log.command_text(&bitlocker.preprovision.render());
                if let Err(err) = run.backend.run_extra_command(&bitlocker.preprovision) {
                    run.log
                        .error(format!("  Couldn't prepare BitLocker: {err}"));
                    let cleanup = cleanup_bitlocker_preprovision(
                        run.backend,
                        &prepared.windows_volume,
                        &mut run.log,
                    );
                    let detail = match cleanup {
                        Ok(()) => err,
                        Err(cleanup_err) => format!("{err}; cleanup also failed: {cleanup_err}"),
                    };
                    return Err((String::from("Couldn't prepare BitLocker"), detail));
                }
                return Ok(StepOutput::default());
            }
            Step::CleanUsb => {
                let mut scrub_paths = options.usb_answer_files.clone();
                scrub_paths.extend(usb_answer_candidates(&prepared.image_path));
                scrub_paths.sort();
                scrub_paths.dedup();
                for path in &scrub_paths {
                    match run.backend.scrub_file(path) {
                        Ok(existed) => run.log.info(format!(
                            "  Remove answer file {}: {}",
                            path.display(),
                            if existed { "removed" } else { "not found" }
                        )),
                        Err(err) => return Err((String::from("Couldn't remove answer files from the USB stick"), err)),
                    }
                }
                return Ok(StepOutput::default());
            }
            Step::Restart(_) => {
                return Ok(StepOutput::default());
            }
        }
    })();
    return outcome;
}

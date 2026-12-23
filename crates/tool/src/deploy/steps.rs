use crate::deploy::carry::{
    bitlocker_delete_protectors_command, bitlocker_off_command, bitlocker_resume_command,
    bitlocker_suspend_command,
};
use crate::deploy::config::{EncryptionMode, WipeMode};
use crate::deploy::driver::{
    DriverOptions, EXE_DEST, EXE_RELATIVE, UNATTEND_RELATIVE, emit_progress, usb_answer_candidates,
    wipe_mode_summary,
};
use crate::deploy::extras::{BITLOCKER_FIRSTBOOT_RELATIVE, BitLockerPlan, WIFI_FOLDER_LINES};
use crate::deploy::letters::volume_root;
use crate::deploy::offline_tweaks::{
    apply_fve_pin_policy, bitlocker_pin_enabled, execute_offline_batches, journal_seed_tweaks,
};
use crate::deploy::plan::DeployPlan;
use crate::deploy::preflight::Prepared;
use crate::deploy::preserve::{cleanup_bitlocker_preprovision, run_carry_command_logged};
use crate::deploy::run::{Run, Undo};
use crate::offline::{self, OfflineImage};
use crate::unattend;

pub(super) enum Step {
    CarryOver,
    PruneOld,
    Wipe(WipeMode),
    Partition,
    ApplyImage,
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
    if let Some(mode) = prepared.wipe_mode {
        steps.push(Step::Wipe(mode));
    }
    match &prepared.carry {
        Some(carry) if carry.prune_first => {
            steps.extend([Step::CarryOver, Step::PruneOld, Step::ApplyImage]);
        }
        Some(_) => steps.extend([Step::CarryOver, Step::ApplyImage, Step::PruneOld]),
        None => steps.extend([Step::Partition, Step::ApplyImage]),
    }
    if !prepared.driver_commands.is_empty() {
        steps.push(Step::InjectDrivers);
    }
    steps.push(Step::OfflineTweaks);
    steps.push(Step::SeedUndo);
    steps.push(Step::SetupFiles);
    steps.push(Step::BootFiles);
    if prepared.recovery_partition_number.is_some() {
        steps.push(Step::Recovery);
        steps.push(Step::HideRecovery);
    }
    if prepared.bitlocker.is_some() || turns_encryption_off(prepared, options) {
        steps.push(Step::BitLocker);
    }
    steps.push(Step::CleanUsb);
    steps.push(Step::Restart(options.reboot));
    return steps;
}

fn turns_encryption_off(prepared: &Prepared, options: &DriverOptions) -> bool {
    return options.encryption == EncryptionMode::None
        && prepared.carry.as_ref().is_some_and(|carry| carry.encrypted);
}

pub(super) fn label(step: &Step, plan: &DeployPlan, prepared: &Prepared) -> String {
    return match step {
        Step::CarryOver => String::from("Moving the old Windows and your files to Windows.old"),
        Step::PruneOld => String::from("Removing old Windows files you don't need"),
        Step::Wipe(mode) => format!("Wiping disk {} ({})", plan.disk_number, mode.label()),
        Step::Partition => format!("Creating partitions on disk {}", plan.disk_number),
        Step::ApplyImage => String::from("Copying Windows to the disk"),
        Step::InjectDrivers => String::from("Adding drivers"),
        Step::OfflineTweaks => {
            let count = prepared.staged.offline.len();
            let noun = tweak_noun(count);
            format!("Applying {count} {noun} to the new Windows")
        }
        Step::SeedUndo => String::from("Saving undo information"),
        Step::SetupFiles => String::from("Writing setup files"),
        Step::BootFiles => String::from("Making the disk bootable"),
        Step::Recovery => String::from("Setting up the recovery environment"),
        Step::HideRecovery => String::from("Hiding the recovery partition"),
        Step::BitLocker if prepared.bitlocker.is_none() => String::from("Turning off BitLocker"),
        Step::BitLocker => String::from("Turning on BitLocker"),
        Step::CleanUsb => String::from("Removing answer files from the USB stick"),
        Step::Restart(true) => String::from("Done, restarting"),
        Step::Restart(false) => String::from("Done (restart skipped)"),
    };
}

pub(super) struct StepError {
    pub(super) context: &'static str,
    pub(super) detail: String,
}

type StepResult = Result<(), StepError>;

fn failed(context: &'static str) -> impl FnOnce(String) -> StepError {
    return move |detail| StepError { context, detail };
}

fn open_image(prepared: &Prepared) -> Result<OfflineImage, StepError> {
    return OfflineImage::new(&prepared.apply_root)
        .map_err(failed("Couldn't open the installed Windows image"));
}

pub(super) fn run_step(
    step: &Step,
    plan: &DeployPlan,
    options: &DriverOptions,
    prepared: &Prepared,
    run: &mut Run,
    prefix: &str,
) -> Result<StepOutput, StepError> {
    match step {
        Step::CarryOver => carry_over(prepared, run)?,
        Step::PruneOld => prune_old(prepared, run),
        Step::Wipe(mode) => wipe(*mode, plan, options, run, prefix)?,
        Step::Partition => partition(plan, prepared, run)?,
        Step::ApplyImage => apply_image(plan, prepared, run)?,
        Step::InjectDrivers => inject_drivers(prepared, run)?,
        Step::OfflineTweaks => {
            let image = open_image(prepared)?;
            execute_offline_batches(&image, &prepared.staged.offline, run)
                .map_err(failed("Couldn't apply tweaks to the new Windows"))?;
        }
        Step::SeedUndo => {
            let journal_path = seed_undo(prepared, run)?;
            return Ok(StepOutput {
                journal_path: Some(journal_path),
            });
        }
        Step::SetupFiles => setup_files(plan, options, prepared, run)?,
        Step::BootFiles => boot_files(prepared, run)?,
        Step::Recovery => setup_recovery(prepared, run),
        Step::HideRecovery => hide_recovery(plan, prepared, run)?,
        Step::BitLocker => set_up_bitlocker(prepared, run)?,
        Step::CleanUsb => clean_usb(options, prepared, run)?,
        Step::Restart(_) => {}
    }
    return Ok(StepOutput::default());
}

fn carry_over(prepared: &Prepared, run: &mut Run) -> StepResult {
    let Some(carry) = prepared.carry.as_ref() else {
        return Ok(());
    };
    let resume = carry
        .protected
        .then(|| bitlocker_resume_command(&carry.source_drive));
    if carry.protected {
        run.log
            .info("  Suspending BitLocker so the new Windows can start");
        let suspend = bitlocker_suspend_command(&carry.source_drive);
        run_carry_command_logged(run.backend, &suspend, &mut run.log)
            .map_err(failed("Couldn't suspend BitLocker"))?;
    }
    run.log.info(format!(
        "  Moving the old Windows and your files to {}",
        carry.old_root
    ));
    if let Err(err) = run
        .backend
        .stash_old_install(&carry.source_root, &carry.old_root)
    {
        if let Some(resume) = &resume
            && let Err(err) = run_carry_command_logged(run.backend, resume, &mut run.log)
        {
            run.log.warn(format!("Couldn't resume BitLocker: {err}"));
        }
        return Err(failed("Couldn't move the old Windows aside")(err));
    }
    run.set_undo(Undo {
        root: carry.source_root.clone(),
        old_root: carry.old_root.clone(),
        resume,
    });
    return Ok(());
}

fn prune_old(prepared: &Prepared, run: &mut Run) {
    let Some(carry) = prepared.carry.as_ref() else {
        return;
    };
    run.clear_undo();
    if carry.prune_first {
        run.log.warn(
            "Free space is low, so the old Windows is removed before the new one is copied. It can't be put back if copying fails; your files stay in Windows.old.",
        );
    }
    if let Err(err) = run
        .backend
        .prune_old_install(&carry.source_root, &carry.old_root)
    {
        run.log
            .warn(format!("Some old Windows files couldn't be removed: {err}"));
    }
    return;
}

fn log_diskpart(run: &mut Run, script: &str) {
    for line in script.lines() {
        run.log.info(format!("  diskpart> {line}"));
    }
}

fn wipe_with_progress(
    mode: WipeMode,
    action: &str,
    plan: &DeployPlan,
    options: &DriverOptions,
    run: &mut Run,
    prefix: &str,
) -> Result<(), String> {
    let log = &mut run.log;
    return run
        .backend
        .wipe_disk(plan.disk_number, mode, options.disk_bus, &mut |line| {
            log.info(format!("  {action}: {line}"));
            emit_progress(&format!("{prefix} {action}: {line}"));
        });
}

fn wipe(
    mode: WipeMode,
    plan: &DeployPlan,
    options: &DriverOptions,
    run: &mut Run,
    prefix: &str,
) -> StepResult {
    run.log.info(format!("  {}", wipe_mode_summary(mode)));
    return wipe_with_progress(mode, "Wipe", plan, options, run, prefix)
        .map_err(failed("Couldn't wipe the disk"));
}

fn partition(plan: &DeployPlan, prepared: &Prepared, run: &mut Run) -> StepResult {
    let diskpart =
        offline::diskpart_script(plan.disk_number, &prepared.offline_plan, &prepared.letters)
            .map_err(failed("Couldn't build the partition script"))?;
    log_diskpart(run, &diskpart);
    run.backend
        .partition_disk(plan.disk_number, &prepared.offline_plan, &prepared.letters)
        .map_err(failed("Couldn't create the partitions"))?;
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
        let problem = match run.backend.path_exists(root) {
            Ok(true) => continue,
            Ok(false) => format!("Can't find the {label} volume at {root} after partitioning."),
            Err(err) => format!("Can't open the {label} volume at {root}: {err}."),
        };
        return Err(failed("Couldn't check the new volumes")(problem));
    }
    run.log.enable_target();
    return Ok(());
}

fn apply_image(plan: &DeployPlan, prepared: &Prepared, run: &mut Run) -> StepResult {
    let command = offline::apply_image_command(
        &prepared.image_file,
        plan.edition_index,
        &prepared.apply_root,
    )
    .map_err(failed("Couldn't build the Windows image copy command"))?;
    run.log.command(&command);
    return run
        .backend
        .apply_image(
            &prepared.image_file,
            plan.edition_index,
            &prepared.apply_root,
        )
        .map_err(failed("Couldn't copy Windows to the disk"));
}

fn inject_drivers(prepared: &Prepared, run: &mut Run) -> StepResult {
    for command in &prepared.driver_commands {
        run.log.command_text(&command.render());
        run.backend
            .run_extra_command(command)
            .map_err(failed("Couldn't add the drivers"))?;
    }
    return Ok(());
}

fn seed_undo(prepared: &Prepared, run: &mut Run) -> Result<String, StepError> {
    let image = open_image(prepared)?;
    let seeds = journal_seed_tweaks(&prepared.staged.offline);
    let journal_path = run
        .backend
        .seed_journal(&image, &seeds)
        .map_err(failed("Couldn't save undo information"))?;
    run.log
        .info(format!("  Undo information saved to {journal_path}"));
    return Ok(journal_path);
}

fn setup_files(
    plan: &DeployPlan,
    options: &DriverOptions,
    prepared: &Prepared,
    run: &mut Run,
) -> StepResult {
    let root = &prepared.apply_root;
    write_answer_file(plan, options, prepared, run)?;
    if let Some(preseed) = &options.preseed {
        for file in &preseed.files {
            let path = format!("{root}{}", file.relative_path);
            run.backend
                .write_file(&path, file.contents.as_bytes())
                .map_err(failed("Couldn't write the setup files"))?;
            run.log.info(format!(
                "  Wrote setup file {path} ({} bytes)",
                file.contents.len()
            ));
        }
    }
    for (relative, xml) in &prepared.identity.wifi {
        let path = format!("{root}{relative}");
        run.backend
            .write_file(&path, xml.as_bytes())
            .map_err(failed("Couldn't write the Wi-Fi settings"))?;
        run.log.info(format!("  Wrote setup file {path}"));
    }
    let setup_lines = first_logon_setup(plan, options, prepared, run)?;
    write_firstboot_script(prepared, &setup_lines, run)?;
    let exe_path = format!("{root}{EXE_RELATIVE}");
    run.backend
        .copy_exe(&exe_path)
        .map_err(failed("Couldn't copy winforge.exe"))?;
    run.log.info(format!("  Copied winforge.exe to {exe_path}"));
    if prepared.bitlocker.is_some() && bitlocker_pin_enabled(options) {
        run.log.info("  Setting the BitLocker startup PIN policy");
        let image = open_image(prepared)?;
        apply_fve_pin_policy(&image, run.backend, &mut run.log)
            .map_err(failed("Couldn't set the BitLocker startup PIN policy"))?;
    }
    return Ok(());
}

fn write_answer_file(
    plan: &DeployPlan,
    options: &DriverOptions,
    prepared: &Prepared,
    run: &mut Run,
) -> StepResult {
    let first_logon = [unattend::firstboot_logon_command()];
    let tweak_count = prepared.staged.logon.len();
    let tweak_noun = tweak_noun(tweak_count);
    run.log.info(format!(
        "  First sign-in commands: {} ({tweak_count} {tweak_noun}, one automatic sign-in, then restart)",
        first_logon.len()
    ));
    let identity = &prepared.identity;
    let xml = unattend::deploy_answer(&unattend::DeployAnswer {
        username: &identity.username,
        password: &plan.password,
        computer_name: identity.computer_name.as_deref(),
        timezone: identity.timezone.as_deref(),
        input_locale: identity.keyboard.as_deref(),
        locale: identity.locale.as_deref(),
        device_encryption: options.encryption == EncryptionMode::BitLocker
            || (options.encryption == EncryptionMode::Auto
                && prepared.carry.as_ref().is_some_and(|carry| carry.encrypted)),
        first_logon: &first_logon,
    });
    let path = format!("{}{UNATTEND_RELATIVE}", prepared.apply_root);
    run.backend
        .write_file(&path, xml.as_bytes())
        .map_err(failed("Couldn't write the Windows answer file"))?;
    run.log
        .info(format!("  Wrote {path} ({} bytes)", xml.len()));
    return Ok(());
}

fn first_logon_setup(
    plan: &DeployPlan,
    options: &DriverOptions,
    prepared: &Prepared,
    run: &mut Run,
) -> Result<Vec<String>, StepError> {
    let mut lines: Vec<String> = Vec::new();
    if !prepared.identity.wifi.is_empty() {
        lines.extend(WIFI_FOLDER_LINES.map(String::from));
    }
    if let Some(preseed) = &options.preseed {
        lines.extend(preseed.firstboot_lines());
    }
    if let Some(bitlocker) = &prepared.bitlocker {
        lines.extend(bitlocker.firstboot_lines.iter().cloned());
        let path = format!("{}{BITLOCKER_FIRSTBOOT_RELATIVE}", prepared.apply_root);
        let script = if save_recovery_key(plan, prepared, bitlocker, run) {
            &bitlocker.saved_key_script
        } else {
            &bitlocker.firstboot_script
        };
        run.backend
            .write_file(&path, script.as_bytes())
            .map_err(failed("Couldn't write the BitLocker first sign-in script"))?;
        run.log.info(format!(
            "  Wrote {path} ({} bytes; deletes itself when done)",
            script.len()
        ));
    }
    if options.encryption == EncryptionMode::Auto
        && prepared.carry.as_ref().is_some_and(|carry| carry.protected)
    {
        lines.push(bitlocker_resume_command("%SystemDrive%").render_batch());
        lines.push(format!(
            "if errorlevel 1 {}",
            unattend::log_command(
                "ERROR",
                "bitlocker",
                "couldn't turn BitLocker protection back on"
            )
        ));
    }
    if prepared.carry.is_some() {
        lines.push(String::from(
            r#"for /d %%D in ("%SystemDrive%\Windows.old*") do "%WINFORGE_EXE%" --own "%%D""#,
        ));
    }
    return Ok(lines);
}

fn write_firstboot_script(
    prepared: &Prepared,
    setup_lines: &[String],
    run: &mut Run,
) -> StepResult {
    let script = unattend::firstboot_script(setup_lines, &prepared.staged.logon, EXE_DEST);
    let path = format!(
        "{}{}",
        prepared.apply_root,
        unattend::FIRSTBOOT_SCRIPT_RELATIVE
    );
    run.backend
        .write_file(&path, script.as_bytes())
        .map_err(failed("Couldn't write the first sign-in script"))?;
    let tweak_count = prepared.staged.logon.len();
    run.log.info(format!(
        "  Wrote {path} ({} bytes, {tweak_count} {})",
        script.len(),
        tweak_noun(tweak_count)
    ));
    for line in setup_lines {
        run.log.info(format!("  setup: {line}"));
    }
    return Ok(());
}

fn boot_files(prepared: &Prepared, run: &mut Run) -> StepResult {
    let command = offline::bcdboot_command(&prepared.windows_volume, &prepared.esp_volume)
        .map_err(failed("Couldn't build the boot files command"))?;
    run.log.command(&command);
    return run
        .backend
        .install_boot_files(&prepared.windows_volume, &prepared.esp_volume)
        .map_err(failed("Couldn't make the disk bootable"));
}

fn setup_recovery(prepared: &Prepared, run: &mut Run) {
    let reagentc = format!(
        "{}\\Windows\\System32\\Reagentc.exe",
        prepared.windows_volume
    );
    run.log.info(format!("  Checking for Reagentc: {reagentc}"));
    let problem = match run.backend.path_exists(&reagentc) {
        Ok(true) => {
            match run.backend.setup_winre(
                &prepared.recovery_letter,
                &prepared.windows_volume,
                &prepared.letters.esp.to_string(),
            ) {
                Ok(true) => {
                    run.log.info(format!(
                        "  Recovery environment set up on {}:\\Recovery\\WindowsRE",
                        prepared.recovery_letter
                    ));
                    return;
                }
                Ok(false) => String::from("winre.wim is missing from the Windows image"),
                Err(err) => err,
            }
        }
        Ok(false) => format!("{reagentc} was not found"),
        Err(err) => format!("could not check {reagentc}: {err}"),
    };
    run.log.warn(format!(
        "Recovery environment not set up: {}. Windows still installs and boots.",
        problem.trim_end_matches('.')
    ));
    return;
}

fn hide_recovery(plan: &DeployPlan, prepared: &Prepared, run: &mut Run) -> StepResult {
    let Some(partition) = prepared.recovery_partition_number else {
        return Ok(());
    };
    let script =
        offline::hide_recovery_script(plan.disk_number, partition, prepared.letters.recovery);
    log_diskpart(run, &script);
    return run
        .backend
        .run_diskpart_script(&script)
        .map_err(failed("Couldn't hide the recovery partition"));
}

fn set_up_bitlocker(prepared: &Prepared, run: &mut Run) -> StepResult {
    let encrypted = prepared.carry.as_ref().filter(|carry| carry.encrypted);
    let Some(bitlocker) = prepared.bitlocker.as_ref() else {
        if let Some(carry) = encrypted {
            run.log
                .info("  Windows finishes decrypting the drive in the background");
            let off = bitlocker_off_command(&carry.source_drive);
            run_carry_command_logged(run.backend, &off, &mut run.log)
                .map_err(failed("Couldn't turn off BitLocker"))?;
        }
        return Ok(());
    };
    for info in &bitlocker.info {
        run.log.info(format!("  {info}"));
    }
    if let Some(carry) = encrypted {
        let delete = bitlocker_delete_protectors_command(&carry.source_drive);
        return run_carry_command_logged(run.backend, &delete, &mut run.log)
            .map_err(failed("Couldn't replace the old BitLocker keys"));
    }
    run.log.command_text(&bitlocker.preprovision.render());
    let Err(err) = run.backend.run_extra_command(&bitlocker.preprovision) else {
        return Ok(());
    };
    run.log
        .error(format!("  Couldn't prepare BitLocker: {err}"));
    let detail =
        match cleanup_bitlocker_preprovision(run.backend, &prepared.windows_volume, &mut run.log) {
            Ok(()) => err,
            Err(cleanup_err) => format!("{err}; cleanup also failed: {cleanup_err}"),
        };
    return Err(failed("Couldn't prepare BitLocker")(detail));
}

fn save_recovery_key(
    plan: &DeployPlan,
    prepared: &Prepared,
    bitlocker: &BitLockerPlan,
    run: &mut Run,
) -> bool {
    let Some(file) = bitlocker.export.file_path.as_deref() else {
        return false;
    };
    let identity = &prepared.identity;
    let label = identity
        .computer_name
        .as_deref()
        .unwrap_or(&identity.username);
    let saved =
        run.backend
            .save_recovery_key(&bitlocker.recovery_password, file, plan.disk_number, label);
    match &saved {
        Ok(path) => run.note(&format!("BitLocker recovery key saved to {path}")),
        Err(err) => run.log.warn(format!(
            "Couldn't save the BitLocker recovery key: {err} Keep the USB stick plugged in until the first sign-in is done; winforge tries again then."
        )),
    }
    return saved.is_ok();
}

fn clean_usb(options: &DriverOptions, prepared: &Prepared, run: &mut Run) -> StepResult {
    let mut paths = options.usb_answer_files.clone();
    paths.extend(usb_answer_candidates(&prepared.image_path));
    paths.sort();
    paths.dedup();
    for path in &paths {
        let existed = run
            .backend
            .scrub_file(path)
            .map_err(failed("Couldn't remove answer files from the USB stick"))?;
        run.log.info(format!(
            "  Remove answer file {}: {}",
            path.display(),
            if existed { "removed" } else { "not found" }
        ));
    }
    return Ok(());
}

fn tweak_noun(count: usize) -> &'static str {
    return if count == 1 { "tweak" } else { "tweaks" };
}

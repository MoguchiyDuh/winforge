use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::deploy::carry::{BitLockerKey, CarryCommand};
use crate::deploy::config::WipeMode;
use crate::deploy::detect::{FirmwareMode, detect_environment, has_tpm};
use crate::deploy::disks::{Bus, DiskSource, SystemDisks};
use crate::deploy::driver::{
    clear_percent, emit_percent, emit_progress, winpe_bitlocker_components,
};
use crate::deploy::editions::read_editions;
use crate::deploy::extras::{ExtraCommand, ExtraTool};
use crate::deploy::old_settings::{self, OldSettings};
use crate::deploy::plan::DeployPlan;
use crate::deploy::preserve::{CarryProbe, detect_system_carry, recovery_file_path};
use crate::deploy::{unlock, windows_old};
use crate::offline::{self, CommandSpec, OfflineImage, Tool, VolumeLetters};
use crate::schema::{AppxAction, CapabilityOp, FeatureOp, RegistryAction, ServiceAction, Tweak};

pub trait DeployBackend {
    fn check_image(&mut self, path: &Path) -> Result<(), String>;
    fn check_disk(&mut self, number: u32, model: &str, bytes: u64) -> Result<(), String>;
    fn is_on_disk(&mut self, path: &str, number: u32) -> Result<bool, String>;
    fn check_uefi(&mut self) -> Result<(), String>;
    fn check_tool(&mut self, _tool: &str) -> Result<(), String> {
        return Ok(());
    }

    fn check_winpe_components(&mut self) -> Result<(), String> {
        return Ok(());
    }
    fn has_tpm(&mut self) -> bool;
    fn image_language(&mut self, path: &Path, index: u32) -> Option<String>;
    fn save_recovery_key(
        &mut self,
        password: &str,
        file: &str,
        target_disk: u32,
        label: &str,
    ) -> Result<String, String>;
    fn prepare_keep_partition_volumes(
        &mut self,
        _disk: u32,
        _esp_letter: char,
        _recovery_letter: char,
    ) -> Result<Option<u32>, String> {
        return Ok(Some(offline::RECOVERY_PARTITION_NUMBER));
    }
    fn precheck_wipe(
        &mut self,
        _disk: u32,
        _mode: WipeMode,
        _bus: Option<Bus>,
    ) -> Result<String, String> {
        return Ok(String::new());
    }
    fn wipe_disk(
        &mut self,
        disk: u32,
        mode: WipeMode,
        bus: Option<Bus>,
        progress: &mut dyn FnMut(&str),
    ) -> Result<(), String>;
    fn partition_disk(
        &mut self,
        disk: u32,
        plan: &offline::PartitionPlan,
        letters: &VolumeLetters,
    ) -> Result<(), String>;
    fn apply_image(&mut self, image_file: &str, index: u32, apply_root: &str)
    -> Result<(), String>;
    fn apply_registry(
        &mut self,
        image: &OfflineImage,
        actions: &[&RegistryAction],
    ) -> Result<(), String>;
    fn apply_services(
        &mut self,
        image: &OfflineImage,
        actions: &[&ServiceAction],
    ) -> Result<(), String>;
    fn apply_appx(
        &mut self,
        image: &OfflineImage,
        actions: &[&AppxAction],
    ) -> Result<Vec<String>, String>;
    fn apply_feature(
        &mut self,
        image: &OfflineImage,
        name: &str,
        op: FeatureOp,
    ) -> Result<(), String>;
    fn apply_capability(
        &mut self,
        image: &OfflineImage,
        name: &str,
        op: CapabilityOp,
    ) -> Result<(), String>;
    fn run_offline_command(
        &mut self,
        image: &OfflineImage,
        spec: &CommandSpec,
    ) -> Result<(), String>;
    fn seed_journal(&mut self, image: &OfflineImage, tweaks: &[Tweak]) -> Result<String, String>;
    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), String>;
    fn replace_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        return self.write_file(path, data);
    }
    fn append_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        return self.write_file(path, data);
    }
    fn copy_exe(&mut self, dest: &str) -> Result<(), String>;
    fn install_boot_files(&mut self, windows_root: &str, esp: &str) -> Result<(), String>;
    fn setup_winre(
        &mut self,
        recovery_letter: &str,
        windows_root: &str,
        esp_letter: &str,
    ) -> Result<bool, String>;
    fn scrub_file(&mut self, path: &Path) -> Result<bool, String>;
    fn boot_windows_next(&mut self) -> Result<(), String>;
    fn reboot(&mut self) -> Result<(), String>;
    fn run_diskpart_script(&mut self, script: &str) -> Result<(), String>;
    fn run_extra_command(&mut self, command: &ExtraCommand) -> Result<String, String>;
    fn run_carry_command(&mut self, command: &CarryCommand) -> Result<CarryCommandResult, String>;
    fn path_exists(&mut self, path: &str) -> Result<bool, String>;
    fn detect_carry(&mut self, plan: &DeployPlan) -> Result<Option<CarryProbe>, String>;
    fn free_old_name(&mut self, root: &str) -> Result<String, String>;
    fn saved_bitlocker_keys(&mut self, target_disk: u32) -> Vec<BitLockerKey>;
    fn read_old_settings(&mut self, root: &str) -> OldSettings;
    fn stash_old_install(&mut self, root: &str, old_root: &str) -> Result<(), String>;
    fn unstash_old_install(&mut self, root: &str, old_root: &str) -> Result<(), String>;
    fn prune_old_install(&mut self, root: &str, old_root: &str) -> Result<(), String>;
    fn progress(&mut self, _line: &str) {}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarryCommandResult {
    pub(super) code: i32,
    pub(super) output: String,
}

pub(crate) fn is_winpe() -> bool {
    return crate::sys::system32("winpeshl.exe").is_file();
}

pub(crate) struct RealBackend;

impl DeployBackend for RealBackend {
    fn check_image(&mut self, path: &Path) -> Result<(), String> {
        let meta = fs::metadata(path)
            .map_err(|err| format!("Can't read the install image {}: {err}.", path.display()))?;
        if !meta.is_file() {
            return Err(format!(
                "The install image isn't a file: {}. Pass install.wim or install.esd.",
                path.display()
            ));
        }
        if meta.len() == 0 {
            return Err(format!("The install image is empty: {}.", path.display()));
        }
        fs::File::open(path)
            .map_err(|err| format!("Can't read the install image {}: {err}.", path.display()))?;
        return Ok(());
    }

    fn check_winpe_components(&mut self) -> Result<(), String> {
        if !is_winpe() {
            return Ok(());
        }
        let packages =
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\Packages";
        let components = winpe_bitlocker_components();
        let mut presence: Vec<bool> = Vec::new();
        for component in components {
            let output = crate::sys::run(
                &crate::sys::reg_exe(),
                &["query", packages, "/f", component, "/k"],
                Duration::from_secs(60),
            )?;
            let text = crate::sys::output_text(&output).to_ascii_lowercase();
            presence
                .push(output.status.success() && text.contains(&component.to_ascii_lowercase()));
        }
        if presence[0] && presence[1] {
            return Ok(());
        }
        if !presence[0] && presence[1] {
            return Err(String::from(
                "WinPE has its optional components in the wrong order: WinPE-SecureStartup is present without WinPE-WMI. Add WinPE-WMI before WinPE-SecureStartup in boot.wim.",
            ));
        }
        return Err(format!(
            "WinPE is missing optional components for BitLocker (WinPE-WMI={}, WinPE-SecureStartup={}). Add WinPE-WMI first, then WinPE-SecureStartup in boot.wim.",
            presence[0], presence[1]
        ));
    }

    fn has_tpm(&mut self) -> bool {
        return has_tpm();
    }

    fn image_language(&mut self, path: &Path, index: u32) -> Option<String> {
        return read_editions(path)
            .ok()?
            .into_iter()
            .find(|edition| edition.index == index)?
            .language;
    }

    fn save_recovery_key(
        &mut self,
        password: &str,
        file: &str,
        target_disk: u32,
        label: &str,
    ) -> Result<String, String> {
        let path = recovery_file_path(file)?;
        let text = path.to_string_lossy().into_owned();
        if self.is_on_disk(&text, target_disk)? {
            return Err(format!("{text} is on the disk that is being encrypted."));
        }
        unlock::write_recovery_key(&path, label, password)?;
        return Ok(text);
    }

    fn prepare_keep_partition_volumes(
        &mut self,
        disk: u32,
        esp_letter: char,
        recovery_letter: char,
    ) -> Result<Option<u32>, String> {
        let esp = crate::deploy::wipe::esp_partition_number(disk)?.ok_or_else(|| {
            format!(
                "Disk {disk} has no EFI system partition, so Windows can't boot from it in UEFI mode. Back up your files and choose a wipe instead."
            )
        })?;
        let recovery = crate::deploy::wipe::recovery_partition_number(disk)?;
        let mut lines = vec![format!("select disk {disk}")];
        let mut roots: Vec<String> = Vec::new();
        for (partition, letter) in std::iter::once((esp, esp_letter))
            .chain(recovery.map(|recovery| (recovery, recovery_letter)))
        {
            lines.push(format!("select partition {partition}"));
            lines.push(format!("assign letter=\"{letter}\""));
            roots.push(format!("{letter}:\\"));
        }
        lines.push(String::from("exit"));
        self.run_diskpart_script(&format!("{}\r\n", lines.join("\r\n")))?;
        for root in roots {
            if !Path::new(&root).exists() {
                return Err(format!("Can't open volume {root} on disk {disk}."));
            }
        }
        return Ok(recovery);
    }

    fn check_disk(&mut self, number: u32, model: &str, bytes: u64) -> Result<(), String> {
        let disks = SystemDisks.list()?;
        let Some(disk) = disks.iter().find(|disk| disk.number == number) else {
            return Err(format!(
                "Target disk {number} was not found. Check that the right disk is connected."
            ));
        };
        if !model.trim().is_empty() && !disk.model.trim().eq_ignore_ascii_case(model.trim()) {
            return Err(format!(
                "Target disk {number} is '{}', not '{model}'. Check that the right disk is connected.",
                disk.model
            ));
        }
        if bytes != 0 && disk.size_bytes != bytes {
            return Err(format!(
                "Target disk {number} has {} bytes, not {bytes} bytes. Check that the right disk is connected.",
                disk.size_bytes
            ));
        }
        return Ok(());
    }

    fn is_on_disk(&mut self, path: &str, number: u32) -> Result<bool, String> {
        let path = std::path::absolute(path)
            .map_err(|err| format!("Can't find {path}: {err}."))?
            .to_string_lossy()
            .to_ascii_lowercase();
        return Ok(SystemDisks
            .list()?
            .iter()
            .filter(|disk| disk.number == number)
            .flat_map(|disk| &disk.volumes)
            .any(|volume| path.starts_with(&volume.drive.to_ascii_lowercase())));
    }

    fn check_uefi(&mut self) -> Result<(), String> {
        let detection = detect_environment();
        return match detection.firmware {
            FirmwareMode::Uefi => Ok(()),
            FirmwareMode::Bios => Err(String::from(
                "UEFI boot is required, but this PC booted in BIOS mode. Reboot in UEFI mode and run winforge again.",
            )),
            FirmwareMode::Unknown => Err(String::from(
                "UEFI boot is required, but winforge couldn't detect the firmware mode. Reboot in UEFI mode and run winforge again.",
            )),
        };
    }

    fn check_tool(&mut self, tool: &str) -> Result<(), String> {
        let path = crate::sys::system32(&format!("{tool}.exe"));
        if path.is_file() {
            return Ok(());
        }
        return Err(format!(
            "Required tool {tool}.exe was not found at {}. Run winforge from Windows or WinPE with the standard tools.",
            path.display()
        ));
    }

    fn precheck_wipe(
        &mut self,
        disk: u32,
        mode: WipeMode,
        bus: Option<Bus>,
    ) -> Result<String, String> {
        return crate::deploy::wipe::precheck(disk, mode, bus);
    }

    fn wipe_disk(
        &mut self,
        disk: u32,
        mode: WipeMode,
        bus: Option<Bus>,
        progress: &mut dyn FnMut(&str),
    ) -> Result<(), String> {
        return crate::deploy::wipe::execute_wipe(disk, mode, bus, progress);
    }

    fn partition_disk(
        &mut self,
        disk: u32,
        plan: &offline::PartitionPlan,
        letters: &VolumeLetters,
    ) -> Result<(), String> {
        return offline::partition_disk(disk, plan, letters, offline::TIMEOUT_DISKPART);
    }

    fn apply_image(
        &mut self,
        image_file: &str,
        index: u32,
        apply_root: &str,
    ) -> Result<(), String> {
        let result = offline::apply_image(
            image_file,
            index,
            apply_root,
            offline::TIMEOUT_DISM,
            &mut emit_percent,
        );
        clear_percent();
        return result;
    }

    fn apply_registry(
        &mut self,
        image: &OfflineImage,
        actions: &[&RegistryAction],
    ) -> Result<(), String> {
        return offline::apply_registry_actions(image, actions, offline::TIMEOUT_REG);
    }

    fn apply_services(
        &mut self,
        image: &OfflineImage,
        actions: &[&ServiceAction],
    ) -> Result<(), String> {
        return offline::apply_service_actions(image, actions, offline::TIMEOUT_REG);
    }

    fn apply_appx(
        &mut self,
        image: &OfflineImage,
        actions: &[&AppxAction],
    ) -> Result<Vec<String>, String> {
        let provisioned = offline::query_provisioned_appx(image, offline::TIMEOUT_DISM)?;
        let mut commands: Vec<CommandSpec> = Vec::new();
        for action in actions {
            for command in offline::appx_commands(image, action, &provisioned)? {
                if !commands.contains(&command) {
                    commands.push(command);
                }
            }
        }
        let mut rendered = Vec::new();
        for command in &commands {
            offline::execute_command(command, offline::TIMEOUT_DISM)?;
            rendered.push(command.render());
        }
        return Ok(rendered);
    }

    fn apply_feature(
        &mut self,
        image: &OfflineImage,
        name: &str,
        op: FeatureOp,
    ) -> Result<(), String> {
        return offline::apply_feature(image, name, op, offline::TIMEOUT_DISM);
    }

    fn apply_capability(
        &mut self,
        image: &OfflineImage,
        name: &str,
        op: CapabilityOp,
    ) -> Result<(), String> {
        return offline::apply_capability(image, name, op, offline::TIMEOUT_DISM);
    }

    fn run_offline_command(
        &mut self,
        _image: &OfflineImage,
        spec: &CommandSpec,
    ) -> Result<(), String> {
        let timeout = match spec.tool {
            Tool::Reg => offline::TIMEOUT_REG,
            Tool::Dism => offline::TIMEOUT_DISM,
            Tool::Diskpart => offline::TIMEOUT_DISKPART,
            Tool::Bcdboot => offline::TIMEOUT_BCDBOOT,
        };
        return offline::execute_command(spec, timeout);
    }

    fn seed_journal(&mut self, image: &OfflineImage, tweaks: &[Tweak]) -> Result<String, String> {
        return offline::write_seed_journal(image, tweaks, None);
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        return write_file(Path::new(path), data);
    }

    fn replace_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        return write_file_atomic(Path::new(path), data);
    }

    fn append_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        let path = Path::new(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("Can't create {}: {err}.", parent.display()))?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|err| format!("Can't write {}: {err}.", path.display()))?;
        file.write_all(data)
            .map_err(|err| format!("Can't write {}: {err}.", path.display()))?;
        return Ok(());
    }

    fn copy_exe(&mut self, dest: &str) -> Result<(), String> {
        let source = running_exe()?;
        return copy_file(&source, Path::new(dest));
    }

    fn install_boot_files(&mut self, windows_root: &str, esp: &str) -> Result<(), String> {
        return offline::install_boot_files(windows_root, esp, offline::TIMEOUT_BCDBOOT);
    }

    fn setup_winre(
        &mut self,
        recovery_letter: &str,
        windows_root: &str,
        esp_letter: &str,
    ) -> Result<bool, String> {
        let plan = offline::winre_setup_plan(recovery_letter, windows_root, esp_letter)?;
        let source = Path::new(&plan.source_wim);
        if !source.is_file() {
            return Ok(false);
        }
        let dest_dir = Path::new(&plan.recovery_dir);
        fs::create_dir_all(dest_dir)
            .map_err(|err| format!("Can't create {}: {err}.", dest_dir.display()))?;
        let dest_wim = Path::new(&plan.dest_wim);
        if dest_wim.exists() {
            windows_old::remove_entry(dest_wim)
                .map_err(|err| format!("Can't replace {}: {err}.", plan.dest_wim))?;
        }
        fs::copy(source, &plan.dest_wim).map_err(|err| {
            let _ = fs::remove_file(&plan.dest_wim);
            return format!(
                "Can't copy {} to {}: {err}.",
                plan.source_wim, plan.dest_wim
            );
        })?;
        let program = Path::new(&plan.reagentc_exe);
        let args: Vec<&str> = plan.setreimage_args.iter().map(String::as_str).collect();
        let output = crate::sys::run(program, &args, offline::TIMEOUT_BCDBOOT)?;
        if !output.status.success() {
            return Err(format!(
                "Reagentc /setreimage failed: {}.",
                crate::sys::output_text(&output)
            ));
        }
        return Ok(true);
    }

    fn scrub_file(&mut self, path: &Path) -> Result<bool, String> {
        return scrub_answer_file(path);
    }

    fn boot_windows_next(&mut self) -> Result<(), String> {
        let output = crate::sys::run(
            &crate::sys::bcdedit_exe(),
            &crate::unattend::BOOT_WINDOWS_NEXT_ARGS,
            Duration::from_secs(60),
        )?;
        if !output.status.success() {
            return Err(format!(
                "bcdedit failed: {}",
                crate::sys::output_text(&output)
            ));
        }
        return Ok(());
    }

    fn reboot(&mut self) -> Result<(), String> {
        let program = crate::sys::system32("wpeutil.exe");
        let output = crate::sys::run(&program, &["reboot"], Duration::from_secs(60))?;
        if !output.status.success() {
            return Err(format!(
                "wpeutil reboot failed: {}.",
                crate::sys::output_text(&output)
            ));
        }
        return Ok(());
    }

    fn run_diskpart_script(&mut self, script: &str) -> Result<(), String> {
        let output = crate::sys::run_diskpart_script(script, offline::TIMEOUT_DISKPART)?;
        if !output.status.success() {
            return Err(format!(
                "Diskpart failed: {}.",
                crate::sys::output_text(&output)
            ));
        }
        return Ok(());
    }

    fn run_extra_command(&mut self, command: &ExtraCommand) -> Result<String, String> {
        let program = crate::sys::system32(&format!("{}.exe", command.tool.name()));
        let args = command.arg_refs();
        let timeout = match command.tool {
            ExtraTool::Dism => offline::TIMEOUT_DISM,
            ExtraTool::Diskpart => offline::TIMEOUT_DISKPART,
            _ => Duration::from_secs(300),
        };
        let output = crate::sys::run(&program, &args, timeout)?;
        let text = crate::sys::output_text(&output);
        if let Some(path) = command.redirect_stdout.as_deref() {
            let target = Path::new(path);
            if let Some(parent) = target.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)
                    .map_err(|err| format!("Can't create {}: {err}.", parent.display()))?;
            }
            fs::write(target, text.as_bytes())
                .map_err(|err| format!("Can't write {}: {err}.", target.display()))?;
        }
        if command.display_output && !text.trim().is_empty() {
            println!("{text}");
        }
        if !output.status.success() {
            return Err(format!("{} failed: {text}", command.render()));
        }
        return Ok(text);
    }

    fn run_carry_command(&mut self, command: &CarryCommand) -> Result<CarryCommandResult, String> {
        let name = command.program.to_ascii_lowercase();
        let program = crate::sys::system32(&format!("{name}.exe"));
        let args = command.arg_refs();
        let output = crate::sys::run(&program, &args, Duration::from_secs(300))?;
        return Ok(CarryCommandResult {
            code: output.status.code().unwrap_or(-1),
            output: crate::sys::output_text(&output),
        });
    }

    fn path_exists(&mut self, path: &str) -> Result<bool, String> {
        return Ok(Path::new(path).exists());
    }

    fn detect_carry(&mut self, plan: &DeployPlan) -> Result<Option<CarryProbe>, String> {
        return detect_system_carry(plan);
    }

    fn free_old_name(&mut self, root: &str) -> Result<String, String> {
        return windows_old::free_name(root);
    }

    fn saved_bitlocker_keys(&mut self, target_disk: u32) -> Vec<BitLockerKey> {
        return unlock::find_saved_keys(target_disk);
    }

    fn read_old_settings(&mut self, root: &str) -> OldSettings {
        return old_settings::read(root);
    }

    fn stash_old_install(&mut self, root: &str, old_root: &str) -> Result<(), String> {
        return windows_old::stash(root, old_root);
    }

    fn unstash_old_install(&mut self, root: &str, old_root: &str) -> Result<(), String> {
        return windows_old::unstash(root, old_root);
    }

    fn prune_old_install(&mut self, root: &str, old_root: &str) -> Result<(), String> {
        return windows_old::prune(root, old_root);
    }

    fn progress(&mut self, line: &str) {
        emit_progress(line);
    }
}

pub(crate) fn write_file(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Can't create {}: {err}.", parent.display()))?;
    }
    fs::write(path, data).map_err(|err| format!("Can't write {}: {err}.", path.display()))?;
    return Ok(());
}

pub(crate) fn write_file_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Can't create {}: {err}.", parent.display()))?;
    }
    let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
        return Err(format!(
            "Can't write {}: the file name is invalid.",
            path.display()
        ));
    };
    let temp = path.with_file_name(format!(".{name}.tmp-{}", std::process::id()));
    let write_result = (|| -> Result<(), String> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temp)
            .map_err(|err| format!("Can't write {}: {err}.", temp.display()))?;
        file.write_all(data)
            .map_err(|err| format!("Can't write {}: {err}.", temp.display()))?;
        file.sync_all()
            .map_err(|err| format!("Can't flush {} to disk: {err}.", temp.display()))?;
        return Ok(());
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("Can't replace {}: {err}.", path.display()));
    }
    return Ok(());
}

pub(crate) fn copy_file(source: &Path, target: &Path) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Can't create {}: {err}.", parent.display()))?;
    }
    fs::copy(source, target).map_err(|err| {
        format!(
            "Can't copy {} to {}: {err}.",
            source.display(),
            target.display()
        )
    })?;
    return Ok(());
}

pub(crate) fn running_exe() -> Result<PathBuf, String> {
    return std::env::current_exe()
        .map_err(|err| format!("Can't locate the running winforge exe: {err}."));
}

pub(crate) fn scrub_answer_file(path: &Path) -> Result<bool, String> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(format!("Can't inspect {}: {err}.", path.display())),
    };
    let length = usize::try_from(meta.len()).unwrap_or(0);
    fs::write(path, vec![0u8; length])
        .map_err(|err| format!("Can't scrub {}: {err}.", path.display()))?;
    fs::remove_file(path).map_err(|err| format!("Can't remove {}: {err}.", path.display()))?;
    return Ok(true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_replace_replaces_file_without_leftover_temp() {
        let dir =
            std::env::temp_dir().join(format!("winforge-atomic-{}", crate::sys::rand_suffix()));
        let path = dir.join("deploy.log");
        write_file_atomic(&path, b"first").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"first");
        write_file_atomic(&path, b"second").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&dir);
        return;
    }

    #[test]
    fn scrub_answer_file_overwrites_and_removes_usb_copy() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |diff| diff.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "winforge-usb-unattend-{}-{nanos}.xml",
            std::process::id()
        ));
        std::fs::write(&path, b"<unattend><Value>secret</Value></unattend>").unwrap();
        assert!(scrub_answer_file(&path).unwrap());
        assert!(!path.exists());
        assert!(!scrub_answer_file(&path).unwrap());
        return;
    }
}

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use super::*;
use crate::deploy::backend::CarryCommandResult;
use crate::deploy::carry::{BitLockerKey, CarryCommand};
use crate::deploy::config::load_config;
use crate::deploy::disks::Disk;
use crate::deploy::extras::ExtraCommand;
use crate::deploy::extras::validate_recovery_password;
use crate::deploy::layout::{self, GIB};
use crate::deploy::letters::allocate_volume_letters;
use crate::deploy::offline_tweaks::{journal_seed_tweaks, route_tweaks};
use crate::deploy::old_settings::{OldSettings, WifiProfile};
use crate::deploy::plan::{InteractionTier, WipeChoice};
use crate::deploy::preserve::CarryProbe;
use crate::offline::{CommandSpec, OfflineImage, VolumeLetters};
use crate::schema::{
    Action, AppxAction, Build, CapabilityOp, FeatureOp, OfflineAction, Os, RegistryAction,
    ServiceAction, Tweak,
};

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
fn sys_log_text() -> String {
    let Some(path) = crate::sys::log_file_path() else {
        return String::new();
    };
    return fs::read_to_string(&path).unwrap_or_default();
}
fn disk(number: u32, model: &str, bytes: u64) -> Disk {
    use crate::deploy::disks::Bus;
    return Disk {
        number,
        model: model.to_owned(),
        size_bytes: bytes,
        bus: Bus::Nvme,
        removable: false,
        partitioned: false,
        volumes: Vec::new(),
    };
}
fn plan() -> DeployPlan {
    crate::sys::init_log(false);
    let target = disk(1, "Test SSD", 256 * GIB);
    let layout = layout::Layout::WholeDisk;
    let partition_plan = layout::plan(target.size_bytes, &layout).unwrap();
    return DeployPlan {
        tier: InteractionTier::Auto,
        disk_number: target.number,
        disk_model: target.model.clone(),
        disk_bytes: target.size_bytes,
        layout,
        partition_plan,
        image_path: Some(PathBuf::from(r"D:\sources\install.wim")),
        edition_index: 3,
        edition_name: String::from("Windows 11 Pro"),
        target_os: None,
        target_build: None,
        tweak_ids: vec![
            String::from("off-reg"),
            String::from("boot-one"),
            String::from("off-svc"),
            String::from("user-one"),
            String::from("off-feature"),
        ],
        username: String::from("alice"),
        password: String::from("hunter2-secret"),
        wipe_choice: Some(WipeChoice::Wipe),
        wipe_mode: None,
        locale: None,
        keyboard: None,
    };
}
#[derive(Default)]
struct FakeBackend {
    calls: Vec<String>,
    files: BTreeMap<String, Vec<u8>>,
    file_writes: Vec<(usize, String, Vec<u8>)>,
    fail_image: Option<String>,
    fail_apply: Option<String>,
    fail_disk: Option<String>,
    fail_uefi: Option<String>,
    fail_tool: Option<String>,
    fail_winpe_components: bool,
    no_tpm: bool,
    fail_save_key: bool,
    fail_wipe_precheck: Option<String>,
    fail_wipe: Option<String>,
    wipe_progress: Vec<String>,
    fail_partition: Option<String>,
    fail_preprovision: bool,
    fail_replace_contains: Option<String>,
    recovery_partition: Option<u32>,
    fail_prepare_recovery: Option<String>,
    scrubbed: Vec<PathBuf>,
    rebooted: bool,
    journal_tweaks: Vec<String>,
    carry_probe: Option<CarryProbe>,
    detect_calls: u32,
    absent_sources: std::collections::BTreeSet<String>,
    on_target: Vec<String>,
    saved_keys: Vec<BitLockerKey>,
    old_settings: OldSettings,
    protection_off: bool,
    fail_stash: Option<String>,
    fail_prune: Option<String>,
    carry_command_code: i32,
    carry_output: String,
    progress_lines: Vec<String>,
    winre_absent: bool,
    fail_setup_winre: Option<String>,
}
impl FakeBackend {
    fn call(&mut self, entry: String) {
        self.calls.push(entry);
    }

    fn was_called(&self, needle: &str) -> bool {
        return self.calls.iter().any(|call| call.contains(needle));
    }

    fn file_text(&self, path: &str) -> String {
        return String::from_utf8_lossy(self.files.get(path).expect("file was written").as_slice())
            .into_owned();
    }
}
impl DeployBackend for FakeBackend {
    fn check_image(&mut self, path: &Path) -> Result<(), String> {
        self.call(format!("check_image {}", path.display()));
        if let Some(message) = &self.fail_image {
            return Err(message.clone());
        }
        return Ok(());
    }

    fn check_winpe_components(&mut self) -> Result<(), String> {
        self.call(String::from("check_winpe_components"));
        if self.fail_winpe_components {
            return Err(String::from(
                "WinPE optional components for BitLocker are missing (WinPE-WMI=false, WinPE-SecureStartup=false); add WinPE-WMI first, then WinPE-SecureStartup in boot.wim",
            ));
        }
        return Ok(());
    }

    fn has_tpm(&mut self) -> bool {
        return !self.no_tpm;
    }

    fn image_language(&mut self, _path: &Path, _index: u32) -> Option<String> {
        return Some(String::from("de-DE"));
    }

    fn save_recovery_key(
        &mut self,
        password: &str,
        file: &str,
        target_disk: u32,
        label: &str,
    ) -> Result<String, String> {
        assert!(validate_recovery_password(password).is_ok());
        self.call(format!("save_recovery_key {file} {target_disk} {label}"));
        if self.fail_save_key {
            return Err(String::from("The USB stick is write-protected."));
        }
        return Ok(format!(r"U:\{file}"));
    }

    fn prepare_keep_partition_volumes(
        &mut self,
        disk: u32,
        esp_letter: char,
        recovery_letter: char,
    ) -> Result<Option<u32>, String> {
        self.call(format!(
            "prepare_keep_partition_volumes {disk} {esp_letter} {recovery_letter}"
        ));
        if let Some(message) = &self.fail_prepare_recovery {
            return Err(message.clone());
        }
        return Ok(self.recovery_partition);
    }

    fn check_disk(&mut self, number: u32, model: &str, _bytes: u64) -> Result<(), String> {
        self.call(format!("check_disk {number} {model}"));
        if let Some(message) = &self.fail_disk {
            return Err(message.clone());
        }
        return Ok(());
    }

    fn is_on_disk(&mut self, path: &str, _number: u32) -> Result<bool, String> {
        return Ok(self.on_target.iter().any(|item| item == path));
    }

    fn check_uefi(&mut self) -> Result<(), String> {
        self.call(String::from("check_uefi"));
        if let Some(message) = &self.fail_uefi {
            return Err(message.clone());
        }
        return Ok(());
    }

    fn check_tool(&mut self, tool: &str) -> Result<(), String> {
        if self.fail_tool.as_deref() == Some(tool) {
            self.call(format!("check_tool {tool}"));
            return Err(format!("required tool {tool}.exe was not found"));
        }
        return Ok(());
    }

    fn precheck_wipe(
        &mut self,
        disk: u32,
        mode: WipeMode,
        bus: Option<Bus>,
    ) -> Result<String, String> {
        self.call(format!("precheck_wipe {disk} {mode:?} {bus:?}"));
        if let Some(message) = &self.fail_wipe_precheck {
            return Err(message.clone());
        }
        return Ok(String::from("test method"));
    }

    fn wipe_disk(
        &mut self,
        disk: u32,
        mode: WipeMode,
        bus: Option<Bus>,
        progress: &mut dyn FnMut(&str),
    ) -> Result<(), String> {
        self.call(format!("wipe_disk {disk} {mode:?} {bus:?}"));
        for line in &self.wipe_progress {
            progress(line);
        }
        if let Some(message) = &self.fail_wipe {
            return Err(message.clone());
        }
        return Ok(());
    }

    fn partition_disk(
        &mut self,
        disk: u32,
        plan: &offline::PartitionPlan,
        letters: &VolumeLetters,
    ) -> Result<(), String> {
        self.call(format!(
            "partition_disk {disk} {} {} {} {}",
            plan.windows_mb, letters.esp, letters.windows, letters.recovery
        ));
        if let Some(message) = &self.fail_partition {
            return Err(message.clone());
        }
        return Ok(());
    }

    fn apply_image(
        &mut self,
        image_file: &str,
        index: u32,
        apply_root: &str,
    ) -> Result<(), String> {
        self.call(format!("apply_image {image_file} {index} {apply_root}"));
        if let Some(message) = &self.fail_apply {
            return Err(message.clone());
        }
        return Ok(());
    }

    fn apply_registry(
        &mut self,
        _image: &OfflineImage,
        actions: &[&RegistryAction],
    ) -> Result<(), String> {
        let names = actions
            .iter()
            .map(|act| act.name.clone())
            .collect::<Vec<String>>();
        self.call(format!("apply_registry {}", names.join(",")));
        return Ok(());
    }

    fn apply_services(
        &mut self,
        _image: &OfflineImage,
        actions: &[&ServiceAction],
    ) -> Result<(), String> {
        let names = actions
            .iter()
            .map(|act| act.name.clone())
            .collect::<Vec<String>>();
        self.call(format!("apply_services {}", names.join(",")));
        return Ok(());
    }

    fn apply_appx(
        &mut self,
        image: &OfflineImage,
        actions: &[&AppxAction],
    ) -> Result<Vec<String>, String> {
        let patterns = actions
            .iter()
            .map(|act| act.pattern.clone())
            .collect::<Vec<String>>();
        self.call(format!("apply_appx {}", patterns.join(",")));
        let mut rendered: Vec<String> = Vec::new();
        for act in actions {
            let commands = offline::appx_commands(image, act, &[])?;
            for command in &commands {
                let text = command.render();
                if !rendered.contains(&text) {
                    rendered.push(text);
                }
            }
        }
        return Ok(rendered);
    }

    fn apply_feature(
        &mut self,
        _image: &OfflineImage,
        name: &str,
        op: FeatureOp,
    ) -> Result<(), String> {
        self.call(format!("apply_feature {name} {op:?}"));
        return Ok(());
    }

    fn apply_capability(
        &mut self,
        _image: &OfflineImage,
        name: &str,
        op: CapabilityOp,
    ) -> Result<(), String> {
        self.call(format!("apply_capability {name} {op:?}"));
        return Ok(());
    }

    fn run_offline_command(
        &mut self,
        _image: &OfflineImage,
        spec: &CommandSpec,
    ) -> Result<(), String> {
        self.call(format!("run_offline_command {}", spec.render()));
        return Ok(());
    }

    fn seed_journal(&mut self, image: &OfflineImage, tweaks: &[Tweak]) -> Result<String, String> {
        self.journal_tweaks = tweaks.iter().map(|tweak| tweak.id.clone()).collect();
        self.call(format!("seed_journal {}", tweaks.len()));
        return Ok(image.journal_path());
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        self.call(format!("write_file {path}"));
        self.file_writes
            .push((self.calls.len() - 1, path.to_owned(), data.to_vec()));
        self.files.insert(path.to_owned(), data.to_vec());
        return Ok(());
    }

    fn replace_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        if let Some(needle) = &self.fail_replace_contains
            && path.contains(needle)
        {
            self.call(format!("replace_file_failed {path}"));
            return Err(format!("cannot replace {path}: access denied"));
        }
        return self.write_file(path, data);
    }

    fn append_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        if let Some(needle) = &self.fail_replace_contains
            && path.contains(needle)
        {
            self.call(format!("append_file_failed {path}"));
            return Err(format!("cannot append {path}: access denied"));
        }
        self.call(format!("append_file {path}"));
        self.file_writes
            .push((self.calls.len() - 1, path.to_owned(), data.to_vec()));
        let mut merged = self.files.get(path).cloned().unwrap_or_default();
        merged.extend_from_slice(data);
        self.files.insert(path.to_owned(), merged);
        return Ok(());
    }

    fn copy_exe(&mut self, dest: &str) -> Result<(), String> {
        self.call(format!("copy_exe {dest}"));
        return Ok(());
    }

    fn install_boot_files(&mut self, windows_root: &str, esp: &str) -> Result<(), String> {
        self.call(format!("install_boot_files {windows_root} {esp}"));
        return Ok(());
    }

    fn setup_winre(
        &mut self,
        recovery_letter: &str,
        windows_root: &str,
        esp_letter: &str,
    ) -> Result<bool, String> {
        self.call(format!(
            "setup_winre {recovery_letter} {windows_root} {esp_letter}"
        ));
        if let Some(message) = &self.fail_setup_winre {
            return Err(message.clone());
        }
        return Ok(!self.winre_absent);
    }

    fn scrub_file(&mut self, path: &Path) -> Result<bool, String> {
        self.call(format!("scrub {}", path.display()));
        if !self.scrubbed.iter().any(|existing| existing == path) {
            self.scrubbed.push(path.to_path_buf());
        }
        return Ok(true);
    }

    fn boot_windows_next(&mut self) -> Result<(), String> {
        self.call(String::from("boot_windows_next"));
        return Ok(());
    }

    fn reboot(&mut self) -> Result<(), String> {
        self.rebooted = true;
        self.call(String::from("reboot"));
        return Ok(());
    }

    fn run_diskpart_script(&mut self, script: &str) -> Result<(), String> {
        let lines = script.lines().collect::<Vec<&str>>();
        self.call(format!("run_diskpart_script {}", lines.join(" | ")));
        return Ok(());
    }

    fn run_extra_command(&mut self, command: &ExtraCommand) -> Result<String, String> {
        let rendered = command.render();
        self.call(format!("run_extra_command {rendered}"));
        if rendered.contains("manage-bde -on") && self.fail_preprovision {
            return Err(String::from("preprovision failed"));
        }
        return Ok(String::new());
    }

    fn run_carry_command(&mut self, command: &CarryCommand) -> Result<CarryCommandResult, String> {
        self.call(format!("run_carry_command {}", command.render()));
        let code = if command.render().contains("-protectionaserrorlevel") {
            i32::from(self.protection_off)
        } else {
            self.carry_command_code
        };
        return Ok(CarryCommandResult {
            code,
            output: self.carry_output.clone(),
        });
    }

    fn path_exists(&mut self, path: &str) -> Result<bool, String> {
        return Ok(!self.absent_sources.contains(path));
    }

    fn detect_carry(&mut self, _plan: &DeployPlan) -> Result<Option<CarryProbe>, String> {
        self.call(String::from("detect_carry"));
        self.detect_calls += 1;
        let Some(mut probe) = self.carry_probe.clone() else {
            return Ok(None);
        };
        if self.detect_calls > 1 && probe.source_locked {
            probe.source_locked = false;
        }
        return Ok(Some(probe));
    }

    fn free_old_name(&mut self, _root: &str) -> Result<String, String> {
        return Ok(String::from("Windows.old"));
    }

    fn saved_bitlocker_keys(&mut self, _target_disk: u32) -> Vec<BitLockerKey> {
        return self.saved_keys.clone();
    }

    fn read_old_settings(&mut self, root: &str) -> OldSettings {
        self.call(format!("read_old_settings {root}"));
        return self.old_settings.clone();
    }

    fn stash_old_install(&mut self, root: &str, old_root: &str) -> Result<(), String> {
        self.call(format!("stash_old_install {root} {old_root}"));
        return self.fail_stash.clone().map_or(Ok(()), Err);
    }

    fn unstash_old_install(&mut self, root: &str, old_root: &str) -> Result<(), String> {
        self.call(format!("unstash_old_install {root} {old_root}"));
        return Ok(());
    }

    fn prune_old_install(&mut self, root: &str, old_root: &str) -> Result<(), String> {
        self.call(format!("prune_old_install {root} {old_root}"));
        return self.fail_prune.clone().map_or(Ok(()), Err);
    }

    fn progress(&mut self, line: &str) {
        self.progress_lines.push(line.to_owned());
    }
}
#[test]
fn offline_gating_skips_other_os_actions_and_tweaks() {
    let pack = toml::from_str::<Pack>(
        r#"
meta = { id = "test", title = "Test", description = "test" }

[[tweak]]
id = "ie-like"
name = "IE remove"
group = "g"
desc = "d"
preset = "std"
stage = "offline"
oneway = true

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Holder"
regtype = "dword"
apply = 1

[[tweak.offline]]
type = "feature"
os = "10"
name = "Internet-Explorer-Optional-amd64"
apply = "remove"

[[tweak.offline]]
type = "capability"
os = "11"
name = "Browser.InternetExplorer~~~~0.0.11.0"
apply = "remove"

[[tweak]]
id = "win10-only"
name = "Win10 only"
group = "g"
desc = "d"
preset = "min"
stage = "offline"
os = "10"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Win10"
regtype = "dword"
apply = 1

[[tweak]]
id = "gated-offline"
name = "Gated offline"
group = "g"
desc = "d"
preset = "min"
stage = "offline"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Holder"
regtype = "dword"
apply = 1

[[tweak.offline]]
type = "feature"
os = "10"
name = "Internet-Explorer-Optional-amd64"
apply = "remove"
"#,
    )
    .unwrap();
    let target = Build {
        number: 26300,
        ubr: 9457,
    };
    let ids = vec![
        String::from("ie-like"),
        String::from("win10-only"),
        String::from("gated-offline"),
    ];
    let staged = route_tweaks(
        std::slice::from_ref(&pack),
        &ids,
        Some(Os::Win11),
        Some(target),
    )
    .unwrap();
    assert_eq!(staged.offline.len(), 1);
    assert_eq!(staged.offline[0].id, "ie-like");
    assert_eq!(staged.offline[0].offline.len(), 1);
    match &staged.offline[0].offline[0] {
        OfflineAction::Capability(act) => {
            assert_eq!(act.name, "Browser.InternetExplorer~~~~0.0.11.0");
        }
        other => panic!("unexpected offline action: {other:?}"),
    }
    match &staged.offline[0].action[0] {
        Action::Registry(act) => {
            assert_eq!(act.name, "Holder");
        }
        other => panic!("unexpected action: {other:?}"),
    }
    let staged10 = route_tweaks(std::slice::from_ref(&pack), &ids, Some(Os::Win10), None).unwrap();
    assert_eq!(staged10.offline.len(), 3);
    assert_eq!(staged10.offline[0].id, "ie-like");
    assert_eq!(staged10.offline[0].offline.len(), 1);
    match &staged10.offline[0].offline[0] {
        OfflineAction::Feature(act) => {
            assert_eq!(act.name, "Internet-Explorer-Optional-amd64");
        }
        other => panic!("unexpected offline action: {other:?}"),
    }
    assert_eq!(staged10.offline[1].id, "win10-only");
    assert_eq!(staged10.offline[2].id, "gated-offline");
    let mut plan = plan();
    plan.tweak_ids = vec![String::from("ie-like")];
    plan.target_os = Some(Os::Win11);
    plan.target_build = Some(target);
    let mut backend = FakeBackend::default();
    execute_with_packs(&plan, &[pack], &DriverOptions::default(), &mut backend).unwrap();
    assert!(!backend.was_called("apply_feature Internet-Explorer-Optional-amd64"));
    assert!(backend.was_called("apply_capability Browser.InternetExplorer~~~~0.0.11.0"));
    return;
}
#[test]
fn synthetic_plan_runs_the_full_step_and_command_sequence() {
    let plan = plan();
    let options = DriverOptions {
        reboot: false,
        usb_answer_files: vec![PathBuf::from(r"E:\autounattend.xml")],
        ..DriverOptions::default()
    };
    let mut backend = FakeBackend::default();
    let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
    assert_eq!(
        report.offline_ids,
        vec!["off-reg", "off-svc", "off-feature"]
    );
    assert!(report.logon_ids.iter().any(|id| id == "boot-one"));
    assert!(report.logon_ids.iter().any(|id| id == "user-one"));
    assert!(report.logon_ids.iter().any(|id| id == "off-reg"));
    assert!(!report.rebooted);
    assert!(!backend.rebooted);
    assert_eq!(report.journal_path, r"W:\ProgramData\winforge\journal.json");
    assert_eq!(
        backend.journal_tweaks,
        vec!["off-reg", "off-svc", "off-feature"]
    );
    let partition = backend
        .calls
        .iter()
        .position(|call| call.starts_with("partition_disk"))
        .expect("partition called");
    let apply = backend
        .calls
        .iter()
        .position(|call| call.starts_with("apply_image"))
        .expect("apply called");
    let boot = backend
        .calls
        .iter()
        .position(|call| call.starts_with("install_boot_files"))
        .expect("boot called");
    let scrub = backend
        .calls
        .iter()
        .position(|call| call.starts_with("scrub"))
        .expect("scrub called");
    let winre = backend
        .calls
        .iter()
        .position(|call| call.starts_with("setup_winre R W: S"))
        .expect("winre called");
    assert!(partition < apply && apply < boot && boot < winre && winre < scrub);
    assert!(backend.calls[0].starts_with("check_image"));
    assert!(backend.calls[1].starts_with("check_disk"));
    assert!(backend.calls[2].starts_with("check_uefi"));
    let reg_pos = backend
        .calls
        .iter()
        .position(|call| call == "apply_registry New")
        .expect("offline registry applied");
    assert!(apply < reg_pos && reg_pos < boot);
    assert!(backend.was_called("apply_services WinDefend"));
    assert!(backend.was_called("apply_feature Microsoft-Windows-Subsystem-Linux Remove"));
    assert!(backend.was_called("apply_capability OpenSSH.Server~~~~0.0.1.0 Remove"));
    assert!(backend.was_called("seed_journal 3"));
    assert!(backend.was_called("copy_exe W:\\ProgramData\\winforge\\winforge.exe"));
    assert!(!backend.was_called("apply_registry BypassTPMCheck,BypassSecureBootCheck,BypassRAMCheck,BypassStorageCheck,BypassCPUCheck"));
    let unattend = backend.file_text(r"W:\Windows\Panther\unattend.xml");
    assert!(unattend.contains("<Name>alice</Name>"));
    assert!(!unattend.contains("windowsPE"));
    assert!(!unattend.contains("BypassTPMCheck"));
    assert!(unattend.contains("bcdedit /set {fwbootmgr} bootsequence {bootmgr}"));
    assert!(!unattend.contains("<ProductKey>"));
    assert!(!unattend.contains("<Key>"));
    assert!(!unattend.contains("UILanguage"));
    assert!(unattend.contains("<PreventDeviceEncryption>true</PreventDeviceEncryption>"));
    assert!(unattend.contains("<settings pass=\"oobeSystem\">"));
    assert!(unattend.contains("<FirstLogonCommands>"));
    assert!(
        unattend.contains(
            "cmd.exe /c &quot;%SystemRoot%\\Setup\\Scripts\\winforge-firstboot.cmd&quot;"
        )
    );
    assert!(!unattend.contains("--select"));
    assert!(!unattend.contains("hunter2-secret"));
    let firstboot = backend.file_text(r"W:\Windows\Setup\Scripts\winforge-firstboot.cmd");
    assert!(firstboot.contains(" boot-one "));
    assert!(firstboot.contains(" user-one "));
    assert!(firstboot.contains(r"%ProgramData%\winforge\winforge.exe"));
    let log = report.log.clone();
    assert!(
        log.contains(
            "dism /Apply-Image /ImageFile:D:\\sources\\install.wim /Index:3 /ApplyDir:W:\\"
        )
    );
    assert!(log.contains("create partition efi size=300"));
    assert!(log.contains("bcdboot W:\\Windows /s S: /f UEFI"));
    assert!(log.contains("Recovery environment set up on R:\\Recovery\\WindowsRE"));
    assert!(log.contains(
        r"reg add HKLM\WF-SYS\ControlSet001\Services\WinDefend /v Start /t REG_DWORD /d 4 /f"
    ));
    assert!(!log.contains("BypassTPMCheck"));
    assert!(log.contains("Remove answer file E:\\autounattend.xml: removed"));
    assert!(log.contains("Done (restart skipped)"));
    assert!(!log.contains("hunter2-secret"));
    assert_eq!(
        report.log_path,
        r"W:\ProgramData\winforge\logs\winforge.log"
    );
    assert_eq!(backend.file_text(&report.log_path), log);
    assert!(!report.journal_path.is_empty());
    return;
}
#[test]
fn winre_absent_image_skips_setup_without_aborting() {
    let plan = plan();
    let mut backend = FakeBackend {
        winre_absent: true,
        ..FakeBackend::default()
    };
    let report =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap();
    assert!(backend.was_called("setup_winre R W: S"));
    assert!(
            report.log.contains(
                "Recovery environment not set up: winre.wim is missing from the Windows image. Windows still installs and boots."
            ),
            "{}",
            report.log
        );
    assert!(backend.was_called("scrub"));
    return;
}
#[test]
fn winre_setup_failure_warns_and_continues() {
    let plan = plan();
    let mut backend = FakeBackend {
        fail_setup_winre: Some(String::from("reagentc /setreimage failed: boom")),
        ..FakeBackend::default()
    };
    let report =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap();
    assert!(backend.was_called("setup_winre R W: S"));
    assert!(
            report.log.contains(
                "Recovery environment not set up: reagentc /setreimage failed: boom. Windows still installs and boots."
            ),
            "{}",
            report.log
        );
    let setup = call_pos(&backend, "setup_winre R W: S");
    let hide = backend
        .calls
        .iter()
        .position(|call| {
            call.starts_with("run_diskpart_script")
                && call.contains("de94bba4-06d1-4d40-a16a-bfd50179d6ac")
        })
        .expect("hide recovery still runs");
    assert!(setup < hide);
    assert!(backend.was_called("scrub"));
    return;
}
#[test]
fn precondition_failures_abort_before_any_wipe() {
    let plan = plan();
    let mut backend = FakeBackend {
        fail_image: Some(String::from(
            "install image is not readable: D:\\sources\\install.wim",
        )),
        fail_uefi: Some(String::from(
            "UEFI boot is required; detected firmware mode BIOS",
        )),
        ..FakeBackend::default()
    };
    let err =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap_err();
    assert!(err.contains("Can't start the install"), "{err}");
    assert!(err.contains("install image is not readable"), "{err}");
    assert!(err.contains("BIOS"), "{err}");
    assert!(!backend.was_called("partition_disk"));
    assert!(!backend.was_called("apply_image"));
    assert!(backend.was_called("check_image"));
    let log = sys_log_text();
    assert!(log.contains("Can't start the install"));
    assert!(log.contains("BIOS"));
    assert!(
        !backend
            .files
            .contains_key(r"W:\ProgramData\winforge\logs\winforge.log")
    );
    return;
}
#[test]
fn deploy_log_is_appended_once_to_target_after_partition() {
    let plan = plan();
    let mut backend = FakeBackend::default();
    let report =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap();
    let partition = call_pos(&backend, "partition_disk 1");
    let log_call = backend
        .calls
        .iter()
        .position(|call| call == r"append_file W:\ProgramData\winforge\logs\winforge.log")
        .expect("target deploy log written");
    assert!(partition < log_call);
    assert_eq!(
        backend
            .calls
            .iter()
            .filter(|call| call.starts_with("append_file "))
            .count(),
        1
    );
    assert_eq!(backend.file_text(&report.log_path), report.log);
    return;
}
#[test]
fn deploy_log_is_flushed_before_reboot() {
    let plan = plan();
    let mut backend = FakeBackend::default();
    let options = DriverOptions {
        reboot: true,
        ..DriverOptions::default()
    };
    execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
    let reboot = backend
        .calls
        .iter()
        .position(|call| call == "reboot")
        .expect("reboot called");
    let flushed = backend.file_writes.iter().any(|(index, path, data)| {
        path == r"W:\ProgramData\winforge\logs\winforge.log"
            && *index < reboot
            && String::from_utf8_lossy(data).contains("Done, restarting")
    });
    assert!(flushed, "deploy log must be flushed before reboot");
    return;
}
#[test]
fn carry_keep_partition_rebases_log_and_passes_effective_letters() {
    let mut plan = plan();
    plan.wipe_choice = Some(WipeChoice::Preserve);
    let mut backend = FakeBackend {
        carry_probe: Some(carry_probe(r"C:\", "C:")),
        recovery_partition: Some(3),
        ..FakeBackend::default()
    };
    let report =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap();
    assert!(
        backend.was_called("prepare_keep_partition_volumes 1 S R"),
        "{:?}",
        backend.calls
    );
    assert!(backend.was_called("install_boot_files C: S:"));
    assert!(backend.was_called("setup_winre R C: S"));
    assert_eq!(
        report.log_path,
        r"C:\ProgramData\winforge\logs\winforge.log"
    );
    assert!(
        report
            .log
            .contains("Drive letters: Windows=C:, ESP=S:, recovery=R:"),
        "{}",
        report.log
    );
    let hide = backend
        .calls
        .iter()
        .position(|call| call.contains("select partition 3"))
        .expect("recovery partition 3");
    assert!(backend.calls[hide].contains("remove letter=R noerr"));
    return;
}
#[test]
fn preflight_missing_bcdedit_fails_before_wipe() {
    let plan = plan();
    let mut missing_bcdedit = FakeBackend {
        fail_tool: Some(String::from("bcdedit")),
        ..FakeBackend::default()
    };
    let err = execute_with_packs(
        &plan,
        &packs(),
        &DriverOptions::default(),
        &mut missing_bcdedit,
    )
    .unwrap_err();
    assert!(err.contains("bcdedit.exe"), "{err}");
    assert!(!missing_bcdedit.was_called("wipe_disk"));
    return;
}
#[test]
fn bitlocker_preflight_checks_winpe_components_before_wipe() {
    let plan = plan();
    let options = DriverOptions {
        encryption: EncryptionMode::BitLocker,
        bitlocker_export: RecoveryKeyExport::usb_file(r"E:\recovery.txt"),
        ..DriverOptions::default()
    };
    let mut backend = FakeBackend {
        fail_winpe_components: true,
        ..FakeBackend::default()
    };
    let err = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap_err();
    assert!(err.contains("WinPE-WMI"), "{err}");
    assert!(err.contains("WinPE-SecureStartup"), "{err}");
    assert!(!backend.was_called("wipe_disk"));
    assert!(!backend.was_called("partition_disk"));
    assert!(backend.was_called("check_winpe_components"));
    return;
}
#[test]
fn target_log_write_failure_does_not_mask_step_error() {
    let plan = plan();
    let mut backend = FakeBackend {
        fail_apply: Some(String::from("apply failed")),
        fail_replace_contains: Some(String::from(r"W:\ProgramData\winforge\logs\winforge.log")),
        ..FakeBackend::default()
    };
    let err =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap_err();
    assert!(err.contains("Couldn't copy Windows to the disk"), "{err}");
    assert!(!err.contains("deploy log write failed"), "{err}");
    assert!(sys_log_text().contains("Can't write the install log"));
    return;
}
#[test]
fn target_log_write_failure_is_best_effort_on_success() {
    let plan = plan();
    let mut backend = FakeBackend {
        fail_replace_contains: Some(String::from(r"W:\ProgramData\winforge\logs\winforge.log")),
        ..FakeBackend::default()
    };
    let report =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap();
    assert!(
        !backend
            .files
            .contains_key(r"W:\ProgramData\winforge\logs\winforge.log")
    );
    assert_eq!(
        report.log_path,
        r"W:\ProgramData\winforge\logs\winforge.log"
    );
    assert!(sys_log_text().contains("Can't write the install log"));
    return;
}
#[test]
fn pre_target_failure_writes_only_the_runtime_log() {
    let plan = plan();
    let mut backend = FakeBackend {
        fail_image: Some(String::from("pre-target image unreadable probe")),
        ..FakeBackend::default()
    };
    let err =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap_err();
    assert!(err.contains("pre-target image unreadable probe"), "{err}");
    assert!(
        !backend
            .files
            .contains_key(r"W:\ProgramData\winforge\logs\winforge.log")
    );
    assert!(sys_log_text().contains("Can't start the install: pre-target image unreadable probe"));
    return;
}
#[test]
fn progress_lines_use_phase_counters_and_offline_announcements() {
    let plan = plan();
    let mut backend = FakeBackend::default();
    let report =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap();
    let lines = &backend.progress_lines;
    assert!(
        lines.contains(&String::from(
            "Checking the install image: D:\\sources\\install.wim"
        )),
        "{lines:?}"
    );
    assert!(
        lines.contains(&String::from("Checking the install details")),
        "{lines:?}"
    );
    assert!(
        lines.contains(&String::from("[1/11] Wiping disk 1 (fast)")),
        "{lines:?}"
    );
    assert!(
        lines.contains(&String::from("Applying tweak 1/3: off-reg")),
        "{lines:?}"
    );
    assert!(
        lines.contains(&String::from("Applying tweak 2/3: off-svc")),
        "{lines:?}"
    );
    assert!(
        lines.contains(&String::from("Applying tweak 3/3: off-feature")),
        "{lines:?}"
    );
    assert!(
        lines.contains(&String::from("[11/11] Done (restart skipped)")),
        "{lines:?}"
    );
    assert!(
        report
            .log
            .contains("Checking the install image: D:\\sources\\install.wim")
    );
    assert!(report.log.contains("Checking the install details"));
    assert!(report.log.contains("[1/11] Wiping disk 1 (fast)"));
    assert!(report.log.contains("[11/11] Done (restart skipped)"));
    assert!(report.log.contains("  Checking target volumes:"));
    assert!(report.log.contains("  Checking for Reagentc:"));
    assert!(!report.log.contains("step verify target"));
    return;
}
#[test]
fn missing_target_volume_roots_fail_before_apply() {
    let plan = plan();
    let mut backend = FakeBackend::default();
    backend.absent_sources.insert(String::from(r"W:\"));
    let err =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap_err();
    assert!(err.contains("Couldn't check the new volumes"), "{err}");
    assert!(err.contains("W:\\"), "{err}");
    assert!(!backend.was_called("apply_image"));
    assert!(!backend.was_called("write_file W:\\Windows"));
    return;
}
#[test]
fn preserve_wipe_choice_aborts_before_partition() {
    let mut plan = plan();
    plan.wipe_choice = Some(WipeChoice::Preserve);
    let mut backend = FakeBackend::default();
    let err =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap_err();
    assert!(err.contains("keep old files"), "{err}");
    assert!(!backend.was_called("partition_disk"));
    return;
}
#[test]
fn unknown_tweak_aborts_before_partition() {
    let mut plan = plan();
    plan.tweak_ids.push(String::from("missing-tweak"));
    let mut backend = FakeBackend::default();
    let err =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap_err();
    assert!(err.contains("missing-tweak"), "{err}");
    assert!(!backend.was_called("partition_disk"));
    return;
}
#[test]
fn reboot_gate_runs_only_when_enabled() {
    let plan = plan();
    let mut backend = FakeBackend::default();
    let enabled = DriverOptions {
        reboot: true,
        ..DriverOptions::default()
    };
    let report = execute_with_packs(&plan, &packs(), &enabled, &mut backend).unwrap();
    assert!(report.rebooted);
    assert!(backend.rebooted);
    let reboot = backend
        .calls
        .iter()
        .position(|call| call == "reboot")
        .expect("reboot called");
    assert!(call_pos(&backend, "boot_windows_next") < reboot);
    let final_log = backend
        .calls
        .iter()
        .position(|call| call == "append_file W:\\ProgramData\\winforge\\logs\\winforge.log")
        .expect("log written");
    assert!(final_log < reboot);
    assert!(report.log.contains("Done, restarting"));
    let flush_before_reboot = backend.file_writes.iter().any(|(index, path, data)| {
        path == r"W:\ProgramData\winforge\logs\winforge.log"
            && *index < reboot
            && String::from_utf8_lossy(data).contains("Done, restarting")
    });
    assert!(flush_before_reboot);
    return;
}
#[test]
fn offline_actions_override_live_actions_in_the_engine_calls() {
    let plan = plan();
    let mut backend = FakeBackend::default();
    execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap();
    assert!(backend.was_called("apply_registry New"));
    assert!(!backend.was_called("apply_registry Old"));
    let seeds = journal_seed_tweaks(
        &route_tweaks(&packs(), &plan.tweak_ids, plan.target_os, plan.target_build)
            .unwrap()
            .offline,
    );
    assert!(seeds[0].action.iter().any(|action| match action {
        Action::Registry(act) => act.name == "New",
        _ => false,
    }));
    assert_eq!(
        seeds[1]
            .action
            .iter()
            .filter(|action| matches!(action, Action::Service(_)))
            .count(),
        1
    );
    assert!(seeds[2].action.is_empty());
    return;
}
#[test]
fn appx_action_deprovisions_against_the_image() {
    let pack = toml::from_str::<Pack>(
        r#"
meta = { id = "test", title = "Test", description = "test" }

[[tweak]]
id = "off-appx"
name = "Offline appx"
group = "g"
desc = "d"
preset = "min"
stage = "offline"
oneway = true

[[tweak.action]]
type = "appx"
pattern = "Microsoft.Bing*"
apply = "both"

[[tweak.offline]]
type = "appx"
pattern = "Microsoft.SecHealthUI"
apply = "both"
"#,
    )
    .unwrap();
    let mut plan = plan();
    plan.tweak_ids = vec![String::from("off-appx")];
    let mut backend = FakeBackend::default();
    let report =
        execute_with_packs(&plan, &[pack], &DriverOptions::default(), &mut backend).unwrap();
    assert!(backend.was_called("apply_appx Microsoft.SecHealthUI"));
    assert!(!backend.was_called("apply_appx Microsoft.Bing*"));
    assert!(report.log.contains(
        r"dism /Image:W:\ /Remove-ProvisionedAppxPackage /PackageName:Microsoft.SecHealthUI"
    ));
    return;
}
#[test]
fn offline_command_actions_execute_reg_and_dism_lines() {
    let pack = toml::from_str::<Pack>(
            r#"
meta = { id = "test", title = "Test", description = "test" }

[[tweak]]
id = "off-cmd"
name = "Offline command"
group = "g"
desc = "d"
preset = "min"
stage = "offline"

[[tweak.action]]
type = "command"
apply = "echo live"
check = "exit 0"

[[tweak.offline]]
type = "command"
apply = "reg add \"HKLM\\SOFTWARE\\Test\" /v X /t REG_DWORD /d 1 /f\ndism.exe /Disable-Feature /FeatureName:X /Remove"
reset = "reg delete \"HKLM\\SOFTWARE\\Test\" /v X /f"
check = "reg query \"HKLM\\SOFTWARE\\Test\" /v X"
offline_safe = true
"#,
        )
        .unwrap();
    let mut plan = plan();
    plan.tweak_ids = vec![String::from("off-cmd")];
    let mut backend = FakeBackend::default();
    let report =
        execute_with_packs(&plan, &[pack], &DriverOptions::default(), &mut backend).unwrap();
    assert!(
        report
            .log
            .contains(r"reg add HKLM\SOFTWARE\Test /v X /t REG_DWORD /d 1 /f")
    );
    assert!(
        report
            .log
            .contains("dism /Disable-Feature /FeatureName:X /Remove")
    );
    let count = backend
        .calls
        .iter()
        .filter(|call| call.starts_with("run_offline_command"))
        .count();
    assert_eq!(count, 2);
    return;
}
#[test]
fn offline_actions_batch_across_tweaks_by_kind() {
    let pack = toml::from_str::<Pack>(
        r#"
meta = { id = "test", title = "Test", description = "test" }

[[tweak]]
id = "batch-reg-a"
name = "Registry A"
group = "g"
desc = "d"
preset = "min"
stage = "offline"

[[tweak.offline]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "A"
regtype = "dword"
apply = 1
reset = 0

[[tweak.offline]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "B"
regtype = "dword"
apply = 2
reset = 0

[[tweak]]
id = "batch-reg-b"
name = "Registry B"
group = "g"
desc = "d"
preset = "min"
stage = "offline"

[[tweak.offline]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "C"
regtype = "dword"
apply = 3
reset = 0

[[tweak]]
id = "batch-svc-a"
name = "Service A"
group = "g"
desc = "d"
preset = "min"
stage = "offline"

[[tweak.offline]]
type = "service"
name = "WinDefend"
apply = "disabled"
reset = "auto"

[[tweak]]
id = "batch-svc-b"
name = "Service B"
group = "g"
desc = "d"
preset = "min"
stage = "offline"

[[tweak.offline]]
type = "service"
name = "Spooler"
apply = "disabled"
reset = "auto"

[[tweak]]
id = "batch-appx-a"
name = "Appx A"
group = "g"
desc = "d"
preset = "min"
stage = "offline"
oneway = true

[[tweak.offline]]
type = "appx"
pattern = "Microsoft.SecHealthUI"
apply = "both"

[[tweak]]
id = "batch-appx-b"
name = "Appx B"
group = "g"
desc = "d"
preset = "min"
stage = "offline"
oneway = true

[[tweak.offline]]
type = "appx"
pattern = "Microsoft.BingNews"
apply = "both"
"#,
    )
    .unwrap();
    let mut plan = plan();
    plan.tweak_ids = vec![
        String::from("batch-reg-a"),
        String::from("batch-reg-b"),
        String::from("batch-svc-a"),
        String::from("batch-svc-b"),
        String::from("batch-appx-a"),
        String::from("batch-appx-b"),
    ];
    let mut backend = FakeBackend::default();
    let report = execute_with_packs(&plan, &[pack], &DriverOptions::default(), &mut backend)
        .expect("batched deploy succeeds");
    assert_eq!(
        backend
            .calls
            .iter()
            .filter(|call| call.starts_with("apply_registry "))
            .cloned()
            .collect::<Vec<String>>(),
        vec![String::from("apply_registry A,B,C")]
    );
    assert_eq!(
        backend
            .calls
            .iter()
            .filter(|call| call.starts_with("apply_services "))
            .cloned()
            .collect::<Vec<String>>(),
        vec![String::from("apply_services WinDefend,Spooler")]
    );
    assert_eq!(
        backend
            .calls
            .iter()
            .filter(|call| call.starts_with("apply_appx "))
            .cloned()
            .collect::<Vec<String>>(),
        vec![String::from(
            "apply_appx Microsoft.SecHealthUI,Microsoft.BingNews"
        )]
    );
    assert_eq!(report.log.matches(r"reg load HKLM\WF-SOFTWARE").count(), 1);
    assert_eq!(
        report.log.matches(r"reg unload HKLM\WF-SOFTWARE").count(),
        1
    );
    assert!(report.log.contains("  tweak batch-reg-a"));
    assert!(report.log.contains("  tweak batch-appx-b"));
    return;
}
#[test]
fn usb_answer_candidates_derive_volume_root() {
    let candidates = usb_answer_candidates(Path::new(r"D:\sources\install.wim"));
    assert_eq!(
        candidates,
        vec![
            PathBuf::from(r"D:\autounattend.xml"),
            PathBuf::from(r"D:\AutoUnattend.xml")
        ]
    );
    assert!(usb_answer_candidates(Path::new("install.wim")).is_empty());
    return;
}
#[test]
fn offline_partition_plan_maps_ui_roles_to_engine_plan() {
    let target = disk(0, "Disk", 256 * GIB);
    let layout = layout::Layout::WithData { c_bytes: 100 * GIB };
    let ui_plan = layout::plan(target.size_bytes, &layout).unwrap();
    let mapped = offline_partition_plan(&ui_plan).unwrap();
    assert_eq!(mapped.esp_mb, 300);
    assert_eq!(mapped.msr_mb, 16);
    assert_eq!(mapped.windows_mb, 100 * 1024);
    assert_eq!(mapped.recovery_mb, 1024);
    assert!(mapped.data_mb.unwrap() > 0);
    let broken = UiPartitionPlan {
        disk_bytes: target.size_bytes,
        partitions: Vec::new(),
        unallocated_bytes: 0,
    };
    assert!(offline_partition_plan(&broken).is_err());
    return;
}
#[test]
fn firstboot_script_applies_every_selected_tweak() {
    let plan = plan();
    let mut backend = FakeBackend::default();
    execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap();
    let xml = backend.file_text(r"W:\Windows\Panther\unattend.xml");
    let firstboot = backend.file_text(r"W:\Windows\Setup\Scripts\winforge-firstboot.cmd");
    assert!(!xml.contains("boot-one"));
    assert!(!xml.contains("user-one"));
    assert!(xml.contains("winforge-firstboot.cmd"));
    let select = firstboot
        .lines()
        .find(|line| line.contains("--select"))
        .expect("select line");
    for id in &plan.tweak_ids {
        assert!(select.contains(id.as_str()), "{id} missing from {select}");
    }
    assert!(select.ends_with("--apply --yes"));
    assert!(firstboot.contains(r#"del /f /q "%SystemRoot%\Panther\unattend.xml""#));
    assert!(
        !backend
            .files
            .contains_key(r"W:\Windows\Setup\Scripts\SetupComplete.cmd")
    );
    return;
}
const RECOVERY_PASSWORD: &str = "668976-510873-597465-719598-358666-463518-550462-075460";
fn carry_probe(source_root: &str, source_drive: &str) -> CarryProbe {
    return CarryProbe {
        source_root: source_root.to_owned(),
        source_drive: source_drive.to_owned(),
        source_locked: false,
        encrypted: false,
        free_bytes: 100 * GIB,
    };
}
fn preserve_plan() -> DeployPlan {
    return DeployPlan {
        wipe_choice: Some(WipeChoice::Preserve),
        ..plan()
    };
}
fn call_pos(backend: &FakeBackend, needle: &str) -> usize {
    return backend
        .calls
        .iter()
        .position(|call| call.contains(needle))
        .unwrap_or_else(|| {
            panic!(
                "call containing '{needle}' not found in {:?}",
                backend.calls
            )
        });
}
#[test]
fn wipe_precheck_and_tool_preflight_abort_before_destructive_steps() {
    let plan = plan();
    let mut unsupported = FakeBackend {
        fail_wipe_precheck: Some(String::from("NVMe sanitize unsupported on this device")),
        ..FakeBackend::default()
    };
    let options = DriverOptions {
        disk_bus: Some(Bus::Nvme),
        wipe_mode: Some(WipeMode::Secure),
        ..DriverOptions::default()
    };
    let err = execute_with_packs(&plan, &packs(), &options, &mut unsupported).unwrap_err();
    assert!(err.contains("Can't start the install"), "{err}");
    assert!(err.contains("NVMe sanitize unsupported"), "{err}");
    assert!(!unsupported.was_called("wipe_disk"));
    assert!(!unsupported.was_called("partition_disk"));
    assert!(!unsupported.was_called("run_diskpart_script"));

    let mut missing_tool = FakeBackend {
        fail_tool: Some(String::from("manage-bde")),
        ..FakeBackend::default()
    };
    let bitlocker_options = DriverOptions {
        encryption: EncryptionMode::BitLocker,
        bitlocker_export: RecoveryKeyExport::usb_file(r"E:\recovery.txt"),
        ..DriverOptions::default()
    };
    let err =
        execute_with_packs(&plan, &packs(), &bitlocker_options, &mut missing_tool).unwrap_err();
    assert!(err.contains("manage-bde.exe"), "{err}");
    assert!(err.contains("WinPE-WMI"), "{err}");
    assert!(err.contains("WinPE-SecureStartup"), "{err}");
    assert!(!missing_tool.was_called("wipe_disk"));
    assert!(!missing_tool.was_called("partition_disk"));
    return;
}
#[test]
fn wipe_failure_logs_progress_and_releases_letters() {
    let plan = plan();
    let mut backend = FakeBackend {
        wipe_progress: vec![String::from("10% written")],
        fail_wipe: Some(String::from("write failed at sector 2048")),
        ..FakeBackend::default()
    };
    let err =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap_err();
    assert!(err.contains("Couldn't wipe the disk"), "{err}");
    assert!(!backend.was_called("partition_disk"));
    let log = sys_log_text();
    assert!(log.contains("Wipe: 10% written"), "{log}");
    assert!(log.contains("Failed: Couldn't wipe the disk"), "{log}");
    let released = backend
        .calls
        .iter()
        .any(|call| call.starts_with("run_diskpart_script") && call.contains("remove letter="));
    assert!(released, "{:?}", backend.calls);
    return;
}
#[test]
fn winre_registers_then_hides_recovery_partition_before_preprovision() {
    let plan = plan();
    let options = DriverOptions {
        encryption: EncryptionMode::BitLocker,
        bitlocker_export: RecoveryKeyExport::usb_file(r"E:\winforge-bitlocker-recovery.txt"),
        ..DriverOptions::default()
    };
    let mut backend = FakeBackend::default();
    let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
    let boot = call_pos(&backend, "install_boot_files");
    let winre = call_pos(&backend, "setup_winre R W: S");
    let hide = backend
        .calls
        .iter()
        .position(|call| {
            call.starts_with("run_diskpart_script")
                && call.contains("de94bba4-06d1-4d40-a16a-bfd50179d6ac")
        })
        .expect("recovery hide script");
    let preprovision = call_pos(&backend, "run_extra_command manage-bde -on W:");
    assert!(boot < winre && winre < hide && hide < preprovision);
    let hide_call = &backend.calls[hide];
    assert!(
        hide_call.contains("gpt attributes=0x8000000000000001"),
        "{hide_call}"
    );
    assert!(hide_call.contains("remove"), "{hide_call}");
    assert!(!hide_call.contains("clean"), "{hide_call}");
    assert!(report.log.contains("Hiding the recovery partition"));
    assert!(
        report
            .log
            .contains("Drive letters: Windows=W:, ESP=S:, recovery=R:")
    );
    return;
}
#[test]
fn bitlocker_preprovision_failure_runs_single_cleanup() {
    let plan = plan();
    let options = DriverOptions {
        encryption: EncryptionMode::BitLocker,
        bitlocker_export: RecoveryKeyExport::usb_file(r"E:\recovery.txt"),
        ..DriverOptions::default()
    };
    let mut backend = FakeBackend {
        fail_preprovision: true,
        ..FakeBackend::default()
    };
    let err = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap_err();
    assert!(err.contains("Couldn't prepare BitLocker"), "{err}");
    assert!(!err.contains("cleanup failed"), "{err}");
    let log = backend.file_text(r"W:\ProgramData\winforge\logs\winforge.log");
    assert!(log.contains("run: manage-bde -off W:"), "{log}");
    assert_eq!(
        backend
            .calls
            .iter()
            .filter(|call| call.contains("manage-bde -off"))
            .count(),
        1
    );
    assert!(!backend.rebooted);
    return;
}
#[test]
fn answer_file_gets_specialize_and_oobe_international_from_plan() {
    let mut plan = plan();
    plan.locale = Some(String::from("en-US"));
    plan.keyboard = Some(String::from("0409:00000409"));
    let mut backend = FakeBackend::default();
    execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap();
    let xml = backend.file_text(r"W:\Windows\Panther\unattend.xml");
    assert!(!xml.contains("windowsPE"));
    assert!(!xml.contains("BypassTPMCheck"));
    assert!(!xml.contains("UILanguage"));
    assert!(!xml.contains("<ProductKey>"));
    let specialize_start = xml
        .find("<settings pass=\"specialize\">")
        .expect("specialize");
    let specialize_tail = &xml[specialize_start..];
    let specialize_end = specialize_tail
        .find("  </settings>")
        .expect("specialize close");
    let specialize = &specialize_tail[..specialize_end];
    assert!(specialize.contains("<component name=\"Microsoft-Windows-International-Core\""));
    assert!(specialize.contains("<InputLocale>0409:00000409</InputLocale>"));
    assert!(specialize.contains("<SystemLocale>en-US</SystemLocale>"));
    assert!(specialize.contains("<UserLocale>en-US</UserLocale>"));
    assert!(!specialize.contains("UILanguage"));
    assert!(!specialize.contains("<ProductKey>"));
    let oobe_start = xml.find("<settings pass=\"oobeSystem\">").expect("oobe");
    let oobe_tail = &xml[oobe_start..];
    let oobe_end = oobe_tail.find("  </settings>").expect("oobe close");
    let oobe = &oobe_tail[..oobe_end];
    let intl = oobe
        .find("<component name=\"Microsoft-Windows-International-Core\"")
        .expect("oobe international");
    let shell = oobe
        .find("<component name=\"Microsoft-Windows-Shell-Setup\"")
        .expect("oobe shell");
    assert!(intl < shell);
    assert!(oobe.contains("<InputLocale>0409:00000409</InputLocale>"));
    assert!(oobe.contains("<UserLocale>en-US</UserLocale>"));
    assert!(!oobe.contains("UILanguage"));
    return;
}
#[test]
fn volume_letter_allocation_avoids_used_and_reserved_letters() {
    let mut used: BTreeSet<char> = BTreeSet::new();
    for letter in ['C', 'D', 'S', 'W', 'R', 'X', 'Z'] {
        used.insert(letter);
    }
    let letters = allocate_volume_letters(&used, true).unwrap();
    for letter in [
        letters.esp,
        letters.windows,
        letters.recovery,
        letters.data.unwrap(),
    ] {
        assert!(!used.contains(&letter));
        assert_ne!(letter, 'X');
    }
    assert_ne!(letters.windows, letters.esp);
    assert_ne!(letters.windows, letters.recovery);
    assert_ne!(letters.recovery, letters.esp);
    let mut all: BTreeSet<char> = ('C'..='Z').collect();
    all.insert('A');
    all.insert('B');
    assert!(allocate_volume_letters(&all, false).is_err());
    assert_eq!(
        required_deploy_tools(EncryptionMode::Auto),
        vec!["diskpart", "bcdboot", "dism", "bcdedit"]
    );
    assert!(required_deploy_tools(EncryptionMode::BitLocker).contains(&"manage-bde"));
    assert_eq!(
        winpe_bitlocker_components(),
        ["WinPE-WMI", "WinPE-SecureStartup"]
    );
    return;
}
#[test]
fn bitlocker_defaults_the_key_file_and_rejects_bad_pins() {
    let plan = plan();
    let options = DriverOptions {
        encryption: EncryptionMode::BitLocker,
        ..DriverOptions::default()
    };
    let mut backend = FakeBackend {
        fail_save_key: true,
        ..FakeBackend::default()
    };
    execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
    let script = backend.file_text(r"W:\Windows\Setup\Scripts\winforge-bitlocker.ps1");
    assert!(script.contains("$ExportFile = 'winforge-bitlocker-recovery.txt'"));
    let bad_pin = DriverOptions {
        encryption: EncryptionMode::BitLocker,
        bitlocker_export: RecoveryKeyExport::usb_file(r"E:\recovery.txt"),
        bitlocker_pin: Some(String::from("abc")),
        ..DriverOptions::default()
    };
    let mut pin_backend = FakeBackend::default();
    let err = execute_with_packs(&plan, &packs(), &bad_pin, &mut pin_backend).unwrap_err();
    assert!(err.contains("PIN"), "{err}");
    assert!(!pin_backend.was_called("partition_disk"));
    let short_pin = DriverOptions {
        encryption: EncryptionMode::BitLocker,
        bitlocker_export: RecoveryKeyExport::usb_file(r"E:\recovery.txt"),
        bitlocker_pin: Some(String::from("12345")),
        ..DriverOptions::default()
    };
    let mut short_backend = FakeBackend::default();
    let err = execute_with_packs(&plan, &packs(), &short_pin, &mut short_backend).unwrap_err();
    assert!(err.contains("6 to 20"), "{err}");
    assert!(!short_backend.was_called("partition_disk"));
    return;
}
#[test]
fn bitlocker_plan_writes_firstboot_script_and_preprovisions_after_boot_before_reboot() {
    let plan = plan();
    let options = DriverOptions {
        reboot: true,
        encryption: EncryptionMode::BitLocker,
        bitlocker_export: RecoveryKeyExport::usb_file(r"E:\winforge-bitlocker-recovery.txt"),
        bitlocker_pin: Some(String::from("123456")),
        ..DriverOptions::default()
    };
    let mut backend = FakeBackend {
        fail_save_key: true,
        ..FakeBackend::default()
    };
    let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
    let firstboot = backend.file_text(r"W:\Windows\Setup\Scripts\winforge-firstboot.cmd");
    assert!(firstboot.contains(
        r#"if not exist "%ProgramData%\winforge\logs" mkdir "%ProgramData%\winforge\logs""#
    ));
    assert!(firstboot.contains(
            r#"powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%SystemRoot%\Setup\Scripts\winforge-bitlocker.ps1""#
        ));
    assert!(firstboot.contains("ERROR bitlocker: BitLocker setup failed at first sign-in"));
    assert!(firstboot.contains("WriteAllBytes"));
    assert!(firstboot.contains("Remove-Item"));
    assert!(!firstboot.contains("123456"));
    assert!(!firstboot.contains("manage-bde -protectors -add"));
    let script = backend.file_text(r"W:\Windows\Setup\Scripts\winforge-bitlocker.ps1");
    assert!(script.contains("$Pin = '123456'"));
    assert!(script.contains("$addArgs += @('-tpmandpin', $Pin)"));
    assert!(script.contains("'-protectors', '-delete', $Volume, '-id', $oldId"));
    assert!(script.contains("UseAdvancedStartup"));
    assert!(script.contains(r"$ExportFile = 'winforge-bitlocker-recovery.txt'"));
    assert!(script.contains("[System.IO.File]::AppendAllText($exportPath"));
    assert!(script.contains("WriteAllBytes($selfPath"));
    let boot = call_pos(&backend, "install_boot_files");
    let preprovision = call_pos(
        &backend,
        "run_extra_command manage-bde -on W: -usedspaceonly -skiphardwaretest",
    );
    let reboot = call_pos(&backend, "reboot");
    assert!(boot < preprovision && preprovision < reboot);
    assert!(backend.was_called("apply_registry UseAdvancedStartup,UseTPM,UseTPMPIN"));
    assert!(report.log.contains(
            r"reg add HKLM\WF-SOFTWARE\Policies\Microsoft\FVE /v UseAdvancedStartup /t REG_DWORD /d 1 /f"
        ));
    assert!(report.log.contains(
        r"reg add HKLM\WF-SOFTWARE\Policies\Microsoft\FVE /v UseTPM /t REG_DWORD /d 2 /f"
    ));
    assert!(report.log.contains(
        r"reg add HKLM\WF-SOFTWARE\Policies\Microsoft\FVE /v UseTPMPIN /t REG_DWORD /d 2 /f"
    ));
    assert!(!report.log.contains("123456"));
    assert!(!backend.file_text(&report.log_path).contains("123456"));
    return;
}
#[test]
fn bitlocker_tpm_only_script_skips_fve_pin_policy() {
    let plan = plan();
    let options = DriverOptions {
        encryption: EncryptionMode::BitLocker,
        bitlocker_export: RecoveryKeyExport::usb_file(r"E:\recovery.txt"),
        ..DriverOptions::default()
    };
    let mut backend = FakeBackend::default();
    let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
    let script = backend.file_text(r"W:\Windows\Setup\Scripts\winforge-bitlocker.ps1");
    assert!(script.contains("$Pin = ''"));
    assert!(script.contains("$addArgs += '-tpm'"));
    assert!(!backend.was_called("apply_registry UseAdvancedStartup"));
    assert!(!report.log.contains("FVE PIN policy injection"));
    return;
}
#[test]
fn preseed_emits_specialize_timezone_and_firstboot_wifi_without_tzutil() {
    let config = load_config(
        r#"
pc_name = "WINFORGE-PC"
locale = "en-US"
keyboard = "0409:00000409"
timezone = "UTC"
wipe = "quick"

[disk]
number = 2
model = "Example SSD"

[layout]
mode = "whole"

[edition]
index = 6
name = "Windows 11 Pro"

[credentials]
username = "alice"
password = "secret"

[wifi]
ssid = "HomeNet"
password = "wifi-secret"
"#,
    )
    .unwrap();
    let preseed = crate::deploy::extras::preseed_plan(&config).unwrap();
    let mut plan = plan();
    plan.locale = config.locale.clone();
    plan.keyboard = config.keyboard.clone();
    let options = DriverOptions {
        wipe_mode: Some(WipeMode::Fast),
        preseed: Some(preseed),
        ..DriverOptions::default()
    };
    let mut backend = FakeBackend::default();
    let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
    let xml = backend.file_text(r"W:\Windows\Panther\unattend.xml");
    assert!(!xml.contains("windowsPE"));
    assert!(!xml.contains("BypassTPMCheck"));
    assert!(!xml.contains("UILanguage"));
    assert!(!xml.contains("<ProductKey>"));
    let specialize_start = xml
        .find("<settings pass=\"specialize\">")
        .expect("specialize pass");
    let specialize_tail = &xml[specialize_start..];
    let specialize_end = specialize_tail
        .find("  </settings>")
        .expect("specialize close");
    let specialize = &specialize_tail[..specialize_end];
    assert!(specialize.contains("<ComputerName>WINFORGE-PC</ComputerName>"));
    assert!(specialize.contains("<TimeZone>UTC</TimeZone>"));
    assert_eq!(
        specialize
            .matches("<component name=\"Microsoft-Windows-Shell-Setup\"")
            .count(),
        1
    );
    assert!(specialize.contains("<component name=\"Microsoft-Windows-International-Core\""));
    assert!(specialize.contains("<InputLocale>0409:00000409</InputLocale>"));
    assert!(specialize.contains("<SystemLocale>en-US</SystemLocale>"));
    let oobe_start = xml
        .find("<settings pass=\"oobeSystem\">")
        .expect("oobeSystem pass");
    let oobe_tail = &xml[oobe_start..];
    let oobe_end = oobe_tail.find("  </settings>").expect("oobeSystem close");
    let oobe = &oobe_tail[..oobe_end];
    assert!(oobe.contains("<component name=\"Microsoft-Windows-International-Core\""));
    assert!(oobe.contains("<InputLocale>0409:00000409</InputLocale>"));
    assert!(oobe.contains("<UserLocale>en-US</UserLocale>"));
    assert!(oobe.contains("<component name=\"Microsoft-Windows-Shell-Setup\""));
    assert_eq!(
        xml.matches("<ComputerName>WINFORGE-PC</ComputerName>")
            .count(),
        1
    );
    let wifi = backend.file_text(r"W:\ProgramData\winforge\wifi.xml");
    assert!(wifi.contains("<name>HomeNet</name>"));
    let firstboot = backend.file_text(r"W:\Windows\Setup\Scripts\winforge-firstboot.cmd");
    assert!(!firstboot.contains("tzutil"));
    let add = firstboot
        .find(r"netsh wlan add profile filename=%ProgramData%\winforge\wifi.xml user=all")
        .expect("wifi add line");
    let connect = firstboot
        .find("netsh wlan connect name=HomeNet")
        .expect("wifi connect line");
    let scrub = firstboot
        .find(r#"del /f /q "%SystemRoot%\Panther\unattend.xml""#)
        .expect("scrub line");
    assert!(add < scrub && connect < scrub);
    assert!(!report.log.contains("wifi-secret"));
    return;
}
#[test]
fn preseed_emits_computer_name_and_international() {
    let mut plan = plan();
    plan.edition_name = String::from("Unknown Edition");
    plan.locale = Some(String::from("de-DE"));
    let config = load_config(
        r#"
pc_name = "PC-01"
locale = "de-DE"

[disk]
number = 2

[layout]
mode = "whole"

[edition]
index = 1

[credentials]
username = "alice"
password = "secret"
"#,
    )
    .unwrap();
    let preseed = crate::deploy::extras::preseed_plan(&config).unwrap();
    let options = DriverOptions {
        wipe_mode: Some(WipeMode::Fast),
        preseed: Some(preseed),
        ..DriverOptions::default()
    };
    let mut backend = FakeBackend::default();
    execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
    let xml = backend.file_text(r"W:\Windows\Panther\unattend.xml");
    assert!(!xml.contains("windowsPE"));
    assert!(!xml.contains("BypassTPMCheck"));
    assert!(!xml.contains("<ProductKey>"));
    assert!(!xml.contains("UILanguage"));
    assert!(!xml.contains("<TimeZone>"));
    assert!(xml.contains("<settings pass=\"specialize\">"));
    assert!(xml.contains("<ComputerName>PC-01</ComputerName>"));
    assert!(xml.contains("<component name=\"Microsoft-Windows-International-Core\""));
    assert!(xml.contains("<SystemLocale>de-DE</SystemLocale>"));
    assert!(xml.contains("<UserLocale>de-DE</UserLocale>"));
    return;
}
#[test]
fn driver_injection_runs_after_apply_before_answer_files() {
    let plan = plan();
    let options = DriverOptions {
        wipe_mode: Some(WipeMode::Fast),
        driver_paths: vec![
            String::from(r"E:\drivers\storage"),
            String::from(r"E:\drivers\net\foo.inf"),
        ],
        ..DriverOptions::default()
    };
    let mut backend = FakeBackend::default();
    execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
    let apply = call_pos(&backend, "apply_image");
    let storage = call_pos(
        &backend,
        r"run_extra_command dism /Image:W:\ /Add-Driver /Driver:E:\drivers\storage /Recurse",
    );
    let inf = call_pos(
        &backend,
        r"run_extra_command dism /Image:W:\ /Add-Driver /Driver:E:\drivers\net\foo.inf",
    );
    let answer = call_pos(&backend, "write_file W:\\Windows\\Panther\\unattend.xml");
    let boot = call_pos(&backend, "install_boot_files");
    assert!(apply < storage && storage < inf && inf < answer && answer < boot);
    let mut bad = FakeBackend::default();
    let err = execute_with_packs(
        &plan,
        &packs(),
        &DriverOptions {
            driver_paths: vec![String::new()],
            ..DriverOptions::default()
        },
        &mut bad,
    )
    .unwrap_err();
    assert!(err.contains("driver path"), "{err}");
    assert!(!bad.was_called("partition_disk"));
    return;
}
#[test]
fn new_user_takes_over_windows_old() {
    let mut plan = plan();
    plan.wipe_choice = Some(WipeChoice::Preserve);
    let mut backend = FakeBackend {
        carry_probe: Some(carry_probe(r"W:\", "W:")),
        ..FakeBackend::default()
    };
    execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap();
    let firstboot = backend.file_text(r"W:\Windows\Setup\Scripts\winforge-firstboot.cmd");
    assert!(firstboot.contains(
        r#"for /d %%D in ("%SystemDrive%\Windows.old*") do "%WINFORGE_EXE%" --own "%%D""#
    ));
    return;
}
#[test]
fn carry_locked_source_without_key_fails_before_any_wipe() {
    let mut plan = plan();
    plan.wipe_choice = Some(WipeChoice::Preserve);
    let mut probe = carry_probe(r"C:\", "C:");
    probe.source_locked = true;
    probe.encrypted = true;
    let mut backend = FakeBackend {
        carry_probe: Some(probe),
        ..FakeBackend::default()
    };
    let err =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap_err();
    assert!(err.contains("BitLocker"), "{err}");
    assert!(!backend.was_called("run_carry_command"));
    assert!(!backend.was_called("partition_disk"));
    assert!(!backend.was_called("apply_image"));
    assert_eq!(backend.detect_calls, 1);
    return;
}
#[test]
fn carry_locked_source_missing_manage_bde_fails_before_unlock() {
    let mut plan = plan();
    plan.wipe_choice = Some(WipeChoice::Preserve);
    let mut probe = carry_probe(r"C:\", "C:");
    probe.source_locked = true;
    probe.encrypted = true;
    let mut backend = FakeBackend {
        carry_probe: Some(probe),
        fail_tool: Some(String::from("manage-bde")),
        ..FakeBackend::default()
    };
    let options = DriverOptions {
        carry_unlock: Some(BitLockerKey::RecoveryPassword(String::from(
            RECOVERY_PASSWORD,
        ))),
        ..DriverOptions::default()
    };
    let err = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap_err();
    assert!(err.contains("manage-bde"), "{err}");
    assert!(err.contains("WinPE-WMI"), "{err}");
    assert!(err.contains("WinPE-SecureStartup"), "{err}");
    assert!(!err.contains(RECOVERY_PASSWORD), "{err}");
    assert!(!backend.was_called("run_carry_command"));
    assert!(!backend.was_called("wipe_disk"));
    assert!(!backend.was_called("partition_disk"));
    assert_eq!(backend.detect_calls, 1);
    return;
}
#[test]
fn carry_unlock_failure_redacts_recovery_password_and_aborts() {
    let mut plan = plan();
    plan.wipe_choice = Some(WipeChoice::Preserve);
    let mut probe = carry_probe(r"C:\", "C:");
    probe.source_locked = true;
    probe.encrypted = true;
    let mut backend = FakeBackend {
        carry_probe: Some(probe),
        carry_command_code: 1,
        carry_output: format!("manage-bde failed using {RECOVERY_PASSWORD}"),
        ..FakeBackend::default()
    };
    let options = DriverOptions {
        carry_unlock: Some(BitLockerKey::RecoveryPassword(String::from(
            RECOVERY_PASSWORD,
        ))),
        ..DriverOptions::default()
    };
    let err = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap_err();
    assert!(
        err.contains("Couldn't unlock the old Windows drive"),
        "{err}"
    );
    assert!(!err.contains(RECOVERY_PASSWORD), "{err}");
    assert!(err.contains("<redacted>"), "{err}");
    assert!(err.contains("manage-bde failed using <redacted>"), "{err}");
    assert_eq!(backend.detect_calls, 1);
    assert!(!backend.was_called("partition_disk"));
    assert!(!backend.was_called("apply_image"));
    let log = sys_log_text();
    assert!(!log.contains(RECOVERY_PASSWORD), "{log}");
    assert!(log.contains("manage-bde failed using <redacted>"), "{log}");
    return;
}
#[test]
fn wipe_modes_default_to_fast_and_run_before_partitioning() {
    let plan = plan();
    for bus in [Bus::Unknown, Bus::Sata, Bus::Nvme] {
        let mut backend = FakeBackend {
            wipe_progress: vec![String::from("signatures cleared")],
            ..FakeBackend::default()
        };
        let options = DriverOptions {
            disk_bus: Some(bus),
            ..DriverOptions::default()
        };
        let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
        let wipe = call_pos(&backend, &format!("wipe_disk 1 Fast Some({bus:?})"));
        assert!(wipe < call_pos(&backend, "partition_disk 1"));
        assert!(report.log.contains("Wipe method: test method"));
        assert!(report.log.contains("Wipe: signatures cleared"));
    }
    let mut secure_plan = plan.clone();
    secure_plan.wipe_mode = Some(WipeMode::Secure);
    let mut backend = FakeBackend::default();
    execute_with_packs(
        &secure_plan,
        &packs(),
        &DriverOptions::default(),
        &mut backend,
    )
    .unwrap();
    assert!(backend.was_called("wipe_disk 1 Secure None"));
    return;
}
#[test]
fn preserve_moves_then_applies_then_prunes_without_touching_partitions() {
    let mut backend = FakeBackend {
        carry_probe: Some(carry_probe(r"C:\", "C:")),
        fail_prune: Some(String::from("in use")),
        ..FakeBackend::default()
    };
    let report = execute_with_packs(
        &preserve_plan(),
        &packs(),
        &DriverOptions::default(),
        &mut backend,
    )
    .unwrap();
    let stash = call_pos(&backend, r"stash_old_install C:\ C:\Windows.old");
    let apply = call_pos(&backend, "apply_image");
    let prune = call_pos(&backend, r"prune_old_install C:\ C:\Windows.old");
    assert!(stash < apply && apply < prune);
    assert!(!backend.was_called("partition_disk"));
    assert!(!backend.was_called("wipe_disk"));
    assert!(!backend.was_called("setup_winre"));
    assert!(!backend.was_called("manage-bde"));
    assert!(
        report
            .log
            .contains("Some old Windows files couldn't be removed: in use")
    );
    return;
}
#[test]
fn preserve_puts_the_old_windows_back_when_copying_fails() {
    let mut probe = carry_probe(r"C:\", "C:");
    probe.encrypted = true;
    let mut backend = FakeBackend {
        carry_probe: Some(probe),
        fail_apply: Some(String::from("write failed")),
        ..FakeBackend::default()
    };
    let err = execute_with_packs(
        &preserve_plan(),
        &packs(),
        &DriverOptions::default(),
        &mut backend,
    )
    .unwrap_err();
    assert!(err.contains("Your old Windows was put back"), "{err}");
    let suspend = call_pos(&backend, "manage-bde -protectors -disable C:");
    let stash = call_pos(&backend, "stash_old_install");
    let undo = call_pos(&backend, r"unstash_old_install C:\ C:\Windows.old");
    let resume = call_pos(&backend, "manage-bde -protectors -enable C:");
    assert!(suspend < stash && stash < undo && undo < resume);
    let release = call_pos(&backend, "remove letter=");
    assert!(!backend.calls[release].contains("letter=C"));
    return;
}
#[test]
fn preserve_prunes_first_when_space_is_low() {
    let mut probe = carry_probe(r"C:\", "C:");
    probe.free_bytes = 5 * GIB;
    let mut backend = FakeBackend {
        carry_probe: Some(probe),
        fail_apply: Some(String::from("write failed")),
        ..FakeBackend::default()
    };
    let err = execute_with_packs(
        &preserve_plan(),
        &packs(),
        &DriverOptions::default(),
        &mut backend,
    )
    .unwrap_err();
    assert!(!err.contains("put back"), "{err}");
    assert!(call_pos(&backend, "prune_old_install") < call_pos(&backend, "apply_image"));
    assert!(!backend.was_called("unstash_old_install"));
    return;
}
#[test]
fn preserve_uses_a_saved_key_and_keeps_bitlocker_as_it_was() {
    let mut probe = carry_probe(r"C:\", "C:");
    probe.source_locked = true;
    probe.encrypted = true;
    for (encryption, protection_off) in [
        (EncryptionMode::Auto, false),
        (EncryptionMode::Auto, true),
        (EncryptionMode::None, false),
        (EncryptionMode::BitLocker, false),
    ] {
        let mut backend = FakeBackend {
            carry_probe: Some(probe.clone()),
            saved_keys: vec![BitLockerKey::RecoveryPassword(String::from(
                RECOVERY_PASSWORD,
            ))],
            protection_off,
            ..FakeBackend::default()
        };
        let options = DriverOptions {
            encryption,
            ..DriverOptions::default()
        };
        let report =
            execute_with_packs(&preserve_plan(), &packs(), &options, &mut backend).unwrap();
        assert!(!report.log.contains(RECOVERY_PASSWORD));
        assert!(
            call_pos(&backend, "manage-bde -unlock C:") < call_pos(&backend, "stash_old_install")
        );
        assert_eq!(
            backend.was_called("manage-bde -protectors -disable C:"),
            !protection_off
        );
        assert_eq!(
            backend.was_called("manage-bde -off C:"),
            encryption == EncryptionMode::None
        );
        assert_eq!(
            backend.was_called("manage-bde -protectors -delete C:"),
            encryption == EncryptionMode::BitLocker
        );
        assert!(!backend.was_called("run_extra_command manage-bde -on"));
        let firstboot = backend.file_text(r"C:\Windows\Setup\Scripts\winforge-firstboot.cmd");
        assert_eq!(
            firstboot.contains("manage-bde -protectors -enable %SystemDrive%"),
            encryption == EncryptionMode::Auto && !protection_off
        );
    }
    return;
}
#[test]
fn preserve_adopts_old_settings_only_where_nothing_was_chosen() {
    let mut plan = preserve_plan();
    plan.username = String::new();
    plan.locale = Some(String::from("en-US"));
    let mut backend = FakeBackend {
        carry_probe: Some(carry_probe(r"C:\", "C:")),
        old_settings: OldSettings {
            username: Some(String::from("kate")),
            computer_name: Some(String::from("OLD-PC")),
            timezone: Some(String::from("UTC")),
            locale: Some(String::from("de-DE")),
            keyboard: Some(String::from("0407:00000407")),
            wifi: vec![WifiProfile {
                name: String::from("Home"),
                xml: String::from("<WLANProfile/>"),
                password: Some(String::from("old-wifi-secret")),
            }],
            warnings: Vec::new(),
        },
        ..FakeBackend::default()
    };
    let report =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap();
    let xml = backend.file_text(r"C:\Windows\Panther\unattend.xml");
    assert!(xml.contains("<Name>kate</Name>"));
    assert!(xml.contains("<ComputerName>OLD-PC</ComputerName>"));
    assert!(xml.contains("<TimeZone>UTC</TimeZone>"));
    assert!(xml.contains("<UserLocale>en-US</UserLocale>"));
    assert!(xml.contains("<InputLocale>0407:00000407</InputLocale>"));
    assert_eq!(
        backend.file_text(r"C:\ProgramData\winforge\wifi\01.xml"),
        "<WLANProfile/>"
    );
    let firstboot = backend.file_text(r"C:\Windows\Setup\Scripts\winforge-firstboot.cmd");
    assert!(firstboot.contains("netsh wlan add profile"));
    assert!(!report.log.contains("old-wifi-secret"));
    return;
}
#[test]
fn a_wipe_without_a_username_is_refused_before_anything_changes() {
    let mut plan = plan();
    plan.username = String::new();
    let mut backend = FakeBackend::default();
    let err =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap_err();
    assert!(err.contains("No username"), "{err}");
    assert!(!backend.was_called("wipe_disk"));
    return;
}
#[test]
fn sources_on_the_wiped_disk_are_refused() {
    let plan = plan();
    let mut backend = FakeBackend {
        on_target: vec![String::from(r"D:\sources\install.wim")],
        ..FakeBackend::default()
    };
    let err =
        execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap_err();
    assert!(err.contains("about to be wiped"), "{err}");
    assert!(!backend.was_called("wipe_disk"));
    return;
}
#[test]
fn recovery_key_is_saved_before_the_restart_or_left_for_first_sign_in() {
    let plan = plan();
    let options = DriverOptions {
        encryption: EncryptionMode::BitLocker,
        ..DriverOptions::default()
    };
    let mut backend = FakeBackend::default();
    let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
    assert!(backend.was_called("save_recovery_key winforge-bitlocker-recovery.txt 1"));
    let script = backend.file_text(r"W:\Windows\Setup\Scripts\winforge-bitlocker.ps1");
    assert!(script.contains("$ExportFile = ''"));
    assert!(!script.contains("$RecoveryPassword = ''"));
    assert!(report.log.contains("BitLocker recovery key saved to U:"));
    let mut backend = FakeBackend {
        fail_save_key: true,
        ..FakeBackend::default()
    };
    let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
    assert!(report.log.contains("Keep the USB stick plugged in"));
    let script = backend.file_text(r"W:\Windows\Setup\Scripts\winforge-bitlocker.ps1");
    assert!(script.contains("$RecoveryPassword = ''"));
    return;
}
#[test]
fn unset_region_and_keyboard_come_from_the_image() {
    let mut plan = plan();
    plan.locale = None;
    plan.keyboard = None;
    let mut backend = FakeBackend::default();
    execute_with_packs(&plan, &packs(), &DriverOptions::default(), &mut backend).unwrap();
    let answer = backend.file_text(r"W:\Windows\Panther\unattend.xml");
    for name in ["InputLocale", "SystemLocale", "UserLocale"] {
        assert!(
            answer.contains(&format!("<{name}>de-DE</{name}>")),
            "{name}"
        );
    }
    return;
}
#[test]
fn bitlocker_without_tpm_installs_unencrypted() {
    let plan = plan();
    let options = DriverOptions {
        encryption: EncryptionMode::BitLocker,
        bitlocker_export: RecoveryKeyExport::usb_file(r"E:\recovery.txt"),
        bitlocker_pin: Some(String::from("123456")),
        ..DriverOptions::default()
    };
    let mut backend = FakeBackend {
        no_tpm: true,
        fail_winpe_components: true,
        ..FakeBackend::default()
    };
    let report = execute_with_packs(&plan, &packs(), &options, &mut backend).unwrap();
    assert!(report.log.contains("This PC has no TPM"), "{}", report.log);
    assert!(!backend.was_called("manage-bde"));
    assert!(!backend.was_called("check_winpe_components"));
    assert!(
        !backend
            .files
            .contains_key(r"W:\Windows\Setup\Scripts\winforge-bitlocker.ps1")
    );
    let unattend = backend.file_text(r"W:\Windows\Panther\unattend.xml");
    assert!(unattend.contains("<PreventDeviceEncryption>true</PreventDeviceEncryption>"));
    return;
}
#[test]
fn preserve_without_tpm_leaves_an_encrypted_drive_as_it_was() {
    let mut probe = carry_probe(r"C:\", "C:");
    probe.encrypted = true;
    let mut backend = FakeBackend {
        no_tpm: true,
        carry_probe: Some(probe),
        ..FakeBackend::default()
    };
    let options = DriverOptions {
        encryption: EncryptionMode::BitLocker,
        ..DriverOptions::default()
    };
    execute_with_packs(&preserve_plan(), &packs(), &options, &mut backend).unwrap();
    assert!(!backend.was_called("-protectors -delete"));
    assert!(!backend.was_called("manage-bde -off"));
    let firstboot = backend.file_text(r"C:\Windows\Setup\Scripts\winforge-firstboot.cmd");
    assert!(firstboot.contains("manage-bde -protectors -enable %SystemDrive%"));
    return;
}

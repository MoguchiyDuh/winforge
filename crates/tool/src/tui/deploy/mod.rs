pub mod app;
mod choices;
mod draw;
pub mod plan;

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture};
use crossterm::execute;
use ratatui::DefaultTerminal;
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

use crate::deploy::config::{EncryptionMode, WipeMode};
use crate::deploy::detect::{Detection, FirmwareMode, detect_environment};
use crate::deploy::disks::{Disk, DiskSource, SystemDisks};
use crate::deploy::editions::{self, Edition, read_editions};
use crate::deploy::old_settings;
use crate::deploy::plan::{DeployPlan, InteractionTier, WipeChoice};
use crate::deploy::unlock;
use crate::deploy::wipe::{Protection, volume_protection};
use crate::tui::deploy::app::OldInstall;
use crate::tui::theme;

pub use app::DeployApp;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Flags {
    pub force_winpe: bool,
    pub tier: Option<InteractionTier>,
    pub image: Option<PathBuf>,
    pub wipe: Option<WipeChoice>,
    pub wipe_mode: Option<WipeMode>,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Outcome {
    Plan(Box<DeployPlan>, EncryptionMode),
    Cancelled,
}

impl std::fmt::Debug for Outcome {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        return match self {
            Outcome::Plan(plan, encryption) => formatter
                .debug_tuple("Plan")
                .field(plan)
                .field(encryption)
                .finish(),
            Outcome::Cancelled => formatter.write_str("Cancelled"),
        };
    }
}

pub fn parse_flags(args: &[String]) -> Result<Option<Flags>, String> {
    let mut flags = Flags::default();
    let mut found = false;
    let mut unknown: Option<&String> = None;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--winpe" => {
                flags.force_winpe = true;
                found = true;
                index += 1;
            }
            "--tier" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| String::from("--tier needs a mode: auto, guided or shell."))?;
                let tier = InteractionTier::parse(value)
                    .ok_or_else(|| format!("Unknown mode '{value}'. Use auto, guided or shell."))?;
                flags.tier = Some(tier);
                found = true;
                index += 2;
            }
            "--image" => {
                let value = args.get(index + 1).ok_or_else(|| {
                    String::from("--image needs a path to install.wim or install.esd.")
                })?;
                flags.image = Some(PathBuf::from(value));
                found = true;
                index += 2;
            }
            "--wipe" => {
                let value = args.get(index + 1).ok_or_else(|| {
                    String::from("--wipe needs a method: preserve, fast or secure.")
                })?;
                if let Some(choice) = WipeChoice::parse(value) {
                    flags.wipe = Some(choice);
                    flags.wipe_mode = None;
                } else if let Some(mode) = WipeMode::parse(value) {
                    flags.wipe = Some(WipeChoice::Wipe);
                    flags.wipe_mode = Some(mode);
                } else {
                    return Err(format!(
                        "Unknown wipe method '{value}'. Use preserve, fast or secure."
                    ));
                }
                found = true;
                index += 2;
            }
            _ => {
                unknown.get_or_insert(&args[index]);
                index += 1;
            }
        }
    }
    if !found {
        return Ok(None);
    }
    if let Some(extra) = unknown {
        return Err(format!("Unknown deploy option '{extra}'."));
    }
    return Ok(Some(flags));
}

pub fn should_enter_deploy(flags: Option<&Flags>, detection: Detection) -> bool {
    if let Some(flags) = flags
        && (flags.force_winpe
            || flags.tier.is_some()
            || flags.image.is_some()
            || flags.wipe.is_some()
            || flags.wipe_mode.is_some())
    {
        return true;
    }
    return detection.is_winpe;
}

fn ignore_ctrl_c(ignore: bool) {
    unsafe {
        SetConsoleCtrlHandler(None, i32::from(ignore));
    }
}

fn run_shell() -> Result<(), String> {
    println!("Type exit to return to winforge.");
    let mut child = Command::new(crate::sys::cmd_exe())
        .spawn()
        .map_err(|err| format!("Can't open the command prompt: {err}"))?;
    ignore_ctrl_c(true);
    let waited = child.wait();
    ignore_ctrl_c(false);
    waited.map_err(|err| format!("The command prompt failed: {err}"))?;
    return Ok(());
}

fn start_terminal() -> Result<DefaultTerminal, String> {
    let terminal =
        ratatui::try_init().map_err(|err| format!("Can't set up the terminal: {err}"))?;
    let _ = execute!(io::stdout(), EnableMouseCapture);
    return Ok(terminal);
}

fn stop_terminal() {
    let _ = execute!(io::stdout(), DisableMouseCapture);
    let _ = ratatui::try_restore();
}

fn refresh_after_shell(app: &mut DeployApp) {
    let listed = SystemDisks.list().and_then(|disks| {
        if unlock_known_drives(&disks) {
            return SystemDisks.list();
        }
        return Ok(disks);
    });
    match listed {
        Ok(disks) => {
            let old_installs = probe_old_installs(&disks);
            app.return_from_shell(Some((disks, old_installs)));
        }
        Err(message) => {
            app.return_from_shell(None);
            app.notice = Some(message);
        }
    }
}

fn load_editions(
    explicit: Option<&Path>,
    disks: &[Disk],
) -> (Vec<Edition>, Option<PathBuf>, Option<String>) {
    let mut roots: Vec<PathBuf> = Vec::new();
    for disk in disks {
        for volume in &disk.volumes {
            let root = format!("{}\\", volume.drive);
            roots.push(PathBuf::from(root));
        }
    }
    let path = match explicit {
        Some(path) => Some(path.to_path_buf()),
        None => editions::locate_image(&roots).or_else(editions::find_install_image),
    };
    let Some(path) = path else {
        return (
            Vec::new(),
            None,
            Some(String::from(
                "No install.wim or install.esd was found. Pass --image <path> to choose an edition.",
            )),
        );
    };
    match read_editions(&path) {
        Ok(list) => return (list, Some(path), None),
        Err(message) => {
            return (
                Vec::new(),
                Some(path.clone()),
                Some(format!(
                    "Can't read editions from {}: {message}",
                    path.display()
                )),
            );
        }
    }
}

pub(crate) fn probe_old_installs(disks: &[Disk]) -> BTreeMap<u32, OldInstall> {
    let mut found: BTreeMap<u32, OldInstall> = BTreeMap::new();
    for disk in disks.iter().filter(|disk| disk.is_candidate()) {
        let mut old = OldInstall {
            locked: disk
                .volumes
                .iter()
                .filter(|volume| unlock::is_locked(&volume.drive))
                .map(|volume| volume.drive.clone())
                .collect(),
            ..OldInstall::default()
        };
        if let Some(drive) = disk.windows_drive() {
            old.username = old_settings::read_username(&format!(r"{drive}\"));
            old.encrypted = is_encrypted(drive);
        } else if let Some(volume) = disk
            .volumes
            .iter()
            .find(|volume| unlock::is_locked(&volume.drive))
        {
            old.key_ids = unlock::recovery_key_ids(&volume.drive);
            old.locked_drive = Some(volume.drive.clone());
            old.encrypted = Some(true);
        } else if let Some(volume) = disk
            .volumes
            .iter()
            .find(|volume| Path::new(&format!(r"{}\Windows.old", volume.drive)).is_dir())
        {
            old.leftover = true;
            old.encrypted = is_encrypted(&volume.drive);
        }
        found.insert(disk.number, old);
    }
    return found;
}

fn is_encrypted(drive: &str) -> Option<bool> {
    return volume_protection(drive)
        .ok()
        .map(|state| state != Protection::None);
}

fn unlock_known_drives(disks: &[Disk]) -> bool {
    let mut opened = false;
    for disk in disks.iter().filter(|disk| disk.is_candidate()) {
        for volume in &disk.volumes {
            if unlock::is_locked(&volume.drive) {
                opened |= unlock::unlock_with_saved_keys(&volume.drive, disk.number);
            }
        }
    }
    return opened;
}

pub fn run(flags: &Flags) -> Result<Outcome, String> {
    crate::sys::enable_vt();
    theme::init(super::unicode_console());
    let packs = crate::catalog::all_packs();
    let detection = detect_environment();
    let mut disks = SystemDisks.list()?;
    if unlock_known_drives(&disks) {
        disks = SystemDisks.list()?;
    }
    let old_installs = probe_old_installs(&disks);
    let (list, image_path, image_notice) = load_editions(flags.image.as_deref(), &disks);
    let mut notice = image_notice;
    if detection.firmware == FirmwareMode::Unknown {
        notice = Some(match notice {
            Some(existing) => {
                format!(
                    "{existing} Can't detect the firmware mode. Check that the PC boots in UEFI mode, then run winforge again."
                )
            }
            None => String::from(
                "Can't detect the firmware mode. Check that the PC boots in UEFI mode, then run winforge again.",
            ),
        });
    }
    let mut app = DeployApp::new(
        packs,
        disks,
        list,
        flags.tier,
        flags.wipe.map(|choice| (choice, flags.wipe_mode)),
        detection.firmware,
        notice,
    );
    app.image_path = image_path;
    app.set_old_installs(old_installs);
    app.tpm = crate::deploy::detect::has_tpm();
    app.choices_path = choices::default_path();
    app.load_choices();
    let mut terminal = start_terminal()?;
    let mut dirty = true;
    let mut last_tick = Instant::now();
    let mut failure: Option<String> = None;
    loop {
        if app.animating() {
            let elapsed = last_tick.elapsed();
            if elapsed >= Duration::from_millis(super::marquee::TICK_MS) {
                let ticks = (elapsed.as_millis() / u128::from(super::marquee::TICK_MS)) as usize;
                app.advance_ticks(ticks.max(1));
                last_tick = Instant::now();
                dirty = true;
            }
        } else {
            last_tick = Instant::now();
        }
        if dirty {
            if let Err(err) = terminal.draw(|frame| draw::draw(frame, &mut app)) {
                failure = Some(format!("Can't update the deploy screen: {err}"));
                break;
            }
            dirty = false;
        }
        let timeout = if app.animating() {
            Duration::from_millis(super::marquee::TICK_MS).saturating_sub(last_tick.elapsed())
        } else {
            Duration::from_millis(250)
        };
        match event::poll(timeout) {
            Ok(true) => match event::read() {
                Ok(ev) => {
                    app.handle_event(&ev);
                    dirty = true;
                }
                Err(err) => {
                    failure = Some(format!("Can't read keyboard input: {err}"));
                    break;
                }
            },
            Ok(false) => {}
            Err(err) => {
                failure = Some(format!("Can't wait for input: {err}"));
                break;
            }
        }
        if app.should_quit {
            break;
        }
        if app.shell_requested {
            app.shell_requested = false;
            stop_terminal();
            let shell = run_shell();
            crate::sys::enable_vt();
            terminal = start_terminal()?;
            if let Err(err) = terminal.clear() {
                failure = Some(format!("Can't update the deploy screen: {err}"));
                break;
            }
            refresh_after_shell(&mut app);
            if let Err(message) = shell {
                app.notice = Some(message);
            }
            dirty = true;
        }
    }
    stop_terminal();
    if let Some(message) = failure {
        return Err(message);
    }
    let outcome = app.outcome.take().unwrap_or(Outcome::Cancelled);
    return Ok(outcome);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deploy::detect::{Probe, detect_winpe, firmware_mode};

    fn args(list: &[&str]) -> Vec<String> {
        return list.iter().map(|item| (*item).to_owned()).collect();
    }

    #[test]
    fn flags_detect_only_deploy_arguments() {
        assert_eq!(parse_flags(&args(&[])).unwrap(), None);
        assert_eq!(parse_flags(&args(&["--apply"])).unwrap(), None);
        let flags = parse_flags(&args(&["--winpe"])).unwrap().unwrap();
        assert!(flags.force_winpe);
        assert_eq!(flags.tier, None);
        let flags = parse_flags(&args(&["--tier", "guided", "--wipe", "preserve"]))
            .unwrap()
            .unwrap();
        assert_eq!(flags.tier, Some(InteractionTier::Guided));
        assert_eq!(flags.wipe, Some(WipeChoice::Preserve));
        assert_eq!(flags.wipe_mode, None);
        let flags = parse_flags(&args(&["--image", "D:\\sources\\install.wim"]))
            .unwrap()
            .unwrap();
        assert_eq!(flags.image, Some(PathBuf::from("D:\\sources\\install.wim")));
    }

    #[test]
    fn flags_parse_wipe_methods_and_aliases() {
        for (value, choice, mode) in [
            ("preserve", WipeChoice::Preserve, None),
            ("keep", WipeChoice::Preserve, None),
            ("wipe", WipeChoice::Wipe, None),
            ("clean", WipeChoice::Wipe, None),
            ("quick", WipeChoice::Wipe, Some(WipeMode::Fast)),
            ("overwrite", WipeChoice::Wipe, Some(WipeMode::Secure)),
            ("zero-fill", WipeChoice::Wipe, Some(WipeMode::Secure)),
            ("secure-erase", WipeChoice::Wipe, Some(WipeMode::Secure)),
            ("crypto-erase", WipeChoice::Wipe, Some(WipeMode::Secure)),
        ] {
            let flags = parse_flags(&args(&["--wipe", value]))
                .unwrap()
                .expect("flags present");
            assert_eq!(flags.wipe, Some(choice), "wipe for {value}");
            assert_eq!(flags.wipe_mode, mode, "mode for {value}");
        }
    }

    #[test]
    fn flags_reject_missing_or_bad_values() {
        assert!(parse_flags(&args(&["--tier"])).is_err());
        assert!(parse_flags(&args(&["--tier", "fast"])).is_err());
        assert!(parse_flags(&args(&["--image"])).is_err());
        assert!(parse_flags(&args(&["--wipe"])).is_err());
        assert!(parse_flags(&args(&["--wipe", "nuke"])).is_err());
        assert!(parse_flags(&args(&["--wipe", "overwrite-everything"])).is_err());
    }

    #[test]
    fn should_enter_deploy_uses_detection_or_deploy_flags() {
        let more = Flags {
            force_winpe: true,
            ..Flags::default()
        };
        let quiet = Detection {
            is_winpe: false,
            firmware: FirmwareMode::Uefi,
        };
        let winpe = Detection {
            is_winpe: true,
            firmware: FirmwareMode::Uefi,
        };
        assert!(should_enter_deploy(Some(&more), quiet));
        assert!(should_enter_deploy(None, winpe));
        assert!(!should_enter_deploy(None, quiet));
        let image = Flags {
            image: Some(PathBuf::from(r"D:\sources\install.wim")),
            ..Flags::default()
        };
        assert!(should_enter_deploy(Some(&image), quiet));
    }

    #[test]
    fn detection_exposes_firmware_mode() {
        let probe = Probe {
            minint_key: true,
            installed_os: true,
            pe_firmware_type: Some(2),
            ..Probe::default()
        };
        let detection = detect_winpe(&probe);
        assert!(detection.is_winpe);
        assert_eq!(detection.firmware, FirmwareMode::Uefi);
        assert_eq!(firmware_mode(&probe), FirmwareMode::Uefi);
    }

    #[test]
    fn outcome_debug_redacts_plan_password() {
        let plan = DeployPlan {
            tier: InteractionTier::Auto,
            disk_number: 0,
            disk_model: String::from("SSD"),
            disk_bytes: 0,
            layout: crate::deploy::layout::Layout::WholeDisk,
            partition_plan: crate::deploy::layout::PartitionPlan {
                disk_bytes: 0,
                partitions: Vec::new(),
                unallocated_bytes: 0,
            },
            image_path: None,
            edition_index: 1,
            edition_name: String::from("Windows 11 Pro"),
            target_os: None,
            target_build: None,
            tweak_ids: Vec::new(),
            username: String::from("alice"),
            password: String::from("secret-value"),
            wipe_choice: None,
            wipe_mode: None,
            locale: None,
            keyboard: None,
        };
        let text = format!("{:?}", Outcome::Plan(Box::new(plan), EncryptionMode::Auto));
        assert!(!text.contains("secret-value"));
        assert!(text.contains("<redacted>"));
    }
}

pub mod app;
mod draw;
pub mod plan;

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture};
use crossterm::execute;

use crate::deploy::config::WipeMode;
use crate::deploy::detect::{Detection, FirmwareMode, detect_environment};
use crate::deploy::disks::{Disk, DiskSource, SystemDisks};
use crate::deploy::editions::{self, Edition, read_editions};
use crate::deploy::plan::{DeployPlan, InteractionTier, WipeChoice};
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
    Plan(Box<DeployPlan>),
    Shell,
    Cancelled,
}

impl std::fmt::Debug for Outcome {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        return match self {
            Outcome::Plan(plan) => formatter.debug_tuple("Plan").field(plan).finish(),
            Outcome::Shell => formatter.write_str("Shell"),
            Outcome::Cancelled => formatter.write_str("Cancelled"),
        };
    }
}

pub fn parse_flags(args: &[String]) -> Result<Option<Flags>, String> {
    let mut flags = Flags::default();
    let mut found = false;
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
                    String::from(
                        "--wipe needs a method: preserve, wipe, quick, overwrite or secure-erase.",
                    )
                })?;
                if let Some(choice) = WipeChoice::parse(value) {
                    flags.wipe = Some(choice);
                    flags.wipe_mode = None;
                } else if let Some(mode) = WipeMode::parse(value) {
                    flags.wipe = Some(WipeChoice::Wipe);
                    flags.wipe_mode = Some(mode);
                } else {
                    return Err(format!(
                        "Unknown wipe method '{value}'. Use preserve, wipe, quick, overwrite or secure-erase."
                    ));
                }
                found = true;
                index += 2;
            }
            _ => index += 1,
        }
    }
    if !found {
        return Ok(None);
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

pub fn shell_stub() -> Result<(), String> {
    return Err(String::from(
        "The WinPE console isn't available yet.",
    ));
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

pub fn run(flags: &Flags) -> Result<Outcome, String> {
    crate::sys::enable_vt();
    theme::init(super::unicode_console());
    let packs = crate::catalog::all_packs();
    let detection = detect_environment();
    let disks = SystemDisks.list()?;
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
        flags.wipe,
        flags.wipe_mode,
        detection.firmware,
        notice,
    );
    app.image_path = image_path;
    let mut terminal =
        ratatui::try_init().map_err(|err| format!("Can't set up the terminal: {err}"))?;
    let _ = execute!(io::stdout(), EnableMouseCapture);
    let mut dirty = true;
    let mut last_tick = Instant::now();
    let mut failure: Option<String> = None;
    loop {
        if app.animating() {
            let elapsed = last_tick.elapsed();
            if elapsed >= Duration::from_millis(super::marquee::TICK_MS) {
                let ticks =
                    (elapsed.as_millis() / super::marquee::TICK_MS as u128) as usize;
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
                    app.handle_event(ev);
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
    }
    let _ = execute!(io::stdout(), DisableMouseCapture);
    let _ = ratatui::try_restore();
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
            ("quick", WipeChoice::Wipe, Some(WipeMode::Quick)),
            ("overwrite", WipeChoice::Wipe, Some(WipeMode::Overwrite)),
            ("zero-fill", WipeChoice::Wipe, Some(WipeMode::Overwrite)),
            (
                "secure-erase",
                WipeChoice::Wipe,
                Some(WipeMode::SecureErase),
            ),
            (
                "crypto-erase",
                WipeChoice::Wipe,
                Some(WipeMode::SecureErase),
            ),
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
    fn shell_entry_point_is_a_stub() {
        assert!(shell_stub().is_err());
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
        assert_eq!(
            firmware_mode(&probe),
            FirmwareMode::Uefi
        );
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
        let text = format!("{:?}", Outcome::Plan(Box::new(plan)));
        assert!(!text.contains("secret-value"));
        assert!(text.contains("<redacted>"));
        assert!(format!("{:?}", Outcome::Shell).contains("Shell"));
    }
}

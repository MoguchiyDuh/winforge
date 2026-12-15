pub mod app;
pub mod detect;
pub mod disks;
mod draw;
pub mod editions;
pub mod layout;
pub mod plan;

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture};
use crossterm::execute;

use crate::tui::theme;

pub use app::DeployApp;
pub use detect::{Detection, FirmwareMode, detect_winpe, probe_system};
pub use disks::{Disk, DiskSource, SystemDisks};
pub use editions::{Edition, read_editions};
pub use plan::{DeployPlan, InteractionTier, WipeChoice};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Flags {
    pub force_winpe: bool,
    pub tier: Option<InteractionTier>,
    pub image: Option<PathBuf>,
    pub wipe: Option<WipeChoice>,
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
                    .ok_or_else(|| String::from("--tier requires auto|guided|shell"))?;
                let tier = InteractionTier::parse(value)
                    .ok_or_else(|| format!("unknown tier '{value}'; expected auto|guided|shell"))?;
                flags.tier = Some(tier);
                found = true;
                index += 2;
            }
            "--image" => {
                let value = args.get(index + 1).ok_or_else(|| {
                    String::from("--image requires a path to install.wim or install.esd")
                })?;
                flags.image = Some(PathBuf::from(value));
                found = true;
                index += 2;
            }
            "--wipe" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| String::from("--wipe requires wipe|preserve"))?;
                let wipe = WipeChoice::parse(value).ok_or_else(|| {
                    format!("unknown wipe choice '{value}'; expected wipe|preserve")
                })?;
                flags.wipe = Some(wipe);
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

pub fn detect_environment() -> Detection {
    return detect_winpe(&probe_system());
}

pub fn should_enter_deploy(flags: Option<&Flags>, detection: Detection) -> bool {
    if let Some(flags) = flags
        && (flags.force_winpe
            || flags.tier.is_some()
            || flags.image.is_some()
            || flags.wipe.is_some())
    {
        return true;
    }
    return detection.is_winpe;
}

pub fn shell_stub() -> Result<(), String> {
    return Err(String::from(
        "WinPE shell tier is a stub: the console handoff is not implemented yet",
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
                "no install.wim/install.esd found; pass --image <path> to choose an edition",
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
                    "cannot read editions from {}: {message}",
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
            Some(existing) => format!("{existing}; firmware mode unknown, UEFI required"),
            None => String::from("firmware mode unknown; UEFI is required for deploy"),
        });
    }
    let mut app = DeployApp::new(
        packs,
        disks,
        list,
        flags.tier,
        flags.wipe,
        detection.firmware,
        notice,
    );
    app.image_path = image_path;
    let mut terminal =
        ratatui::try_init().map_err(|err| format!("terminal setup failed: {err}"))?;
    let _ = execute!(io::stdout(), EnableMouseCapture);
    let mut dirty = true;
    loop {
        if dirty {
            if terminal.draw(|frame| draw::draw(frame, &mut app)).is_err() {
                break;
            }
            dirty = false;
        }
        match event::poll(Duration::from_millis(250)) {
            Ok(true) => match event::read() {
                Ok(ev) => {
                    app.handle_event(ev);
                    dirty = true;
                }
                Err(_) => break,
            },
            Ok(false) => {}
            Err(_) => break,
        }
        if app.should_quit {
            break;
        }
    }
    let _ = execute!(io::stdout(), DisableMouseCapture);
    let _ = ratatui::try_restore();
    let outcome = app.outcome.take().unwrap_or(Outcome::Cancelled);
    if matches!(outcome, Outcome::Shell)
        && let Err(message) = shell_stub()
    {
        eprintln!("winforge: {message}");
    }
    return Ok(outcome);
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let flags = parse_flags(&args(&["--image", "D:\\sources\\install.wim"]))
            .unwrap()
            .unwrap();
        assert_eq!(flags.image, Some(PathBuf::from("D:\\sources\\install.wim")));
    }

    #[test]
    fn flags_reject_missing_or_bad_values() {
        assert!(parse_flags(&args(&["--tier"])).is_err());
        assert!(parse_flags(&args(&["--tier", "fast"])).is_err());
        assert!(parse_flags(&args(&["--image"])).is_err());
        assert!(parse_flags(&args(&["--wipe"])).is_err());
        assert!(parse_flags(&args(&["--wipe", "nuke"])).is_err());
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
        let probe = crate::tui::deploy::detect::Probe {
            minint_key: true,
            installed_os: true,
            pe_firmware_type: Some(2),
            ..crate::tui::deploy::detect::Probe::default()
        };
        let detection = detect_winpe(&probe);
        assert!(detection.is_winpe);
        assert_eq!(detection.firmware, FirmwareMode::Uefi);
        assert_eq!(
            crate::tui::deploy::detect::firmware_mode(&probe),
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
            layout: crate::tui::deploy::layout::Layout::WholeDisk,
            partition_plan: crate::tui::deploy::layout::PartitionPlan {
                disk_bytes: 0,
                partitions: Vec::new(),
                unallocated_bytes: 0,
            },
            image_path: None,
            edition_index: 1,
            edition_name: String::from("Windows 11 Pro"),
            tweak_ids: Vec::new(),
            username: String::from("alice"),
            password: String::from("secret-value"),
            wipe_choice: None,
        };
        let text = format!("{:?}", Outcome::Plan(Box::new(plan)));
        assert!(!text.contains("secret-value"));
        assert!(text.contains("<redacted>"));
        assert!(format!("{:?}", Outcome::Shell).contains("Shell"));
    }
}

use std::collections::BTreeSet;
use std::process::Output;
use std::time::Duration;

use crate::action::Which;
use crate::schema::{CapabilityOp, FeatureOp, RegistryAction, ServiceAction};
use crate::sys;

use super::command::{CommandSpec, Tool};
use super::deploy::{PartitionPlan, VolumeLetters, bcdboot_command, diskpart_script};
use super::dism::{
    ProvisionedAppx, apply_image_command, capability_command, feature_command,
    get_provisioned_appx_command, parse_provisioned_appx,
};
use super::hive::{OfflineHive, OfflineImage, map_offline_path};
use super::reg::{load_hive_command, registry_commands, service_commands, unload_hive_command};

pub const TIMEOUT_REG: Duration = Duration::from_secs(60);
pub const TIMEOUT_DISM: Duration = Duration::from_secs(3600);
pub const TIMEOUT_DISKPART: Duration = Duration::from_secs(300);
pub const TIMEOUT_BCDBOOT: Duration = Duration::from_secs(300);

pub fn run_command(spec: &CommandSpec, timeout: Duration) -> Result<Output, String> {
    let args = spec.arg_refs();
    return match spec.tool {
        Tool::Reg => sys::run_reg(&args, timeout),
        Tool::Dism => sys::run_dism(&args, timeout),
        Tool::Diskpart => sys::run_diskpart(&args, timeout),
        Tool::Bcdboot => sys::run_bcdboot(&args, timeout),
    };
}

pub fn execute_command(spec: &CommandSpec, timeout: Duration) -> Result<(), String> {
    let out = run_command(spec, timeout)?;
    check_output(&out, &spec.render())?;
    return Ok(());
}

fn check_output(out: &Output, label: &str) -> Result<(), String> {
    if !out.status.success() {
        return Err(format!(
            "{label} failed: {}",
            without_progress_bars(&sys::output_text(out))
        ));
    }
    return Ok(());
}

fn without_progress_bars(text: &str) -> String {
    return text
        .lines()
        .filter(|line| {
            let line = line.trim();
            return !line.is_empty() && !(line.starts_with('[') && line.contains('%'));
        })
        .collect::<Vec<_>>()
        .join("\n");
}

fn run_with_hives(
    image: &OfflineImage,
    hives: &[OfflineHive],
    commands: &[CommandSpec],
    timeout: Duration,
) -> Result<(), String> {
    load_hives(image, hives, timeout)?;
    let mut first_error: Option<String> = None;
    for command in commands {
        if let Err(err) = execute_command(command, timeout) {
            if already_absent(command, timeout) {
                continue;
            }
            first_error = Some(err);
            break;
        }
    }
    let unload_error = unload_hives(hives, timeout);
    if let Some(err) = first_error {
        return Err(err);
    }
    unload_error?;
    return Ok(());
}

fn already_absent(command: &CommandSpec, timeout: Duration) -> bool {
    let Some(query) = delete_query(command) else {
        return false;
    };
    return run_command(&query, timeout).is_ok_and(|out| !out.status.success());
}

fn delete_query(command: &CommandSpec) -> Option<CommandSpec> {
    if command.tool != Tool::Reg || command.args.first().map(String::as_str) != Some("delete") {
        return None;
    }
    let args: Vec<String> = command.args[1..]
        .iter()
        .filter(|arg| !arg.eq_ignore_ascii_case("/f"))
        .cloned()
        .collect();
    let mut query = vec![String::from("query")];
    query.extend(args);
    return Some(CommandSpec::new(Tool::Reg, query));
}

pub fn apply_registry_actions(
    image: &OfflineImage,
    actions: &[&RegistryAction],
    timeout: Duration,
) -> Result<(), String> {
    let mut hives = BTreeSet::new();
    let mut commands: Vec<CommandSpec> = Vec::new();
    for act in actions {
        let mapped = map_offline_path(&act.path)?;
        hives.insert(mapped.hive);
        commands.extend(registry_commands(act, Which::Apply)?);
    }
    if commands.is_empty() {
        return Ok(());
    }
    let hives: Vec<OfflineHive> = hives.into_iter().collect();
    return run_with_hives(image, &hives, &commands, timeout);
}

pub fn apply_service_actions(
    image: &OfflineImage,
    actions: &[&ServiceAction],
    timeout: Duration,
) -> Result<(), String> {
    let mut commands: Vec<CommandSpec> = Vec::new();
    for act in actions {
        commands.extend(service_commands(act, Which::Apply)?);
    }
    if commands.is_empty() {
        return Ok(());
    }
    return run_with_hives(image, &[OfflineHive::System], &commands, timeout);
}

pub fn query_provisioned_appx(
    image: &OfflineImage,
    timeout: Duration,
) -> Result<Vec<ProvisionedAppx>, String> {
    let spec = get_provisioned_appx_command(image);
    let out = run_command(&spec, timeout)?;
    check_output(&out, &spec.render())?;
    return Ok(parse_provisioned_appx(&sys::output_text(&out)));
}

pub fn apply_feature(
    image: &OfflineImage,
    name: &str,
    op: FeatureOp,
    timeout: Duration,
) -> Result<(), String> {
    let command = feature_command(image, name, op)?;
    return execute_command(&command, timeout);
}

pub fn apply_capability(
    image: &OfflineImage,
    name: &str,
    op: CapabilityOp,
    timeout: Duration,
) -> Result<(), String> {
    let command = capability_command(image, name, op)?;
    return execute_command(&command, timeout);
}

pub fn apply_image(
    image_file: &str,
    index: u32,
    apply_root: &str,
    timeout: Duration,
    progress: &mut dyn FnMut(u8),
) -> Result<(), String> {
    let command = apply_image_command(image_file, index, apply_root)?;
    let mut last = None;
    let out = sys::run_watched(
        &sys::dism_exe(),
        &command.arg_refs(),
        timeout,
        &mut |chunk| {
            let percent = last_percent(&String::from_utf8_lossy(chunk));
            if percent.is_some() && percent != last {
                last = percent;
                progress(percent.unwrap_or_default());
            }
        },
    )?;
    return check_output(&out, &command.render());
}

fn last_percent(text: &str) -> Option<u8> {
    let (before, _) = text.rsplit_once('%')?;
    let start = before
        .rfind(|ch: char| !ch.is_ascii_digit() && ch != '.')
        .map_or(0, |index| index + 1);
    let whole = before[start..].split('.').next()?;
    return whole.parse::<u8>().ok().filter(|percent| *percent <= 100);
}

pub fn run_diskpart_script(script: &str, timeout: Duration) -> Result<(), String> {
    let out = sys::run_diskpart_script(script, timeout)?;
    check_output(&out, "Diskpart")?;
    return Ok(());
}

pub fn partition_disk(
    disk: u32,
    plan: &PartitionPlan,
    letters: &VolumeLetters,
    timeout: Duration,
) -> Result<(), String> {
    let script = diskpart_script(disk, plan, letters)?;
    return run_diskpart_script(&script, timeout);
}

pub fn install_boot_files(windows_root: &str, esp: &str, timeout: Duration) -> Result<(), String> {
    let command = bcdboot_command(windows_root, esp)?;
    return execute_command(&command, timeout);
}

fn load_hives(
    image: &OfflineImage,
    hives: &[OfflineHive],
    timeout: Duration,
) -> Result<(), String> {
    let mut loaded: Vec<OfflineHive> = Vec::new();
    for hive in hives {
        let command = load_hive_command(image, *hive);
        match execute_command(&command, timeout) {
            Ok(()) => loaded.push(*hive),
            Err(err) => {
                let _ = unload_hives(&loaded, timeout);
                return Err(err);
            }
        }
    }
    return Ok(());
}

fn unload_hives(hives: &[OfflineHive], timeout: Duration) -> Result<(), String> {
    let mut first_error: Option<String> = None;
    for hive in hives.iter().rev() {
        if let Err(err) = execute_command(&unload_hive_command(*hive), timeout)
            && first_error.is_none()
        {
            first_error = Some(err);
        }
    }
    if let Some(err) = first_error {
        return Err(err);
    }
    return Ok(());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_comes_from_the_last_dism_bar() {
        assert_eq!(last_percent("[==   3.0%   ]\r[====  47.0%  ]"), Some(47));
        assert_eq!(last_percent("[=====100.0%=====] \r\n"), Some(100));
        assert_eq!(last_percent("Applying image"), None);
        assert_eq!(last_percent("%"), None);
    }

    #[test]
    fn dism_errors_keep_the_reason_without_the_bars() {
        let text = "Applying image\n[==   3.0%   ] \n\nError: 21\n\nThe device is not ready.\n";
        assert_eq!(
            without_progress_bars(text),
            "Applying image\nError: 21\nThe device is not ready."
        );
    }
}

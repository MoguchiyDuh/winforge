use std::collections::BTreeSet;
use std::process::Output;
use std::time::Duration;

use crate::action::Which;
use crate::schema::{AppxAction, RegistryAction, ServiceAction};
use crate::sys;

use super::command::{CommandSpec, Tool};
use super::deploy::{PartitionPlan, bcdboot_command, diskpart_script};
use super::dism::{
    self, CapabilityOp, FeatureOp, ProvisionedAppx, appx_commands, apply_image_command,
    capability_command, feature_command, get_provisioned_appx_command, parse_provisioned_appx,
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
    if !out.status.success() {
        return Err(format!(
            "{} failed: {}",
            spec.render(),
            sys::output_text(&out)
        ));
    }
    return Ok(());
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
    load_hives(image, &hives, timeout)?;
    let mut first_error: Option<String> = None;
    for command in &commands {
        if let Err(err) = execute_command(command, timeout) {
            first_error = Some(err);
            break;
        }
    }
    let unload_error = unload_hives(&hives, timeout);
    if let Some(err) = first_error {
        return Err(err);
    }
    unload_error?;
    return Ok(());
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
    load_hives(image, &[OfflineHive::System], timeout)?;
    let mut first_error: Option<String> = None;
    for command in &commands {
        if let Err(err) = execute_command(command, timeout) {
            first_error = Some(err);
            break;
        }
    }
    let unload_error = unload_hives(&[OfflineHive::System], timeout);
    if let Some(err) = first_error {
        return Err(err);
    }
    unload_error?;
    return Ok(());
}

pub fn query_provisioned_appx(
    image: &OfflineImage,
    timeout: Duration,
) -> Result<Vec<ProvisionedAppx>, String> {
    let spec = get_provisioned_appx_command(image);
    let out = run_command(&spec, timeout)?;
    if !out.status.success() {
        return Err(format!(
            "{} failed: {}",
            spec.render(),
            sys::output_text(&out)
        ));
    }
    return Ok(parse_provisioned_appx(&sys::output_text(&out)));
}

pub fn apply_appx_actions(
    image: &OfflineImage,
    actions: &[&AppxAction],
    timeout: Duration,
) -> Result<(), String> {
    if actions.is_empty() {
        return Ok(());
    }
    let provisioned = query_provisioned_appx(image, timeout)?;
    let mut commands: Vec<CommandSpec> = Vec::new();
    for act in actions {
        commands.extend(appx_commands(image, act, &provisioned)?);
    }
    for command in &commands {
        execute_command(command, timeout)?;
    }
    return Ok(());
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
) -> Result<(), String> {
    let command = apply_image_command(image_file, index, apply_root)?;
    return execute_command(&command, timeout);
}

pub fn partition_disk(
    disk: u32,
    plan: &PartitionPlan,
    timeout: Duration,
) -> Result<(), String> {
    let script = diskpart_script(disk, plan);
    let out = sys::run_diskpart_script(&script, timeout)?;
    if !out.status.success() {
        return Err(format!(
            "diskpart failed: {}",
            sys::output_text(&out)
        ));
    }
    return Ok(());
}

pub fn install_boot_files(
    windows_root: &str,
    esp: &str,
    timeout: Duration,
) -> Result<(), String> {
    let command = bcdboot_command(windows_root, esp)?;
    return execute_command(&command, timeout);
}

pub fn remove_provisioned_appx(
    image: &OfflineImage,
    package_name: &str,
    timeout: Duration,
) -> Result<(), String> {
    let command = dism::remove_provisioned_appx_command(image, package_name)?;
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

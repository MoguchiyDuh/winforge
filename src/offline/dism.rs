use std::collections::BTreeSet;

use crate::schema::AppxAction;

use super::command::{CommandSpec, Tool};
use super::hive::OfflineImage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeatureOp {
    Enable,
    Disable,
    Remove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityOp {
    Add,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionedAppx {
    pub display_name: String,
    pub package_name: String,
}

pub fn remove_provisioned_appx_command(
    image: &OfflineImage,
    package_name: &str,
) -> Result<CommandSpec, String> {
    if package_name.trim().is_empty() {
        return Err(String::from("appx package name is empty"));
    }
    return Ok(CommandSpec::new(
        Tool::Dism,
        vec![
            format!("/Image:{}", image.root()),
            String::from("/Remove-ProvisionedAppxPackage"),
            format!("/PackageName:{package_name}"),
        ],
    ));
}

pub fn get_provisioned_appx_command(image: &OfflineImage) -> CommandSpec {
    return CommandSpec::new(
        Tool::Dism,
        vec![
            format!("/Image:{}", image.root()),
            String::from("/Get-ProvisionedAppxPackages"),
        ],
    );
}

pub fn parse_provisioned_appx(output: &str) -> Vec<ProvisionedAppx> {
    let mut result: Vec<ProvisionedAppx> = Vec::new();
    let mut display: Option<String> = None;
    let mut package: Option<String> = None;
    for line in output.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if key.eq_ignore_ascii_case("DisplayName") {
            if let Some(previous) = package.take()
                && !previous.is_empty()
            {
                let name = display.take().unwrap_or_else(|| previous.clone());
                result.push(ProvisionedAppx {
                    display_name: name,
                    package_name: previous,
                });
            }
            display = Some(value.to_owned());
        } else if key.eq_ignore_ascii_case("PackageName") {
            package = Some(value.to_owned());
        }
    }
    if let Some(previous) = package
        && !previous.is_empty()
    {
        let name = display.unwrap_or_else(|| previous.clone());
        result.push(ProvisionedAppx {
            display_name: name,
            package_name: previous,
        });
    }
    return result;
}

pub fn appx_pattern_matches(pattern: &str, name: &str) -> bool {
    let pattern = pattern.to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    if !pattern.contains('*') {
        return pattern == name;
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let first = parts[0];
    let last = parts[parts.len() - 1];
    let mut cursor = 0;
    if !first.is_empty() {
        if !name.starts_with(first) {
            return false;
        }
        cursor = first.len();
    }
    for part in &parts[1..parts.len() - 1] {
        if part.is_empty() {
            continue;
        }
        let Some(pos) = name[cursor..].find(part) else {
            return false;
        };
        cursor += pos + part.len();
    }
    if !last.is_empty() && (name.len() < cursor + last.len() || !name[cursor..].ends_with(last)) {
        return false;
    }
    return true;
}

pub fn appx_commands(
    image: &OfflineImage,
    act: &AppxAction,
    provisioned: &[ProvisionedAppx],
) -> Result<Vec<CommandSpec>, String> {
    let pattern = act.pattern.trim();
    if pattern.is_empty() {
        return Err(String::from("appx pattern is empty"));
    }
    let mut names: BTreeSet<String> = provisioned
        .iter()
        .filter(|pkg| {
            appx_pattern_matches(pattern, &pkg.display_name)
                || appx_pattern_matches(pattern, &pkg.package_name)
        })
        .map(|pkg| pkg.package_name.clone())
        .collect();
    if names.is_empty() && provisioned.is_empty() && !pattern.contains('*') {
        names.insert(pattern.to_owned());
    }
    let mut commands = Vec::with_capacity(names.len());
    for name in names {
        commands.push(remove_provisioned_appx_command(image, &name)?);
    }
    return Ok(commands);
}

pub fn feature_command(
    image: &OfflineImage,
    name: &str,
    op: FeatureOp,
) -> Result<CommandSpec, String> {
    if name.trim().is_empty() {
        return Err(String::from("feature name is empty"));
    }
    let mut args = vec![format!("/Image:{}", image.root())];
    match op {
        FeatureOp::Enable => {
            args.push(String::from("/Enable-Feature"));
            args.push(format!("/FeatureName:{name}"));
            args.push(String::from("/All"));
        }
        FeatureOp::Disable => {
            args.push(String::from("/Disable-Feature"));
            args.push(format!("/FeatureName:{name}"));
        }
        FeatureOp::Remove => {
            args.push(String::from("/Disable-Feature"));
            args.push(format!("/FeatureName:{name}"));
            args.push(String::from("/Remove"));
        }
    }
    return Ok(CommandSpec::new(Tool::Dism, args));
}

pub fn capability_command(
    image: &OfflineImage,
    name: &str,
    op: CapabilityOp,
) -> Result<CommandSpec, String> {
    if name.trim().is_empty() {
        return Err(String::from("capability name is empty"));
    }
    let mut args = vec![format!("/Image:{}", image.root())];
    match op {
        CapabilityOp::Add => {
            args.push(String::from("/Add-Capability"));
            args.push(format!("/CapabilityName:{name}"));
        }
        CapabilityOp::Remove => {
            args.push(String::from("/Remove-Capability"));
            args.push(format!("/CapabilityName:{name}"));
        }
    }
    return Ok(CommandSpec::new(Tool::Dism, args));
}

pub fn apply_image_command(
    image_file: &str,
    index: u32,
    apply_root: &str,
) -> Result<CommandSpec, String> {
    if image_file.trim().is_empty() {
        return Err(String::from("image file is empty"));
    }
    if index == 0 {
        return Err(String::from("image index must be 1 or greater"));
    }
    let trimmed = apply_root.trim().trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return Err(format!("apply directory is empty: '{apply_root}'"));
    }
    let apply_dir = format!("{trimmed}\\");
    return Ok(CommandSpec::new(
        Tool::Dism,
        vec![
            String::from("/Apply-Image"),
            format!("/ImageFile:{image_file}"),
            format!("/Index:{index}"),
            format!("/ApplyDir:{apply_dir}"),
        ],
    ));
}

#[cfg(test)]
mod tests {
    use crate::schema::AppxMode;

    use super::*;

    fn image() -> OfflineImage {
        return OfflineImage::new(r"W:\").unwrap();
    }

    fn appx(pattern: &str) -> AppxAction {
        return AppxAction {
            os: None,
            build: None,
            pattern: pattern.to_owned(),
            apply: AppxMode::Both,
        };
    }

    #[test]
    fn appx_removal_uses_offline_dism_command() {
        let command =
            remove_provisioned_appx_command(&image(), "Microsoft.SecHealthUI_1.0_neutral__abc").unwrap();
        assert_eq!(
            command.render(),
            r"dism /Image:W:\ /Remove-ProvisionedAppxPackage /PackageName:Microsoft.SecHealthUI_1.0_neutral__abc"
        );
        assert_eq!(command.tool, Tool::Dism);
        assert!(remove_provisioned_appx_command(&image(), "").is_err());
        assert!(
            get_provisioned_appx_command(&image())
                .render()
                .contains("/Image:W:\\ /Get-ProvisionedAppxPackages")
        );
    }

    #[test]
    fn appx_removal_for_exact_pattern_without_list_uses_pattern() {
        let commands = appx_commands(&image(), &appx("Microsoft.SecHealthUI"), &[]).unwrap();
        assert_eq!(commands.len(), 1);
        assert_eq!(
            commands[0].render(),
            r"dism /Image:W:\ /Remove-ProvisionedAppxPackage /PackageName:Microsoft.SecHealthUI"
        );
    }

    const PROVISIONED_OUTPUT: &str = "\
Deployment Image Servicing and Management tool\r\n\
Image Version: 10.0.26100.1\r\n\
\r\n\
DisplayName : Microsoft.SecHealthUI\r\n\
Version : 10.0.26100.1\r\n\
Architecture : x64\r\n\
ResourceId : ~\r\n\
PackageName : Microsoft.SecHealthUI_10.0.26100.1_neutral_~_8wekyb3d8bbwe\r\n\
\r\n\
DisplayName : Microsoft.Copilot\r\n\
Version : 1.0\r\n\
Architecture : x64\r\n\
PackageName : Microsoft.Copilot_1.0_x64__8wekyb3d8bbwe\r\n\
\r\n\
DisplayName : Microsoft.Windows.Ai.Copilot\r\n\
Version : 2.0\r\n\
Architecture : x64\r\n\
PackageName : Microsoft.Windows.Ai.Copilot_2.0_x64__8wekyb3d8bbwe\r\n";

    #[test]
    fn provisioned_appx_output_parses_display_and_package_names() {
        let parsed = parse_provisioned_appx(PROVISIONED_OUTPUT);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].display_name, "Microsoft.SecHealthUI");
        assert_eq!(
            parsed[0].package_name,
            "Microsoft.SecHealthUI_10.0.26100.1_neutral_~_8wekyb3d8bbwe"
        );
        assert_eq!(parsed[1].display_name, "Microsoft.Copilot");
        assert_eq!(parsed[2].display_name, "Microsoft.Windows.Ai.Copilot");
        assert!(parse_provisioned_appx("no packages\r\n").is_empty());
    }

    #[test]
    fn appx_patterns_resolve_to_full_provisioned_package_names() {
        let parsed = parse_provisioned_appx(PROVISIONED_OUTPUT);
        let commands = appx_commands(&image(), &appx("Microsoft.SecHealthUI"), &parsed).unwrap();
        assert_eq!(commands.len(), 1);
        assert_eq!(
            commands[0].render(),
            r"dism /Image:W:\ /Remove-ProvisionedAppxPackage /PackageName:Microsoft.SecHealthUI_10.0.26100.1_neutral_~_8wekyb3d8bbwe"
        );
        let commands = appx_commands(&image(), &appx("*Copilot*"), &parsed).unwrap();
        assert_eq!(commands.len(), 2);
        assert_eq!(
            commands[0].render(),
            r"dism /Image:W:\ /Remove-ProvisionedAppxPackage /PackageName:Microsoft.Copilot_1.0_x64__8wekyb3d8bbwe"
        );
        assert_eq!(
            commands[1].render(),
            r"dism /Image:W:\ /Remove-ProvisionedAppxPackage /PackageName:Microsoft.Windows.Ai.Copilot_2.0_x64__8wekyb3d8bbwe"
        );
        let commands = appx_commands(&image(), &appx("*copilot*"), &[]).unwrap();
        assert!(commands.is_empty());
        let commands = appx_commands(&image(), &appx("Microsoft.NotThere"), &parsed).unwrap();
        assert!(commands.is_empty());
        assert!(
            appx_commands(&image(), &appx("Microsoft.Copilot_1.0_x64__8wekyb3d8bbwe"), &parsed)
                .unwrap()
                .len()
                == 1
        );
        assert!(appx_commands(&image(), &appx(""), &parsed).is_err());
    }

    #[test]
    fn appx_pattern_matcher_handles_wildcards_case_insensitively() {
        assert!(appx_pattern_matches("*", "anything"));
        assert!(appx_pattern_matches("Microsoft.Bing*", "microsoft.bingnews"));
        assert!(appx_pattern_matches("*Copilot*", "Microsoft.Windows.Ai.Copilot"));
        assert!(appx_pattern_matches("*Copilot", "Microsoft.Copilot"));
        assert!(appx_pattern_matches("Microsoft.*.Copilot", "Microsoft.Windows.Ai.Copilot"));
        assert!(appx_pattern_matches("Exact", "exact"));
        assert!(!appx_pattern_matches("Exact", "Exact2"));
        assert!(!appx_pattern_matches("Prefix*Suffix", "PrefixMiddle"));
        assert!(!appx_pattern_matches("*Suffix", "Prefix"));
        assert!(!appx_pattern_matches("Prefix*", "OtherPrefix"));
        assert!(appx_pattern_matches("A**B", "AB"));
    }

    #[test]
    fn feature_commands_cover_enable_disable_remove() {
        assert_eq!(
            feature_command(&image(), "VirtualMachinePlatform", FeatureOp::Enable)
                .unwrap()
                .render(),
            r"dism /Image:W:\ /Enable-Feature /FeatureName:VirtualMachinePlatform /All"
        );
        assert_eq!(
            feature_command(&image(), "SMB1Protocol", FeatureOp::Disable)
                .unwrap()
                .render(),
            r"dism /Image:W:\ /Disable-Feature /FeatureName:SMB1Protocol"
        );
        assert_eq!(
            feature_command(&image(), "Internet-Explorer-Optional-amd64", FeatureOp::Remove)
                .unwrap()
                .render(),
            r"dism /Image:W:\ /Disable-Feature /FeatureName:Internet-Explorer-Optional-amd64 /Remove"
        );
        assert!(feature_command(&image(), " ", FeatureOp::Enable).is_err());
    }

    #[test]
    fn capability_commands_cover_add_and_remove() {
        assert_eq!(
            capability_command(&image(), "OpenSSH.Server~~~~0.0.1.0", CapabilityOp::Add)
                .unwrap()
                .render(),
            r"dism /Image:W:\ /Add-Capability /CapabilityName:OpenSSH.Server~~~~0.0.1.0"
        );
        assert_eq!(
            capability_command(&image(), "Language.Basic~~~en-US~0.0.1.0", CapabilityOp::Remove)
                .unwrap()
                .render(),
            r"dism /Image:W:\ /Remove-Capability /CapabilityName:Language.Basic~~~en-US~0.0.1.0"
        );
        assert!(capability_command(&image(), "", CapabilityOp::Remove).is_err());
    }

    #[test]
    fn apply_image_command_matches_dism_apply_image_syntax() {
        let command = apply_image_command(r"D:\ISO\sources\install.wim", 3, "W:").unwrap();
        assert_eq!(
            command.render(),
            r"dism /Apply-Image /ImageFile:D:\ISO\sources\install.wim /Index:3 /ApplyDir:W:\"
        );
        assert_eq!(
            apply_image_command("install.esd", 1, r"W:\").unwrap().render(),
            r"dism /Apply-Image /ImageFile:install.esd /Index:1 /ApplyDir:W:\"
        );
        assert!(apply_image_command("", 1, "W:").is_err());
        assert!(apply_image_command("install.wim", 0, "W:").is_err());
        assert!(apply_image_command("install.wim", 1, "").is_err());
        assert!(apply_image_command("install.wim", 1, r"\").is_err());
    }
}

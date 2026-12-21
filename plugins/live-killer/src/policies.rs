use winreg::enums::HKEY_USERS;
use winreg::RegKey;

use crate::journal::{self, Journal};
use crate::reg;

const DEFENDER_HKLM: &[(&str, &str, u32)] = &[
    (r"SOFTWARE\Policies\Microsoft\Windows Defender", "DisableAntiSpyware", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender", "DisableAntiVirus", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender", "DisableRoutinelyTakingAction", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender", "ServiceKeepAlive", 0),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender", "AllowFastServiceStartup", 0),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Real-Time Protection", "DisableRealtimeMonitoring", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Real-Time Protection", "DisableBehaviorMonitoring", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Real-Time Protection", "DisableOnAccessProtection", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Real-Time Protection", "DisableScanOnRealtimeEnable", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Real-Time Protection", "DisableScanThroughNetwork", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Real-Time Protection", "DisableIOAVProtection", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Spynet", "SpynetReporting", 0),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Spynet", "SubmitSamplesConsent", 2),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Spynet", "DisableBlockAtFirstSeen", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Spynet", "LocalSettingOverrideSpynetReporting", 0),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Signature Updates", "ForceUpdateFromMU", 0),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Signature Updates", "UpdateOnStartUp", 0),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Signature Updates", "DisableScheduledSignatureUpdateOnBattery", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Signature Updates", "DisableUpdateOnStartupWithoutEngine", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Signature Updates", "DisableScanOnUpdate", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Reporting", "DisableEnhancedNotifications", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\Reporting", "DisableGenericRePorts", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows Defender\UX Configuration", "SuppressRebootNotification", 1),
    (r"SOFTWARE\Policies\Microsoft\Microsoft Antimalware", "DisableAntiSpyware", 1),
    (r"SOFTWARE\Policies\Microsoft\Microsoft Antimalware", "DisableAntiVirus", 1),
    (r"SOFTWARE\Policies\Microsoft\Microsoft Antimalware", "ServiceKeepAlive", 0),
    (r"SOFTWARE\Policies\Microsoft\Microsoft Antimalware", "AllowFastServiceStartup", 0),
    (r"SOFTWARE\Policies\Microsoft\Microsoft Antimalware", "DisableRoutinelyTakingAction", 1),
    (r"SOFTWARE\Policies\Microsoft\Microsoft Antimalware\SpyNet", "SpyNetReporting", 0),
    (r"SOFTWARE\Policies\Microsoft\Microsoft Antimalware\SpyNet", "LocalSettingOverrideSpyNetReporting", 0),
    (r"SOFTWARE\WOW6432Node\Policies\Microsoft\Windows Defender", "DisableAntiSpyware", 1),
    (r"SOFTWARE\WOW6432Node\Policies\Microsoft\Windows Defender", "DisableAntiVirus", 1),
    (r"SOFTWARE\WOW6432Node\Policies\Microsoft\Windows Defender", "DisableRoutinelyTakingAction", 1),
];

const AI_HKLM: &[(&str, &str, u32)] = &[
    (r"SOFTWARE\Policies\Microsoft\Windows\WindowsAI", "DisableAIDataAnalysis", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows\WindowsAI", "AllowRecallEnablement", 0),
    (r"SOFTWARE\Policies\Microsoft\Windows\WindowsAI", "DisableClickToDo", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows\WindowsAI", "DisableSettingsAgent", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows\WindowsAI", "TurnOffSavingSnapshots", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows\WindowsAI", "DisableAgentConnectors", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows\WindowsAI", "DisableAgentWorkspaces", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows\WindowsAI", "DisableRemoteAgentConnectors", 1),
    (r"SOFTWARE\Policies\Microsoft\Windows\WindowsCopilot", "TurnOffWindowsCopilot", 1),
    (r"SOFTWARE\Policies\Microsoft\EdgeUpdate", "Install{C50565E9-CCCF-44B4-BA15-5AC5C6569197}", 0),
    (r"SOFTWARE\Policies\Microsoft\EdgeUpdate", "Update{C50565E9-CCCF-44B4-BA15-5AC5C6569197}", 0),
    (r"SOFTWARE\Policies\WindowsNotepad", "DisableAIFeatures", 1),
    (r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Paint", "DisableCocreator", 1),
    (r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Paint", "DisableGenerativeFill", 1),
    (r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Paint", "DisableImageCreator", 1),
    (r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Paint", "DisableGenerativeErase", 1),
    (r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Paint", "DisableRemoveBackground", 1),
    (r"SOFTWARE\Policies\Microsoft\office\16.0\common\ai\training\general", "disabletraining", 1),
    (r"SOFTWARE\Policies\Microsoft\office\16.0\common\ai\training\specific\adaptivefloatie", "disabletrainingofadaptivefloatie", 1),
    (r"SOFTWARE\Policies\Microsoft\office\16.0\common\ai\contentsafety\general", "disablecontentsafety", 1),
    (r"SOFTWARE\Policies\Microsoft\office\16.0\common\ai\contentsafety\specific\alternativetext", "disablecontentsafety", 1),
    (r"SOFTWARE\Policies\Microsoft\office\16.0\common\ai\contentsafety\specific\imagequestionandanswering", "disablecontentsafety", 1),
    (r"SOFTWARE\Policies\Microsoft\office\16.0\common\ai\contentsafety\specific\promptassistance", "disablecontentsafety", 1),
    (r"SOFTWARE\Policies\Microsoft\office\16.0\common\ai\contentsafety\specific\rewrite", "disablecontentsafety", 1),
    (r"SOFTWARE\Policies\Microsoft\office\16.0\common\ai\contentsafety\specific\summarization", "disablecontentsafety", 1),
    (r"SOFTWARE\Policies\Microsoft\office\16.0\common\ai\contentsafety\specific\summarizationwithreferences", "disablecontentsafety", 1),
    (r"SOFTWARE\Policies\Microsoft\office\16.0\common\ai\contentsafety\specific\texttotable", "disablecontentsafety", 1),
    (r"SOFTWARE\Policies\Microsoft\Edge", "HubsSidebarEnabled", 0),
    (r"SOFTWARE\Policies\Microsoft\Edge", "Microsoft365CopilotChatIconEnabled", 0),
    (r"SOFTWARE\Policies\Microsoft\Edge", "CopilotPageContext", 0),
    (r"SOFTWARE\Policies\Microsoft\Edge", "CopilotCDPPageContext", 0),
    (r"SOFTWARE\Policies\Microsoft\Edge", "EdgeEntraCopilotPageContext", 0),
    (r"SOFTWARE\Policies\Microsoft\Edge", "EdgeHistoryAISearchEnabled", 0),
    (r"SOFTWARE\Policies\Microsoft\Edge", "ComposeInlineEnabled", 0),
    (r"SOFTWARE\Policies\Microsoft\Edge", "NewTabPageBingChatEnabled", 0),
    (r"SOFTWARE\Policies\Microsoft\Edge", "BuiltInAIAPIsEnabled", 0),
    (r"SOFTWARE\Policies\Microsoft\Edge", "AIGenThemesEnabled", 0),
    (r"SOFTWARE\Policies\Microsoft\Edge", "ShareBrowsingHistoryWithCopilotSearchAllowed", 0),
    (r"SOFTWARE\Policies\Microsoft\Edge", "GenAILocalFoundationalModelSettings", 1),
];

const AI_HKCU: &[(&str, &str, u32)] = &[
    (r"Software\Policies\Microsoft\Windows\WindowsAI", "DisableAIDataAnalysis", 1),
    (r"Software\Policies\Microsoft\Windows\WindowsAI", "DisableClickToDo", 1),
    (r"Software\Policies\Microsoft\Windows\WindowsAI", "TurnOffSavingSnapshots", 1),
    (r"Software\Policies\Microsoft\Windows\WindowsAI", "DisableAgentConnectors", 1),
    (r"Software\Policies\Microsoft\Windows\WindowsAI", "DisableAgentWorkspaces", 1),
    (r"Software\Policies\Microsoft\Windows\WindowsAI", "DisableRemoteAgentConnectors", 1),
    (r"Software\Policies\Microsoft\Windows\WindowsCopilot", "TurnOffWindowsCopilot", 1),
    (r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", "TaskbarCompanion", 0),
    (r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", "ShowCopilotButton", 0),
    (r"Software\Microsoft\Windows\Shell\Copilot", "IsCopilotAvailable", 0),
    (r"Software\Microsoft\Windows\Shell\ClickToDo", "DisableClickToDo", 1),
    (r"Software\Policies\Microsoft\office\16.0\common\privacy", "usercontentdisabled", 2),
];

fn push_targets(
    targets: &mut Vec<(String, String, u32)>,
    table: &[(&str, &str, u32)],
    prefix: &str,
) {
    for (path, name, value) in table {
        targets.push((format!("{prefix}\\{path}"), (*name).to_owned(), *value));
    }
    return;
}

fn apply_targets(
    journal: &mut Journal,
    targets: &[(String, String, u32)],
) -> Result<usize, String> {
    let mut errors: Vec<String> = Vec::new();
    let mut captured = false;
    for (path, name, _) in targets {
        match reg::capture_registry_target(journal, path, name) {
            Ok(changed) => captured |= changed,
            Err(err) => errors.push(err),
        }
    }
    if captured {
        journal.save()?;
    }
    let mut count = 0usize;
    for (path, name, value) in targets {
        if !journal.contains(&journal::registry_key(path, name)) {
            continue;
        }
        match reg::write_dword_captured(journal, path, name, *value) {
            Ok(()) => count += 1,
            Err(err) => errors.push(err),
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    return Ok(count);
}

fn defender_targets() -> Vec<(String, String, u32)> {
    let mut targets = Vec::new();
    push_targets(&mut targets, DEFENDER_HKLM, "HKLM");
    return targets;
}

fn ai_targets() -> Vec<(String, String, u32)> {
    let mut targets = Vec::new();
    push_targets(&mut targets, AI_HKLM, "HKLM");
    push_targets(&mut targets, AI_HKCU, "HKCU");
    let users = RegKey::predef(HKEY_USERS);
    for subkey in users.enum_keys().flatten() {
        let is_default = subkey == ".DEFAULT";
        let is_real_user = subkey.starts_with("S-1-5-21-") && !subkey.ends_with("_Classes");
        if !is_default && !is_real_user {
            continue;
        }
        let prefix = format!("HKU\\{subkey}");
        push_targets(&mut targets, AI_HKCU, &prefix);
    }
    return targets;
}

pub fn apply_defender_policies(journal: &mut Journal) -> Result<usize, String> {
    return apply_targets(journal, &defender_targets());
}

pub fn apply_ai_policies(journal: &mut Journal) -> Result<usize, String> {
    return apply_targets(journal, &ai_targets());
}

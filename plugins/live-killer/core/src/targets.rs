pub const DEFENDER_SERVICES: &[&str] = &[
    "WinDefend",
    "WdFilter",
    "WdBoot",
    "WdNisDrv",
    "WdNisSvc",
    "Sense",
    "MDCoreSvc",
    "SecurityHealthService",
    "wscsvc",
    "MsSecCore",
    "MsSecFlt",
    "MsSecWfp",
    "webthreatdefsvc",
    "webthreatdefusersvc",
];

pub const AI_SERVICES: &[&str] = &["WSAIFabricSvc"];

pub const DEFENDER_IFEO: &[&str] = &[
    "MsMpEng.exe",
    "MpDefenderCoreService.exe",
    "NisSrv.exe",
    "SecurityHealthService.exe",
    "SecurityHealthSystray.exe",
    "SecurityHealthHost.exe",
    "MsSense.exe",
    "MpCmdRun.exe",
    "MpSigStub.exe",
    "MpCopyAccelerator.exe",
    "MpDlpCmd.exe",
    "MpDlpService.exe",
    "DlpUserAgent.exe",
    "MipDlp.exe",
    "mpextms.exe",
    "ConfigSecurityPolicy.exe",
    "OfflineScannerShell.exe",
    "SenseCM.exe",
    "SenseDlpProcessor.exe",
    "SenseDlpService.exe",
    "SenseFx.exe",
    "SenseGPParser.exe",
    "SenseIdentity.exe",
    "SenseImdsCollector.exe",
    "SenseIR.exe",
    "SenseNAS.exe",
    "SenseNdr.exe",
    "SenseSampleUploader.exe",
    "SenseTracer.exe",
    "SenseTVM.exe",
    "SenseCE.exe",
    "SenseTask.exe",
    "wscadminui.exe",
    "WSCollect.exe",
];

pub const AI_IFEO: &[&str] = &[
    "ClickToDo.exe",
    "aicontext.exe",
    "CoPilotLibraryBroker.exe",
    "Copilot.exe",
    "Recall.exe",
    "AIXHost.exe",
];

pub const AI_PACKAGE_PATTERNS: &[&str] = &[
    "*Copilot*",
    "MicrosoftWindows.Client.CoreAI",
    "Microsoft.AIFabric.CBS*",
    "MicrosoftWindows.Client.AIX",
    "Microsoft.WritingAssistant",
    "WindowsWorkload.*",
    "aimgr",
];

pub const DEFENDER_APPX_PATTERNS: &[&str] = &["Microsoft.SecHealthUI"];

pub const AMSI_PROVIDER_KEYS: &[&str] = &[
    r"SOFTWARE\Microsoft\AMSI\Providers\{2781761E-28E0-4109-99FE-B9D127C57AFE}",
    r"SOFTWARE\Microsoft\AMSI\Providers2\{2781761E-28E0-4109-99FE-B9D127C57AFE}",
    r"SOFTWARE\Microsoft\AMSI\UacProviders\{2781761E-28E2-4109-99FE-B9D127C57AFE}",
];

pub fn is_defender_process(name: &str) -> bool {
    return DEFENDER_IFEO
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(name));
}

pub fn matches_ai_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.contains("copilot") {
        return true;
    }
    if lower.starts_with("microsoftwindows.client.coreai")
        || lower.starts_with("microsoft.aifabric.cbs")
        || lower.starts_with("microsoftwindows.client.aix")
        || lower.starts_with("microsoft.writingassistant")
        || lower.starts_with("windowsworkload.")
    {
        return true;
    }
    return lower == "aimgr" || lower.starts_with("aimgr_");
}

pub fn matches_defender_app_name(name: &str) -> bool {
    return name.to_ascii_lowercase().starts_with("microsoft.sechealthui");
}

pub fn is_ai_process(name: &str, path: Option<&str>) -> bool {
    if AI_IFEO
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(name))
    {
        return true;
    }
    if let Some(path) = path {
        let lower_path = path.to_ascii_lowercase();
        if lower_path.contains(r"\systemapps\microsoftwindows.client.coreai_")
            || lower_path.contains(r"\systemapps\microsoft.aifabric.")
            || lower_path.contains(r"\systemapps\microsoftwindows.client.aix_")
            || lower_path.contains(r"\windowsworkload.")
        {
            return true;
        }
        if lower_path.contains(r"\windowsapps\")
            && (lower_path.contains("copilot")
                || lower_path.contains("recall")
                || lower_path.contains("clicktodo")
                || lower_path.contains("writingassistant"))
        {
            return true;
        }
    }
    return false;
}

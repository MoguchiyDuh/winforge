use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::*;
use crate::catalog;
use crate::schema::AppGroup;
use crate::schema::{App, AppSource};
use crate::sys;
use crate::winget::env_path::{join_env_paths, merge_path, remove_path};
use crate::winget::github::{
    Release, ReleaseAsset, cached_latest, msi_uninstall_args, parse_release, select_asset,
    split_command, version_cmp, version_parts,
};
use crate::winget::portable::{local_app_data, portable_plan, resolve_glob_dir, write_marker};
use crate::winget::post::{resolve_program, run_steps};
use crate::winget::scan::{GithubScan, UpdateInfo, parse_export, parse_upgrades, scan_github_with};

const EXPORT_SAMPLE: &str = r#"{
    "$schema": "https://aka.ms/winget-packages.schema.2.0.json",
    "CreationDate": "2026-12-14T08:00:00.000-00:00",
    "Sources": [
        {
            "Packages": [
                { "PackageIdentifier": "Microsoft.PowerShell", "Version": "7.4.6.0" },
                { "PackageIdentifier": "Git.Git", "Version": "2.47.1" },
                { "PackageIdentifier": "Valve.Steam", "Version": "1.0" }
            ],
            "SourceDetails": {
                "Argument": "https://cdn.winget.microsoft.com/cache",
                "Identifier": "Microsoft.Winget.Source_8wekyb3d8bbwe",
                "Name": "winget",
                "Type": "Microsoft.PreIndexed.Package"
            }
        },
        {
            "Packages": [
                { "PackageIdentifier": "9NBLGGH516XP", "Version": "2.3.0.0" }
            ],
            "SourceDetails": {
                "Argument": "https://storeedgefd.dsx.mp.microsoft.com/v9.0",
                "Identifier": "StoreEdgeFD",
                "Name": "msstore",
                "Type": "Microsoft.Rest"
            }
        }
    ]
}
"#;

const UPGRADE_SAMPLE: &str = "\
Name                                  Id                                      Version       Available     Source
-----------------------------------------------------------------------------------------------------------
Microsoft Visual Studio Code          Microsoft.VisualStudioCode              1.95.3        1.96.0        winget
PowerToys                             Microsoft.PowerToys                     0.86.0        0.87.0        winget
EarTrumpet                            9NBLGGH516XP                            2.2.0.0       2.3.0.0       msstore
ÜberTool                              Some.Publisher.UeberTool                1.0.0         1.1.0         winget
非常长的应用程序名称                  Some.Publisher.LongPackageIdentifier    1.0.0         2.0.0         winget
Truncated Name That Does Not Fit The …Some.Publisher.TruncatedApplicationIden…3.1.0         3.2.0         winget
Pinned App                            Some.Pinned.App                         1.5.0         1.6.0         winget
4 upgrades available.

The following packages have an upgrade available, but require explicit targeting for upgrade:
Name          Id                    Version       Available     Source
------------------------------------------------------------------
Unknown App   Some.Unknown.App      Unknown       9.9.9         winget
";

fn app(id: &str, source: Option<AppSource>, override_: Option<&str>) -> App {
    return App {
        name: String::from("Test App"),
        desc: String::from("Test application"),
        id: String::from(id),
        source,
        override_: override_.map(String::from),
        repo: None,
        asset: None,
        args: None,
        match_: None,
        asset_exclude: None,
        post: Vec::new(),
        portable: false,
        bin: None,
        bin_name: None,
        fallback: None,
        package_override: None,
        via_fallback: false,
    };
}

fn group(text: &str) -> AppGroup {
    return toml::from_str::<AppGroup>(text).expect("apps TOML must parse");
}

#[test]
fn export_sources_and_versions_parse() {
    let installed = parse_export(EXPORT_SAMPLE).expect("export JSON");
    assert_eq!(installed.len(), 4);
    assert_eq!(
        installed.get("Microsoft.PowerShell").map(String::as_str),
        Some("7.4.6.0")
    );
    assert_eq!(
        installed.get("9NBLGGH516XP").map(String::as_str),
        Some("2.3.0.0")
    );
    assert_eq!(installed.get("Git.Git").map(String::as_str), Some("2.47.1"));
}

#[test]
fn export_flat_packages_parse() {
    let text = r#"{ "Packages": [ { "PackageIdentifier": "Git.Git" } ] }"#;
    let installed = parse_export(text).expect("flat export JSON");
    assert_eq!(installed.get("Git.Git").map(String::as_str), Some(""));
}

#[test]
fn export_rejects_garbage() {
    assert!(parse_export("not json").is_err());
    assert!(parse_export("").is_err());
    let empty = parse_export(r#"{ "Sources": [] }"#).expect("empty export");
    assert!(empty.is_empty());
}

#[test]
fn upgrade_table_parses_versions_and_sources() {
    let updates = parse_upgrades(UPGRADE_SAMPLE);
    assert_eq!(
        updates
            .get("Microsoft.VisualStudioCode")
            .map(|list| list[0].version.as_str()),
        Some("1.96.0")
    );
    assert_eq!(
        updates
            .get("9NBLGGH516XP")
            .map(|list| list[0].source.as_str()),
        Some("msstore")
    );
    assert_eq!(updates.get("Pinned App"), None);
    assert_eq!(
        updates
            .get("Some.Pinned.App")
            .map(|list| list[0].version.as_str()),
        Some("1.6.0")
    );
    assert_eq!(
        updates
            .get("Some.Unknown.App")
            .map(|list| list[0].version.as_str()),
        Some("9.9.9")
    );
    assert_eq!(updates.len(), 8);
}

#[test]
fn upgrade_table_handles_unicode_and_truncation() {
    let updates = parse_upgrades(UPGRADE_SAMPLE);
    assert_eq!(
        updates
            .get("Some.Publisher.UeberTool")
            .map(|list| list[0].version.as_str()),
        Some("1.1.0")
    );
    assert_eq!(
        updates
            .get("Some.Publisher.LongPackageIdentifier")
            .map(|list| list[0].version.as_str()),
        Some("2.0.0")
    );
    assert_eq!(
        updates
            .get("Some.Publisher.TruncatedApplicationIden…")
            .map(|list| list[0].version.as_str()),
        Some("3.2.0")
    );
}

#[test]
fn truncated_ids_match_state() {
    let report = ScanReport {
        installed: BTreeMap::new(),
        updates: parse_upgrades(UPGRADE_SAMPLE),
        github: BTreeMap::new(),
        errors: Vec::new(),
    };
    let shorter = app("Some.Publisher.Other", None, None);
    assert_eq!(report.state(&shorter), AppState::Missing);
    let long = app("Some.Publisher.TruncatedApplicationIdentifier", None, None);
    assert_eq!(report.state(&long), AppState::Update(String::from("3.2.0")));
    let unknown = app("Some.Other.App", None, None);
    assert_eq!(report.state(&unknown), AppState::Missing);
}

#[test]
fn state_prefers_declared_source() {
    let mut report = ScanReport::default();
    let both = vec![
        UpdateInfo {
            version: String::from("1.1"),
            source: String::from("winget"),
        },
        UpdateInfo {
            version: String::from("2.2"),
            source: String::from("msstore"),
        },
    ];
    report.updates.insert(String::from("Vendor.App"), both);
    let winget_app = app("Vendor.App", None, None);
    let store_app = app("Vendor.App", Some(AppSource::Msstore), None);
    assert_eq!(
        report.state(&winget_app),
        AppState::Update(String::from("1.1"))
    );
    assert_eq!(
        report.state(&store_app),
        AppState::Update(String::from("2.2"))
    );
}

#[test]
fn installed_is_reported_without_update() {
    let mut report = ScanReport::default();
    report
        .installed
        .insert(String::from("Git.Git"), String::from("2.47.1"));
    assert_eq!(
        report.state(&app("git.git", None, None)),
        AppState::Installed
    );
    assert_eq!(report.installed_version("Git.Git"), Some("2.47.1"));
}

#[test]
fn empty_upgrade_output_is_empty() {
    assert!(parse_upgrades("No installed package found matching input criteria.").is_empty());
    assert!(parse_upgrades("").is_empty());
}

#[test]
fn version_text_is_normalised() {
    assert_eq!(parse_version("v1.11.430\n"), Some(String::from("1.11.430")));
    assert_eq!(parse_version("  V1.2\n"), Some(String::from("1.2")));
    assert_eq!(parse_version("\n\n"), None);
    assert_eq!(parse_version("v"), None);
}

#[test]
fn exit_codes_map_to_results() {
    assert_eq!(classify(AppTask::Install, 0), OpResult::Ok);
    assert_eq!(
        classify(AppTask::Install, 0x8A15010Du32 as i32),
        OpResult::AlreadyPresent
    );
    assert_eq!(
        classify(AppTask::Install, 0x8A150061u32 as i32),
        OpResult::AlreadyPresent
    );
    assert_eq!(
        classify(AppTask::Install, 0x8A15010Eu32 as i32),
        OpResult::AlreadyPresent
    );
    assert_eq!(
        classify(AppTask::Update, 0x8A15010Eu32 as i32),
        OpResult::NoUpdate
    );
    assert_eq!(
        classify(AppTask::Update, 0x8A15002Bu32 as i32),
        OpResult::NoUpdate
    );
    assert_eq!(
        classify(AppTask::Update, 0x8A15004Fu32 as i32),
        OpResult::NoUpdate
    );
    assert_eq!(
        classify(AppTask::Install, 0x8A150109u32 as i32),
        OpResult::RebootRequired
    );
    assert_eq!(
        classify(AppTask::Uninstall, 0x8A150030u32 as i32),
        OpResult::Failed(String::from("uninstall command failed"))
    );
    assert_eq!(
        classify(AppTask::Update, 0x8A150068u32 as i32),
        OpResult::Failed(String::from("package is pinned"))
    );
    assert_eq!(
        classify(AppTask::Install, 0x8A150045u32 as i32),
        OpResult::Failed(String::from("cannot open source; repair winget"))
    );
    assert_eq!(
        classify(AppTask::Install, 0x12345678),
        OpResult::Failed(String::from("0x12345678"))
    );
}

#[test]
fn result_labels_are_readable() {
    assert_eq!(OpResult::Ok.label(), "ok");
    assert_eq!(OpResult::AlreadyPresent.label(), "already installed");
    assert_eq!(OpResult::NoUpdate.label(), "no update");
    assert_eq!(OpResult::RebootRequired.label(), "done, reboot required");
    assert_eq!(
        OpResult::Failed(String::from("disk full")).label(),
        "FAILED (disk full)"
    );
}

#[test]
fn install_command_is_silent_and_exact() {
    let args = task_args(&app("Git.Git", None, None), AppTask::Install);
    assert_eq!(
        args,
        vec![
            "install",
            "--exact",
            "--id",
            "Git.Git",
            "--silent",
            "--accept-source-agreements",
            "--disable-interactivity",
            "--accept-package-agreements",
        ]
    );
}

#[test]
fn portable_retry_requests_machine_scope() {
    let target = app("BurntSushi.ripgrep.MSVC", None, None);
    let args = task_args_scoped(&target, AppTask::Install, true);
    let scope = args.iter().position(|arg| arg == "--scope");
    assert_eq!(scope, Some(args.len() - 2));
    assert_eq!(args.last().map(String::as_str), Some("machine"));
    let with_override = app("Vendor.App", None, Some("--quiet --wait"));
    let args = task_args_scoped(&with_override, AppTask::Install, true);
    let scope = args.iter().position(|arg| arg == "--scope").unwrap();
    let override_pos = args.iter().position(|arg| arg == "--override").unwrap();
    assert!(scope + 1 < override_pos);
}

#[test]
fn admin_context_retry_is_install_only_and_not_store() {
    let winget_app = app("BurntSushi.ripgrep.MSVC", None, None);
    assert!(retry_machine_scope(
        &winget_app,
        AppTask::Install,
        ERROR_ADMIN_CONTEXT as i32
    ));
    assert!(!retry_machine_scope(
        &winget_app,
        AppTask::Update,
        ERROR_ADMIN_CONTEXT as i32
    ));
    assert!(!retry_machine_scope(
        &winget_app,
        AppTask::Install,
        0x8A15_0011u32 as i32
    ));
    let store_app = app("9NBLGGH516XP", Some(AppSource::Msstore), None);
    assert!(!retry_machine_scope(
        &store_app,
        AppTask::Install,
        ERROR_ADMIN_CONTEXT as i32
    ));
}

#[test]
fn elevated_scope_errors_map_to_results() {
    assert_eq!(
        classify(AppTask::Install, ERROR_ADMIN_CONTEXT as i32),
        OpResult::Failed(String::from(
            "admin context cannot change a user-scope package"
        ))
    );
    assert_eq!(
        classify(AppTask::Install, ERROR_HASH_MISMATCH as i32),
        OpResult::Failed(String::from("installer hash mismatch"))
    );
}

#[test]
fn install_command_carries_msstore_source() {
    let args = task_args(
        &app("9NBLGGH516XP", Some(AppSource::Msstore), None),
        AppTask::Install,
    );
    let source = args.iter().position(|arg| arg == "--source");
    assert_eq!(source, Some(8));
    assert_eq!(args.get(9).map(String::as_str), Some("msstore"));
}

#[test]
fn install_command_keeps_override() {
    let args = task_args(
        &app(
            "Microsoft.VisualStudio.2022.BuildTools",
            Some(AppSource::Winget),
            Some("--quiet --wait --norestart"),
        ),
        AppTask::Install,
    );
    assert_eq!(
        args.get(args.len() - 2).map(String::as_str),
        Some("--override")
    );
    assert_eq!(
        args.last().map(String::as_str),
        Some("--quiet --wait --norestart")
    );
}

#[test]
fn update_command_uses_upgrade() {
    let args = task_args(
        &app(
            "Microsoft.VisualStudio.2022.BuildTools",
            None,
            Some("--quiet"),
        ),
        AppTask::Update,
    );
    assert_eq!(args.first().map(String::as_str), Some("upgrade"));
    assert!(args.contains(&String::from("--override")));
    assert!(!args.contains(&String::from("--include-unknown")));
}

#[test]
fn uninstall_command_drops_install_only_flags() {
    let args = task_args(
        &app(
            "Microsoft.VisualStudio.2022.BuildTools",
            Some(AppSource::Winget),
            Some("--quiet --add VCTools"),
        ),
        AppTask::Uninstall,
    );
    assert_eq!(args.first().map(String::as_str), Some("uninstall"));
    assert!(args.contains(&String::from("--silent")));
    assert!(!args.contains(&String::from("--accept-package-agreements")));
    assert!(!args.contains(&String::from("--override")));
    assert_eq!(args.last().map(String::as_str), Some("winget"));
}

#[test]
fn progress_events_bracket_the_task() {
    let mut events: Vec<AppEvent> = Vec::new();
    let mut sink = |event: AppEvent| events.push(event);
    let target = app("Vendor.App", None, None);
    let report = bracket(&target, AppTask::Install, &mut sink, |_, _| {
        OpResult::Failed(String::from("stub failure"))
    });
    assert_eq!(report, OpResult::Failed(String::from("stub failure")));
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[0],
        AppEvent::Started {
            id: String::from("Vendor.App"),
            task: AppTask::Install,
        }
    );
    assert_eq!(
        events[1],
        AppEvent::Finished {
            id: String::from("Vendor.App"),
            task: AppTask::Install,
            result: OpResult::Failed(String::from("stub failure")),
        }
    );
}

#[test]
fn apps_toml_requires_desc() {
    let missing =
        "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\nid = \"Vendor.App\"\n";
    assert!(toml::from_str::<AppGroup>(missing).is_err());
    let ok = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"Plain one-line description\"\nid = \"Vendor.App\"\n";
    let parsed = group(ok);
    assert_eq!(parsed.app[0].desc, "Plain one-line description");
}

#[test]
fn catalog_apps_have_short_descriptions() {
    let mut seen = 0;
    for app_group in catalog::app_groups() {
        for app in &app_group.app {
            seen += 1;
            let len = app.desc.chars().count();
            assert!(!app.desc.trim().is_empty(), "app {} has no desc", app.id);
            assert!(len <= 80, "app {} desc is {len} characters", app.id);
            assert!(
                !app.desc.contains('\n') && !app.desc.contains('\r'),
                "app {} desc is not a single line",
                app.id
            );
            assert_eq!(app.desc.trim(), app.desc, "app {} desc has padding", app.id);
        }
    }
    assert!(seen >= 60);
}

const RELEASE_SAMPLE: &str = r###"{
  "url": "https://api.github.com/repos/rustdesk/rustdesk/releases/270000000",
  "assets_url": "https://api.github.com/repos/rustdesk/rustdesk/releases/270000000/assets",
  "upload_url": "https://uploads.github.com/repos/rustdesk/rustdesk/releases/270000000/assets{?name,label}",
  "html_url": "https://github.com/rustdesk/rustdesk/releases/tag/1.5.5",
  "id": 270000000,
  "author": { "login": "rustdesk", "id": 1, "node_id": "MDQ6VXNlcjE=", "type": "User" },
  "node_id": "RE_kwDOBdM3M84QGm3A",
  "tag_name": "1.5.5",
  "target_commitish": "master",
  "name": "1.5.5",
  "draft": false,
  "immutable": false,
  "prerelease": false,
  "created_at": "2026-11-20T08:00:00Z",
  "published_at": "2026-11-20T08:12:00Z",
  "assets": [
    {
      "url": "https://api.github.com/repos/rustdesk/rustdesk/releases/assets/1001",
      "id": 1001,
      "node_id": "RA_kwDOBdM3M84ADQ",
      "name": "rustdesk-1.5.5-x86_64.msi",
      "label": "",
      "uploader": { "login": "github-actions[bot]", "id": 41898282, "type": "Bot" },
      "content_type": "application/x-msi",
      "state": "uploaded",
      "size": 30214144,
      "download_count": 12345,
      "created_at": "2026-11-20T08:03:00Z",
      "updated_at": "2026-11-20T08:05:00Z",
      "browser_download_url": "https://github.com/rustdesk/rustdesk/releases/download/1.5.5/rustdesk-1.5.5-x86_64.msi"
    },
    {
      "name": "rustdesk-1.5.5-x86_64.exe",
      "browser_download_url": "https://github.com/rustdesk/rustdesk/releases/download/1.5.5/rustdesk-1.5.5-x86_64.exe"
    },
    {
      "name": "rustdesk-1.5.5-aarch64.msi",
      "browser_download_url": "https://github.com/rustdesk/rustdesk/releases/download/1.5.5/rustdesk-1.5.5-aarch64.msi"
    },
    {
      "name": "rustdesk-1.5.5-x86-sciter.exe",
      "browser_download_url": "https://github.com/rustdesk/rustdesk/releases/download/1.5.5/rustdesk-1.5.5-x86-sciter.exe"
    },
    {
      "name": "rustdesk-1.5.5-arm64.apk",
      "browser_download_url": "https://github.com/rustdesk/rustdesk/releases/download/1.5.5/rustdesk-1.5.5-arm64.apk"
    }
  ],
  "tarball_url": "https://api.github.com/repos/rustdesk/rustdesk/tarball/1.5.5",
  "zipball_url": "https://api.github.com/repos/rustdesk/rustdesk/zipball/1.5.5",
  "body": "## What's Changed\r\n* update\r\n"
}"###;

fn github_app(id: &str, repo: &str, asset: &str, args: Option<&str>, match_: Option<&str>) -> App {
    return App {
        name: String::from("Test App"),
        desc: String::from("Test application"),
        id: String::from(id),
        source: Some(AppSource::Github),
        override_: None,
        repo: Some(String::from(repo)),
        asset: Some(String::from(asset)),
        args: args.map(String::from),
        match_: match_.map(String::from),
        asset_exclude: None,
        post: Vec::new(),
        portable: false,
        bin: None,
        bin_name: None,
        fallback: None,
        package_override: None,
        via_fallback: false,
    };
}

fn portable_app(id: &str, bin: Option<&str>, bin_name: Option<&str>) -> App {
    let mut app = github_app(id, "vendor/repo", "app-*.zip", None, None);
    app.portable = true;
    app.bin = bin.map(String::from);
    app.bin_name = bin_name.map(String::from);
    return app;
}

fn lookup(name: &str) -> Option<String> {
    return match name {
        "TEMP" => Some(String::from(r"C:\Temp")),
        "LOCALAPPDATA" => Some(String::from(r"C:\Users\test\AppData\Local")),
        _ => None,
    };
}

#[test]
fn release_json_parses_real_shape() {
    let release = parse_release(RELEASE_SAMPLE).expect("release JSON");
    assert_eq!(release.tag_name, "1.5.5");
    assert_eq!(release.assets.len(), 5);
    assert_eq!(release.assets[0].name, "rustdesk-1.5.5-x86_64.msi");
    assert_eq!(
        release.assets[0].url,
        "https://github.com/rustdesk/rustdesk/releases/download/1.5.5/rustdesk-1.5.5-x86_64.msi"
    );
}

#[test]
fn release_lookups_are_cached_per_repo() {
    let mut calls = 0;
    for _ in 0..3 {
        let release = cached_latest("winforge-test/cache", |repo| {
            calls += 1;
            Ok(Release {
                tag_name: format!("v1-{repo}"),
                assets: Vec::new(),
            })
        })
        .expect("cached release");
        assert_eq!(release.tag_name, "v1-winforge-test/cache");
    }
    assert_eq!(calls, 1);
}

#[test]
fn release_errors_are_cached_per_repo() {
    let mut calls = 0;
    for _ in 0..2 {
        let result = cached_latest("Winforge-Test/Error", |_| {
            calls += 1;
            Err(String::from("rate limited"))
        });
        assert_eq!(result.expect_err("cached error"), "rate limited");
    }
    assert_eq!(calls, 1);
}

#[test]
fn scan_github_skips_network_for_missing_apps() {
    let app = portable_app("winforge-scan-skip-test", None, None);
    let plan = portable_plan(&app, &local_app_data()).expect("portable plan");
    let _ = fs::remove_dir_all(&plan.dir);
    let mut calls = 0;
    let (state, errors) = scan_github_with(&app, |_| {
        calls += 1;
        Err(String::from("must not fetch"))
    });
    assert_eq!(calls, 0);
    assert_eq!(state.installed, None);
    assert_eq!(state.latest, None);
    assert_eq!(state.error, None);
    assert!(errors.is_empty());
}

#[test]
fn scan_github_fetches_latest_only_for_installed_apps() {
    let app = portable_app("winforge-scan-installed-test", None, None);
    let plan = portable_plan(&app, &local_app_data()).expect("portable plan");
    let _ = fs::remove_dir_all(&plan.dir);
    fs::create_dir_all(&plan.dir).expect("temp dir");
    write_marker(&plan.marker, "v1.0.0").expect("marker");
    let mut calls = 0;
    let (state, errors) = scan_github_with(&app, |repo| {
        calls += 1;
        assert_eq!(repo, "vendor/repo");
        Ok(Release {
            tag_name: String::from("v2.0.0"),
            assets: Vec::new(),
        })
    });
    assert_eq!(calls, 1);
    assert_eq!(state.installed.as_deref(), Some("v1.0.0"));
    assert_eq!(state.latest.as_deref(), Some("v2.0.0"));
    assert_eq!(state.error, None);
    assert!(errors.is_empty());
    let _ = fs::remove_dir_all(&plan.dir);
}

#[test]
fn scan_github_lookup_errors_stay_on_the_app() {
    let app = portable_app("winforge-scan-error-test", None, None);
    let plan = portable_plan(&app, &local_app_data()).expect("portable plan");
    let _ = fs::remove_dir_all(&plan.dir);
    fs::create_dir_all(&plan.dir).expect("temp dir");
    write_marker(&plan.marker, "v1.0.0").expect("marker");
    let (state, errors) = scan_github_with(&app, |_| {
        Err(String::from("GitHub release lookup failed (exit 22): 403"))
    });
    assert_eq!(state.installed.as_deref(), Some("v1.0.0"));
    assert_eq!(state.latest, None);
    assert_eq!(
        state.error.as_deref(),
        Some("GitHub release lookup failed (exit 22): 403")
    );
    assert!(errors.is_empty());
    let mut report = ScanReport::default();
    report.github.insert(app.id.clone(), state);
    assert_eq!(report.state(&app), AppState::Installed);
    let _ = fs::remove_dir_all(&plan.dir);
}

#[test]
fn release_json_rejects_garbage() {
    assert!(parse_release("not json").is_err());
    assert!(parse_release(r#"{ "assets": [] }"#).is_err());
    let minimal = parse_release(r#"{ "tag_name": "v2.0.0" }"#).expect("minimal release");
    assert_eq!(minimal.tag_name, "v2.0.0");
    assert!(minimal.assets.is_empty());
}

#[test]
fn assets_select_one_glob() {
    let release = parse_release(RELEASE_SAMPLE).expect("release JSON");
    let chosen = release
        .assets
        .iter()
        .find(|asset| sys::glob_match("rustdesk-*-x86_64.msi", &asset.name));
    assert_eq!(
        chosen.map(|asset| asset.name.as_str()),
        Some("rustdesk-1.5.5-x86_64.msi")
    );
    let exe = release
        .assets
        .iter()
        .find(|asset| sys::glob_match("rustdesk-?.?.?-x86_64.exe", &asset.name));
    assert_eq!(
        exe.map(|asset| asset.name.as_str()),
        Some("rustdesk-1.5.5-x86_64.exe")
    );
    assert!(!release.assets.iter().any(|asset| sys::glob_match(
        "rustdesk-*-aarch64.msi",
        &asset.name
    ) && asset.name.contains("x86_64")));
}

#[test]
fn glob_matching_rules() {
    assert!(sys::glob_match("a*b", "ab"));
    assert!(sys::glob_match("a*b", "axxxb"));
    assert!(sys::glob_match("*", "anything"));
    assert!(sys::glob_match(
        "rustdesk-*-x86_64.msi",
        "RustDesk-1.5.5-X86_64.MSI"
    ));
    assert!(sys::glob_match("file.???", "file.msi"));
    assert!(!sys::glob_match("file.??", "file.msi"));
    assert!(sys::glob_match("file.??", "file.ms"));
    assert!(!sys::glob_match("a*b", "ac"));
    assert!(!sys::glob_match(
        "rustdesk-*-x86_64.msi",
        "rustdesk-1.5.5-x86-sciter.exe"
    ));
}

#[test]
fn versions_compare_numerically() {
    assert_eq!(version_cmp("1.5.5", "1.5.5"), Ordering::Equal);
    assert_eq!(version_cmp("v1.5.5", "1.5.5"), Ordering::Equal);
    assert_eq!(version_cmp("V1.5.5", "v1.5.5"), Ordering::Equal);
    assert_eq!(version_cmp("1.5.10", "1.5.9"), Ordering::Greater);
    assert_eq!(version_cmp("1.5", "1.5.0"), Ordering::Equal);
    assert_eq!(version_cmp("1.5.0.0", "1.5"), Ordering::Equal);
    assert_eq!(version_cmp("1.5.5-beta", "1.5.5"), Ordering::Equal);
    assert_eq!(version_cmp("1.5.5.1", "1.5.5"), Ordering::Greater);
    assert_eq!(version_cmp("", "0"), Ordering::Equal);
    assert_eq!(version_cmp("v", ""), Ordering::Equal);
    assert_eq!(version_cmp("2.0", "10.0"), Ordering::Less);
}

#[test]
fn github_state_compares_installed_with_latest() {
    let mut report = ScanReport::default();
    report.github.insert(
        String::from("rustdesk/rustdesk"),
        GithubScan {
            installed: Some(String::from("1.5.4")),
            latest: Some(String::from("1.5.5")),
            error: None,
        },
    );
    report.github.insert(
        String::from("vendor/current"),
        GithubScan {
            installed: Some(String::from("v2.0")),
            latest: Some(String::from("2.0.0")),
            error: None,
        },
    );
    report.github.insert(
        String::from("vendor/missing"),
        GithubScan {
            installed: None,
            latest: Some(String::from("1.0")),
            error: None,
        },
    );
    report.github.insert(
        String::from("vendor/offline"),
        GithubScan {
            installed: Some(String::from("3.1")),
            latest: None,
            error: None,
        },
    );
    let app_at = |id: &str| github_app(id, "vendor/repo", "a*.msi", None, None);
    assert_eq!(
        report.state(&app_at("rustdesk/rustdesk")),
        AppState::Update(String::from("1.5.5"))
    );
    assert_eq!(report.state(&app_at("vendor/current")), AppState::Installed);
    assert_eq!(report.state(&app_at("vendor/missing")), AppState::Missing);
    assert_eq!(report.state(&app_at("vendor/offline")), AppState::Installed);
}

#[test]
fn msi_uninstall_commands_are_normalised() {
    assert_eq!(
        msi_uninstall_args("MsiExec.exe /I{24559D0F-481C-F3BE-8DD0-D908923A38F8}"),
        Some(vec![
            String::from("/x"),
            String::from("{24559D0F-481C-F3BE-8DD0-D908923A38F8}"),
            String::from("/qn"),
            String::from("/norestart"),
        ])
    );
    assert_eq!(
        msi_uninstall_args("msiexec /x {ABCDEF01-2345-6789-ABCD-EF0123456789} /qb"),
        Some(vec![
            String::from("/x"),
            String::from("{ABCDEF01-2345-6789-ABCD-EF0123456789}"),
            String::from("/qn"),
            String::from("/norestart"),
        ])
    );
    assert_eq!(
        msi_uninstall_args("C:\\Program Files\\RustDesk\\uninstall.exe /S"),
        None
    );
    assert_eq!(msi_uninstall_args("msiexec /x no-guid-here"), None);
}

#[test]
fn exe_uninstall_commands_split_into_program_and_args() {
    let (program, args) =
        split_command("\"C:\\Program Files\\RustDesk\\uninstall.exe\" --uninstall --silent");
    assert_eq!(
        program,
        PathBuf::from(r"C:\Program Files\RustDesk\uninstall.exe")
    );
    assert_eq!(
        args,
        vec![String::from("--uninstall"), String::from("--silent")]
    );
    let (program, args) = split_command("C:\\Program Files\\App Name\\uninstall.exe /S");
    assert_eq!(
        program,
        PathBuf::from(r"C:\Program Files\App Name\uninstall.exe")
    );
    assert_eq!(args, vec![String::from("/S")]);
    let (program, args) = split_command("   ");
    assert!(program.as_os_str().is_empty());
    assert!(args.is_empty());
}

#[test]
fn asset_selection_respects_asset_exclude() {
    let assets = vec![
        ReleaseAsset {
            name: String::from("qbittorrent_5.0.0_lt12_x64_setup.exe"),
            url: String::from("https://example/lt12.exe"),
        },
        ReleaseAsset {
            name: String::from("qbittorrent_5.0.0_x64_setup.exe"),
            url: String::from("https://example/current.exe"),
        },
    ];
    let chosen = select_asset(&assets, "qbittorrent_*_x64_setup.exe", Some("*_lt12_*"));
    assert_eq!(
        chosen.map(|asset| asset.name.as_str()),
        Some("qbittorrent_5.0.0_x64_setup.exe")
    );
}

#[test]
fn installer_args_are_split() {
    assert_eq!(
        sys::split_args("/S --mode silent"),
        vec![
            String::from("/S"),
            String::from("--mode"),
            String::from("silent")
        ]
    );
    assert_eq!(
        sys::split_args("/D=\"C:\\Program Files\\App\""),
        vec![String::from("/D=C:\\Program Files\\App")]
    );
    assert!(sys::split_args("").is_empty());
    assert_eq!(sys::split_args("  /S  "), vec![String::from("/S")]);
}

#[test]
fn installed_versions_parse() {
    assert_eq!(version_parts("v1.5.5"), vec![1, 5, 5]);
    assert_eq!(version_parts("1.5.5-beta"), vec![1, 5, 5, 0]);
    assert_eq!(version_parts(""), Vec::<u64>::new());
    assert_eq!(version_parts("1..2"), vec![1, 2]);
}

#[test]
fn github_source_fields_are_validated() {
    let good = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"RustDesk\"\ndesc = \"Remote desktop\"\nid = \"rustdesk/rustdesk\"\nsource = \"github\"\nrepo = \"rustdesk/rustdesk\"\nasset = \"rustdesk-*-x86_64.msi\"\nmatch = \"RustDesk\"\n";
    let parsed = group(good);
    assert_eq!(parsed.app[0].source, Some(AppSource::Github));
    assert_eq!(parsed.app[0].repo.as_deref(), Some("rustdesk/rustdesk"));
    assert_eq!(
        parsed.app[0].asset.as_deref(),
        Some("rustdesk-*-x86_64.msi")
    );

    let no_repo = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"d\"\nid = \"a/b\"\nsource = \"github\"\nasset = \"a*.msi\"\n";
    let err = toml::from_str::<AppGroup>(no_repo).expect_err("repo is required");
    assert!(err.to_string().contains("requires repo"), "{err}");

    let no_asset = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"d\"\nid = \"a/b\"\nsource = \"github\"\nrepo = \"a/b\"\n";
    let err = toml::from_str::<AppGroup>(no_asset).expect_err("asset is required");
    assert!(err.to_string().contains("requires asset"), "{err}");

    let bad_repo = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"d\"\nid = \"a/b\"\nsource = \"github\"\nrepo = \"ab\"\nasset = \"a*.msi\"\n";
    let err = toml::from_str::<AppGroup>(bad_repo).expect_err("repo must be owner/name");
    assert!(err.to_string().contains("owner/name"), "{err}");

    let stray = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"d\"\nid = \"Vendor.App\"\nrepo = \"a/b\"\n";
    let err = toml::from_str::<AppGroup>(stray).expect_err("repo needs source github");
    assert!(err.to_string().contains("only allowed"), "{err}");

    let stray_asset = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"d\"\nid = \"Vendor.App\"\nsource = \"winget\"\nasset = \"a*.msi\"\n";
    let err = toml::from_str::<AppGroup>(stray_asset).expect_err("asset needs source github");
    assert!(err.to_string().contains("only allowed"), "{err}");
}

#[test]
fn catalog_github_apps_resolve_their_assets() {
    let release = parse_release(RELEASE_SAMPLE).expect("release JSON");
    let mut github = 0;
    for app_group in catalog::app_groups() {
        for app in &app_group.app {
            if app.source != Some(AppSource::Github) || app.portable {
                continue;
            }
            github += 1;
            let repo = app.repo.as_deref().expect("repo");
            let pattern = app.asset.as_deref().expect("asset");
            assert_eq!(repo, "rustdesk/rustdesk");
            let chosen = release
                .assets
                .iter()
                .find(|asset| sys::glob_match(pattern, &asset.name));
            assert_eq!(
                chosen.map(|asset| asset.name.as_str()),
                Some("rustdesk-1.5.5-x86_64.msi"),
                "app {} asset {pattern}",
                app.id
            );
            assert!(chosen.is_some_and(|asset| asset.url.ends_with(".msi")));
        }
    }
    assert_eq!(github, 1);
}

#[test]
fn post_steps_run_in_order_and_stop_on_failure() {
    let commands = vec![
        String::from("go install golang.org/x/tools/gopls@latest"),
        String::from("rustup component add rust-analyzer"),
        String::from("npm install -g typescript"),
    ];
    let mut seen: Vec<String> = Vec::new();
    let result = run_steps(&commands, &mut |program, args| {
        seen.push(format!("{program} {}", args.join(" ")));
        return Ok(());
    });
    assert_eq!(result, Ok(()));
    assert_eq!(
        seen,
        vec![
            String::from("go install golang.org/x/tools/gopls@latest"),
            String::from("rustup component add rust-analyzer"),
            String::from("npm install -g typescript"),
        ]
    );

    let mut seen: Vec<String> = Vec::new();
    let result = run_steps(&commands, &mut |program, _| {
        seen.push(String::from(program));
        if program == "rustup" {
            return Err(String::from("exit 1"));
        }
        return Ok(());
    });
    assert_eq!(result, Err(String::from("post step 2 failed: exit 1")));
    assert_eq!(seen, vec![String::from("go"), String::from("rustup")]);
}

#[test]
fn post_failure_marks_an_installed_result_partial() {
    assert_eq!(
        post_result(
            AppTask::Install,
            OpResult::Ok,
            Err(String::from("post step 1 failed: exit 1"))
        ),
        OpResult::Partial(String::from("installed, post step 1 failed: exit 1"))
    );
    assert_eq!(
        post_result(
            AppTask::Update,
            OpResult::Ok,
            Err(String::from("post step 2 failed: go not found"))
        ),
        OpResult::Partial(String::from("updated, post step 2 failed: go not found"))
    );
    assert_eq!(
        post_result(
            AppTask::Install,
            OpResult::RebootRequired,
            Err(String::from("post step 1 failed: exit 1"))
        ),
        OpResult::Partial(String::from(
            "installed, reboot required, post step 1 failed: exit 1"
        ))
    );
    assert_eq!(
        post_result(AppTask::Install, OpResult::Ok, Ok(())),
        OpResult::Ok
    );
    assert_eq!(
        OpResult::Partial(String::from("installed, post step 1 failed: exit 1")).label(),
        "installed, post step 1 failed: exit 1"
    );
}

#[test]
fn percent_variables_expand() {
    assert_eq!(expand_percent("%TEMP%\\x", &lookup), r"C:\Temp\x");
    assert_eq!(
        expand_percent("%LOCALAPPDATA%\\Programs", &lookup),
        r"C:\Users\test\AppData\Local\Programs"
    );
    assert_eq!(expand_percent("%MISSING%\\x", &lookup), "%MISSING%\\x");
    assert_eq!(expand_percent("plain", &lookup), "plain");
    assert_eq!(expand_percent("100%", &lookup), "100%");
    assert_eq!(expand_percent("", &lookup), "");
}

#[test]
fn user_path_merge_appends_once() {
    let merged = merge_path(r"C:\Windows;C:\Tools", r"C:\New Bin", &lookup);
    assert_eq!(
        merged,
        Some(String::from(r"C:\Windows;C:\Tools;C:\New Bin"))
    );
    assert_eq!(merge_path(r"C:\Windows", r"C:\Windows\\", &lookup), None);
    assert_eq!(merge_path(r"C:\WINDOWS", r"c:\windows", &lookup), None);
    assert_eq!(merge_path("%TEMP%\\bin", r"C:\Temp\bin", &lookup), None);
    assert_eq!(
        merge_path("", r"C:\New", &lookup),
        Some(String::from(r"C:\New"))
    );
    assert_eq!(
        merge_path("C:\\Tools;", r"C:\New", &lookup),
        Some(String::from(r"C:\Tools;C:\New"))
    );
    assert_eq!(merge_path("C:\\Tools", "", &lookup), None);
}

#[test]
fn user_path_removal_drops_the_entry() {
    let reduced = remove_path(r"C:\Windows;C:\New Bin;C:\Tools", r"c:\new bin\", &lookup);
    assert_eq!(reduced, Some(String::from(r"C:\Windows;C:\Tools")));
    assert_eq!(remove_path(r"C:\Windows", r"C:\New", &lookup), None);
    assert_eq!(
        remove_path("%TEMP%\\bin;C:\\Tools", r"C:\Temp\bin", &lookup),
        Some(String::from(r"C:\Tools"))
    );
}

#[test]
fn portable_install_plan_points_inside_local_app_data() {
    let local = Path::new(r"C:\Users\test\AppData\Local");
    let plan = portable_plan(
        &portable_app("JetBrains/kotlin", Some("kotlinc/bin"), None),
        local,
    )
    .expect("plan");
    assert_eq!(
        plan.dir,
        PathBuf::from(r"C:\Users\test\AppData\Local\Programs\winforge\JetBrains-kotlin")
    );
    assert_eq!(
        plan.bin_dir,
        Some(PathBuf::from(
            r"C:\Users\test\AppData\Local\Programs\winforge\JetBrains-kotlin\kotlinc\bin"
        ))
    );
    assert_eq!(
        plan.marker,
        PathBuf::from(
            r"C:\Users\test\AppData\Local\Programs\winforge\JetBrains-kotlin\.winforge-version"
        )
    );

    let root = portable_plan(
        &portable_app("pinterest/ktlint", Some("."), Some("ktlint.exe")),
        local,
    )
    .expect("plan");
    assert_eq!(root.bin_dir, Some(root.dir.clone()));

    let none = portable_plan(&portable_app("ouch-org/ouch", None, None), local).expect("plan");
    assert_eq!(none.bin_dir, None);
    assert!(none.dir.ends_with(r"winforge\ouch-org-ouch"));

    let escape = portable_plan(&portable_app("vendor/app", Some("../outside"), None), local);
    assert!(escape.is_err());
}

#[test]
fn asset_exclusion_skips_unwanted_builds() {
    let assets = vec![
        ReleaseAsset {
            name: String::from("kotlin-compiler-graalvm-native-image-windows-x86_64-2.5.0.zip"),
            url: String::from("https://example/graalvm.zip"),
        },
        ReleaseAsset {
            name: String::from("kotlin-compiler-2.5.0.zip"),
            url: String::from("https://example/compiler.zip"),
        },
        ReleaseAsset {
            name: String::from("kotlin-compiler-2.5.0.zip.sha256"),
            url: String::from("https://example/compiler.zip.sha256"),
        },
    ];
    let chosen = select_asset(&assets, "kotlin-compiler-*.zip", None);
    assert_eq!(
        chosen.map(|asset| asset.name.as_str()),
        Some("kotlin-compiler-graalvm-native-image-windows-x86_64-2.5.0.zip")
    );
    let chosen = select_asset(&assets, "kotlin-compiler-*.zip", Some("*graalvm*"));
    assert_eq!(
        chosen.map(|asset| asset.name.as_str()),
        Some("kotlin-compiler-2.5.0.zip")
    );
    assert!(select_asset(&assets, "*.msi", None).is_none());
    assert_eq!(assets[1].extension(), String::from("zip"));
}

#[test]
fn portable_schema_rules_are_enforced() {
    let prefix = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"d\"\n";
    let base = |extra: &str| {
        return format!(
            "{prefix}id = \"a/b\"\nsource = \"github\"\nrepo = \"a/b\"\nasset = \"a*.zip\"\n{extra}"
        );
    };
    let ok = base("portable = true\nbin = \"bin\"\n");
    let parsed = group(&ok);
    assert!(parsed.app[0].portable);
    assert_eq!(parsed.app[0].bin.as_deref(), Some("bin"));

    let err = toml::from_str::<AppGroup>(&base("bin = \"bin\"\n")).expect_err("bin needs portable");
    assert!(err.to_string().contains("require portable"), "{err}");

    let err = toml::from_str::<AppGroup>(&base("portable = true\nargs = \"/S\"\n"))
        .expect_err("args cannot be portable");
    assert!(err.to_string().contains("args cannot"), "{err}");

    let err = toml::from_str::<AppGroup>(&base("portable = true\nmatch = \"App\"\n"))
        .expect_err("match cannot be portable");
    assert!(err.to_string().contains("match cannot"), "{err}");

    let err = toml::from_str::<AppGroup>(&base("portable = true\nbin = \"../escape\"\n"))
        .expect_err("bin must not escape");
    assert!(err.to_string().contains("relative subdirectory"), "{err}");

    let err = toml::from_str::<AppGroup>(&base("portable = true\nbin_name = \"a\\\\b.exe\"\n"))
        .expect_err("bin_name must be a file name");
    assert!(err.to_string().contains("bin_name"), "{err}");

    let winget_portable = format!("{prefix}id = \"Vendor.App\"\nportable = true\n");
    let err = toml::from_str::<AppGroup>(&winget_portable).expect_err("portable needs github");
    assert!(err.to_string().contains("only allowed"), "{err}");
}

#[test]
fn merged_path_expands_and_deduplicates() {
    let machine = String::from(r"%TEMP%\bin;C:\Windows");
    let user = String::from(r"%LOCALAPPDATA%\Programs;c:\windows");
    let process = String::from("C:\\Tools;%TEMP%\\bin");
    let merged = join_env_paths(&[machine, user, process], &lookup);
    assert_eq!(
        merged,
        r"C:\Temp\bin;C:\Windows;C:\Users\test\AppData\Local\Programs;C:\Tools"
    );
    assert_eq!(
        join_env_paths(&[String::new(), String::from(" ; ")], &lookup),
        ""
    );
    assert_eq!(join_env_paths(&[String::from("%KEEP%")], &lookup), "%KEEP%");
}

#[test]
fn programs_resolve_against_a_path_list() {
    let dir = sys::temp_file("winforge-test-path");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("temp dir");
    let script = dir.join("npm.cmd");
    fs::write(&script, "echo hi\n").expect("write cmd");
    let path = dir.to_string_lossy().to_string();
    let program = resolve_program("npm", &path).expect("npm resolves");
    assert_eq!(program, script);
    assert!(resolve_program("missing", &path).is_none());
    let explicit = resolve_program(&script.to_string_lossy(), "").expect("explicit path");
    assert_eq!(explicit, script);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn post_lists_parse_and_validate() {
    let text = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"Go\"\ndesc = \"d\"\nid = \"GoLang.Go\"\npost = [\"go install a@latest\", \"go install b@latest\"]\n";
    let parsed = group(text);
    assert_eq!(parsed.app[0].post.len(), 2);
    assert_eq!(parsed.app[0].post[0], "go install a@latest");

    let bad = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"Go\"\ndesc = \"d\"\nid = \"GoLang.Go\"\npost = [\"  \"]\n";
    let err = toml::from_str::<AppGroup>(bad).expect_err("empty post");
    assert!(err.to_string().contains("post command"), "{err}");
}

#[test]
fn fallback_schema_and_variants() {
    let text = r#"
meta = { id = "x", title = "X" }

[[app]]
name = "Sysinternals Suite"
desc = "d"
id = "Microsoft.Sysinternals.Suite"
fallback = { source = "msstore", id = "9P7KNL5RWT25" }

[[app]]
name = "ripgrep"
desc = "d"
id = "BurntSushi.ripgrep.MSVC"
fallback = { source = "github", repo = "BurntSushi/ripgrep", asset = "ripgrep-*-x86_64-pc-windows-msvc.zip", portable = true, bin = "ripgrep-*" }
"#;
    let parsed = group(text);
    let sys = &parsed.app[0];
    assert_eq!(sys.source_problem(), None);
    let sys_alt = sys.fallback_variant().expect("msstore fallback");
    assert_eq!(sys_alt.source, Some(AppSource::Msstore));
    assert_eq!(sys_alt.id, "Microsoft.Sysinternals.Suite");
    assert_eq!(sys_alt.package_id(), "9P7KNL5RWT25");
    assert!(sys_alt.via_fallback);
    assert!(sys_alt.fallback.is_none());
    let args = task_args_scoped(&sys_alt, AppTask::Install, false);
    assert!(
        args.windows(2)
            .any(|pair| pair[0] == "--id" && pair[1] == "9P7KNL5RWT25")
    );
    assert!(
        args.windows(2)
            .any(|pair| pair[0] == "--source" && pair[1] == "msstore")
    );
    assert!(!retry_machine_scope(
        &sys_alt,
        AppTask::Install,
        ERROR_ADMIN_CONTEXT as i32
    ));

    let rg = &parsed.app[1];
    assert_eq!(rg.source_problem(), None);
    let rg_alt = rg.fallback_variant().expect("github fallback");
    assert_eq!(rg_alt.source, Some(AppSource::Github));
    assert_eq!(rg_alt.id, "BurntSushi.ripgrep.MSVC");
    assert_eq!(rg_alt.package_id(), "BurntSushi.ripgrep.MSVC");
    assert_eq!(rg_alt.repo.as_deref(), Some("BurntSushi/ripgrep"));
    assert!(rg_alt.portable);
    assert!(rg_alt.via_fallback);
    let plan = portable_plan(&rg_alt, Path::new(r"C:\Local")).expect("plan");
    assert_eq!(plan.bin_dir, None);
    assert_eq!(plan.bin_pattern.as_deref(), Some("ripgrep-*"));
}

#[test]
fn fallback_schema_validation_errors() {
    let prefix = "meta = { id = \"x\", title = \"X\" }\n\n[[app]]\nname = \"App\"\ndesc = \"d\"\nid = \"Vendor.App\"\n";
    let error = |extra: &str| {
        return toml::from_str::<AppGroup>(&format!("{prefix}{extra}"))
            .expect_err("fallback must be rejected")
            .to_string();
    };
    assert!(error("fallback = { source = \"msstore\" }\n").contains("fallback requires id"));
    assert!(
        error("fallback = { source = \"winget\", id = \"Other.App\" }\n")
            .contains("fallback source must differ")
    );
    assert!(
        error("fallback = { source = \"github\", repo = \"a/b\" }\n")
            .contains("fallback: source = \"github\" requires asset")
    );
    assert!(
        error("fallback = { source = \"msstore\", id = \"X\", repo = \"a/b\" }\n")
            .contains("fallback: repo is only allowed")
    );
    assert!(
            error("fallback = { source = \"github\", repo = \"a/b\", asset = \"a.zip\", portable = true, args = \"/S\" }\n")
                .contains("args cannot be combined")
        );
}

#[test]
fn fallback_state_follows_installed_source() {
    let text = r#"
meta = { id = "x", title = "X" }

[[app]]
name = "Sysinternals Suite"
desc = "d"
id = "Microsoft.Sysinternals.Suite"
fallback = { source = "msstore", id = "9P7KNL5RWT25" }

[[app]]
name = "ripgrep"
desc = "d"
id = "BurntSushi.ripgrep.MSVC"
fallback = { source = "github", repo = "BurntSushi/ripgrep", asset = "ripgrep-*-x86_64-pc-windows-msvc.zip", portable = true, bin = "ripgrep-*" }
"#;
    let parsed = group(text);
    let sys = &parsed.app[0];
    let rg = &parsed.app[1];
    let mut report = ScanReport::default();
    report
        .installed
        .insert(String::from("9P7KNL5RWT25"), String::from("2026.11.0.0"));
    assert_eq!(report.state(sys), AppState::Installed);
    assert_eq!(report.active_source(sys), Some(ActiveSource::Fallback));
    assert_eq!(report.installed_version_for(sys), Some("2026.11.0.0"));
    let active = report.variant_for_installed(sys);
    assert_eq!(active.source, Some(AppSource::Msstore));
    assert!(active.via_fallback);
    assert_eq!(active.package_id(), "9P7KNL5RWT25");

    report.updates.insert(
        String::from("9P7KNL5RWT25"),
        vec![UpdateInfo {
            version: String::from("2026.12.0.0"),
            source: String::from("msstore"),
        }],
    );
    assert_eq!(
        report.state(sys),
        AppState::Update(String::from("2026.12.0.0"))
    );

    report.installed.insert(
        String::from("Microsoft.Sysinternals.Suite"),
        String::from("2026.10.0.0"),
    );
    assert_eq!(report.active_source(sys), Some(ActiveSource::Primary));

    report.github.insert(
        String::from("BurntSushi.ripgrep.MSVC"),
        GithubScan {
            installed: Some(String::from("v14.0.0")),
            latest: Some(String::from("v15.0.0")),
            error: None,
        },
    );
    assert_eq!(report.state(rg), AppState::Update(String::from("v15.0.0")));
    assert_eq!(report.active_source(rg), Some(ActiveSource::Fallback));
    assert_eq!(report.installed_version_for(rg), Some("v14.0.0"));
}

#[test]
fn wildcard_bin_resolves_directory() {
    let root = sys::temp_file("winforge-test-glob");
    let _ = fs::remove_dir_all(&root);
    let versioned = root.join("ripgrep-16.0.0-x86_64-pc-windows-msvc");
    fs::create_dir_all(&versioned).expect("temp dirs");
    fs::create_dir_all(root.join("other")).expect("temp dirs");
    assert_eq!(
        resolve_glob_dir(&root, "ripgrep-*"),
        Some(versioned.clone())
    );
    assert_eq!(resolve_glob_dir(&root, "missing-*"), None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn catalog_apps_are_valid() {
    let mut github_portable = 0;
    let mut posted = 0;
    for app_group in catalog::app_groups() {
        for app in &app_group.app {
            assert_eq!(
                app.source_problem(),
                None,
                "app {} has invalid source fields",
                app.id
            );
            if app.portable {
                github_portable += 1;
                assert!(portable_plan(app, Path::new(r"C:\Local")).is_ok());
            }
            if !app.post.is_empty() {
                posted += 1;
            }
        }
    }
    assert_eq!(github_portable, 3);
    assert_eq!(posted, 3);
}

#[test]
fn catalog_portable_apps_match_real_assets() {
    let kotlin = vec![
        ReleaseAsset {
            name: String::from("kotlin-compiler-graalvm-native-image-windows-x86_64-2.5.0.zip"),
            url: String::from("https://example/graalvm.zip"),
        },
        ReleaseAsset {
            name: String::from("kotlin-compiler-2.5.0.zip"),
            url: String::from("https://example/kotlin.zip"),
        },
    ];
    let ouch = vec![ReleaseAsset {
        name: String::from("ouch-x86_64-pc-windows-msvc.zip"),
        url: String::from("https://example/ouch.zip"),
    }];
    let ktlint = vec![ReleaseAsset {
        name: String::from("ktlint_windows-x86-64.exe"),
        url: String::from("https://example/ktlint.exe"),
    }];
    for app_group in catalog::app_groups() {
        for app in &app_group.app {
            if !app.portable {
                continue;
            }
            let (assets, expected) = match app.id.as_str() {
                "JetBrains/kotlin" => (&kotlin, "kotlin-compiler-2.5.0.zip"),
                "ouch-org/ouch" => (&ouch, "ouch-x86_64-pc-windows-msvc.zip"),
                "pinterest/ktlint" => (&ktlint, "ktlint_windows-x86-64.exe"),
                other => panic!("unexpected portable app {other}"),
            };
            let chosen = select_asset(
                assets,
                app.asset.as_deref().expect("asset"),
                app.asset_exclude.as_deref(),
            );
            assert_eq!(
                chosen.map(|asset| asset.name.as_str()),
                Some(expected),
                "app {}",
                app.id
            );
        }
    }
}

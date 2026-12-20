use std::process::Output;
use std::sync::Mutex;

use super::{Outcome, Status};
use crate::schema::{AppxAction, AppxMode};
use crate::sys;

#[derive(Debug, Clone, Default)]
struct PkgList {
    installed: Vec<String>,
    provisioned: Vec<String>,
}

static CACHE: Mutex<Option<PkgList>> = Mutex::new(None);

const MARKER: &str = "---WINFORGE-PROVISIONED---";
const APPX_MARK: &str = "---WF-APPX---|";

pub fn current(act: &AppxAction) -> (Status, String) {
    let Some(list) = installed_list() else {
        return (Status::Unknown, String::from("unknown"));
    };
    if list
        .installed
        .iter()
        .chain(list.provisioned.iter())
        .any(|name| pattern_matches(&act.pattern, name))
    {
        return (Status::Default, String::from("present"));
    }
    return (Status::Applied, String::from("absent"));
}

pub fn apply(act: &AppxAction) -> Outcome {
    let outcomes = apply_batch(&[act]);
    return outcomes
        .into_iter()
        .next()
        .unwrap_or(Outcome::Skipped);
}

pub fn apply_batch(actions: &[&AppxAction]) -> Vec<Outcome> {
    return apply_batch_with(actions, &|script| {
        sys::run_script(script, sys::TIMEOUT_SCRIPT)
    });
}

fn apply_batch_with(
    actions: &[&AppxAction],
    run: &dyn Fn(&str) -> Result<Output, String>,
) -> Vec<Outcome> {
    if actions.is_empty() {
        return Vec::new();
    }
    let script = batch_script(actions);
    let out = match run(&script) {
        Ok(out) => out,
        Err(err) => {
            return actions
                .iter()
                .map(|_| Outcome::Failed(err.clone()))
                .collect();
        }
    };
    let text = sys::output_text(&out);
    let (outcomes, logs) = parse_batch(actions, &text);
    for line in logs {
        log::info!(target: "appx", "{line}");
    }
    let mut invalidate_needed = false;
    for (act, outcome) in actions.iter().zip(&outcomes) {
        if *outcome == Outcome::Done {
            forget_matches(&act.pattern, act.apply);
        } else {
            invalidate_needed = true;
        }
    }
    if invalidate_needed {
        invalidate();
    }
    return outcomes;
}

fn mode_word(mode: AppxMode) -> &'static str {
    return match mode {
        AppxMode::Remove => "remove",
        AppxMode::Deprovision => "deprovision",
        AppxMode::Both => "both",
    };
}

pub fn batch_script(actions: &[&AppxAction]) -> String {
    let mut script = String::new();
    script.push_str("function __wf_esc([string]$text) { return $text.Replace('\\','\\\\').Replace(\"`r\",'\\r').Replace(\"`n\",'\\n') }\n");
    script.push_str("function __wf_emit([string]$line) { Write-Output $line }\n");
    script.push_str("$__wf_actions = @(\n");
    for (index, act) in actions.iter().enumerate() {
        script.push_str(&format!(
            "  @{{ i = {}; pattern = {}; mode = '{}' }}\n",
            index,
            ps_quote(&act.pattern),
            mode_word(act.apply)
        ));
    }
    script.push_str(")\n");
    script.push_str(
        "foreach ($__wf_a in $__wf_actions) {\n\
         \x20 $__wf_i = $__wf_a.i\n\
         \x20 $__wf_p = $__wf_a.pattern\n\
         \x20 $__wf_m = $__wf_a.mode\n\
         \x20 $__wf_failed = $false\n\
         \x20 if ($__wf_m -ne 'deprovision') {\n\
         \x20   $__wf_err = $null\n\
         \x20   try {\n\
         \x20     Get-AppxPackage -AllUsers -Name $__wf_p -ErrorAction Stop | Remove-AppxPackage -AllUsers -ErrorAction Stop\n\
         \x20   } catch {\n\
         \x20     try {\n\
         \x20       Get-AppxPackage -Name $__wf_p -ErrorAction Stop | Remove-AppxPackage -ErrorAction Stop\n\
         \x20     } catch {\n\
         \x20       $__wf_err = (\"$_\" | Out-String).Trim()\n\
         \x20     }\n\
         \x20   }\n\
         \x20   if ($null -ne $__wf_err) {\n\
         \x20     __wf_emit (\"---WF-APPX---|\" + $__wf_i + \"|remove_err|\" + (__wf_esc $__wf_err))\n\
         \x20     $__wf_failed = $true\n\
         \x20   } else {\n\
         \x20     __wf_emit (\"---WF-APPX---|\" + $__wf_i + \"|remove_done|\")\n\
         \x20   }\n\
         \x20 }\n\
         \x20 if (-not $__wf_failed -and $__wf_m -ne 'remove') {\n\
         \x20   $__wf_err = $null\n\
         \x20   try {\n\
         \x20     Get-AppxProvisionedPackage -Online -ErrorAction Stop | Where-Object DisplayName -like $__wf_p | Remove-AppxProvisionedPackage -Online -ErrorAction Stop | Out-Null\n\
         \x20   } catch {\n\
         \x20     $__wf_err = (\"$_\" | Out-String).Trim()\n\
         \x20   }\n\
         \x20   if ($null -ne $__wf_err) {\n\
         \x20     __wf_emit (\"---WF-APPX---|\" + $__wf_i + \"|deprovision_err|\" + (__wf_esc $__wf_err))\n\
         \x20     $__wf_failed = $true\n\
         \x20   } else {\n\
         \x20     __wf_emit (\"---WF-APPX---|\" + $__wf_i + \"|deprovision_done|\")\n\
         \x20   }\n\
         \x20 }\n\
         \x20 if (-not $__wf_failed) {\n\
         \x20   $__wf_err = $null\n\
         \x20   $__wf_left = $false\n\
         \x20   try {\n\
         \x20     if ($__wf_m -ne 'deprovision') {\n\
         \x20       try {\n\
         \x20         if (@(Get-AppxPackage -AllUsers -Name $__wf_p -ErrorAction Stop).Count -gt 0) { $__wf_left = $true }\n\
         \x20       } catch {\n\
         \x20         if (@(Get-AppxPackage -Name $__wf_p -ErrorAction Stop).Count -gt 0) { $__wf_left = $true }\n\
         \x20       }\n\
         \x20     }\n\
         \x20     if (-not $__wf_left -and $__wf_m -ne 'remove') {\n\
         \x20       try {\n\
         \x20         if (@(Get-AppxProvisionedPackage -Online -ErrorAction Stop | Where-Object DisplayName -like $__wf_p).Count -gt 0) { $__wf_left = $true }\n\
         \x20       } catch { }\n\
         \x20     }\n\
         \x20   } catch {\n\
         \x20     $__wf_err = (\"$_\" | Out-String).Trim()\n\
         \x20   }\n\
         \x20   if ($null -ne $__wf_err) {\n\
         \x20     __wf_emit (\"---WF-APPX---|\" + $__wf_i + \"|verify_err|\" + (__wf_esc $__wf_err))\n\
         \x20   } elseif ($__wf_left) {\n\
         \x20     __wf_emit (\"---WF-APPX---|\" + $__wf_i + \"|present|\")\n\
         \x20   } else {\n\
         \x20     __wf_emit (\"---WF-APPX---|\" + $__wf_i + \"|done|\")\n\
         \x20   }\n\
         \x20 }\n\
         }\n\
         exit 0\n",
    );
    return script;
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('r') => out.push('\r'),
                Some('n') => out.push('\n'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    return out;
}

pub fn parse_batch(actions: &[&AppxAction], text: &str) -> (Vec<Outcome>, Vec<String>) {
    let mut outcomes: Vec<Option<Outcome>> = vec![None; actions.len()];
    let mut logs = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix(APPX_MARK) else {
            continue;
        };
        let mut parts = rest.splitn(3, '|');
        let Some(index) = parts.next().and_then(|raw| raw.trim().parse::<usize>().ok()) else {
            continue;
        };
        let Some(kind) = parts.next() else {
            continue;
        };
        let payload = parts.next().unwrap_or("");
        let Some(act) = actions.get(index) else {
            continue;
        };
        match kind {
            "remove_done" => {
                logs.push(format!("appx remove {} done", act.pattern));
            }
            "deprovision_done" => {
                logs.push(format!("appx deprovision {} done", act.pattern));
            }
            "remove_err" => {
                outcomes[index] = Some(Outcome::Failed(format!(
                    "appx remove {} failed: {}",
                    act.pattern,
                    unescape(payload)
                )));
            }
            "deprovision_err" => {
                outcomes[index] = Some(Outcome::Failed(format!(
                    "appx deprovision {} failed: {}",
                    act.pattern,
                    unescape(payload)
                )));
            }
            "verify_err" => {
                outcomes[index] = Some(Outcome::Failed(String::from(
                    "cannot verify appx removal: package list unavailable",
                )));
            }
            "present" => {
                outcomes[index] = Some(Outcome::Failed(format!(
                    "appx {} still present after apply",
                    act.pattern
                )));
            }
            "done" => {
                outcomes[index] = Some(Outcome::Done);
            }
            _ => {}
        }
    }
    let results = actions
        .iter()
        .enumerate()
        .map(|(index, act)| {
            outcomes[index]
                .clone()
                .unwrap_or_else(|| Outcome::Failed(format!("appx {} failed: no result", act.pattern)))
        })
        .collect();
    return (results, logs);
}

fn invalidate() {
    if let Ok(mut guard) = CACHE.lock() {
        *guard = None;
    }
}

fn forget_matches(pattern: &str, mode: AppxMode) {
    if let Ok(mut guard) = CACHE.lock()
        && let Some(list) = guard.as_mut()
    {
        forget_in_list(list, pattern, mode);
    }
}

fn forget_in_list(list: &mut PkgList, pattern: &str, mode: AppxMode) {
    if matches!(mode, AppxMode::Remove | AppxMode::Both) {
        list.installed
            .retain(|name| !pattern_matches(pattern, name));
    }
    if matches!(mode, AppxMode::Deprovision | AppxMode::Both) {
        list.provisioned
            .retain(|name| !pattern_matches(pattern, name));
    }
}

fn installed_list() -> Option<PkgList> {
    let mut guard = CACHE.lock().ok()?;
    if guard.is_none() {
        *guard = probe();
    }
    return guard.clone();
}

fn probe() -> Option<PkgList> {
    let script = "try { Get-AppxPackage -AllUsers -ErrorAction Stop | Select-Object -ExpandProperty Name } catch { try { Get-AppxPackage -ErrorAction Stop | Select-Object -ExpandProperty Name } catch { exit 1 } }\nWrite-Output '---WINFORGE-PROVISIONED---'\ntry { Get-AppxProvisionedPackage -Online -ErrorAction Stop | Select-Object -ExpandProperty DisplayName } catch { }\n";
    let out = sys::run_script_scan(script, sys::TIMEOUT_PROBE).ok()?;
    if !out.status.success() {
        return None;
    }
    let text = sys::output_text(&out);
    let marker_pos = text.find(MARKER)?;
    let mut list = PkgList::default();
    for line in text[..marker_pos].lines() {
        let name = line.trim();
        if !name.is_empty() {
            list.installed.push(String::from(name));
        }
    }
    for line in text[marker_pos + MARKER.len()..].lines() {
        let name = line.trim();
        if !name.is_empty() {
            list.provisioned.push(String::from(name));
        }
    }
    return Some(list);
}

fn pattern_matches(pattern: &str, name: &str) -> bool {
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

fn ps_quote(pattern: &str) -> String {
    return format!("'{}'", pattern.replace('\'', "''"));
}

#[cfg(test)]
mod tests {
    use std::os::windows::process::ExitStatusExt;
    use std::process::ExitStatus;

    use super::*;

    fn action(pattern: &str, mode: AppxMode) -> AppxAction {
        return AppxAction {
            os: None,
            build: None,
            pattern: pattern.to_owned(),
            apply: mode,
        };
    }

    fn output(code: i32, stdout: &str) -> Output {
        return Output {
            status: ExitStatus::from_raw(code as u32),
            stdout: stdout.as_bytes().to_vec(),
            stderr: Vec::new(),
        };
    }

    #[test]
    fn batch_script_embeds_patterns_and_modes() {
        let actions = [
            action("Microsoft.Bing*", AppxMode::Both),
            action("O'Brien.App", AppxMode::Remove),
            action("Microsoft.SecHealthUI", AppxMode::Deprovision),
        ];
        let refs: Vec<&AppxAction> = actions.iter().collect();
        let script = batch_script(&refs);
        assert!(script.contains("i = 0; pattern = 'Microsoft.Bing*'; mode = 'both'"), "{script}");
        assert!(script.contains("i = 1; pattern = 'O''Brien.App'; mode = 'remove'"), "{script}");
        assert!(script.contains("i = 2; pattern = 'Microsoft.SecHealthUI'; mode = 'deprovision'"), "{script}");
        assert!(script.contains("Remove-AppxPackage -AllUsers -ErrorAction Stop"), "{script}");
        assert!(script.contains("Remove-AppxProvisionedPackage -Online -ErrorAction Stop"), "{script}");
        assert!(script.contains("|remove_err|"), "{script}");
        assert!(script.contains("|deprovision_err|"), "{script}");
        assert!(script.contains("|verify_err|"), "{script}");
    }

    #[test]
    fn parse_batch_maps_results_and_events() {
        let actions = [
            action("A", AppxMode::Both),
            action("B", AppxMode::Both),
            action("C", AppxMode::Both),
            action("D", AppxMode::Both),
            action("E", AppxMode::Remove),
        ];
        let text = "noise\n\
            ---WF-APPX---|0|remove_done|\n\
            ---WF-APPX---|0|deprovision_done|\n\
            ---WF-APPX---|0|done|\n\
            ---WF-APPX---|1|remove_err|Deployment failed\\r\\nsecond line\n\
            ---WF-APPX---|2|remove_done|\n\
            ---WF-APPX---|2|deprovision_err|Denied|because\n\
            ---WF-APPX---|3|present|\n\
            ---WF-APPX---|4|verify_err|oops\n";
        let refs: Vec<&AppxAction> = actions.iter().collect();
        let (outcomes, logs) = parse_batch(&refs, text);
        assert_eq!(outcomes[0], Outcome::Done);
        assert_eq!(
            outcomes[1],
            Outcome::Failed(String::from(
                "appx remove B failed: Deployment failed\r\nsecond line"
            ))
        );
        assert_eq!(
            outcomes[2],
            Outcome::Failed(String::from("appx deprovision C failed: Denied|because"))
        );
        assert_eq!(
            outcomes[3],
            Outcome::Failed(String::from("appx D still present after apply"))
        );
        assert_eq!(
            outcomes[4],
            Outcome::Failed(String::from(
                "cannot verify appx removal: package list unavailable"
            ))
        );
        assert_eq!(
            logs,
            vec![
                String::from("appx remove A done"),
                String::from("appx deprovision A done"),
                String::from("appx remove C done")
            ]
        );
    }

    #[test]
    fn parse_batch_missing_result_fails_the_action() {
        let actions = [action("A", AppxMode::Both)];
        let refs: Vec<&AppxAction> = actions.iter().collect();
        let (outcomes, logs) = parse_batch(&refs, "");
        assert_eq!(outcomes, vec![Outcome::Failed(String::from("appx A failed: no result"))]);
        assert!(logs.is_empty());
    }

    #[test]
    fn apply_batch_uses_one_invocation_and_maps_each_pattern() {
        let actions = [
            action("A", AppxMode::Both),
            action("B", AppxMode::Remove),
        ];
        let calls = std::cell::Cell::new(0);
        let run = |script: &str| {
            calls.set(calls.get() + 1);
            assert!(script.contains("pattern = 'A'"), "{script}");
            assert!(script.contains("pattern = 'B'"), "{script}");
            Ok(output(
                0,
                "---WF-APPX---|0|done|\n---WF-APPX---|1|present|\n",
            ))
        };
        let refs: Vec<&AppxAction> = actions.iter().collect();
        let outcomes = apply_batch_with(&refs, &run);
        assert_eq!(calls.get(), 1);
        assert_eq!(
            outcomes,
            vec![
                Outcome::Done,
                Outcome::Failed(String::from("appx B still present after apply"))
            ]
        );
    }

    #[test]
    fn apply_batch_runner_error_fails_every_action() {
        let actions = [action("A", AppxMode::Both), action("B", AppxMode::Both)];
        let run = |_script: &str| Err(String::from("powershell host died"));
        let refs: Vec<&AppxAction> = actions.iter().collect();
        assert_eq!(
            apply_batch_with(&refs, &run),
            vec![
                Outcome::Failed(String::from("powershell host died")),
                Outcome::Failed(String::from("powershell host died"))
            ]
        );
    }

    #[test]
    fn forget_in_list_drops_only_the_matching_mode() {
        let mut list = PkgList {
            installed: vec![
                String::from("Microsoft.BingNews"),
                String::from("Microsoft.SecHealthUI"),
            ],
            provisioned: vec![
                String::from("Microsoft.BingNews"),
                String::from("Microsoft.SecHealthUI"),
            ],
        };
        forget_in_list(&mut list, "Microsoft.Bing*", AppxMode::Remove);
        assert_eq!(list.installed, vec![String::from("Microsoft.SecHealthUI")]);
        assert_eq!(list.provisioned.len(), 2);
        forget_in_list(&mut list, "Microsoft.Bing*", AppxMode::Both);
        assert_eq!(list.provisioned, vec![String::from("Microsoft.SecHealthUI")]);
        forget_in_list(&mut list, "Microsoft.SecHealthUI", AppxMode::Deprovision);
        assert_eq!(list.installed, vec![String::from("Microsoft.SecHealthUI")]);
        assert!(list.provisioned.is_empty());
    }
}

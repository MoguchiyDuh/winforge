mod execute;
mod plan;

use std::path::Path;

use live_killer_core::platform as sys;
use live_killer_core::targets;

use crate::{ai, appx};

use plan::Op;

pub fn run(work_dir: &Path, do_defender: bool, do_ai: bool) -> Result<(), String> {
    let mut errors: Vec<String> = Vec::new();
    let mut restart_services: Vec<String> = Vec::new();
    if do_defender {
        execute::remove_amsi_providers();
    }
    if do_ai {
        if let Err(err) = ai::disable_recall_feature(work_dir) {
            sys::log_err(&format!("[-] Recall cleanup: {err}"));
            errors.push(err);
        }
        match appx::remove_packages(work_dir, targets::AI_PACKAGE_PATTERNS) {
            Ok(()) => sys::log("[+] AI AppX packages removed"),
            Err(err) => {
                sys::log_err(&format!("[-] AI AppX removal: {err}"));
                errors.push(err);
            }
        }
    }
    if do_defender {
        match appx::remove_packages(work_dir, targets::DEFENDER_APPX_PATTERNS) {
            Ok(()) => sys::log("[+] Windows Security AppX removed"),
            Err(err) => {
                sys::log_err(&format!("[-] Windows Security AppX removal: {err}"));
                errors.push(err);
            }
        }
        execute::stop_mpwpp_traces();
        execute::release_defender_modules(&mut restart_services);
    }
    let ops = plan::build(do_defender, do_ai);
    let file_count = ops
        .iter()
        .filter(|op| matches!(op, Op::File(_)))
        .count();
    let dir_count = ops.iter().filter(|op| matches!(op, Op::Dir(_))).count();
    let key_count = ops.iter().filter(|op| matches!(op, Op::Key(_))).count();
    let value_count = ops
        .iter()
        .filter(|op| matches!(op, Op::Value(_, _)))
        .count();
    sys::log(&format!(
        "[*] Removal plan: {file_count} file(s), {dir_count} directory(ies), {key_count} registry key(s), {value_count} value(s)"
    ));
    if !ops.is_empty() {
        let touches_event_logs = ops.iter().any(|op| match op {
            Op::File(path) => path.to_ascii_lowercase().contains(r"\winevt\logs\"),
            _ => false,
        });
        let mut event_log_guard = if touches_event_logs {
            Some(execute::EventLogGuard::stop())
        } else {
            None
        };
        execute::process_ops(
            work_dir,
            &ops,
            &mut errors,
            do_defender,
            &mut restart_services,
        );
        if let Some(guard) = event_log_guard.as_mut() {
            guard.restart();
        }
        drop(event_log_guard);
        execute::restart_tracked_services(&restart_services);
        let (left_count, examples) = execute::remaining_summary(&ops);
        if left_count > 0 {
            let message = format!(
                "{left_count} removal target(s) remain after restart: {}",
                examples.join(", ")
            );
            sys::log_err(&format!("[-] {message}"));
            errors.push(message);
        }
    } else {
        execute::restart_tracked_services(&restart_services);
    }
    if errors.is_empty() {
        sys::log("[+] Disk and registry removal completed");
        return Ok(());
    }
    return Err(errors.join("; "));
}

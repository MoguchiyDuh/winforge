use std::fs;
use std::path::Path;
use std::process::Output;
use std::time::Duration;

use crate::platform::{powershell_exe, run, run_env};

pub use crate::platform::ps_quote;

pub fn run_command(
    script: &str,
    env: Option<(&str, &str)>,
    timeout: Duration,
) -> Result<Output, String> {
    return run_env(
        &powershell_exe(),
        &[
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ],
        env,
        timeout,
    );
}

pub fn run_file(script_path: &Path, timeout: Duration) -> Result<Output, String> {
    let script_arg = script_path.to_string_lossy().into_owned();
    return run(
        &powershell_exe(),
        &[
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            script_arg.as_str(),
        ],
        timeout,
    );
}

pub fn run_script(
    work_dir: &Path,
    name: &str,
    script: &str,
    timeout: Duration,
) -> Result<Output, String> {
    let script_path = work_dir.join(name);
    fs::write(&script_path, script)
        .map_err(|err| format!("write {} failed: {err}", script_path.display()))?;
    let output = run_file(&script_path, timeout).map_err(|err| format!("run {name} failed: {err}"));
    let _ = fs::remove_file(&script_path);
    return output;
}

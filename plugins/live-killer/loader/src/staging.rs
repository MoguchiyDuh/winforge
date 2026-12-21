use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use live_killer_core::platform as sys;

use crate::crypto;
use crate::exclusion::{add_exclusion, exclusion_exists, log_exclusion_warning, remove_exclusion};

const PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.enc"));

fn temp_root() -> PathBuf {
    let root = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    return root.join("Temp");
}

struct Staging {
    dir: PathBuf,
    file: PathBuf,
    work_dir: Option<PathBuf>,
    remove_exclusion: bool,
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.file);
        let _ = fs::remove_dir_all(&self.dir);
        if let Some(dir) = &self.work_dir {
            let _ = fs::remove_dir_all(dir);
        }
        if self.remove_exclusion && exclusion_exists(&temp_root()) {
            remove_exclusion(&temp_root());
        }
    }
}

pub(super) fn run(args: &[String]) -> Result<i32, String> {
    let root = temp_root();
    let remove_exclusion = match add_exclusion(&root) {
        Ok(added) => added,
        Err(err) => {
            let lower = err.to_ascii_lowercase();
            if !lower.contains("800106ba") && !lower.contains("not recognized") {
                log_exclusion_warning(&err);
            }
            false
        }
    };
    if remove_exclusion {
        std::thread::sleep(Duration::from_millis(2000));
    }
    let dir = root.join(format!("winforge-loader-{}", std::process::id()));
    let file = dir.join("live-killer.exe");
    let mut staging = Staging {
        dir,
        file,
        work_dir: None,
        remove_exclusion,
    };
    if staging.dir.exists() {
        let _ = fs::remove_dir_all(&staging.dir);
    }
    fs::create_dir_all(&staging.dir)
        .map_err(|err| format!("create staging directory failed: {err}"))?;
    let mut payload = PAYLOAD.to_vec();
    crypto::apply(&mut payload);
    if payload.len() < 2 || &payload[..2] != b"MZ" {
        return Err(String::from("embedded payload decryption failed"));
    }
    fs::write(&staging.file, &payload)
        .map_err(|err| format!("write payload failed: {err}"))?;
    let mut command = Command::new(&staging.file);
    command
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    if let Some(dir) = sys::log_dir() {
        command.env("WINFORGE_LOG_DIR", dir.as_os_str());
    }
    if remove_exclusion {
        command.env("WF_LOADER_EXCLUSION_PATH", root.as_os_str());
    }
    let mut child = command
        .spawn()
        .map_err(|err| format!("launch live-killer failed: {err}"))?;
    let child_pid = child.id();
    staging.work_dir = Some(root.join(format!("winforge-live-killer-{child_pid}")));
    let status = child
        .wait()
        .map_err(|err| format!("wait for live-killer failed: {err}"))?;
    return Ok(status.code().unwrap_or(1));
}

pub(super) fn pause() {
    print!("Press Enter to close...");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
}

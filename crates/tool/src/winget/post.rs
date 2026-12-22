use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::schema::App;
use crate::sys;
use crate::winget::env_path::merged_path;

const POST_TIMEOUT: Duration = Duration::from_secs(600);
pub(super) fn run_post(app: &App) -> Result<(), String> {
    let path = merged_path();
    let mut run = |program: &str, args: &[String]| -> Result<(), String> {
        return run_post_step(program, args, &path);
    };
    return run_steps(&app.post, &mut run);
}

pub(super) fn run_steps<F>(commands: &[String], run: &mut F) -> Result<(), String>
where
    F: FnMut(&str, &[String]) -> Result<(), String>,
{
    for (index, command) in commands.iter().enumerate() {
        let tokens = sys::split_args(command);
        let Some(program) = tokens.first() else {
            return Err(format!("post step {} failed: empty command", index + 1));
        };
        if let Err(err) = run(program, &tokens[1..]) {
            return Err(format!("post step {} failed: {err}", index + 1));
        }
    }
    return Ok(());
}

fn run_post_step(program: &str, args: &[String], path: &str) -> Result<(), String> {
    let program = resolve_program(program, path).ok_or_else(|| format!("{program} not found"))?;
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = sys::run_env(&program, &refs, Some(("PATH", path)), POST_TIMEOUT)?;
    let text = sys::output_text(&out);
    for line in text.lines().filter(|line| !line.trim().is_empty()).take(3) {
        log::debug!(target: "post", "post: {}", line.trim());
    }
    if !out.status.success() {
        return Err(format!("exit {}", out.status.code().unwrap_or(-1)));
    }
    return Ok(());
}

pub(super) fn resolve_program(name: &str, path: &str) -> Option<PathBuf> {
    if name.contains(['/', '\\', ':']) {
        let program = PathBuf::from(name);
        if !program.is_file() {
            return None;
        }
        return Some(program);
    }
    for dir in path.split(';') {
        let dir = dir.trim();
        if dir.is_empty() {
            continue;
        }
        let base = Path::new(dir);
        let exact = Path::new(name).extension().map(|_| name.to_owned());
        for candidate in exact.into_iter().chain([
            format!("{name}.exe"),
            format!("{name}.cmd"),
            format!("{name}.bat"),
            format!("{name}.com"),
        ]) {
            let full = base.join(&candidate);
            if full.is_file() {
                return Some(full);
            }
        }
    }
    return None;
}

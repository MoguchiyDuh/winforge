use std::borrow::Cow;
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::VecDeque;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::panic;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::thread;

use log::{Level, LevelFilter, Log, Metadata, Record};

pub const LOG_FLAG: &str = "--log";
const LOG_FILE_NAME: &str = "winforge.log";
const LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;
const LOG_RING_LINES: usize = 500;

#[derive(Clone, Copy)]
pub struct LoggerConfig {
    pub crate_name: &'static str,
    pub pkg_name: &'static str,
}

const DEFAULT_CONFIG: LoggerConfig = LoggerConfig {
    crate_name: "winforge",
    pkg_name: "winforge",
};

static CONFIG: OnceLock<LoggerConfig> = OnceLock::new();

fn config() -> LoggerConfig {
    return *CONFIG.get().unwrap_or(&DEFAULT_CONFIG);
}

fn crate_name() -> &'static str {
    return config().pkg_name;
}

pub fn timestamp() -> String {
    return shared::time::now_rfc3339();
}

pub fn format_line(level: Level, component: &str, message: &str) -> String {
    let trimmed = component.trim();
    let component = if trimmed.is_empty() {
        "winforge"
    } else {
        trimmed
    };
    return format!(
        "{} {:<5} {}: {}",
        timestamp(),
        level.as_str(),
        component,
        single_line(message)
    );
}

fn single_line(message: &str) -> Cow<'_, str> {
    if !message.contains(['\n', '\r']) {
        return Cow::Borrowed(message);
    }
    return Cow::Owned(
        message
            .split(['\n', '\r'])
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect::<Vec<&str>>()
            .join(" | "),
    );
}

static SECRETS: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn register_secret(secret: &str) {
    let trimmed = secret.trim();
    if trimmed.chars().count() < 4 {
        return;
    }
    let mut secrets = SECRETS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if secrets.iter().any(|existing| existing == trimmed) {
        return;
    }
    secrets.push(trimmed.to_owned());
    secrets.sort_by_key(|secret| Reverse(secret.chars().count()));
}

pub fn register_secrets<'a>(secrets: impl IntoIterator<Item = &'a str>) {
    for secret in secrets {
        register_secret(secret);
    }
}

fn redact_with(secrets: &[String], text: &str) -> String {
    let mut usable = secrets
        .iter()
        .map(String::as_str)
        .filter(|secret| secret.chars().count() >= 4)
        .collect::<Vec<&str>>();
    usable.sort_by_key(|secret| Reverse(secret.chars().count()));
    let mut out = text.to_owned();
    for secret in usable {
        out = out.replace(secret, "<redacted>");
    }
    return out;
}

pub fn redact(text: &str) -> String {
    let secrets = SECRETS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    return redact_with(&secrets, text);
}

thread_local! {
    static TAG: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub struct LogTag(Option<String>);

impl Drop for LogTag {
    fn drop(&mut self) {
        let previous = self.0.take();
        let _ = TAG.try_with(|cell| {
            *cell.borrow_mut() = previous;
        });
    }
}

pub fn tag(tweak: &str) -> LogTag {
    let previous = TAG
        .try_with(|cell| cell.borrow_mut().replace(tweak.to_owned()))
        .unwrap_or(None);
    return LogTag(previous);
}

fn is_winpe() -> bool {
    let root = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("SystemDrive")
                .map(PathBuf::from)
                .map(|drive| drive.join("Windows"))
        })
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    return root.join("System32").join("winpeshl.exe").is_file();
}

fn log_dir_for(exe: &Path, winpe: bool, removable: bool, program_data: &Path) -> Option<PathBuf> {
    let parent = exe.parent()?;
    if winpe || shared::paths::is_ventoy_stick_path(exe) || removable {
        return Some(parent.join("logs"));
    }
    return Some(program_data.join("winforge").join("logs"));
}

pub fn log_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("WINFORGE_LOG_DIR")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    let exe = env::current_exe().ok()?;
    let removable = shared::paths::is_removable_drive(&exe);
    return log_dir_for(
        &exe,
        is_winpe(),
        removable,
        &shared::paths::program_data_dir(),
    );
}

fn component(target: &str) -> String {
    let crate_name = config().crate_name;
    let own_module = target == crate_name
        || target
            .strip_prefix(crate_name)
            .is_some_and(|rest| rest.starts_with("::"));
    if !own_module {
        return target.to_owned();
    }
    return match TAG.try_with(|cell| cell.borrow().clone()).unwrap_or(None) {
        Some(tag) => format!("tweak:{tag}"),
        None => String::from(crate_name),
    };
}

struct LogState {
    file: Option<File>,
    path: Option<PathBuf>,
    ring: VecDeque<String>,
}

struct Logger {
    state: Mutex<LogState>,
}

static LOGGER: Logger = Logger {
    state: Mutex::new(LogState {
        file: None,
        path: None,
        ring: VecDeque::new(),
    }),
};

impl Logger {
    fn lock(&self) -> MutexGuard<'_, LogState> {
        return self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        return metadata.level() <= log::max_level();
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format_line(
            record.level(),
            &component(record.target()),
            &redact(&record.args().to_string()),
        );
        let mut state = self.lock();
        let failure = match state.file.as_mut() {
            Some(file) => file.write_all(format!("{line}\n").as_bytes()).err(),
            None => None,
        };
        if failure.is_some() {
            state.file = None;
        }
        state.ring.push_back(line);
        if state.ring.len() > LOG_RING_LINES {
            state.ring.pop_front();
        }
        drop(state);
        if let Some(err) = failure {
            eprintln!("{}: Couldn't write the log: {err}.", crate_name());
        }
    }

    fn flush(&self) {
        if let Some(file) = self.lock().file.as_mut()
            && let Err(err) = file.flush()
        {
            eprintln!("{}: Couldn't flush the log: {err}.", crate_name());
        }
    }
}

pub fn log_file_path() -> Option<PathBuf> {
    return LOGGER.lock().path.clone();
}

fn fallback_path() -> PathBuf {
    return crate::journal::user_path()
        .with_file_name("logs")
        .join(LOG_FILE_NAME);
}

fn use_log(path: PathBuf, file: File) {
    let mut state = LOGGER.lock();
    state.file = Some(file);
    state.path = Some(path);
}

pub fn log_panics() {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let thread = thread::current();
        log::error!(
            target: "panic",
            "thread '{}' {info}",
            thread.name().unwrap_or("unnamed")
        );
        previous(info);
    }));
}

fn open_log(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::metadata(path).is_ok_and(|meta| meta.len() >= LOG_MAX_BYTES) {
        fs::rename(path, path.with_extension("log.old"))?;
    }
    return OpenOptions::new().create(true).append(true).open(path);
}

pub fn init_log(logger_config: LoggerConfig, verbose: bool) {
    let _ = CONFIG.set(logger_config);
    let debug = verbose
        || env::var("WINFORGE_LOG_LEVEL")
            .is_ok_and(|value| value.trim().eq_ignore_ascii_case("debug"));
    log::set_max_level(if debug {
        LevelFilter::Debug
    } else {
        LevelFilter::Info
    });
    if log::set_logger(&LOGGER).is_err() {
        return;
    }
    let Some(path) = log_dir().map(|dir| dir.join(LOG_FILE_NAME)) else {
        eprintln!("{}: Can't find the log folder.", crate_name());
        return;
    };
    let err = match open_log(&path) {
        Ok(file) => return use_log(path, file),
        Err(err) => err,
    };
    let fallback = fallback_path();
    match open_log(&fallback) {
        Ok(file) => {
            use_log(fallback, file);
            log::info!(target: "main", "logging here because {} can't be written: {err}", path.display());
        }
        Err(second) => eprintln!(
            "{}: Couldn't write the log {}: {err}. Couldn't write {} either: {second}.",
            crate_name(),
            path.display(),
            fallback.display()
        ),
    }
}

pub fn log_from_script(level: &str, component: &str, text: &str) -> ExitCode {
    let Ok(level) = level.parse::<Level>() else {
        eprintln!("{}: Unknown log level '{level}'.", crate_name());
        return ExitCode::from(2);
    };
    log::log!(target: component, level, "{text}");
    return ExitCode::SUCCESS;
}

pub fn log_tail(max: usize) -> Vec<String> {
    let state = LOGGER.lock();
    let start = state.ring.len().saturating_sub(max);
    return state.ring.iter().skip(start).cloned().collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_config() -> LoggerConfig {
        return LoggerConfig {
            crate_name: env!("CARGO_CRATE_NAME"),
            pkg_name: env!("CARGO_PKG_NAME"),
        };
    }

    fn unique_suffix() -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |value| value.as_nanos());
        return format!("{}-{nanos}", std::process::id());
    }

    #[test]
    fn stick_layout_logs_next_to_the_exe() {
        let exe = Path::new(r"E:\ventoy\winforge\winforge.exe");
        let dir = log_dir_for(exe, false, false, Path::new(r"C:\ProgramData")).unwrap();
        assert_eq!(dir, PathBuf::from(r"E:\ventoy\winforge\logs"));
    }

    #[test]
    fn installed_system_logs_under_program_data() {
        let exe = Path::new(r"C:\Users\Alice\Desktop\winforge.exe");
        let dir = log_dir_for(exe, false, false, Path::new(r"C:\ProgramData")).unwrap();
        assert_eq!(dir, PathBuf::from(r"C:\ProgramData\winforge\logs"));
    }

    #[test]
    fn removable_and_winpe_log_next_to_the_exe() {
        let exe = Path::new(r"F:\tools\winforge.exe");
        let program_data = Path::new(r"C:\ProgramData");
        assert_eq!(
            log_dir_for(exe, false, true, program_data).unwrap(),
            PathBuf::from(r"F:\tools\logs")
        );
        assert_eq!(
            log_dir_for(exe, true, false, program_data).unwrap(),
            PathBuf::from(r"F:\tools\logs")
        );
    }

    #[test]
    fn log_lines_carry_the_thread_tag() {
        init_log(test_config(), false);
        let marker = format!("tag-{}", unique_suffix());
        let inner = format!("inner {marker}");
        let outer = format!("outer {marker}");
        {
            let _tag = tag(&marker);
            log::info!("{inner}");
        }
        log::info!("{outer}");
        let lines = log_tail(500);
        let tagged = lines
            .iter()
            .find(|line| line.ends_with(&inner))
            .expect("tagged line missing");
        assert!(
            tagged.contains(&format!("tweak:{marker}: {inner}")),
            "{tagged}"
        );
        let plain = lines
            .iter()
            .find(|line| line.ends_with(&outer))
            .expect("untagged line missing");
        assert!(
            plain.contains(&format!("{}: {outer}", env!("CARGO_CRATE_NAME"))),
            "{plain}"
        );
        assert!(!plain.contains(&format!("tweak:{marker}")), "{plain}");
    }

    #[test]
    fn oversized_log_moves_to_old_on_open() {
        let dir = env::temp_dir().join(format!("winforge-log-test-{}", unique_suffix()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("winforge.log");
        let big = vec![b'x'; (LOG_MAX_BYTES as usize) + 1];
        fs::write(&path, &big).unwrap();
        drop(open_log(&path).unwrap());
        assert_eq!(fs::read(dir.join("winforge.log.old")).unwrap(), big);
        assert_eq!(fs::read(&path).unwrap(), b"");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn formatted_lines_have_timestamp_level_and_component() {
        let line = format_line(Level::Warn, "deploy", "hello");
        assert!(line.ends_with(" WARN  deploy: hello"), "{line}");
        assert_eq!(line.as_bytes().get(4), Some(&b'-'));
        assert!(line.contains('T') && line.ends_with("hello"));
        let info = format_line(Level::Info, "tweak:abc", "ok");
        assert!(info.ends_with(" INFO  tweak:abc: ok"), "{info}");
    }

    #[test]
    fn registered_secrets_are_redacted_from_log_lines() {
        init_log(test_config(), false);
        let secret = format!("sec-{}", unique_suffix());
        let marker = format!("marker-{}", unique_suffix());
        register_secret(&secret);
        log::info!("{marker} {secret}");
        let lines = log_tail(500);
        let line = lines
            .iter()
            .find(|line| line.contains(&marker))
            .expect("logged line missing");
        assert!(!line.contains(&secret), "{line}");
        assert!(line.contains("<redacted>"), "{line}");
    }
}

use log::Level;

use crate::deploy::backend::DeployBackend;
use crate::deploy::carry::CarryCommand;
use crate::deploy::driver::LOG_RELATIVE;
use crate::deploy::preserve::{carry_failure_message, log_carry_output};
use crate::offline::{self, CommandSpec, VolumeLetters};

pub(super) struct RunLog {
    path: String,
    lines: Vec<String>,
    written: usize,
    target_ready: bool,
    warned_write: bool,
}

impl RunLog {
    pub(super) fn new(path: String) -> RunLog {
        return RunLog {
            path,
            lines: Vec::new(),
            written: 0,
            target_ready: false,
            warned_write: false,
        };
    }

    pub(super) fn rebase(&mut self, apply_root: String) {
        let new_path = format!("{apply_root}{LOG_RELATIVE}");
        if new_path != self.path {
            self.path = new_path;
            self.written = 0;
        }
        return;
    }

    fn record(&mut self, level: Level, line: impl Into<String>) {
        let raw = line.into();
        if level == Level::Debug && log::max_level() < Level::Debug {
            return;
        }
        log::log!(target: "deploy", level, "{raw}");
        self.lines
            .push(crate::sys::format_line(level, "deploy", &crate::sys::redact(&raw)));
        return;
    }

    pub(super) fn info(&mut self, line: impl Into<String>) {
        self.record(Level::Info, line);
        return;
    }

    pub(super) fn warn(&mut self, line: impl Into<String>) {
        self.record(Level::Warn, line);
        return;
    }

    pub(super) fn error(&mut self, line: impl Into<String>) {
        self.record(Level::Error, line);
        return;
    }

    pub(super) fn debug(&mut self, line: impl Into<String>) {
        self.record(Level::Debug, line);
        return;
    }

    pub(super) fn command(&mut self, spec: &CommandSpec) {
        self.command_text(&spec.render());
        return;
    }

    pub(super) fn command_text(&mut self, text: &str) {
        self.info(format!("  run: {text}"));
        return;
    }

    pub(super) fn render(&self) -> String {
        return format!("{}\r\n", self.lines.join("\r\n"));
    }

    pub(super) fn enable_target(&mut self) {
        self.target_ready = true;
        return;
    }

    pub(super) fn flush(&mut self, backend: &mut dyn DeployBackend) {
        if !self.target_ready || self.written >= self.lines.len() {
            return;
        }
        let data = format!("{}\r\n", self.lines[self.written..].join("\r\n"));
        match backend.append_file(&self.path, data.as_bytes()) {
            Ok(()) => self.written = self.lines.len(),
            Err(err) if !self.warned_write => {
                self.warned_write = true;
                log::warn!(
                    target: "deploy",
                    "Can't write the install log at {}: {err}.",
                    self.path
                );
            }
            Err(_) => {}
        }
        return;
    }

    pub(super) fn path(&self) -> String {
        return self.path.clone();
    }
}

pub(super) struct Run<'a> {
    pub(super) backend: &'a mut dyn DeployBackend,
    pub(super) log: RunLog,
    release_letters: Vec<char>,
    failure_cleanup: Vec<CarryCommand>,
}

impl<'a> Run<'a> {
    pub(super) fn new(backend: &'a mut dyn DeployBackend, log: RunLog) -> Run<'a> {
        return Run {
            backend,
            log,
            release_letters: Vec::new(),
            failure_cleanup: Vec::new(),
        };
    }

    pub(super) fn set_release_letters(&mut self, letters: Vec<char>) {
        self.release_letters = letters;
        return;
    }

    pub(super) fn release_volume_letters(&mut self, letters: &VolumeLetters) {
        let mut ordered = vec![letters.esp, letters.windows];
        if let Some(data) = letters.data {
            ordered.push(data);
        }
        ordered.push(letters.recovery);
        self.release_letters = ordered;
        return;
    }

    pub(super) fn set_failure_cleanup(&mut self, commands: Vec<CarryCommand>) {
        self.failure_cleanup = commands;
        return;
    }

    pub(super) fn clear_failure_cleanup(&mut self) {
        self.failure_cleanup.clear();
        return;
    }

    pub(super) fn progress(&mut self, index: usize, total: usize, label: &str) {
        let line = format!("[{index}/{total}] {label}");
        self.backend.progress(&line);
        self.log.info(line);
        return;
    }

    pub(super) fn note(&mut self, label: &str) {
        self.backend.progress(label);
        self.log.info(label);
        return;
    }

    fn run_failure_cleanup(&mut self) -> Option<String> {
        let commands = std::mem::take(&mut self.failure_cleanup);
        let mut errors: Vec<String> = Vec::new();
        for command in commands {
            self.log.info(format!("  Cleanup command: {}", command.render()));
            match self.backend.run_carry_command(&command) {
                Ok(result) => {
                    log_carry_output(&mut self.log, &result.output);
                    if result.code != 0 {
                        errors.push(carry_failure_message(
                            &format!(
                                "{} failed with exit code {}.",
                                command.render(),
                                result.code
                            ),
                            &result.output,
                        ));
                    }
                }
                Err(err) => errors.push(format!("{} failed: {err}.", command.render())),
            }
        }
        if errors.is_empty() {
            return None;
        }
        return Some(errors.join("; "));
    }

    pub(super) fn fail(&mut self, context: &str, err: String) -> String {
        let text = crate::sys::redact(&format!("{context}: {err}"));
        self.log.error(format!("Failed: {text}"));
        let cleanup_error = self.run_failure_cleanup();
        self.log.flush(self.backend);
        self.release_letters_best_effort();
        let mut result = text;
        if let Some(err) = cleanup_error {
            result.push_str(&format!("; cleanup also failed: {err}"));
        }
        return result;
    }

    pub(super) fn release_letters_best_effort(&mut self) {
        if self.release_letters.is_empty() {
            return;
        }
        let script = offline::release_letters_for(&self.release_letters);
        if !script.trim().is_empty()
            && let Err(err) = self.backend.run_diskpart_script(&script)
        {
            log::warn!(target: "deploy", "Couldn't release the drive letters: {err}.");
        }
        return;
    }
}

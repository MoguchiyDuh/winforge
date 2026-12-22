use log::Level;

use crate::deploy::backend::DeployBackend;
use crate::deploy::carry::CarryCommand;
use crate::deploy::driver::LOG_RELATIVE;
use crate::deploy::preserve::run_carry_command_logged;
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

    pub(super) fn rebase(&mut self, apply_root: &str) {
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
        self.lines.push(crate::sys::format_line(
            level,
            "deploy",
            &crate::sys::redact(&raw),
        ));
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
    undo: Option<Undo>,
}

pub(super) struct Undo {
    pub(super) root: String,
    pub(super) old_root: String,
    pub(super) resume: Option<CarryCommand>,
}

impl<'a> Run<'a> {
    pub(super) fn new(backend: &'a mut dyn DeployBackend, log: RunLog) -> Run<'a> {
        return Run {
            backend,
            log,
            release_letters: Vec::new(),
            undo: None,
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

    pub(super) fn set_undo(&mut self, undo: Undo) {
        self.undo = Some(undo);
        return;
    }

    pub(super) fn clear_undo(&mut self) {
        self.undo = None;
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

    fn put_old_install_back(&mut self) -> Option<Result<(), String>> {
        let undo = self.undo.take()?;
        self.log.info("  Putting the old Windows back");
        let restored = self.backend.unstash_old_install(&undo.root, &undo.old_root);
        let resumed = match &undo.resume {
            Some(command) => run_carry_command_logged(self.backend, command, &mut self.log),
            None => Ok(()),
        };
        return Some(restored.and(resumed));
    }

    pub(super) fn fail(&mut self, context: &str, err: &str) -> String {
        let text = crate::sys::redact(&format!("{context}: {err}"));
        self.log.error(format!("Failed: {text}"));
        let undone = self.put_old_install_back();
        self.log.flush(self.backend);
        self.release_letters_best_effort();
        return match undone {
            Some(Ok(())) => {
                format!("{text} Your old Windows was put back and should start as before.")
            }
            Some(Err(err)) => format!("{text} Putting the old Windows back failed too: {err}"),
            None => text,
        };
    }

    pub(super) fn release_letters_best_effort(&mut self) {
        for script in offline::release_letter_scripts(&self.release_letters) {
            if let Err(err) = self.backend.run_diskpart_script(&script) {
                log::debug!(target: "deploy", "Couldn't release a drive letter: {err}.");
            }
        }
        return;
    }
}

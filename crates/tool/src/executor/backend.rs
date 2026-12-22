use crate::action::{self, Outcome};
use crate::executor::{Mode, PostLine, Target};
use crate::journal::{self, State};
use crate::schema::Action;
use crate::sys;

#[derive(Clone, Debug)]
pub struct ResetItem {
    pub action: Action,
    pub state: Option<State>,
}

pub trait Backend: Send + Sync + 'static {
    fn capture(&self, action: &Action) -> Result<Option<State>, String>;

    fn ensure_target(&self, action: &Action) -> Result<Option<Vec<String>>, String>;

    fn apply(&self, action: &Action) -> Outcome;

    fn reset(&self, action: &Action) -> Outcome;

    fn restore(&self, action: &Action, state: &State) -> Option<Outcome>;

    fn sweep_created(&self, paths: &[String]) -> Vec<String>;

    fn cleanup_worker_leftovers(&self) -> Vec<String> {
        return Vec::new();
    }

    fn restart_notes(&self, _mode: Mode, _tweaks: &[&str]) -> Vec<PostLine> {
        return Vec::new();
    }

    fn capture_batch(&self, actions: &[Action]) -> Vec<Result<Option<State>, String>> {
        return actions.iter().map(|action| self.capture(action)).collect();
    }

    fn apply_batch(&self, actions: &[Action]) -> Vec<Outcome> {
        return actions.iter().map(|action| self.apply(action)).collect();
    }

    fn reset_batch(&self, items: &[ResetItem]) -> Vec<(Outcome, bool)> {
        return items
            .iter()
            .map(|item| match &item.state {
                Some(state) => match self.restore(&item.action, state) {
                    Some(outcome) => (outcome, true),
                    None => (self.reset(&item.action), false),
                },
                None => (self.reset(&item.action), false),
            })
            .collect();
    }
}

pub struct Real;

impl Backend for Real {
    fn capture(&self, action: &Action) -> Result<Option<State>, String> {
        return journal::capture_action(action);
    }

    fn ensure_target(&self, action: &Action) -> Result<Option<Vec<String>>, String> {
        return journal::ensure_target(action);
    }

    fn apply(&self, action: &Action) -> Outcome {
        return action::apply(action);
    }

    fn reset(&self, action: &Action) -> Outcome {
        return action::reset(action);
    }

    fn restore(&self, action: &Action, state: &State) -> Option<Outcome> {
        return journal::restore_action(action, state);
    }

    fn sweep_created(&self, paths: &[String]) -> Vec<String> {
        return journal::sweep_created(paths);
    }

    fn cleanup_worker_leftovers(&self) -> Vec<String> {
        return sys::cleanup_appx_workers();
    }

    fn restart_notes(&self, mode: Mode, tweaks: &[&str]) -> Vec<PostLine> {
        if mode != Mode::Reset
            || !tweaks.contains(&"defender-mppreference")
            || !std::path::Path::new(r"C:\ProgramData\winforge\prefs-restore.ps1").exists()
        {
            return Vec::new();
        }
        let text =
            String::from("winforge: restart Windows to finish restoring Defender preferences.");
        log::warn!(target: "executor", "{text}");
        return vec![PostLine { text, warn: true }];
    }

    fn capture_batch(&self, actions: &[Action]) -> Vec<Result<Option<State>, String>> {
        if !actions.is_empty()
            && actions
                .iter()
                .all(|action| matches!(action, Action::Task(_)))
        {
            let refs: Vec<&crate::schema::TaskAction> = actions
                .iter()
                .filter_map(|action| match action {
                    Action::Task(act) => Some(act),
                    _ => None,
                })
                .collect();
            return action::task::capture_batch(&refs)
                .into_iter()
                .map(|result| result.map(|state| Some(State::Task(state))))
                .collect();
        }
        return actions.iter().map(|action| self.capture(action)).collect();
    }

    fn apply_batch(&self, actions: &[Action]) -> Vec<Outcome> {
        if actions.is_empty() {
            return Vec::new();
        }
        if actions
            .iter()
            .all(|action| matches!(action, Action::Appx(_)))
        {
            let refs: Vec<&crate::schema::AppxAction> = actions
                .iter()
                .filter_map(|action| match action {
                    Action::Appx(act) => Some(act),
                    _ => None,
                })
                .collect();
            return action::appx::apply_batch(&refs);
        }
        if actions
            .iter()
            .all(|action| matches!(action, Action::Task(_)))
        {
            let refs: Vec<&crate::schema::TaskAction> = actions
                .iter()
                .filter_map(|action| match action {
                    Action::Task(act) => Some(act),
                    _ => None,
                })
                .collect();
            return action::task::apply_batch(&refs);
        }
        return actions.iter().map(|action| self.apply(action)).collect();
    }

    fn reset_batch(&self, items: &[ResetItem]) -> Vec<(Outcome, bool)> {
        if !items.is_empty()
            && items
                .iter()
                .all(|item| matches!(item.action, Action::Task(_)))
        {
            let mut task_items = Vec::with_capacity(items.len());
            for item in items {
                let Action::Task(act) = &item.action else {
                    continue;
                };
                let recorded = match &item.state {
                    Some(State::Task(record)) => Some(record),
                    _ => None,
                };
                task_items.push(action::task::TaskReset {
                    action: act,
                    recorded,
                });
            }
            return action::task::reset_batch(&task_items);
        }
        return items
            .iter()
            .map(|item| match &item.state {
                Some(state) => match self.restore(&item.action, state) {
                    Some(outcome) => (outcome, true),
                    None => (self.reset(&item.action), false),
                },
                None => (self.reset(&item.action), false),
            })
            .collect();
    }
}

pub trait Post: Send + Sync + 'static {
    fn run(&self, mode: Mode, targets: &[Target]) -> Vec<PostLine>;
}

pub struct NoPost;

impl Post for NoPost {
    fn run(&self, _mode: Mode, _targets: &[Target]) -> Vec<PostLine> {
        return Vec::new();
    }
}

pub struct Refresh;

impl Post for Refresh {
    fn run(&self, _mode: Mode, _targets: &[Target]) -> Vec<PostLine> {
        let Some(script) = crate::catalog::script("refresh.ps1") else {
            return Vec::new();
        };
        let mut lines = vec![PostLine {
            text: String::from("running refresh..."),
            warn: false,
        }];
        match sys::run_script(script, sys::TIMEOUT_SCRIPT) {
            Ok(out) if out.status.success() => {
                log::info!(target: "refresh", "refresh.ps1 done");
            }
            Ok(out) => {
                let code = out.status.code().unwrap_or(-1);
                log::error!(target: "refresh", "refresh.ps1 exit {code}");
                lines.push(PostLine {
                    text: format!("winforge: refresh exited {code}"),
                    warn: true,
                });
            }
            Err(message) => {
                log::error!(target: "refresh", "refresh.ps1 failed: {message}");
                lines.push(PostLine {
                    text: format!("winforge: refresh failed: {message}"),
                    warn: true,
                });
            }
        }
        return lines;
    }
}

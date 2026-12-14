use crate::action::{self, Status};
use crate::executor::{self, Target};
use crate::schema::{Pack, Tweak};
use crate::status::{self, ActionEval};
use crate::sys;

pub use crate::executor::Report;

pub fn apply_tweaks(pack: &Pack, ids: &[String]) -> Report {
    return run_targets(pack, ids, executor::Mode::Apply);
}

pub fn reset_tweaks(pack: &Pack, ids: &[String]) -> Report {
    return run_targets(pack, ids, executor::Mode::Reset);
}

fn run_targets(pack: &Pack, ids: &[String], mode: executor::Mode) -> Report {
    let targets: Vec<Target> = pack
        .tweak
        .iter()
        .enumerate()
        .filter(|(_, tweak)| ids.iter().any(|id| id == &tweak.id))
        .map(|(index, _)| Target { pack: 0, tweak: index })
        .collect();
    if targets.is_empty() {
        return Report::default();
    }
    let packs = vec![pack.clone()];
    return match executor::run(&packs, &targets, mode, executor::Options::default()) {
        Ok(run) => run.summary.report(),
        Err(message) => {
            sys::log(&format!("executor unavailable: {message}"));
            Report {
                done: 0,
                skipped: 0,
                failed: 1,
                failures: vec![message],
            }
        }
    };
}

pub fn single_status(pack: &Pack, tweak_index: usize) -> Status {
    return tweak_status(&pack.tweak[tweak_index]);
}

fn tweak_status(tweak: &Tweak) -> Status {
    let oneway = tweak.oneway();
    let evals: Vec<ActionEval> = tweak
        .action
        .iter()
        .map(|action| ActionEval {
            status: action::status(action, oneway),
            value: String::new(),
        })
        .collect();
    return status::roll_up(&evals);
}

pub struct Summary {
    pub applied: usize,
    pub total: usize,
    pub counts: [usize; 5],
}

pub fn summarize(statuses: &[Status]) -> Summary {
    let mut counts = [0usize; 5];
    for status in statuses {
        let index = match status {
            Status::Applied | Status::Neutral => 0,
            Status::Default => 1,
            Status::Mixed => 2,
            Status::Unknown => 3,
            Status::Absent => 4,
        };
        counts[index] += 1;
    }
    return Summary {
        applied: counts[0],
        total: statuses.len(),
        counts,
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{
        Action, PackMeta, Preset, RegistryAction, RegType, RegistryValue, Value,
    };

    fn pack(actions: Vec<Action>) -> Pack {
        return Pack {
            meta: PackMeta {
                id: String::from("p"),
                title: String::from("p"),
                description: String::from("p"),
            },
            tweak: vec![Tweak {
                id: String::from("t"),
                name: String::from("t"),
                group: String::from("g"),
                desc: String::from("d"),
                needs: None,
                preset: Preset::Std,
                os: None,
                build: None,
                oneway: None,
                danger: None,
                conflicts: Vec::new(),
                action: actions,
            }],
        };
    }

    fn registry(name: &str) -> Action {
        return Action::Registry(RegistryAction {
            os: None,
            build: None,
            path: String::from(r"HKCU\Software\winforge-test\engine"),
            name: name.to_owned(),
            regtype: RegType::Dword,
            apply: Value::Val(RegistryValue::U32(1)),
            reset: Some(Value::Val(RegistryValue::U32(0))),
        });
    }

    #[test]
    fn single_status_rolls_up_actions() {
        let pack = pack(vec![registry("A"), registry("B")]);
        let status = single_status(&pack, 0);
        assert!(matches!(
            status,
            Status::Default | Status::Mixed | Status::Unknown
        ));
    }

    #[test]
    fn summarize_counts_every_status() {
        let summary = summarize(&[
            Status::Applied,
            Status::Neutral,
            Status::Default,
            Status::Mixed,
            Status::Unknown,
            Status::Absent,
        ]);
        assert_eq!(summary.total, 6);
        assert_eq!(summary.applied, 2);
        assert_eq!(summary.counts, [2, 1, 1, 1, 1]);
    }

    #[test]
    fn empty_selection_runs_nothing() {
        let pack = pack(vec![registry("A")]);
        let report = apply_tweaks(&pack, &[String::from("missing")]);
        assert!(report.ok());
        assert_eq!(report.done, 0);
    }
}

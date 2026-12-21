use crate::action::{self, Status};
use crate::schema::{Pack, Tweak};
use crate::status::{self, ActionEval};

pub use crate::executor::Report;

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
                stage: None,
                os: None,
                build: None,
                oneway: None,
                danger: None,
                conflicts: Vec::new(),
                action: actions,
                offline: Vec::new(),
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
            elevation: None,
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

}

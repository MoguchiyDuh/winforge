pub mod appx;
pub mod command;
pub mod file;
pub mod registry;
pub mod service;
pub mod task;

use crate::schema::Action;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Applied,
    Default,
    Mixed,
    Unknown,
    Absent,
    Neutral,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Skipped,
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Apply,
    Reset,
}

pub fn status(action: &Action, oneway: bool) -> Status {
    return current(action, oneway).0;
}

pub fn current(action: &Action, oneway: bool) -> (Status, String) {
    return match action {
        Action::Registry(act) => registry::current(act, oneway),
        Action::Service(act) => service::current(act, oneway),
        Action::Task(act) => task::current(act, oneway),
        Action::Appx(act) => appx::current(act),
        Action::File(act) => file::current(act),
        Action::Command(act) => command::current(act),
    };
}

pub fn apply(action: &Action) -> Outcome {
    return match action {
        Action::Registry(act) => registry::apply(act),
        Action::Service(act) => service::apply(act),
        Action::Task(act) => task::apply(act),
        Action::Appx(act) => appx::apply(act),
        Action::File(act) => file::apply(act),
        Action::Command(act) => command::apply(act),
    };
}

pub fn reset(action: &Action) -> Outcome {
    return match action {
        Action::Registry(act) => registry::reset(act),
        Action::Service(act) => service::reset(act),
        Action::Task(act) => task::reset(act),
        Action::File(act) => file::reset(act),
        Action::Command(act) => command::reset(act),
        Action::Appx(_) => Outcome::Skipped,
    };
}

pub fn describe(action: &Action) -> String {
    return match action {
        Action::Registry(act) => format!("registry {}\\{}", act.path, act.name),
        Action::Service(act) => format!("service {}", act.name),
        Action::Task(act) => format!("task {}{}", act.path, act.name),
        Action::Appx(act) => format!("appx {}", act.pattern),
        Action::File(act) => format!("file {} -> {}", act.from, act.to),
        Action::Command(act) => format!("command '{}'", first_line(&act.apply)),
    };
}

fn first_line(text: &str) -> &str {
    let line = text.lines().next().unwrap_or("");
    let end = line.char_indices().nth(60).map_or(line.len(), |(i, _)| i);
    return &line[..end];
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('r') => out.push('\r'),
                Some('n') => out.push('\n'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    return out;
}

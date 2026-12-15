use crate::action::Status;
use crate::schema::{Build, Os, Pack, Tweak};
use crate::status::TweakEval;
use crate::tui::model;
use crate::tui::theme;

pub struct About<'a> {
    pub pack: &'a Pack,
    pub tweak: &'a Tweak,
    pub eval: Option<&'a TweakEval>,
    pub os: Option<Os>,
    pub build: Option<Build>,
}

impl<'a> About<'a> {
    pub fn meta_line(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        parts.push(theme::preset_tag(self.tweak.preset).0.to_string());
        if let Some(needs) = self.tweak.needs {
            parts.push(theme::needs_label(needs).to_string());
        }
        if let Some(reason) = model::gate_reason(self.tweak, self.os, self.build) {
            parts.push(reason.trim_start_matches("n/a: ").to_string());
        }
        if self.tweak.oneway() {
            parts.push(String::from("one-way"));
        }
        if model::danger(self.tweak, &self.pack.meta.id) {
            parts.push(String::from("risky"));
        }
        return parts.join(" · ");
    }

    pub fn desc_lines(&self, width: usize) -> Vec<String> {
        return wrap(&self.tweak.desc, width);
    }

    pub fn action_lines(&self, width: usize) -> Vec<String> {
        let mut lines = Vec::with_capacity(self.tweak.action.len());
        for (index, action) in self.tweak.action.iter().enumerate() {
            let status = self
                .eval
                .and_then(|eval| eval.actions.get(index))
                .map(|eval| eval.status);
            let current = self
                .eval
                .and_then(|eval| eval.actions.get(index))
                .map(|eval| eval.value.as_str())
                .unwrap_or("");
            lines.push(action_line(action, status, current, width));
        }
        return lines;
    }

    pub fn lines(&self, width: usize) -> Vec<String> {
        let mut lines = Vec::new();
        lines.push(model::elide(&self.tweak.name, width));
        lines.push(model::elide(&self.meta_line(), width));
        lines.extend(self.desc_lines(width));
        if !self.tweak.action.is_empty() {
            lines.push(String::new());
        }
        lines.extend(self.action_lines(width));
        return lines;
    }
}

pub fn action_line(
    action: &crate::schema::Action,
    status: Option<Status>,
    current: &str,
    width: usize,
) -> String {
    let (glyph, _) = match status {
        Some(status) => theme::status_glyph(status),
        None => theme::checking(),
    };
    let target = model::short_target(action);
    let apply = if status == Some(Status::Neutral) {
        String::from("same as default")
    } else {
        model::payload_text(action)
    };
    let target_width = (width / 3).clamp(6, 20);
    let current = if current.is_empty() {
        String::from("?")
    } else {
        current.to_string()
    };
    let head = format!("{glyph} {}", model::elide(&target, target_width));
    let tail = format!("  {current} {} {apply}", theme::g().arrow);
    if head.chars().count() + tail.chars().count() > width {
        let room = width.saturating_sub(head.chars().count() + 2);
        return format!("{head}  {}", model::elide(&format!("{current} {} {apply}", theme::g().arrow), room));
    }
    return format!("{head}{tail}");
}

pub fn wrap(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if line.is_empty() {
            if word.chars().count() > width {
                lines.extend(hard_split(word, width));
                continue;
            }
            line.push_str(word);
            continue;
        }
        if line.chars().count() + 1 + word.chars().count() <= width {
            line.push(' ');
            line.push_str(word);
            continue;
        }
        lines.push(std::mem::take(&mut line));
        if word.chars().count() > width {
            lines.extend(hard_split(word, width));
            continue;
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    return lines;
}

fn hard_split(word: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    let chars: Vec<char> = word.chars().collect();
    for chunk in chars.chunks(width) {
        out.push(chunk.iter().collect());
    }
    return out;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::Pack;
    use crate::status::{ActionEval, TweakEval};

    const PACK: &str = r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

[[tweak]]
id = "telemetry"
name = "Telemetry policy"
group = "Diagnostic data"
desc = "Sets the diagnostic data policy to zero and stops the telemetry pipeline from uploading anything at all to Microsoft."
needs = "reboot"
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Policies\Microsoft\Windows\DataCollection'
name = "AllowTelemetry"
regtype = "dword"
apply = 0
reset = 1

[[tweak.action]]
type = "service"
name = "DiagTrack"
apply = "disabled"
reset = "auto"
"#;

    fn pack() -> Pack {
        return toml::from_str::<Pack>(PACK).expect("pack parses");
    }

    fn eval() -> TweakEval {
        return TweakEval {
            status: Status::Mixed,
            actions: vec![
                ActionEval {
                    status: Status::Applied,
                    value: String::from("0 (0x0)"),
                },
                ActionEval {
                    status: Status::Default,
                    value: String::from("auto"),
                },
            ],
        };
    }

    #[test]
    fn meta_line_is_compact() {
        let pack = pack();
        let about = About {
            pack: &pack,
            tweak: &pack.tweak[0],
            eval: None,
            os: Some(Os::Win11),
            build: None,
        };
        assert_eq!(about.meta_line(), "min · reboot");
    }

    #[test]
    fn meta_line_marks_oneway_and_danger() {
        let text = r#"
meta = { id = "security", title = "Security", description = "security" }

[[tweak]]
id = "vbs"
name = "VBS"
group = "g"
desc = "d"
preset = "manual"
oneway = true
danger = true

[[tweak.action]]
type = "command"
apply = "bcdedit /set hypervisorlaunchtype off"
check = "exit 1"
"#;
        let pack = toml::from_str::<Pack>(text).unwrap();
        let about = About {
            pack: &pack,
            tweak: &pack.tweak[0],
            eval: None,
            os: Some(Os::Win11),
            build: None,
        };
        assert_eq!(about.meta_line(), "manual · one-way · risky");
    }

    #[test]
    fn desc_is_fully_wrapped() {
        let pack = pack();
        let about = About {
            pack: &pack,
            tweak: &pack.tweak[0],
            eval: None,
            os: Some(Os::Win11),
            build: None,
        };
        let lines = about.desc_lines(24);
        assert!(lines.len() > 2);
        for line in &lines {
            assert!(line.chars().count() <= 24, "{line}");
        }
        let rebuilt: String = lines.join(" ");
        let expected: Vec<&str> = pack.tweak[0].desc.split_whitespace().collect();
        assert_eq!(rebuilt, expected.join(" "));
    }

    #[test]
    fn wrap_handles_long_words_and_spaces() {
        assert_eq!(wrap("a b c", 3), vec!["a b", "c"]);
        assert_eq!(wrap("abcdefgh", 3), vec!["abc", "def", "gh"]);
        assert_eq!(wrap("", 5), Vec::<String>::new());
        assert_eq!(wrap("x", 0), Vec::<String>::new());
    }

    #[test]
    fn action_lines_show_current_then_apply() {
        let pack = pack();
        let eval = eval();
        let about = About {
            pack: &pack,
            tweak: &pack.tweak[0],
            eval: Some(&eval),
            os: Some(Os::Win11),
            build: None,
        };
        let lines = about.action_lines(60);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with(&format!("{} AllowTelemetry", theme::UNICODE.applied)));
        assert!(lines[0].contains("0 (0x0) → 0 (0x0)"));
        assert!(lines[1].starts_with(&format!("{} DiagTrack", theme::UNICODE.default)));
        assert!(lines[1].contains("auto → disabled"));
    }

    #[test]
    fn action_lines_mark_neutral_actions_as_same_as_default() {
        let pack = pack();
        let eval = TweakEval {
            status: Status::Default,
            actions: vec![
                ActionEval {
                    status: Status::Neutral,
                    value: String::from("0 (0x0)"),
                },
                ActionEval {
                    status: Status::Default,
                    value: String::from("auto"),
                },
            ],
        };
        let about = About {
            pack: &pack,
            tweak: &pack.tweak[0],
            eval: Some(&eval),
            os: Some(Os::Win11),
            build: None,
        };
        let lines = about.action_lines(60);
        assert!(lines[0].contains("0 (0x0) → same as default"), "{}", lines[0]);
    }

    #[test]
    fn action_lines_without_evaluation_show_the_checking_glyph() {
        let pack = pack();
        let about = About {
            pack: &pack,
            tweak: &pack.tweak[0],
            eval: None,
            os: Some(Os::Win11),
            build: None,
        };
        let lines = about.action_lines(60);
        assert!(lines[0].starts_with(&format!("{} ", theme::UNICODE.checking)));
        assert!(lines[0].contains("? → 0 (0x0)"));
    }

    #[test]
    fn action_lines_truncate_long_targets() {
        let pack = pack();
        let lines = About {
            pack: &pack,
            tweak: &pack.tweak[0],
            eval: None,
            os: Some(Os::Win11),
            build: None,
        }
        .action_lines(18);
        for line in &lines {
            assert!(line.chars().count() <= 18, "{line}");
        }
    }

    #[test]
    fn about_lines_put_the_name_first_and_the_meta_second() {
        let pack = pack();
        let lines = About {
            pack: &pack,
            tweak: &pack.tweak[0],
            eval: None,
            os: Some(Os::Win11),
            build: None,
        }
        .lines(30);
        assert_eq!(lines[0], "Telemetry policy");
        assert_eq!(lines[1], "min · reboot");
        assert!(lines.iter().any(|line| line.contains("Allow")));
    }

}

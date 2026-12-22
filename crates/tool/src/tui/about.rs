use ratatui::style::Style;

use crate::action::Status;
use crate::schema::{Action, Build, Os, Pack, Tweak};
use crate::status::TweakEval;
use crate::tui::model;
use crate::tui::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Title,
    Muted,
    Text,
}

impl Role {
    pub fn style(self) -> Style {
        return match self {
            Role::Title => theme::title(),
            Role::Muted => theme::muted(),
            Role::Text => theme::text(),
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AboutLine {
    pub role: Role,
    pub text: String,
}

pub struct About<'a> {
    pub pack: &'a Pack,
    pub tweak: &'a Tweak,
    pub eval: Option<&'a TweakEval>,
    pub os: Option<Os>,
    pub build: Option<Build>,
}

impl About<'_> {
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
        let mut lines = Vec::new();
        for (index, action) in self.tweak.action.iter().enumerate() {
            let status = self
                .eval
                .and_then(|eval| eval.actions.get(index))
                .map(|eval| eval.status);
            let current = self
                .eval
                .and_then(|eval| eval.actions.get(index))
                .map_or("", |eval| eval.value.as_str());
            lines.extend(action_block(action, status, current, width));
        }
        return lines;
    }

    pub fn styled(&self, width: usize) -> Vec<AboutLine> {
        let mut lines = Vec::new();
        for text in wrap(&self.tweak.name, width) {
            lines.push(AboutLine {
                role: Role::Title,
                text,
            });
        }
        for text in wrap_any(&self.meta_line(), width) {
            lines.push(AboutLine {
                role: Role::Muted,
                text,
            });
        }
        for text in self.desc_lines(width) {
            lines.push(AboutLine {
                role: Role::Text,
                text,
            });
        }
        if !self.tweak.action.is_empty() {
            lines.push(AboutLine {
                role: Role::Text,
                text: String::new(),
            });
        }
        for text in self.action_lines(width) {
            lines.push(AboutLine {
                role: Role::Text,
                text,
            });
        }
        return lines;
    }

    #[cfg(test)]
    pub fn lines(&self, width: usize) -> Vec<String> {
        return self
            .styled(width)
            .into_iter()
            .map(|line| line.text)
            .collect();
    }
}

pub fn action_target(action: &Action) -> String {
    return match action {
        Action::Registry(act) => format!("{}\\{}", model::compact(&act.path), act.name),
        Action::Service(act) => act.name.clone(),
        Action::Task(act) => format!("{}{}", model::compact(&act.path), act.name),
        Action::Appx(act) => act.pattern.clone(),
        Action::File(act) => model::compact(&act.to),
        Action::Command(_) => String::from("check"),
    };
}

fn action_block(
    action: &Action,
    status: Option<Status>,
    current: &str,
    width: usize,
) -> Vec<String> {
    if width == 0 {
        return Vec::new();
    }
    let (glyph, _) = match status {
        Some(status) => theme::status_glyph(status),
        None => theme::checking(),
    };
    let target = action_target(action);
    let apply = if status == Some(Status::Neutral) {
        String::from("same as default")
    } else {
        model::payload_text(action)
    };
    let current = if current.is_empty() {
        String::from("?")
    } else {
        current.to_string()
    };
    let tail = format!("{current} {} {apply}", theme::g().arrow);
    let head = format!("{glyph} {target}");
    if model::width(&head) + 2 + model::width(&tail) <= width {
        return vec![format!("{head}  {tail}")];
    }
    if width < 4 {
        return hard_split(&format!("{head} {tail}"), width);
    }
    let indent = if width >= 6 { 2 } else { 0 };
    let body_width = width.saturating_sub(indent).max(1);
    let mut lines = Vec::new();
    let target_lines = wrap_target(&target, body_width);
    if target_lines.is_empty() {
        lines.push(glyph.to_string());
    }
    for (index, line) in target_lines.into_iter().enumerate() {
        if index == 0 {
            lines.push(format!("{glyph} {line}"));
        } else {
            lines.push(format!("{}{}", " ".repeat(indent), line));
        }
    }
    for line in wrap_any(&tail, body_width) {
        lines.push(format!("{}{}", " ".repeat(indent), line));
    }
    return lines;
}

pub fn wrap_target(text: &str, width: usize) -> Vec<String> {
    if text.contains('\\') || text.contains('/') {
        return wrap_path(text, width);
    }
    return wrap_any(text, width);
}

pub fn wrap_path(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return Vec::new();
    }
    if text.is_empty() {
        return Vec::new();
    }
    let mut segments: Vec<&str> = Vec::new();
    let mut start = 0usize;
    for (index, ch) in text.char_indices() {
        if ch == '\\' || ch == '/' {
            let end = index + ch.len_utf8();
            segments.push(&text[start..end]);
            start = end;
        }
    }
    if start < text.len() {
        segments.push(&text[start..]);
    }
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut used = 0usize;
    for segment in segments {
        let seg_width = model::width(segment);
        if used > 0 && used + seg_width > width {
            lines.push(std::mem::take(&mut line));
            used = 0;
        }
        if seg_width > width {
            if used > 0 {
                lines.push(std::mem::take(&mut line));
                used = 0;
            }
            let parts = hard_split(segment, width);
            let last = parts.len().saturating_sub(1);
            for (index, part) in parts.into_iter().enumerate() {
                if index == last {
                    used = model::width(&part);
                    line = part;
                } else {
                    lines.push(part);
                }
            }
            continue;
        }
        line.push_str(segment);
        used += seg_width;
    }
    if used > 0 {
        lines.push(line);
    }
    return lines;
}

pub fn wrap_any(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0usize;
    for word in text.split_whitespace() {
        let word_width = model::width(word);
        if used == 0 {
            if word_width > width {
                lines.extend(split_word(word, width));
                continue;
            }
            line.push_str(word);
            used = word_width;
            continue;
        }
        if used + 1 + word_width <= width {
            line.push(' ');
            line.push_str(word);
            used += 1 + word_width;
            continue;
        }
        lines.push(std::mem::take(&mut line));
        used = 0;
        if word_width > width {
            lines.extend(split_word(word, width));
            continue;
        }
        line.push_str(word);
        used = word_width;
    }
    if used > 0 {
        lines.push(line);
    }
    return lines;
}

fn split_word(word: &str, width: usize) -> Vec<String> {
    if word.contains('\\') || word.contains('/') {
        return wrap_path(word, width);
    }
    return hard_split(word, width);
}

pub fn wrap(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0usize;
    for word in text.split_whitespace() {
        let word_width = model::width(word);
        if used == 0 {
            if word_width > width {
                lines.extend(hard_split(word, width));
                continue;
            }
            line.push_str(word);
            used = word_width;
            continue;
        }
        if used + 1 + word_width <= width {
            line.push(' ');
            line.push_str(word);
            used += 1 + word_width;
            continue;
        }
        lines.push(std::mem::take(&mut line));
        used = 0;
        if word_width > width {
            lines.extend(hard_split(word, width));
            continue;
        }
        line.push_str(word);
        used = word_width;
    }
    if used > 0 {
        lines.push(line);
    }
    return lines;
}

fn hard_split(word: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut current = String::new();
    let mut used = 0usize;
    for ch in word.chars() {
        let step = model::char_width(ch);
        if step > 0 && used + step > width && used > 0 {
            out.push(std::mem::take(&mut current));
            used = 0;
        }
        current.push(ch);
        used += step;
    }
    if !current.is_empty() {
        out.push(current);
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
    fn wrap_any_splits_overlong_pathless_word_without_recursing() {
        let chunks = vec!["Get-Window", "sOptionalF", "eature"];
        assert_eq!(wrap_any("Get-WindowsOptionalFeature", 10), chunks);
        assert_eq!(wrap_target("Get-WindowsOptionalFeature", 10), chunks);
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
        let lines = about.action_lines(140);
        assert_eq!(lines.len(), 2);
        assert!(
            lines[0].starts_with(&format!(
                "{} HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection\\AllowTelemetry",
                theme::UNICODE.applied
            )),
            "{}",
            lines[0]
        );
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
        let lines = about.action_lines(140);
        assert!(
            lines[0].contains("0 (0x0) → same as default"),
            "{}",
            lines[0]
        );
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
        let lines = about.action_lines(140);
        assert!(lines[0].starts_with(&format!("{} ", theme::UNICODE.checking)));
        assert!(lines[0].contains("? → 0 (0x0)"));
    }

    #[test]
    fn action_lines_wrap_long_targets_without_ellipsis() {
        let pack = pack();
        let lines = About {
            pack: &pack,
            tweak: &pack.tweak[0],
            eval: None,
            os: Some(Os::Win11),
            build: None,
        }
        .action_lines(24);
        assert!(lines.len() > 4);
        for line in &lines {
            assert!(model::width(line) <= 24, "{line}");
            assert!(!line.contains('…'), "{line}");
        }
        let joined = lines.join("");
        assert!(joined.contains("HKLM\\SOFTWARE\\"));
        assert!(joined.contains("AllowTelemetry"));
        assert!(joined.contains("? → 0 (0x0)"));
    }

    #[test]
    fn long_paths_wrap_at_backslash_boundaries() {
        let pack = pack();
        let lines = About {
            pack: &pack,
            tweak: &pack.tweak[0],
            eval: None,
            os: Some(Os::Win11),
            build: None,
        }
        .action_lines(30);
        let target_lines: Vec<&String> = lines
            .iter()
            .filter(|line| {
                line.contains("HKLM") || line.starts_with("  ") || line.contains("Telemetry")
            })
            .collect();
        for line in &target_lines {
            assert!(model::width(line) <= 30, "{line}");
            assert!(!line.contains('…'), "{line}");
        }
        for line in &lines {
            if line.starts_with(' ') && line.contains('\\') {
                assert!(line.trim_end().ends_with('\\'), "{line}");
            }
        }
    }

    #[test]
    fn long_names_and_meta_wrap_without_ellipsis() {
        let text = r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

[[tweak]]
id = "long"
name = "Extremely long tweak name that cannot possibly fit inside a narrow about pane"
group = "g"
desc = "A description that is also far too long to fit on a single narrow line of the about pane and must wrap completely."
preset = "manual"
oneway = true
danger = true
needs = "logoff"

[[tweak.action]]
type = "registry"
path = 'HKEY_LOCAL_MACHINE\SOFTWARE\VeryLongVendorName\VeryLongProductName\VeryLongSubKey\Deeper\StillDeeper'
name = "LongValueNameThatAlsoNeedsToWrap"
regtype = "dword"
apply = 0
reset = 1
"#;
        let pack: Pack = toml::from_str(text).unwrap();
        let about = About {
            pack: &pack,
            tweak: &pack.tweak[0],
            eval: None,
            os: Some(Os::Win11),
            build: None,
        };
        let lines = about.lines(24);
        for line in &lines {
            assert!(model::width(line) <= 24, "{line}");
            assert!(!line.contains('…'), "{line}");
        }
        let joined = lines.join(" ").replace("  ", " ");
        assert!(joined.contains("Extremely long tweak"));
        assert!(joined.contains("A description that is"));
        assert!(joined.contains("HKLM\\SOFTWARE\\"));
        let squeezed = joined.replace(' ', "");
        assert!(squeezed.contains("LongValueNameThatAlsoNeedsToWrap"));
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

use std::sync::OnceLock;

use ratatui::style::{Color, Modifier, Style};

use crate::action::Status;
use crate::schema::{Needs, Preset};

pub const BORDER: Color = Color::Rgb(84, 88, 100);
pub const BORDER_FOCUS: Color = Color::Rgb(116, 196, 210);
pub const MUTED: Color = Color::Rgb(128, 132, 144);
pub const DIMMED: Color = Color::Rgb(92, 96, 108);
pub const TEXT: Color = Color::Rgb(214, 216, 222);
pub const SELECT_BG: Color = Color::Rgb(48, 56, 66);
pub const GREEN: Color = Color::Rgb(126, 190, 124);
pub const YELLOW: Color = Color::Rgb(214, 184, 96);
pub const ORANGE: Color = Color::Rgb(214, 148, 92);
pub const RED: Color = Color::Rgb(210, 106, 106);
pub const CYAN: Color = Color::Rgb(116, 196, 210);
pub const MAGENTA: Color = Color::Rgb(186, 138, 204);
pub const BLUE: Color = Color::Rgb(122, 156, 208);
pub const SEARCH_BG: Color = Color::Rgb(58, 54, 34);

pub struct Glyphs {
    pub applied: &'static str,
    pub default: &'static str,
    pub mixed: &'static str,
    pub unknown: &'static str,
    pub checking: &'static str,
    pub na: &'static str,
    pub reboot: &'static str,
    pub logoff: &'static str,
    pub explorer: &'static str,
    pub danger: &'static str,
    pub arrow: &'static str,
    pub rule: &'static str,
}

pub const UNICODE: Glyphs = Glyphs {
    applied: "●",
    default: "○",
    mixed: "~",
    unknown: "?",
    checking: "·",
    na: "─",
    reboot: "R",
    logoff: "L",
    explorer: "E",
    danger: "!",
    arrow: "→",
    rule: "─",
};

pub const ASCII: Glyphs = Glyphs {
    applied: "*",
    default: "o",
    mixed: "~",
    unknown: "?",
    checking: ".",
    na: "-",
    reboot: "R",
    logoff: "L",
    explorer: "E",
    danger: "!",
    arrow: "->",
    rule: "-",
};

static ACTIVE: OnceLock<Glyphs> = OnceLock::new();

pub fn init(unicode: bool) {
    let glyphs = if unicode { UNICODE } else { ASCII };
    let _ = ACTIVE.set(glyphs);
}

pub fn g() -> &'static Glyphs {
    return ACTIVE.get().unwrap_or(&UNICODE);
}

pub fn border(focused: bool) -> Style {
    if focused {
        return Style::default().fg(BORDER_FOCUS);
    }
    return Style::default().fg(BORDER);
}

pub fn title() -> Style {
    return Style::default().add_modifier(Modifier::BOLD);
}

pub fn muted() -> Style {
    return Style::default().fg(MUTED);
}

pub fn dimmed() -> Style {
    return Style::default().fg(DIMMED);
}

pub fn text() -> Style {
    return Style::default().fg(TEXT);
}

pub fn selected(focused: bool) -> Style {
    if focused {
        return Style::default().bg(SELECT_BG).fg(TEXT);
    }
    return Style::default().bg(Color::Reset).fg(TEXT);
}

pub fn status_glyph(status: Status) -> (&'static str, Color) {
    let glyphs = g();
    return match status {
        Status::Applied | Status::Neutral => (glyphs.applied, GREEN),
        Status::Default => (glyphs.default, MUTED),
        Status::Mixed => (glyphs.mixed, YELLOW),
        Status::Unknown => (glyphs.unknown, BLUE),
        Status::Absent => (glyphs.na, DIMMED),
    };
}

pub fn checking() -> (&'static str, Color) {
    return (g().checking, DIMMED);
}

pub fn preset_tag(preset: Preset) -> (&'static str, Color) {
    return match preset {
        Preset::Min => ("min", GREEN),
        Preset::Std => ("std", CYAN),
        Preset::Max => ("max", MAGENTA),
        Preset::Manual => ("manual", MUTED),
    };
}

pub fn needs_glyph(needs: Option<Needs>) -> Option<(&'static str, Color)> {
    let glyphs = g();
    return match needs {
        Some(Needs::Reboot) => Some((glyphs.reboot, YELLOW)),
        Some(Needs::Logoff) => Some((glyphs.logoff, YELLOW)),
        Some(Needs::Explorer) => Some((glyphs.explorer, CYAN)),
        None => None,
    };
}

pub fn needs_label(needs: Needs) -> &'static str {
    return match needs {
        Needs::Reboot => "reboot",
        Needs::Logoff => "sign out",
        Needs::Explorer => "File Explorer restart",
    };
}

pub fn danger_style() -> Style {
    return Style::default().fg(ORANGE).add_modifier(Modifier::BOLD);
}

pub fn oneway_style() -> Style {
    return Style::default().fg(RED).add_modifier(Modifier::BOLD);
}

pub fn spinner(tick: usize) -> &'static str {
    const UNICODE_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    const ASCII_FRAMES: [&str; 4] = ["|", "/", "-", "\\"];
    if g().applied == ASCII.applied {
        return ASCII_FRAMES[tick % ASCII_FRAMES.len()];
    }
    return UNICODE_FRAMES[tick % UNICODE_FRAMES.len()];
}

pub fn search_match() -> Style {
    return Style::default()
        .bg(SEARCH_BG)
        .fg(YELLOW)
        .add_modifier(Modifier::BOLD);
}

fn log_after_stamp(line: &str) -> &str {
    return match line.split_once(' ') {
        Some((stamp, rest))
            if (stamp.len() == 20 && stamp.ends_with('Z') && stamp.as_bytes()[4] == b'-')
                || (stamp.len() == 15 && stamp.as_bytes()[8] == b'-') =>
        {
            rest
        }
        _ => line,
    };
}

fn log_body(line: &str) -> &str {
    let mut body = log_after_stamp(line);
    for level in ["ERROR ", "WARN  ", "INFO  ", "DEBUG "] {
        if let Some(rest) = body.strip_prefix(level) {
            body = rest;
            break;
        }
    }
    if let Some((component, rest)) = body.split_once(": ")
        && !component.is_empty()
        && !component.contains(' ')
    {
        return rest;
    }
    if body.starts_with('[')
        && let Some(end) = body.find("] ")
    {
        return &body[end + 2..];
    }
    return body;
}

fn log_exit_failed(body: &str) -> bool {
    let Some((_, code)) = body.rsplit_once(" exit ") else {
        return false;
    };
    return matches!(code.trim().parse::<i32>(), Ok(value) if value != 0);
}

fn log_summary_failed(body: &str) -> Option<u64> {
    let (_, rest) = body.split_once(" done: ")?;
    let head = rest.split(" · ").next().unwrap_or(rest);
    for part in head.split(", ") {
        if let Some(count) = part.strip_suffix(" failed") {
            return count.trim().parse::<u64>().ok();
        }
    }
    return None;
}

pub fn log_style(line: &str) -> Style {
    let after_stamp = log_after_stamp(line);
    if after_stamp.starts_with("ERROR ") {
        return Style::default().fg(RED);
    }
    if after_stamp.starts_with("WARN  ") {
        return Style::default().fg(YELLOW);
    }
    if after_stamp.starts_with("DEBUG ") {
        return Style::default().fg(DIMMED);
    }
    let body = log_body(line);
    if let Some(failed) = log_summary_failed(body) {
        return Style::default().fg(if failed > 0 { RED } else { GREEN });
    }
    let lower = body.to_lowercase();
    if lower.starts_with("applied")
        || lower.starts_with("reset ")
        || lower.starts_with("done")
        || lower.starts_with("apply ")
        || lower.starts_with("undo ")
        || lower.starts_with("restored ")
        || lower.starts_with("rollback ")
    {
        return Style::default().fg(GREEN);
    }
    if lower.starts_with("skipped") {
        return Style::default().fg(YELLOW);
    }
    if lower.starts_with("==") {
        return Style::default().fg(CYAN);
    }
    if lower.starts_with("failed")
        || lower.starts_with("error")
        || lower.starts_with("fatal")
        || lower.contains(" failed")
        || lower.contains("failure")
        || lower.contains("error:")
        || lower.contains(" error ")
        || lower.contains("exception")
        || lower.contains("not found")
        || lower.contains("unavailable")
        || lower.contains("denied")
        || lower.contains("does not match")
        || log_exit_failed(body)
    {
        return Style::default().fg(RED);
    }
    return Style::default().fg(MUTED);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spinner_cycles() {
        let first = spinner(0);
        assert!(!first.is_empty());
        assert_eq!(spinner(10), first);
        assert_ne!(spinner(0), spinner(1));
    }

    #[test]
    fn log_lines_are_coloured_by_prefix() {
        assert_eq!(log_style("failed privacy x :: msg").fg, Some(RED));
        assert_eq!(log_style("skipped privacy x").fg, Some(YELLOW));
        assert_eq!(
            log_style("2026-12-18T10:17:05Z ERROR deploy: boom").fg,
            Some(RED)
        );
        assert_eq!(
            log_style("2026-12-18T10:17:05Z WARN  deploy: careful").fg,
            Some(YELLOW)
        );
        assert_eq!(
            log_style("2026-12-18T10:17:05Z DEBUG deploy: detail").fg,
            Some(DIMMED)
        );
        assert_eq!(
            log_style("2026-12-18T10:17:05Z INFO  tweak:x: applied privacy x").fg,
            Some(GREEN)
        );
        assert_eq!(log_style("applied privacy x").fg, Some(GREEN));
        assert_eq!(log_style("== apply privacy begin").fg, Some(CYAN));
        assert_eq!(log_style("random line").fg, Some(MUTED));
    }

    #[test]
    fn stamped_lines_keep_their_colour() {
        let line = "20261214-070000 failed apps: x";
        assert_eq!(log_style(line).fg, Some(RED));
        let line = "20261214-070000 applied privacy x";
        assert_eq!(log_style(line).fg, Some(GREEN));
    }

    #[test]
    fn errors_with_tags_and_exit_codes_are_red() {
        let tagged = "20261217-081837 [telemetry-policy] failed privacy telemetry-policy :: x";
        assert_eq!(log_style(tagged).fg, Some(RED));
        let tagged_ok = "20261217-081837 [error-reporting] applied privacy error-reporting :: x";
        assert_eq!(log_style(tagged_ok).fg, Some(GREEN));
        let winget = "20261217-081837 winget install Sysinternals [9P7KNL5RWT25] failed: hash does not match";
        assert_eq!(log_style(winget).fg, Some(RED));
        let bad_exit =
            "20261217-081837 winget install Sysinternals [9P7KNL5RWT25] exit -1978335215";
        assert_eq!(log_style(bad_exit).fg, Some(RED));
        let good_exit = "20261217-081837 winget install Sysinternals [9P7KNL5RWT25] exit 0";
        assert_eq!(log_style(good_exit).fg, Some(MUTED));
        let scan = "20261217-081837 apps: scan failed: boom";
        assert_eq!(log_style(scan).fg, Some(RED));
        let refresh = "20261217-081837 refresh.ps1 failed: boom";
        assert_eq!(log_style(refresh).fg, Some(RED));
        let unmatch = "20261217-081837 winget install Sysinternals [Microsoft.Sysinternals.Suite]: Installer hash does not match";
        assert_eq!(log_style(unmatch).fg, Some(RED));
    }

    #[test]
    fn run_summaries_colour_by_failure_count() {
        let ok = "20261217-184307 install hyperfine done: 1 ok, 0 skipped, 0 failed";
        assert_eq!(log_style(ok).fg, Some(GREEN));
        let bad = "20261217-183954 install Sysinternals Suite done: 0 ok, 0 skipped, 1 failed";
        assert_eq!(log_style(bad).fg, Some(RED));
        let needs = "20261217-184307 apply done: 3 ok, 1 skipped, 0 failed · after the run: reboot";
        assert_eq!(log_style(needs).fg, Some(GREEN));
        let tagged = "20261217-184307 [x] upgrade app done: 0 ok, 0 skipped, 2 failed";
        assert_eq!(log_style(tagged).fg, Some(RED));
    }

    #[test]
    fn glyph_sets_differ() {
        assert_eq!(UNICODE.applied, "●");
        assert_eq!(ASCII.applied, "*");
        assert_ne!(UNICODE.arrow, ASCII.arrow);
    }

    #[test]
    fn status_glyphs_cover_every_status() {
        for status in [
            Status::Applied,
            Status::Default,
            Status::Mixed,
            Status::Unknown,
            Status::Absent,
            Status::Neutral,
        ] {
            let (glyph, _) = status_glyph(status);
            assert!(!glyph.is_empty());
        }
        assert_eq!(
            status_glyph(Status::Neutral).0,
            status_glyph(Status::Applied).0
        );
    }

    #[test]
    fn preset_tags_are_distinct_colours() {
        assert_eq!(preset_tag(Preset::Min).0, "min");
        assert_eq!(preset_tag(Preset::Manual).1, MUTED);
        assert_ne!(preset_tag(Preset::Std).1, preset_tag(Preset::Max).1);
    }

    #[test]
    fn needs_glyphs_map() {
        assert!(needs_glyph(None).is_none());
        assert_eq!(needs_glyph(Some(Needs::Reboot)).unwrap().0, g().reboot);
        assert_eq!(needs_label(Needs::Logoff), "sign out");
    }
}

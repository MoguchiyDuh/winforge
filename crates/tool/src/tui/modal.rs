use crossterm::event::KeyCode;

use crate::schema::{App, Pack};
use crate::tui::model::{self, TweakRef};
use crate::tui::theme;
use crate::winget::AppTask;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollStep {
    Close,
    Scroll(i32),
    Ignore,
}

pub fn close_key(code: KeyCode) -> bool {
    return matches!(code, KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter);
}

pub fn full_about_key(code: KeyCode) -> ScrollStep {
    if close_key(code) {
        return ScrollStep::Close;
    }
    return match code {
        KeyCode::Char('j') | KeyCode::Down => ScrollStep::Scroll(1),
        KeyCode::Char('k') | KeyCode::Up => ScrollStep::Scroll(-1),
        KeyCode::PageDown => ScrollStep::Scroll(10),
        KeyCode::PageUp => ScrollStep::Scroll(-10),
        _ => ScrollStep::Ignore,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogScroll {
    Close,
    Scroll(i32),
    ScrollX(i32),
    Ignore,
}

pub fn full_log_key(code: KeyCode) -> LogScroll {
    if close_key(code) {
        return LogScroll::Close;
    }
    return match code {
        KeyCode::Char('j') | KeyCode::Down => LogScroll::Scroll(-1),
        KeyCode::Char('k') | KeyCode::Up => LogScroll::Scroll(1),
        KeyCode::Char('h') | KeyCode::Left => LogScroll::ScrollX(-1),
        KeyCode::Char('l') | KeyCode::Right => LogScroll::ScrollX(1),
        KeyCode::PageDown => LogScroll::Scroll(-10),
        KeyCode::PageUp => LogScroll::Scroll(10),
        _ => LogScroll::Ignore,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Apply,
    Undo,
    Rollback,
    Install,
    Update,
    Uninstall,
}

impl Mode {
    pub fn verb(self) -> &'static str {
        return match self {
            Mode::Apply => "Apply",
            Mode::Undo => "Undo",
            Mode::Rollback => "Roll back",
            Mode::Install => "Install",
            Mode::Update => "Update",
            Mode::Uninstall => "Uninstall",
        };
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TweakSummary {
    pub count: usize,
    pub categories: Vec<String>,
    pub danger: Vec<String>,
    pub oneway: Vec<String>,
    pub needs: [usize; 3],
}

pub fn summarize(packs: &[Pack], items: &[TweakRef]) -> TweakSummary {
    let mut summary = TweakSummary {
        count: 0,
        categories: Vec::new(),
        danger: Vec::new(),
        oneway: Vec::new(),
        needs: [0; 3],
    };
    let mut seen: Vec<&str> = Vec::new();
    for item in items {
        let Some(pack) = packs.get(item.pack) else {
            continue;
        };
        let Some(tweak) = pack.tweak.get(item.tweak) else {
            continue;
        };
        summary.count += 1;
        if !seen.contains(&pack.meta.title.as_str()) {
            seen.push(pack.meta.title.as_str());
            summary.categories.push(pack.meta.title.clone());
        }
        if model::danger(tweak, &pack.meta.id) {
            summary.danger.push(tweak.name.clone());
        }
        if tweak.oneway() {
            summary.oneway.push(tweak.name.clone());
        }
        match tweak.needs {
            Some(crate::schema::Needs::Reboot) => summary.needs[0] += 1,
            Some(crate::schema::Needs::Logoff) => summary.needs[1] += 1,
            Some(crate::schema::Needs::Explorer) => summary.needs[2] += 1,
            None => {}
        }
    }
    return summary;
}

pub fn body(verb: &str, summary: &TweakSummary, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let noun = if summary.count == 1 {
        "tweak"
    } else {
        "tweaks"
    };
    let category = if summary.categories.len() == 1 {
        "category"
    } else {
        "categories"
    };
    lines.push(format!(
        "{verb} {} {noun} in {} {category}",
        summary.count,
        summary.categories.len()
    ));
    lines.extend(list_lines("categories", &summary.categories, width));
    if !summary.danger.is_empty() {
        lines.extend(list_lines("risky", &summary.danger, width));
    }
    if !summary.oneway.is_empty() {
        lines.extend(list_lines(
            "one-way, can't be undone",
            &summary.oneway,
            width,
        ));
    }
    lines.extend(list_lines(
        "needs",
        &[model::needs_text(summary.needs)],
        width,
    ));
    return lines;
}

pub fn app_body(mode: Mode, apps: &[App], width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let noun = if apps.len() == 1 { "app" } else { "apps" };
    lines.push(format!("{} {} {noun}", mode.verb(), apps.len()));
    let names: Vec<String> = apps.iter().map(|app| app.name.clone()).collect();
    lines.extend(list_lines("apps", &names, width));
    if !apps.is_empty() {
        lines.push(format!(
            "source: {}",
            apps.iter()
                .map(|app| app.package_id().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    return lines;
}

pub fn list_lines(label: &str, values: &[String], width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    if values.is_empty() {
        return lines;
    }
    let mut current = format!("{label}: ");
    let mut first = true;
    for value in values {
        let separator = if first { "" } else { ", " };
        if current.chars().count() + separator.len() + value.chars().count() > width && !first {
            lines.push(current);
            current = format!("  {value}");
            first = false;
            continue;
        }
        current.push_str(separator);
        current.push_str(value);
        first = false;
    }
    lines.push(current);
    return lines;
}

#[derive(Debug, Clone)]
pub enum Plan {
    Tweak {
        mode: Mode,
        items: Vec<TweakRef>,
    },
    App {
        mode: Mode,
        apps: Vec<App>,
        task: AppTask,
    },
    Cancel,
}

#[derive(Debug, Clone)]
pub enum Modal {
    Confirm {
        plan: Plan,
        lines: Vec<String>,
        oneway: bool,
        armed: bool,
    },
    Help,
    FullLog,
    FullAbout,
    Quit,
    Usb,
    Unavailable {
        lines: Vec<String>,
    },
}

impl Modal {
    pub fn confirm(plan: Plan, lines: Vec<String>, oneway: bool) -> Modal {
        return Modal::Confirm {
            plan,
            lines,
            oneway,
            armed: !oneway,
        };
    }
}

pub fn journal_lines(message: &str) -> Vec<String> {
    return vec![
        String::from("Undo information can't be read, so applying and undoing are blocked."),
        format!("Details: {message}"),
        String::from("Move that file aside and start winforge again."),
    ];
}

pub fn common_help_lines() -> Vec<(String, String)> {
    let lines: Vec<(String, String)> = vec![
        (String::from("↑↓"), String::from("Move up and down")),
        (String::from("←→ / Tab"), String::from("Move between panes")),
        (
            String::from("[ / ]"),
            String::from("Previous or next category"),
        ),
        (
            String::from("Space"),
            String::from("Toggle the highlighted tweak"),
        ),
        (
            String::from("a / A"),
            String::from("Select all in this category / everywhere"),
        ),
        (String::from("c / 0"), String::from("Clear the selection")),
        (
            String::from("1 / 2 / 3"),
            String::from("Choose Minimal / Standard / Maximum (also m / s / M)"),
        ),
        (
            String::from("i"),
            String::from("Show or hide the About pane"),
        ),
        (
            String::from("I"),
            String::from("Open the full-screen About pane (↑↓ scroll, mouse wheel scrolls)"),
        ),
        (
            String::from("L"),
            String::from("Open the full-screen log (↑↓ scroll, ←→ pan, mouse wheel scrolls)"),
        ),
        (
            String::from("Ctrl+e / Ctrl+y"),
            String::from("Scroll the About pane down or up"),
        ),
        (String::from("?"), String::from("Show this help")),
        (String::from("Ctrl+c"), String::from("Quit immediately")),
    ];
    return lines;
}

pub fn help_lines() -> Vec<(String, String)> {
    let glyphs = theme::g();
    let mut lines = common_help_lines();
    lines.insert(
        2,
        (
            String::from("Home / End"),
            String::from("Go to the top or bottom (also gg / G)"),
        ),
    );
    lines.insert(
        3,
        (
            String::from("PgDn / PgUp"),
            String::from("Move half a page down or up (also Ctrl+d / Ctrl+u)"),
        ),
    );
    lines.insert(
        4,
        (
            String::from("{ / }"),
            String::from("Previous or next group"),
        ),
    );
    lines.push((
        String::from("Enter"),
        String::from("Apply the selection or the highlighted row"),
    ));
    lines.push((
        String::from("u"),
        String::from("Undo the selection or the highlighted row"),
    ));
    lines.push((
        String::from("U"),
        String::from("Roll everything back to how it was before winforge changed it"),
    ));
    lines.push((
        String::from("/"),
        String::from("Search names, IDs and descriptions (matches are highlighted)"),
    ));
    lines.push((
        String::from("n / N"),
        String::from("Next or previous match (Enter keeps it, Esc clears search)"),
    ));
    lines.push((String::from("R"), String::from("Check every status again")));
    lines.push((
        String::from("p"),
        String::from("Prepare a Ventoy USB stick with winforge"),
    ));
    lines.push((
        String::from("q / Esc"),
        String::from("Quit (asks first while tweaks are selected)"),
    ));
    lines.push((
        String::from("Enter / U / D"),
        String::from("In Apps: install / update / uninstall"),
    ));
    lines.push((
        String::from("F"),
        String::from("In Apps: install from the fallback source, if available"),
    ));
    lines.push((
        String::from("r"),
        String::from("In Apps: install or repair WinGet"),
    ));
    lines.push((
        String::from("Mouse"),
        String::from("Click rows, checkboxes, categories and presets; wheel scrolls"),
    ));
    lines.push((
        String::from("Esc"),
        String::from("During a job: cancel the queued tweaks and apps"),
    ));
    lines.push((
        String::from("Legend"),
        format!(
            "{} on   {} off   {} partly   {} unknown   {} n/a   {} {} {} needs   {} risky",
            glyphs.applied,
            glyphs.default,
            glyphs.mixed,
            glyphs.unknown,
            glyphs.na,
            glyphs.reboot,
            glyphs.logoff,
            glyphs.explorer,
            glyphs.danger
        ),
    ));
    return lines;
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACK: &str = r#"
meta = { id = "security", title = "Security", description = "security" }

[[tweak]]
id = "vbs"
name = "VBS/HVCI off"
group = "Virtualisation"
desc = "d"
preset = "manual"
oneway = true
danger = true
needs = "reboot"

[[tweak.action]]
type = "command"
apply = "bcdedit /set hypervisorlaunchtype off"
check = "exit 1"

[[tweak]]
id = "uac"
name = "UAC off"
group = "Virtualisation"
desc = "d"
preset = "max"
needs = "logoff"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "UAC"
regtype = "dword"
apply = 0
reset = 1
"#;

    fn packs() -> Vec<Pack> {
        let mut security: Pack = toml::from_str::<Pack>(PACK).unwrap();
        security.meta.title = String::from("Security");
        return vec![security];
    }

    fn items() -> Vec<TweakRef> {
        return packs()[0]
            .tweak
            .iter()
            .enumerate()
            .map(|(tweak, entry)| TweakRef {
                pack: 0,
                tweak,
                id: entry.id.clone(),
            })
            .collect();
    }

    #[test]
    fn summary_collects_names_and_needs() {
        let packs = packs();
        let summary = summarize(&packs, &items());
        assert_eq!(summary.count, 2);
        assert_eq!(summary.categories, vec!["Security"]);
        assert_eq!(summary.oneway, vec!["VBS/HVCI off"]);
        assert_eq!(summary.danger, vec!["VBS/HVCI off", "UAC off"]);
        assert_eq!(summary.needs, [1, 1, 0]);
    }

    #[test]
    fn body_names_dangerous_and_oneway_items() {
        let packs = packs();
        let summary = summarize(&packs, &items());
        let lines = body("Apply", &summary, 80);
        let text = lines.join("\n");
        assert!(text.starts_with("Apply 2 tweaks in 1 category"));
        assert!(text.contains("categories: Security"));
        assert!(text.contains("risky: VBS/HVCI off, UAC off"));
        assert!(text.contains("one-way, can't be undone: VBS/HVCI off"));
        assert!(text.contains("needs: 1 reboot, 1 sign out"));
    }

    #[test]
    fn body_wraps_long_lists() {
        let summary = TweakSummary {
            count: 6,
            categories: vec![
                String::from("Privacy"),
                String::from("Security"),
                String::from("Shell"),
            ],
            danger: Vec::new(),
            oneway: Vec::new(),
            needs: [0, 0, 0],
        };
        let lines = body("Apply", &summary, 30);
        for line in &lines {
            assert!(line.chars().count() <= 30, "{line}");
        }
        let text = lines.join(" ");
        assert!(text.contains("Privacy"));
        assert!(text.contains("Security"));
        assert!(text.contains("Shell"));
        assert!(text.contains("nothing to restart"));
    }

    #[test]
    fn singular_nouns() {
        let summary = TweakSummary {
            count: 1,
            categories: vec![String::from("Shell")],
            danger: Vec::new(),
            oneway: Vec::new(),
            needs: [0, 0, 1],
        };
        let lines = body("Undo", &summary, 80);
        assert_eq!(lines[0], "Undo 1 tweak in 1 category");
        assert!(
            lines
                .iter()
                .any(|line| line.contains("1 File Explorer restart"))
        );
    }

    #[test]
    fn app_body_lists_names_and_ids() {
        let text = "meta = { id = \"microsoft-windows\", title = \"Microsoft / Windows\" }\n\n[[app]]\nname = \"PowerShell 7\"\ndesc = \"d\"\nid = \"Microsoft.PowerShell\"\n";
        let group: crate::schema::AppGroup = toml::from_str(text).unwrap();
        let lines = app_body(Mode::Install, &group.app, 60);
        assert_eq!(lines[0], "Install 1 app");
        assert!(lines.join(" ").contains("apps: PowerShell 7"));
        assert!(lines.join(" ").contains("Microsoft.PowerShell"));
    }

    #[test]
    fn journal_lines_name_the_problem_and_the_file() {
        let message =
            String::from("journal C:\\ProgramData\\winforge\\journal.json is corrupt: EOF");
        let lines = journal_lines(&message);
        let text = lines.join(" ");
        assert!(text.contains("can't be read"));
        assert!(text.contains("applying and undoing are blocked"));
        assert!(text.contains("C:\\ProgramData\\winforge\\journal.json"));
        assert!(text.contains("Move that file aside"));
    }

    #[test]
    fn confirm_arms_twice_for_oneway() {
        let plan = Plan::Tweak {
            mode: Mode::Apply,
            items: items(),
        };
        let modal = Modal::confirm(plan.clone(), vec![String::from("x")], true);
        match modal {
            Modal::Confirm { armed, oneway, .. } => {
                assert!(oneway);
                assert!(!armed);
            }
            _ => panic!("expected a confirm modal"),
        }
        let plain = Modal::confirm(plan, vec![String::from("x")], false);
        match plain {
            Modal::Confirm { armed, .. } => assert!(armed),
            _ => panic!("expected a confirm modal"),
        }
    }

    #[test]
    fn help_covers_every_required_key() {
        let text = help_lines()
            .into_iter()
            .map(|(keys, _)| keys)
            .collect::<Vec<_>>()
            .join(" ");
        for key in [
            "↑↓",
            "←→ / Tab",
            "Home / End",
            "PgDn / PgUp",
            "Ctrl+e / Ctrl+y",
            "{ / }",
            "[ / ]",
            "Space",
            "a / A",
            "c / 0",
            "1 / 2 / 3",
            "Enter",
            "u",
            "/",
            "n / N",
            "I",
            "i",
            "L",
            "R",
            "?",
            "q / Esc",
            "Ctrl+c",
        ] {
            assert!(text.contains(key), "missing {key}");
        }
    }
}

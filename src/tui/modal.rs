use crate::schema::{App, Pack};
use crate::tui::model::{self, TweakRef};
use crate::tui::theme;
use crate::winget::AppTask;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Apply,
    Undo,
    Install,
    Update,
    Uninstall,
}

impl Mode {
    pub fn verb(self) -> &'static str {
        return match self {
            Mode::Apply => "apply",
            Mode::Undo => "undo",
            Mode::Install => "install",
            Mode::Update => "update",
            Mode::Uninstall => "uninstall",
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
    let noun = if summary.count == 1 { "tweak" } else { "tweaks" };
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
            "one-way, cannot be undone",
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
                .map(|app| app.id.clone())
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
        if current.chars().count() + separator.len() + value.chars().count() > width
            && !first
        {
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
    Quit,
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
        String::from("the undo journal is unreadable, so applying and undoing are blocked"),
        format!("journal: {message}"),
        String::from("move that file aside and start winforge again"),
    ];
}

pub fn help_lines() -> Vec<(String, String)> {
    let glyphs = theme::g();
    let mut lines: Vec<(String, String)> = vec![
        (String::from("j / k"), String::from("move down / up (arrows too)")),
        (String::from("h / l / Tab"), String::from("move between panes")),
        (String::from("gg / G"), String::from("jump to the top / bottom")),
        (String::from("Ctrl-d / Ctrl-u"), String::from("half page down / up")),
        (String::from("Ctrl-e / Ctrl-y"), String::from("scroll the about pane down / up")),
        (String::from("{ / }"), String::from("previous / next group")),
        (String::from("[ / ]"), String::from("previous / next category")),
        (String::from("space"), String::from("toggle the hovered row")),
        (String::from("a / A"), String::from("toggle all in the category / everywhere")),
        (String::from("c"), String::from("clear the selection")),
        (String::from("1 / 2 / 3"), String::from("select Minimal / Standard / Maximum")),
        (String::from("Enter"), String::from("apply the selection or the hovered row")),
        (String::from("u"), String::from("undo the selection or the hovered row")),
        (String::from("/"), String::from("jump search over name, id and description")),
        (String::from("n / N"), String::from("next / previous match")),
        (String::from("i"), String::from("toggle the about pane")),
        (String::from("L"), String::from("full-screen log")),
        (String::from("R"), String::from("rescan every status")),
        (String::from("?"), String::from("this help")),
        (String::from("q / Esc"), String::from("quit (confirms while tweaks are selected)")),
        (String::from("Ctrl-c"), String::from("quit immediately")),
        (String::from("apps: Enter/U/D"), String::from("install / update / uninstall")),
        (String::from("apps: e"), String::from("select the Essentials category")),
        (String::from("apps: r"), String::from("install or repair winget")),
        (String::from("mouse"), String::from("click rows, checkboxes, categories, presets, wheel")),
    ];
    lines.push((
        String::from("esc during a job"),
        String::from("cancel the queued tweaks and apps"),
    ));
    lines.push((
        String::from("legend"),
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
        let lines = body("apply", &summary, 80);
        let text = lines.join("\n");
        assert!(text.starts_with("apply 2 tweaks in 1 category"));
        assert!(text.contains("categories: Security"));
        assert!(text.contains("risky: VBS/HVCI off, UAC off"));
        assert!(text.contains("one-way, cannot be undone: VBS/HVCI off"));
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
        let lines = body("apply", &summary, 30);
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
        let lines = body("undo", &summary, 80);
        assert_eq!(lines[0], "undo 1 tweak in 1 category");
        assert!(lines.iter().any(|line| line.contains("1 explorer restart")));
    }

    #[test]
    fn app_body_lists_names_and_ids() {
        let text = "meta = { id = \"essentials\", title = \"Essentials\" }\n\n[[app]]\nname = \"PowerShell 7\"\ndesc = \"d\"\nid = \"Microsoft.PowerShell\"\n";
        let group: crate::schema::AppGroup = toml::from_str(text).unwrap();
        let lines = app_body(Mode::Install, &group.app, 60);
        assert_eq!(lines[0], "install 1 app");
        assert!(lines.join(" ").contains("apps: PowerShell 7"));
        assert!(lines.join(" ").contains("Microsoft.PowerShell"));
    }

    #[test]
    fn journal_lines_name_the_problem_and_the_file() {
        let message = String::from("journal C:\\ProgramData\\winforge\\journal.json is corrupt: EOF");
        let lines = journal_lines(&message);
        let text = lines.join(" ");
        assert!(text.contains("unreadable"));
        assert!(text.contains("applying and undoing are blocked"));
        assert!(text.contains("C:\\ProgramData\\winforge\\journal.json"));
        assert!(text.contains("move that file aside"));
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
            "j / k", "h / l", "gg", "Ctrl-d", "Ctrl-e", "{ / }", "[ / ]", "space", "a / A",
            "1 / 2 / 3", "Enter", "u", "/", "n / N", "i", "L", "R", "?", "q / Esc", "Ctrl-c",
        ] {
            assert!(text.contains(key), "missing {key}");
        }
    }
}

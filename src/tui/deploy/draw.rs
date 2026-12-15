use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};

use crate::tui::deploy::app::{DeployApp, Screen, TweaksFocus};
use crate::tui::deploy::layout::{LayoutKind, format_size};
use crate::tui::model;
use crate::tui::theme;

pub fn draw(frame: &mut Frame, app: &mut DeployApp) {
    let area = frame.area();
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area);
    header_line(frame, header, app);
    match app.screen {
        Screen::Disk => disk_pane(frame, body, app),
        Screen::Layout => layout_pane(frame, body, app),
        Screen::Edition => edition_pane(frame, body, app),
        Screen::Tweaks => tweaks_pane(frame, body, app),
        Screen::Account => account_pane(frame, body, app),
        Screen::Wipe => wipe_pane(frame, body, app),
        Screen::Confirm => confirm_pane(frame, body, app),
        Screen::Shell => shell_pane(frame, body, app),
        Screen::FirmwareBlocked => firmware_pane(frame, body, app),
    }
    footer_line(frame, footer, app);
}

fn block(title: Line<'static>, focused: bool) -> Block<'static> {
    return Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::border(focused))
        .title(title);
}

fn title_line(text: &str, color: Option<ratatui::style::Color>) -> Line<'static> {
    let mut style = theme::title();
    if let Some(color) = color {
        style = style.fg(color);
    }
    return Line::from(Span::styled(format!(" {text} "), style));
}

fn elide(text: &str, width: usize) -> String {
    return model::elide(text, width);
}

fn header_line(frame: &mut Frame, area: Rect, app: &DeployApp) {
    let tier_color = match app.tier {
        crate::tui::deploy::InteractionTier::Auto => theme::GREEN,
        crate::tui::deploy::InteractionTier::Guided => theme::CYAN,
        crate::tui::deploy::InteractionTier::Shell => theme::YELLOW,
    };
    let mut spans = vec![
        Span::styled(" winforge ", theme::title().fg(theme::CYAN)),
        Span::styled(
            concat!("v", env!("CARGO_PKG_VERSION")).to_string(),
            theme::dimmed(),
        ),
        Span::styled(" · deploy · ", theme::dimmed()),
        Span::styled(
            format!("tier: {}", app.tier_label()),
            Style::default().fg(tier_color),
        ),
        Span::styled(" · firmware: ", theme::dimmed()),
        Span::styled(
            app.firmware.label(),
            Style::default().fg(if app.firmware.is_uefi() {
                theme::GREEN
            } else {
                theme::YELLOW
            }),
        ),
    ];
    if let Some(disk) = app.selected_disk() {
        spans.push(Span::styled(" · target: ", theme::dimmed()));
        spans.push(Span::styled(
            format!(
                "disk {} {} ({})",
                disk.number,
                elide(&disk.model, 24),
                format_size(disk.size_bytes)
            ),
            theme::text(),
        ));
    } else {
        spans.push(Span::styled(
            " · no target disk",
            Style::default().fg(theme::RED),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn footer_line(frame: &mut Frame, area: Rect, app: &DeployApp) {
    let keys = match app.screen {
        Screen::Disk => "j/k move · enter select · t tier · q quit",
        Screen::Layout => "j/k move · enter choose · esc back · t tier",
        Screen::Edition => "j/k move · enter select · esc back · t tier",
        Screen::Tweaks => {
            "h/l pane · j/k move · space toggle · a all · 1/2/3 preset · enter continue"
        }
        Screen::Account => "tab field · enter continue · esc back",
        Screen::Wipe => "j/k move · enter choose · esc back",
        Screen::Confirm => "y confirm erase · n back",
        Screen::Shell => "enter shell stub · t tier · q cancel",
        Screen::FirmwareBlocked => "enter or esc exit",
    };
    let mut spans: Vec<Span> = Vec::new();
    if app.screen == Screen::Tweaks {
        for (text, color) in app.legend_parts() {
            spans.push(Span::styled(text, Style::default().fg(color)));
        }
        spans.push(Span::styled("  ", theme::dimmed()));
    }
    spans.push(Span::styled(keys.to_string(), theme::dimmed()));
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
    if let Some(notice) = app.notice.as_deref() {
        let width = area.width as usize;
        let text = elide(notice, width.saturating_sub(4));
        let line = Line::from(Span::styled(
            format!(" {text} "),
            Style::default()
                .fg(theme::YELLOW)
                .add_modifier(Modifier::BOLD),
        ));
        let notice_width = line.width();
        let clamped = notice_width.max(1).min(area.width as usize) as u16;
        let rect = Rect {
            x: area.x + area.width.saturating_sub(clamped),
            y: area.y,
            width: clamped,
            height: 1,
        };
        frame.render_widget(Paragraph::new(line), rect);
    }
}

fn disk_pane(frame: &mut Frame, area: Rect, app: &DeployApp) {
    let inner = block(title_line("target disk", None), true).inner(area);
    let width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    if app.disks.is_empty() {
        lines.push(Line::from(Span::styled(
            "no physical disks found",
            Style::default().fg(theme::RED),
        )));
    } else {
        let height = inner.height as usize;
        let offset = crate::tui::layout::window(app.disk_cursor, 0, height.max(1));
        for (index, disk) in app.disks.iter().enumerate().skip(offset).take(height) {
            let current = index == app.disk_cursor;
            let mut marker = String::from(" ");
            if current {
                marker.push('>');
            } else {
                marker.push(' ');
            }
            let mut tags: Vec<String> = Vec::new();
            if disk.removable {
                tags.push(String::from("removable"));
            }
            if !disk.is_candidate() {
                tags.push(String::from("not target default"));
            }
            if Some(index) == crate::tui::deploy::disks::obvious_disk(&app.disks) {
                tags.push(String::from("obvious"));
            }
            if let Some(drive) = disk.windows_drive() {
                tags.push(format!("Windows {drive}"));
            }
            if !disk.data_volumes().is_empty() {
                tags.push(String::from("data"));
            }
            let tag_text = if tags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", tags.join(", "))
            };
            let text = format!(
                "{} disk {}  {}  {}  {}{}  {}",
                marker,
                disk.number,
                elide(&disk.model, width.saturating_sub(56).max(10)),
                format_size(disk.size_bytes),
                disk.bus.label(),
                tag_text,
                elide(&disk.content_label(), 40)
            );
            let style = if current {
                theme::selected(true).add_modifier(Modifier::BOLD)
            } else if !disk.is_candidate() {
                theme::dimmed()
            } else {
                theme::text()
            };
            lines.push(Line::from(Span::styled(elide(&text, width), style)));
        }
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            "non-target disks are never touched; the target is confirmed again before erase",
            theme::muted(),
        )));
    }
    frame.render_widget(
        Paragraph::new(lines).block(block(title_line("target disk", None), true)),
        area,
    );
}

fn layout_pane(frame: &mut Frame, area: Rect, app: &DeployApp) {
    let inner = block(title_line("layout", None), true).inner(area);
    let width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let kinds = LayoutKind::ALL;
    for (index, kind) in kinds.iter().enumerate() {
        let current = index == app.layout_cursor && !app.editing_size;
        let selected = *kind == app.layout_kind;
        let marker = if current {
            ">"
        } else if selected {
            "*"
        } else {
            " "
        };
        let text = format!("{} {}  — {}", marker, kind.label(), kind.description());
        let style = if current {
            theme::selected(true).add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default().fg(theme::CYAN)
        } else {
            theme::text()
        };
        lines.push(Line::from(Span::styled(elide(&text, width), style)));
    }
    lines.push(Line::default());
    if app.editing_size {
        let mut input = format!("C: size in GB: {}_", app.c_size_text);
        if app.layout_kind == LayoutKind::Advanced {
            input.push_str(if app.advanced_data {
                "   [x] add data D: (d toggles)"
            } else {
                "   [ ] add data D: (d toggles)"
            });
        }
        lines.push(Line::from(Span::styled(
            input,
            Style::default()
                .fg(theme::CYAN)
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(Span::styled(
            "enter applies the size · esc cancels editing",
            theme::muted(),
        )));
    }
    if let Some(error) = app.layout_error.as_deref() {
        lines.push(Line::from(Span::styled(
            elide(error, width),
            Style::default().fg(theme::RED),
        )));
    }
    if let Ok(plan) = app.layout_plan() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            "partition plan (GPT)",
            theme::title(),
        )));
        for part in &plan.partitions {
            let fs = part.role.filesystem().unwrap_or("raw");
            let text = format!(
                "  {:<14} {:>10}  {}",
                part.role.label(),
                format_size(part.size_bytes),
                fs
            );
            lines.push(Line::from(Span::styled(elide(&text, width), theme::text())));
        }
        if plan.unallocated_bytes > 0 {
            lines.push(Line::from(Span::styled(
                format!(
                    "  unallocated    {:>10}",
                    format_size(plan.unallocated_bytes)
                ),
                theme::muted(),
            )));
        }
        let windows_size = plan
            .partition(crate::tui::deploy::layout::Role::Windows)
            .map(|part| format_size(part.size_bytes))
            .unwrap_or_else(|| String::from("-"));
        lines.push(Line::from(Span::styled(
            format!(
                "  allocated {} of {} · Windows C: {}",
                format_size(plan.allocated_bytes()),
                format_size(plan.disk_bytes),
                windows_size
            ),
            theme::muted(),
        )));
    }
    frame.render_widget(
        Paragraph::new(lines).block(block(title_line("layout", None), true)),
        area,
    );
}

fn edition_pane(frame: &mut Frame, area: Rect, app: &DeployApp) {
    let inner = block(title_line("edition", None), true).inner(area);
    let width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (index, edition) in app.editions.iter().enumerate() {
        let current = index == app.edition_cursor;
        let marker = if current { ">" } else { " " };
        let default = if index == crate::tui::deploy::editions::default_edition_index(&app.editions)
        {
            " (Pro default)"[..].to_string()
        } else {
            String::new()
        };
        let id = if edition.edition_id.is_empty() {
            String::new()
        } else {
            format!(" [{}]", edition.edition_id)
        };
        let text = format!(
            "{} index {:<2} {}{}{}",
            marker,
            edition.index,
            edition.label(),
            id,
            default
        );
        let style = if current {
            theme::selected(true).add_modifier(Modifier::BOLD)
        } else {
            theme::text()
        };
        lines.push(Line::from(Span::styled(elide(&text, width), style)));
    }
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        "editions come from the WIM/ESD XML metadata (language-neutral)",
        theme::muted(),
    )));
    frame.render_widget(
        Paragraph::new(lines).block(block(title_line("edition", None), true)),
        area,
    );
}

fn tweaks_pane(frame: &mut Frame, area: Rect, app: &DeployApp) {
    let sidebar_width = crate::tui::layout::SIDEBAR_WIDTH.min(area.width.saturating_sub(20));
    let [sidebar, list] =
        Layout::horizontal([Constraint::Length(sidebar_width), Constraint::Min(10)]).areas(area);
    let focus_categories = app.tweaks_focus == TweaksFocus::Categories;
    let inner = block(title_line("Categories", None), focus_categories).inner(sidebar);
    let width = inner.width as usize;
    let height = inner.height as usize;
    let offset = crate::tui::layout::window(app.category_cursor, 0, height.max(1));
    let mut sidebar_lines: Vec<Line> = Vec::new();
    for (index, pack) in app.packs.iter().enumerate().skip(offset).take(height) {
        let current = index == app.category_cursor;
        let (selected, total) = app.category_selected(index);
        let mut label = pack.meta.title.clone();
        if pack.meta.id == "security" {
            label.push(' ');
            label.push_str(theme::g().danger);
        }
        let style = if current && focus_categories {
            theme::selected(true)
        } else if current {
            Style::default().fg(theme::TEXT).bg(theme::SELECT_BG)
        } else {
            theme::muted()
        };
        let row = model::padded(&label, &format!("{selected}/{total}"), width);
        sidebar_lines.push(Line::from(Span::styled(row, style)));
    }
    frame.render_widget(
        Paragraph::new(sidebar_lines)
            .block(block(title_line("Categories", None), focus_categories)),
        sidebar,
    );
    let Some(pack) = app.packs.get(app.category_cursor) else {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled("no tweak packs", theme::muted())))
                .block(block(title_line("Tweaks", None), true)),
            list,
        );
        return;
    };
    let active_tier = app.active_tier();
    let mut right_spans: Vec<Span> = Vec::new();
    for (index, (label, tier)) in app.preset_buttons().iter().enumerate() {
        if index > 0 {
            right_spans.push(Span::styled(" ", theme::dimmed()));
        }
        let style = if active_tier == Some(*tier) {
            Style::default()
                .bg(theme::SELECT_BG)
                .fg(theme::CYAN)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme::MUTED)
        };
        right_spans.push(Span::styled(format!("({}) {}", index + 1, label), style));
    }
    let selected_count = pack
        .tweak
        .iter()
        .filter(|tweak| app.selection.contains(&tweak.id))
        .count();
    let title = Line::from(vec![
        Span::styled(format!(" {} ", pack.meta.title), theme::title()),
        Span::styled(
            format!("{selected_count}/{} selected", pack.tweak.len()),
            theme::muted(),
        ),
    ]);
    let block_title_right = Line::from(right_spans).right_aligned();
    let list_block = block(title.clone(), !focus_categories).title(block_title_right);
    let inner = list_block.inner(list);
    let width = inner.width as usize;
    let height = inner.height as usize;
    let rows = model::rows(pack);
    let offset = crate::tui::layout::window(app.tweak_cursor, 0, height.max(1));
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (position, row) in rows.iter().enumerate().skip(offset).take(height) {
        let current = position == app.tweak_cursor;
        let focus = !focus_categories;
        match row {
            model::Row::Group(name) => {
                let style = if current && focus {
                    theme::selected(true).add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .fg(theme::MUTED)
                        .add_modifier(Modifier::BOLD)
                };
                lines.push(Line::from(Span::styled(
                    model::elide(&format!(" {name}"), width),
                    style,
                )));
            }
            model::Row::Tweak(index) => {
                let Some(tweak) = pack.tweak.get(*index) else {
                    continue;
                };
                let selected = app.selection.contains(&tweak.id);
                let base = if current && focus {
                    theme::selected(true)
                } else {
                    theme::text()
                };
                let mut spans = vec![Span::styled(
                    if selected { "[x]" } else { "[ ]" },
                    if selected {
                        Style::default().fg(theme::GREEN)
                    } else {
                        Style::default().fg(theme::DIMMED)
                    },
                )];
                if model::danger(tweak, &pack.meta.id) {
                    spans.push(Span::raw(" "));
                    spans.push(Span::styled(theme::g().danger, theme::danger_style()));
                }
                spans.push(Span::raw(" "));
                let (tag, tag_color) = theme::preset_tag(tweak.preset);
                let mut right: Vec<(String, Style)> =
                    vec![(tag.to_string(), Style::default().fg(tag_color))];
                if let Some((glyph, color)) = theme::needs_glyph(tweak.needs) {
                    right.push((glyph.to_string(), Style::default().fg(color)));
                }
                let prefix_width: usize = spans.iter().map(|span| span.width()).sum();
                let right_width = right
                    .iter()
                    .map(|(text, _)| model::width(text))
                    .sum::<usize>()
                    + right.len().saturating_sub(1);
                let room = width.saturating_sub(prefix_width + right_width + 1).max(4);
                let name = model::elide(&tweak.name, room);
                let used = prefix_width + model::width(&name);
                spans.push(Span::styled(name, base));
                let gap = width.saturating_sub(used + right_width);
                if gap > 0 {
                    spans.push(Span::raw(" ".repeat(gap)));
                }
                for (index, (text, style)) in right.into_iter().enumerate() {
                    if index > 0 {
                        spans.push(Span::raw(" "));
                    }
                    spans.push(Span::styled(text, style));
                }
                lines.push(Line::from(spans).style(base));
            }
        }
    }
    frame.render_widget(Paragraph::new(lines).block(list_block), list);
}

fn account_pane(frame: &mut Frame, area: Rect, app: &DeployApp) {
    let inner = block(title_line("local account", None), true).inner(area);
    let width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        "creates a local account in the answer file; no Microsoft account and no OOBE screens",
        theme::muted(),
    )));
    lines.push(Line::default());
    for field in [
        crate::tui::deploy::app::AccountField::Username,
        crate::tui::deploy::app::AccountField::Password,
        crate::tui::deploy::app::AccountField::Confirm,
    ] {
        let active = field == app.field;
        let value = match field {
            crate::tui::deploy::app::AccountField::Username => app.username.clone(),
            crate::tui::deploy::app::AccountField::Password => {
                "*".repeat(app.password.chars().count())
            }
            crate::tui::deploy::app::AccountField::Confirm => {
                "*".repeat(app.password_confirm.chars().count())
            }
        };
        let marker = if active { ">" } else { " " };
        let shown = if active { format!("{value}_") } else { value };
        let text = format!("{} {:<18} {}", marker, field.label(), shown);
        let style = if active {
            theme::selected(true).add_modifier(Modifier::BOLD)
        } else {
            theme::text()
        };
        lines.push(Line::from(Span::styled(elide(&text, width), style)));
    }
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        "username: up to 20 chars, letters/digits/._- and spaces; password is written only to the protected answer file",
        theme::dimmed(),
    )));
    if let Some(error) = app.notice.as_deref() {
        lines.push(Line::from(Span::styled(
            elide(error, width),
            Style::default().fg(theme::RED),
        )));
    }
    frame.render_widget(
        Paragraph::new(lines).block(block(title_line("local account", None), true)),
        area,
    );
}

fn wipe_pane(frame: &mut Frame, area: Rect, app: &DeployApp) {
    let inner = block(title_line("existing contents found", None), true).inner(area);
    let width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    if let Some(disk) = app.selected_disk() {
        lines.push(Line::from(Span::styled(
            format!(
                "disk {}: {} ({}) — {}",
                disk.number,
                disk.model,
                format_size(disk.size_bytes),
                disk.content_label()
            ),
            theme::text(),
        )));
    }
    lines.push(Line::default());
    let options = app.wipe_options();
    for (index, option) in options.iter().enumerate() {
        let current = index == app.wipe_cursor;
        let marker = if current { ">" } else { " " };
        let text = format!("{} {}", marker, option.label());
        let style = if current {
            if matches!(option, crate::tui::deploy::app::WipeOption::Wipe) {
                theme::oneway_style().bg(theme::SELECT_BG)
            } else {
                theme::selected(true).add_modifier(Modifier::BOLD)
            }
        } else if matches!(option, crate::tui::deploy::app::WipeOption::Wipe) {
            theme::oneway_style()
        } else {
            theme::text()
        };
        lines.push(Line::from(Span::styled(elide(&text, width), style)));
        lines.push(Line::from(Span::styled(
            format!("    {}", option.detail()),
            theme::muted(),
        )));
    }
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        "wipe requires one explicit confirm that lists exactly what is erased",
        theme::muted(),
    )));
    frame.render_widget(
        Paragraph::new(lines).block(block(title_line("existing contents found", None), true)),
        area,
    );
}

fn confirm_pane(frame: &mut Frame, area: Rect, app: &DeployApp) {
    let inner = block(
        title_line("erase disk confirmation", Some(theme::RED)),
        true,
    )
    .inner(area);
    let width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    for line in app.wipe_lines() {
        let style = if line.starts_with("all data") || line.starts_with("existing content") {
            theme::oneway_style()
        } else if line.starts_with("  ") {
            Style::default().fg(theme::MUTED)
        } else {
            theme::text()
        };
        lines.push(Line::from(Span::styled(elide(&line, width), style)));
    }
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        "( y / enter: erase this disk )    ( n / esc: back )",
        Style::default()
            .fg(theme::YELLOW)
            .add_modifier(Modifier::BOLD),
    )));
    frame.render_widget(
        Paragraph::new(lines).block(block(
            title_line("erase disk confirmation", Some(theme::RED)),
            true,
        )),
        area,
    );
}

fn shell_pane(frame: &mut Frame, area: Rect, app: &DeployApp) {
    let processor = app.firmware.label();
    let lines = vec![
        Line::from(Span::styled(
            "Shell tier: drop to a WinPE console with winforge's tools on PATH",
            theme::text(),
        )),
        Line::default(),
        Line::from(Span::styled(
            "winforge does nothing on its own in this tier; the console handoff is a stub entry point.",
            theme::muted(),
        )),
        Line::default(),
        Line::from(Span::styled(
            format!("firmware: {processor}; press enter to request the shell handoff, q to cancel"),
            theme::dimmed(),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines).block(block(title_line("WinPE shell", None), true)),
        area,
    );
}

fn firmware_pane(frame: &mut Frame, area: Rect, _app: &DeployApp) {
    let lines = vec![
        Line::from(Span::styled(
            "legacy BIOS boot detected; winforge deploys UEFI/GPT only.",
            theme::oneway_style(),
        )),
        Line::default(),
        Line::from(Span::styled(
            "reboot the machine in UEFI mode (disable CSM/legacy boot) and run winforge again.",
            theme::text(),
        )),
        Line::from(Span::styled("no disk was touched.", theme::muted())),
    ];
    frame.render_widget(
        Paragraph::new(lines).block(block(
            title_line("unsupported firmware", Some(theme::RED)),
            true,
        )),
        area,
    );
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::tui::deploy::app::{DeployApp, Screen};
    use crate::tui::deploy::detect::FirmwareMode;
    use crate::tui::deploy::disks::{Bus, Disk, Volume};
    use crate::tui::deploy::editions::Edition;
    use crate::tui::deploy::plan::InteractionTier;

    fn app() -> DeployApp {
        let text = r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

[[tweak]]
id = "telemetry"
name = "Telemetry off"
group = "Data"
desc = "d"
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Telemetry"
regtype = "dword"
apply = 0
reset = 1
"#;
        let pack: crate::schema::Pack = toml::from_str(text).unwrap();
        let disk = Disk {
            number: 0,
            model: String::from("Test NVMe"),
            size_bytes: 500 * crate::tui::deploy::layout::GIB,
            bus: Bus::Nvme,
            removable: false,
            volumes: vec![Volume {
                drive: String::from("C:"),
                label: String::from("Windows"),
                filesystem: String::from("NTFS"),
                windows: true,
            }],
        };
        let editions = vec![
            Edition {
                index: 1,
                name: String::from("Windows 11 Home"),
                edition_id: String::from("Core"),
                display_name: String::from("Windows 11 Home"),
                description: String::new(),
            },
            Edition {
                index: 2,
                name: String::from("Windows 11 Pro"),
                edition_id: String::from("Professional"),
                display_name: String::from("Windows 11 Pro"),
                description: String::new(),
            },
        ];
        return DeployApp::new(
            vec![pack],
            vec![disk],
            editions,
            Some(InteractionTier::Guided),
            None,
            FirmwareMode::Uefi,
            None,
        );
    }

    fn render(app: &mut DeployApp, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| super::draw(frame, app))
            .expect("draw succeeds");
        let buffer = terminal.backend().buffer().clone();
        return buffer
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
    }

    #[test]
    fn disk_screen_renders_disks_and_tier() {
        let mut app = app();
        let text = render(&mut app, 120, 32);
        assert!(text.contains("winforge"));
        assert!(text.contains("tier: Guided"));
        assert!(text.contains("Test NVMe"));
        assert!(text.contains("target disk"));
        assert!(text.contains("Windows C:"));
    }

    #[test]
    fn tweaks_screen_renders_presets_selection_and_legend() {
        let mut app = app();
        app.screen = Screen::Tweaks;
        let text = render(&mut app, 120, 32);
        assert!(text.contains("Categories"));
        assert!(text.contains("Minimal"));
        assert!(text.contains("Standard"));
        assert!(text.contains("Maximum"));
        assert!(text.contains("Telemetry off"));
        assert!(text.contains("reboot"));
        assert!(text.contains("risky"));
    }

    #[test]
    fn layout_account_wipe_confirm_and_shell_screens_render() {
        let mut app = app();
        app.screen = Screen::Layout;
        let text = render(&mut app, 120, 32);
        assert!(text.contains("Whole disk"));
        assert!(text.contains("C: + data D:"));
        assert!(text.contains("partition plan"));
        app.screen = Screen::Account;
        let text = render(&mut app, 120, 32);
        assert!(text.contains("local account"));
        assert!(text.contains("username"));
        app.screen = Screen::Wipe;
        let text = render(&mut app, 120, 32);
        assert!(text.contains("Wipe clean"));
        assert!(text.contains("Windows.old"));
        app.screen = Screen::Confirm;
        let text = render(&mut app, 120, 32);
        assert!(text.contains("erase disk confirmation"));
        assert!(text.contains("other disks are not touched"));
        app.screen = Screen::Shell;
        let text = render(&mut app, 100, 24);
        assert!(text.contains("WinPE shell"));
        app.screen = Screen::FirmwareBlocked;
        let text = render(&mut app, 100, 24);
        assert!(text.contains("UEFI/GPT only"));
    }

    #[test]
    fn tiny_terminals_render_without_panicking() {
        let mut app = app();
        for screen in [
            Screen::Disk,
            Screen::Layout,
            Screen::Edition,
            Screen::Tweaks,
            Screen::Account,
            Screen::Wipe,
            Screen::Confirm,
            Screen::Shell,
            Screen::FirmwareBlocked,
        ] {
            app.screen = screen;
            for (width, height) in [(40u16, 12u16), (24, 10), (12, 6)] {
                let _ = render(&mut app, width, height);
            }
        }
    }
}

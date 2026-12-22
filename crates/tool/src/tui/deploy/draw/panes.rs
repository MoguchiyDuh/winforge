use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::deploy::config::EncryptionMode;
use crate::deploy::layout::{LayoutKind, format_size};
use crate::tui::deploy::app::{AccountField, DeployApp, TweaksFocus, WipeOption};
use crate::tui::deploy::plan;
use crate::tui::layout as ui_layout;
use crate::tui::widgets::{self, block, push_wrapped};
use crate::tui::{model, theme};

const DISK_NOTE: &str = "Only internal disks that aren't removable can be targeted. Other disks are never touched. You confirm the target again before erasing.";
pub(super) const WIPE_NOTE: &str =
    "Fast is right for a reinstall. Secure is for selling or giving away the disk.";
pub(super) const UNLOCK_NOTE: &str = "Windows usually saves this key in your Microsoft account by itself. On your phone, open aka.ms/myrecoverykey and sign in. A key saved to a file on a USB stick is found by itself when you restart winforge with the stick plugged in.";
const NO_PRESERVE_NOTE: &str =
    "Preserve isn't offered: there's no Windows or Windows.old on this disk.";
const ACCOUNT_NOTE: &str = "Creates a local account on this PC. No Microsoft account needed.";
const SHELL_LINE_1: &str = "Press Enter for a command prompt. Type exit to come back to winforge.";
const SHELL_LINE_2: &str = "winforge changes nothing by itself in this mode.";
const FIRMWARE_LINE: &str =
    "This PC booted from a legacy BIOS. winforge only installs in UEFI/GPT mode.";
const FIRMWARE_REBOOT: &str =
    "Reboot in UEFI mode (turn off CSM/legacy boot), then run winforge again.";

pub(super) fn disk_pane(frame: &mut Frame, area: Rect, app: &mut DeployApp) -> bool {
    let title = widgets::pane_title("Target disk", area.width, None);
    let inner = block(title.clone(), true).inner(area);
    let width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    if app.disks.is_empty() {
        lines.push(Line::from(Span::styled(
            "No physical disks found.",
            Style::default().fg(theme::RED),
        )));
    } else {
        let height = inner.height as usize;
        app.page = height;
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
                tags.push(String::from("not the default target"));
            }
            if Some(index) == crate::deploy::disks::obvious_disk(&app.disks) {
                tags.push(String::from("likely target"));
            }
            if disk
                .data_volumes()
                .iter()
                .any(|volume| !app.is_locked_volume(disk, &volume.drive))
            {
                tags.push(String::from("data"));
            }
            if let Some(drive) = disk.windows_drive() {
                tags.insert(0, format!("Windows on {drive}"));
            }
            if disk
                .volumes
                .iter()
                .any(|volume| app.is_locked_volume(disk, &volume.drive))
            {
                tags.insert(0, String::from("locked by BitLocker"));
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
                model::elide(&disk.model, width.saturating_sub(56).max(10)),
                format_size(disk.size_bytes),
                disk.bus.label(),
                tag_text,
                model::elide(&app.contents(disk), 40)
            );
            let style = if current {
                theme::selected(true).add_modifier(Modifier::BOLD)
            } else if !disk.is_candidate() {
                theme::dimmed()
            } else {
                theme::text()
            };
            lines.push(Line::from(Span::styled(model::elide(&text, width), style)));
        }
        lines.push(Line::default());
        push_wrapped(&mut lines, DISK_NOTE, width.max(1), theme::muted());
    }
    frame.render_widget(Paragraph::new(lines).block(block(title, true)), area);
    return false;
}

pub(super) fn layout_pane(frame: &mut Frame, area: Rect, app: &mut DeployApp) -> bool {
    let title = widgets::pane_title("Layout", area.width, None);
    let inner = block(title.clone(), true).inner(area);
    app.page = inner.height as usize;
    let width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let kinds = LayoutKind::ALL;
    for (index, kind) in kinds.iter().enumerate() {
        let current = index == app.layout.cursor && !app.layout.editing_size;
        let selected = *kind == app.layout.kind;
        let marker = if current {
            ">"
        } else if selected {
            "*"
        } else {
            " "
        };
        let text = format!("{} {}", marker, kind.label());
        let style = if current {
            theme::selected(true).add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default().fg(theme::CYAN)
        } else {
            theme::text()
        };
        lines.push(Line::from(Span::styled(model::elide(&text, width), style)));
    }
    lines.push(Line::default());
    if app.layout.editing_size {
        let mut input = format!("C: size in GB: {}_", app.layout.c_size_text);
        if app.layout.kind == LayoutKind::Advanced {
            input.push_str(if app.layout.advanced_data {
                "   [x] add data D:"
            } else {
                "   [ ] add data D:"
            });
        }
        lines.push(Line::from(Span::styled(
            input,
            Style::default()
                .fg(theme::CYAN)
                .add_modifier(Modifier::BOLD),
        )));
    }
    if let Some(error) = app.layout.error.as_deref() {
        lines.push(Line::from(Span::styled(
            model::elide(error, width),
            Style::default().fg(theme::RED),
        )));
    }
    if let Ok(plan) = app.layout_plan() {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            "Partition plan (GPT)",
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
            lines.push(Line::from(Span::styled(
                model::elide(&text, width),
                theme::text(),
            )));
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
            .partition(crate::deploy::layout::Role::Windows)
            .map_or_else(|| String::from("-"), |part| format_size(part.size_bytes));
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
    frame.render_widget(Paragraph::new(lines).block(block(title, true)), area);
    return false;
}

pub(super) fn edition_pane(frame: &mut Frame, area: Rect, app: &mut DeployApp) -> bool {
    let title = widgets::pane_title("Edition", area.width, None);
    let inner = block(title.clone(), true).inner(area);
    app.page = inner.height as usize;
    let width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let default = crate::deploy::editions::default_edition_index(&app.editions);
    for index in 0..app.editions.len() {
        let current = index == app.edition_cursor;
        let marker = if current { ">" } else { " " };
        let text = format!("{marker} {}", app.edition_title(index));
        let style = if current {
            theme::selected(true).add_modifier(Modifier::BOLD)
        } else {
            theme::text()
        };
        let mut spans = vec![Span::styled(model::elide(&text, width), style)];
        if index == default {
            spans.push(Span::styled("  default", theme::muted()));
        }
        lines.push(Line::from(spans));
    }
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        "Editions come from the install image metadata.",
        theme::muted(),
    )));
    frame.render_widget(Paragraph::new(lines).block(block(title, true)), area);
    return false;
}

pub(super) fn tweaks_pane(
    frame: &mut Frame,
    sidebar: Rect,
    list: Rect,
    app: &mut DeployApp,
) -> bool {
    let search = app.search.as_ref().filter(|search| !search.is_empty());
    let focus_categories = app.tweaks_focus == TweaksFocus::Categories;
    let sidebar_title = widgets::pane_title("Categories", sidebar.width, None);
    let inner = block(sidebar_title.clone(), focus_categories).inner(sidebar);
    let width = inner.width as usize;
    let height = inner.height as usize;
    let offset = ui_layout::window(app.tweaks.category, 0, height.max(1));
    let mut sidebar_lines: Vec<Line> = Vec::new();
    for (index, pack) in app
        .tweaks
        .packs
        .iter()
        .enumerate()
        .skip(offset)
        .take(height)
    {
        let current = index == app.tweaks.category;
        let (selected, total) = app.tweaks.category_selected(index);
        let mut label = pack.meta.title.clone();
        if pack.meta.id == "security" {
            label.push(' ');
            label.push_str(theme::g().danger);
        }
        let right = format!("{selected}/{total}");
        sidebar_lines.push(widgets::category_row(
            &label,
            &right,
            width,
            current,
            focus_categories,
            search.is_some_and(|search| search.pack_has_hits(index)),
        ));
    }
    frame.render_widget(
        Paragraph::new(sidebar_lines).block(block(sidebar_title, focus_categories)),
        sidebar,
    );
    let Some(pack) = app.tweaks.packs.get(app.tweaks.category) else {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled("No tweak packs.", theme::muted())))
                .block(block(widgets::pane_title("Tweaks", list.width, None), true)),
            list,
        );
        return false;
    };
    let selected_count = pack
        .tweak
        .iter()
        .filter(|tweak| app.tweaks.selection.contains(&tweak.id))
        .count();
    let title = Line::from(vec![
        Span::styled(format!(" {} ", pack.meta.title), theme::title()),
        Span::styled(
            format!("{selected_count}/{} selected ", pack.tweak.len()),
            theme::muted(),
        ),
    ]);
    let list_block = block(title, !focus_categories);
    let inner = list_block.inner(list);
    let width = inner.width as usize;
    let height = inner.height as usize;
    app.page = height;
    let search = app.search.as_ref().filter(|search| !search.is_empty());
    let rows = model::rows(pack);
    let offset = ui_layout::window(app.tweaks.cursor, 0, height.max(1));
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut active = false;
    let focus = !focus_categories;
    for (position, row) in rows.iter().enumerate().skip(offset).take(height) {
        let current = position == app.tweaks.cursor;
        match row {
            model::Row::Group(name) => {
                lines.push(widgets::group_row(name, width, current && focus));
            }
            model::Row::Tweak(index) => {
                let Some(tweak) = pack.tweak.get(*index) else {
                    continue;
                };
                let selected = app.tweaks.selection.contains(&tweak.id);
                let na = model::gate_reason(tweak, app.tweaks.os, app.tweaks.build);
                let hit = search.is_some_and(|search| search.contains(app.tweaks.category, *index));
                let base = if current && focus && hit {
                    theme::selected(true)
                        .fg(theme::YELLOW)
                        .add_modifier(Modifier::BOLD)
                } else if current && focus {
                    theme::selected(true)
                } else if hit {
                    theme::search_match()
                } else if na.is_some() {
                    theme::dimmed().add_modifier(Modifier::DIM)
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
                if let Some(reason) = &na {
                    right.push((reason.clone(), Style::default().fg(theme::DIMMED)));
                }
                let (line, overflows) = widgets::tweak_row_line(
                    width,
                    &tweak.name,
                    spans,
                    right,
                    base,
                    current && focus,
                    app.tick,
                );
                active |= overflows;
                lines.push(line);
            }
        }
    }
    frame.render_widget(Paragraph::new(lines).block(list_block), list);
    return active;
}

pub(super) fn account_pane(frame: &mut Frame, area: Rect, app: &mut DeployApp) -> bool {
    let title = widgets::pane_title("Local account", area.width, None);
    let inner = block(title.clone(), true).inner(area);
    let width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    push_wrapped(&mut lines, ACCOUNT_NOTE, width, theme::muted());
    lines.push(Line::default());
    for field in [
        AccountField::Username,
        AccountField::Password,
        AccountField::Confirm,
        AccountField::Locale,
        AccountField::Keyboard,
        AccountField::Encryption,
    ] {
        let active = field == app.field;
        let (value, default_value) = match field {
            AccountField::Username => (app.username.clone(), false),
            AccountField::Password => ("*".repeat(app.password.chars().count()), false),
            AccountField::Confirm => ("*".repeat(app.password_confirm.chars().count()), false),
            AccountField::Locale => (app.locale_label(), app.locale.is_none()),
            AccountField::Keyboard => (app.keyboard_label(), app.keyboard.is_empty()),
            AccountField::Encryption => (
                app.encryption_label().to_owned(),
                app.encryption == EncryptionMode::Auto,
            ),
        };
        let marker = if active { ">" } else { " " };
        let text_field = matches!(
            field,
            AccountField::Username | AccountField::Password | AccountField::Confirm
        );
        let shown = if active && text_field {
            format!("{value}_")
        } else {
            value
        };
        let text = format!("{} {:<20} {}", marker, field.label(), shown);
        let style = if active {
            theme::selected(true).add_modifier(Modifier::BOLD)
        } else if default_value {
            theme::dimmed()
        } else {
            theme::text()
        };
        let mut spans = vec![Span::styled(model::elide(&text, width), style)];
        if field == AccountField::Encryption
            && let Some(outcome) = app.encryption_outcome()
        {
            spans.push(Span::styled(format!(" {outcome}"), theme::muted()));
        }
        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(lines).block(block(title, true)), area);
    return false;
}

fn push_indented(lines: &mut Vec<Line<'static>>, text: &str, width: usize, style: Style) {
    let mut wrapped: Vec<Line<'static>> = Vec::new();
    push_wrapped(&mut wrapped, text, width.saturating_sub(4).max(1), style);
    for mut line in wrapped {
        line.spans.insert(0, Span::raw("    "));
        lines.push(line);
    }
}

pub(super) fn wipe_pane(frame: &mut Frame, area: Rect, app: &mut DeployApp) -> bool {
    let title = widgets::pane_title("Existing contents", area.width, None);
    let inner = block(title.clone(), true).inner(area);
    app.page = inner.height as usize;
    let width = inner.width as usize;
    let mut header: Vec<Line<'static>> = Vec::new();
    if let Some(disk) = app.selected_disk() {
        push_wrapped(
            &mut header,
            &format!(
                "Disk {}: {} ({}) — {}",
                disk.number,
                disk.model,
                format_size(disk.size_bytes),
                app.contents(disk)
            ),
            width.max(1),
            theme::text(),
        );
    }
    header.push(Line::default());
    let options = app.wipe_options();
    let mut blocks: Vec<(usize, usize, Vec<Line<'static>>)> = Vec::new();
    let mut line_cursor = 0usize;
    for (index, option) in options.iter().enumerate() {
        let current = index == app.wipe_cursor;
        let marker = if current { ">" } else { " " };
        let text = format!("{} {}", marker, option.label());
        let style = if current {
            if option.is_destructive() {
                theme::oneway_style().bg(theme::SELECT_BG)
            } else {
                theme::selected(true).add_modifier(Modifier::BOLD)
            }
        } else if option.is_destructive() {
            theme::oneway_style()
        } else {
            theme::text()
        };
        let mut block_lines: Vec<Line<'static>> = Vec::new();
        block_lines.push(Line::from(Span::styled(model::elide(&text, width), style)));
        push_indented(&mut block_lines, option.detail(), width, theme::muted());
        if *option == WipeOption::Preserve {
            push_indented(
                &mut block_lines,
                plan::WINDOWS_OLD_NOTE,
                width,
                Style::default().fg(theme::YELLOW),
            );
        }
        let start = line_cursor;
        line_cursor += block_lines.len();
        blocks.push((start, line_cursor, block_lines));
    }
    if !options.contains(&WipeOption::Preserve) {
        let mut block_lines: Vec<Line<'static>> = vec![Line::default()];
        push_wrapped(
            &mut block_lines,
            NO_PRESERVE_NOTE,
            width.max(1),
            theme::muted(),
        );
        let start = line_cursor;
        line_cursor += block_lines.len();
        blocks.push((start, line_cursor, block_lines));
    }
    let total = line_cursor;
    let viewport = (inner.height as usize).saturating_sub(header.len()).max(1);
    let offset = if total <= viewport || blocks.is_empty() {
        0
    } else {
        let cursor = app.wipe_cursor.min(blocks.len() - 1);
        let (start, end, _) = &blocks[cursor];
        let mut candidate = if *end > viewport {
            end.saturating_sub(viewport)
        } else {
            0
        };
        if *start < candidate {
            candidate = *start;
        }
        candidate.min(total.saturating_sub(viewport))
    };
    let mut visible = header;
    for (start, end, block_lines) in blocks {
        if end <= offset || start >= offset + viewport {
            continue;
        }
        let skip = offset.saturating_sub(start);
        let take = (offset + viewport).saturating_sub(start.max(offset));
        visible.extend(block_lines.into_iter().skip(skip).take(take));
    }
    frame.render_widget(Paragraph::new(visible).block(block(title, true)), area);
    return false;
}

pub(super) fn unlock_pane(frame: &mut Frame, area: Rect, app: &mut DeployApp) -> bool {
    let title = widgets::pane_title("Unlock your old Windows", area.width, None);
    let inner = block(title.clone(), true).inner(area);
    let width = (inner.width as usize).max(1);
    let mut lines: Vec<Line<'static>> = Vec::new();
    push_wrapped(
        &mut lines,
        "Your old Windows encrypted this disk. To keep your files, enter its recovery key (48 digits).",
        width,
        theme::text(),
    );
    lines.push(Line::default());
    for id in app.old_install().into_iter().flat_map(|old| &old.key_ids) {
        push_wrapped(&mut lines, &format!("Key ID: {id}"), width, theme::text());
    }
    lines.push(Line::from(Span::styled(
        format!("> {}_", app.recovery_key_text()),
        theme::selected(true).add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::default());
    push_wrapped(&mut lines, UNLOCK_NOTE, width, theme::muted());
    if app.predeclared.is_none() {
        push_wrapped(
            &mut lines,
            "No key? Go back and choose a wipe. That erases the old files.",
            width,
            theme::muted(),
        );
    }
    frame.render_widget(Paragraph::new(lines).block(block(title, true)), area);
    return false;
}

pub(super) fn review_pane(frame: &mut Frame, area: Rect, app: &mut DeployApp) -> bool {
    let erase = app.erases();
    let title = if erase {
        widgets::pane_title("Erase disk confirmation", area.width, Some(theme::RED))
    } else {
        widgets::pane_title("Review", area.width, None)
    };
    let inner = block(title.clone(), true).inner(area);
    let width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    for line in app.review_lines() {
        let style = if erase
            && (line.starts_with("All data")
                || line.starts_with("Existing content")
                || line.starts_with("Wipe method"))
        {
            theme::oneway_style()
        } else if line.starts_with("  ") {
            Style::default().fg(theme::MUTED)
        } else {
            theme::text()
        };
        match app
            .encryption_outcome()
            .and_then(|outcome| Some((line.strip_suffix(outcome)?, outcome)))
        {
            Some((start, outcome)) if start.starts_with("Disk encryption:") => {
                lines.push(Line::from(vec![
                    Span::styled(start.to_owned(), style),
                    Span::styled(outcome, theme::muted()),
                ]));
            }
            _ => push_wrapped(&mut lines, &line, width.max(1), style),
        }
    }
    let inner_height = inner.height as usize;
    let body_height = inner_height.saturating_sub(1);
    app.page = body_height;
    let max_scroll = lines.len().saturating_sub(body_height);
    app.confirm_scroll = app.confirm_scroll.min(max_scroll);
    let mut visible: Vec<Line<'static>> = Vec::new();
    if body_height > 0 {
        visible.extend(lines.into_iter().skip(app.confirm_scroll).take(body_height));
    }
    if inner_height > 0 {
        let mut prompt = String::from(if erase {
            "y/Enter erase this disk    n/Esc back    s save"
        } else {
            "y/Enter start install    n/Esc back    s save"
        });
        if max_scroll > 0 {
            prompt.push_str("    j/k ↑↓ scroll");
        }
        visible.push(Line::from(Span::styled(
            prompt,
            Style::default()
                .fg(theme::YELLOW)
                .add_modifier(Modifier::BOLD),
        )));
    }
    frame.render_widget(Paragraph::new(visible).block(block(title, true)), area);
    return false;
}

pub(super) fn shell_pane(frame: &mut Frame, area: Rect, _app: &mut DeployApp) -> bool {
    let title = widgets::pane_title("WinPE console", area.width, None);
    let width = (block(title.clone(), true).inner(area).width as usize).max(1);
    let mut lines: Vec<Line<'static>> = Vec::new();
    push_wrapped(&mut lines, SHELL_LINE_1, width, theme::text());
    lines.push(Line::default());
    push_wrapped(&mut lines, SHELL_LINE_2, width, theme::muted());
    frame.render_widget(Paragraph::new(lines).block(block(title, true)), area);
    return false;
}

pub(super) fn firmware_pane(frame: &mut Frame, area: Rect, _app: &mut DeployApp) -> bool {
    let title = widgets::pane_title("Unsupported firmware", area.width, Some(theme::RED));
    let lines = vec![
        Line::from(Span::styled(FIRMWARE_LINE, theme::oneway_style())),
        Line::default(),
        Line::from(Span::styled(FIRMWARE_REBOOT, theme::text())),
    ];
    frame.render_widget(Paragraph::new(lines).block(block(title, true)), area);
    return false;
}

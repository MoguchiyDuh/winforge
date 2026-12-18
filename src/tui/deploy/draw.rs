use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use crate::deploy::intl;
use crate::tui::about::About;
use crate::tui::deploy::app::{
    AccountField, DeployApp, DeployModal, PickerKind, Screen, TweaksFocus, help_lines,
};
use crate::deploy::layout::{LayoutKind, format_size};
use crate::deploy::plan::is_home_edition;
use crate::tui::deploy::plan;
use crate::tui::layout as ui_layout;
use crate::tui::widgets::{self, block, push_about, push_wrapped};
use crate::tui::{model, theme};

const DISK_NOTE: &str =
    "Only internal disks that aren't removable can be targeted. Other disks are never touched. You confirm the target again before erasing.";
const WIPE_NOTE: &str =
    "Choose a wipe method yourself. Secure erase needs drive firmware support and never falls back to another method.";
const ACCOUNT_NOTE: &str =
    "The answer file creates a local account, not a Microsoft account.";
const SHELL_LINE_1: &str =
    "Shell mode drops to a WinPE console with winforge's tools on PATH.";
const SHELL_LINE_2: &str =
    "winforge changes nothing in this mode. The WinPE console isn't available yet.";
const FIRMWARE_LINE: &str = "This PC booted from a legacy BIOS. winforge only installs in UEFI/GPT mode.";
const FIRMWARE_REBOOT: &str =
    "Reboot in UEFI mode (turn off CSM/legacy boot), then run winforge again.";

pub fn draw(frame: &mut Frame, app: &mut DeployApp) {
    let area = frame.area();
    app.marquee_active = false;
    app.about_rect = None;
    let shell = ui_layout::shell(area);
    header_line(frame, shell.header, app);
    let about_shown = ui_layout::about_visible(shell.body.width, app.about_forced);
    let active = match app.screen {
        Screen::Disk => framed_pane(frame, shell.body, app, about_shown, disk_pane),
        Screen::Layout => framed_pane(frame, shell.body, app, about_shown, layout_pane),
        Screen::Edition => framed_pane(frame, shell.body, app, about_shown, edition_pane),
        Screen::Tweaks => tweaks_screen(frame, shell.body, app, about_shown),
        Screen::Account => framed_pane(frame, shell.body, app, about_shown, account_pane),
        Screen::Wipe => framed_pane(frame, shell.body, app, about_shown, wipe_pane),
        Screen::Confirm => framed_pane(frame, shell.body, app, about_shown, confirm_pane),
        Screen::Shell => framed_pane(frame, shell.body, app, about_shown, shell_pane),
        Screen::FirmwareBlocked => {
            framed_pane(frame, shell.body, app, about_shown, firmware_pane)
        }
    };
    if active {
        app.marquee_active = true;
    }
    widgets::log_pane(frame, shell.log);
    if footer_line(frame, shell.footer, app) {
        app.marquee_active = true;
    }
    if let Some(modal) = app.modal {
        match modal {
            DeployModal::Help => help_overlay(frame, area),
            DeployModal::FullLog => {
                widgets::full_log(frame, area, &mut app.log_scroll, &mut app.log_x)
            }
            DeployModal::FullAbout => full_about(frame, area, app),
        }
    }
    if app.picker.is_some() {
        picker_overlay(frame, area, app);
    }
}

fn framed_pane(
    frame: &mut Frame,
    area: Rect,
    app: &mut DeployApp,
    about_shown: bool,
    render: fn(&mut Frame, Rect, &mut DeployApp) -> bool,
) -> bool {
    let (content, about_rect, overlay) = ui_layout::about_split(area, about_shown);
    let active = render(frame, content, app);
    if let Some(rect) = about_rect {
        if overlay {
            frame.render_widget(Clear, rect);
        }
        about_pane(frame, rect, app);
    }
    return active;
}

fn tweaks_screen(frame: &mut Frame, area: Rect, app: &mut DeployApp, about_shown: bool) -> bool {
    let shell = ui_layout::body(area, about_shown);
    let active = tweaks_pane(frame, shell.sidebar, shell.list, app);
    if let Some(rect) = shell.about {
        about_pane(frame, rect, app);
    } else if let Some(rect) = ui_layout::about_overlay(shell.list, about_shown) {
        frame.render_widget(Clear, rect);
        about_pane(frame, rect, app);
    }
    return active;
}

fn header_line(frame: &mut Frame, area: Rect, app: &DeployApp) {
    let tier_color = match app.tier {
        crate::deploy::plan::InteractionTier::Auto => theme::GREEN,
        crate::deploy::plan::InteractionTier::Guided => theme::CYAN,
        crate::deploy::plan::InteractionTier::Shell => theme::YELLOW,
    };
    let mut spans = widgets::brand_spans();
    spans.push(Span::styled(" · deploy · ", theme::dimmed()));
    spans.push(Span::styled(
        format!("mode: {}", app.tier_label()),
        Style::default().fg(tier_color),
    ));
    spans.push(Span::styled(" · firmware: ", theme::dimmed()));
    spans.push(Span::styled(
        app.firmware.label(),
        Style::default().fg(if app.firmware.is_uefi() {
            theme::GREEN
        } else {
            theme::YELLOW
        }),
    ));
    if let Some(disk) = app.selected_disk() {
        spans.push(Span::styled(" · target: ", theme::dimmed()));
        spans.push(Span::styled(
            format!(
                "disk {} {} ({})",
                disk.number,
                model::elide(&disk.model, 24),
                format_size(disk.size_bytes)
            ),
            theme::text(),
        ));
    } else {
        spans.push(Span::styled(
            " · no target disk selected",
            Style::default().fg(theme::RED),
        ));
    }
    let _ = widgets::header_bar(frame, area, spans, app.tweaks.active_tier());
}

fn footer_line(frame: &mut Frame, area: Rect, app: &DeployApp) -> bool {
    let keys = if let Some(picker) = &app.picker {
        match picker.kind {
            PickerKind::Locale => "Type to search  ↑↓ move  Enter select  Esc cancel",
            PickerKind::Keyboard => {
                "Type to search  ↑↓ move  Tab toggle  Enter apply  Esc cancel"
            }
        }
    } else if app.screen == Screen::Layout && app.layout.editing_size {
        if app.layout.kind == LayoutKind::Advanced {
            "Type size  D data  Enter apply  Esc cancel"
        } else {
            "Type size  Enter apply  Esc cancel"
        }
    } else {
        match app.screen {
            Screen::Disk => {
                "↑↓ move  Enter select  T mode  Esc/Q quit  ? help  I about  Shift+I full  L log"
            }
            Screen::Layout => {
                "↑↓ move  Enter choose  Esc back  T mode  Q quit  ? help  I about  Shift+I full  L log"
            }
            Screen::Edition => {
                "↑↓ move  Enter select  Esc back  T mode  Q quit  ? help  I about  Shift+I full  L log"
            }
            Screen::Tweaks => {
                "↑↓ move  ←→ pane  Space toggle  A all  Shift+A everywhere  C/0 clear  1/2/3 or M/S/Shift+M preset  Enter continue  T mode  ? help  I about  Shift+I full  L log"
            }
            Screen::Account => "Tab next field  Enter/Space picker or continue  Esc back",
            Screen::Wipe => {
                "↑↓ move  Enter choose  Esc back  T mode  Q quit  ? help  I about  Shift+I full  L log"
            }
            Screen::Confirm => {
                "Y/Enter erase  N/Esc back  ↑↓ scroll  ? help  I about  Shift+I full  L log"
            }
            Screen::Shell => {
                "Enter choose  T mode  Esc/Q cancel  ? help  I about  Shift+I full  L log"
            }
            Screen::FirmwareBlocked => {
                "Enter/Esc/Q exit  ? help  I about  Shift+I full  L log"
            }
        }
    };
    let left = widgets::legend_spans();
    let (right, style) = match app.notice.as_deref() {
        Some(notice) => (notice.to_string(), Style::default().fg(theme::YELLOW)),
        None => (keys.to_string(), theme::dimmed()),
    };
    return widgets::footer_bar(frame, area, left, right, style, app.tick);
}

fn disk_pane(frame: &mut Frame, area: Rect, app: &mut DeployApp) -> bool {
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
                model::elide(&disk.model, width.saturating_sub(56).max(10)),
                format_size(disk.size_bytes),
                disk.bus.label(),
                tag_text,
                model::elide(&disk.content_label(), 40)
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
        lines.push(Line::from(Span::styled(DISK_NOTE, theme::muted())));
    }
    frame.render_widget(Paragraph::new(lines).block(block(title, true)), area);
    return false;
}

fn layout_pane(frame: &mut Frame, area: Rect, app: &mut DeployApp) -> bool {
    let title = widgets::pane_title("Layout", area.width, None);
    let inner = block(title.clone(), true).inner(area);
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
            lines.push(Line::from(Span::styled(model::elide(&text, width), theme::text())));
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
    frame.render_widget(Paragraph::new(lines).block(block(title, true)), area);
    return false;
}

fn edition_pane(frame: &mut Frame, area: Rect, app: &mut DeployApp) -> bool {
    let title = widgets::pane_title("Edition", area.width, None);
    let inner = block(title.clone(), true).inner(area);
    let width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (index, edition) in app.editions.iter().enumerate() {
        let current = index == app.edition_cursor;
        let marker = if current { ">" } else { " " };
        let default = if index == crate::deploy::editions::default_edition_index(&app.editions)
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
        lines.push(Line::from(Span::styled(model::elide(&text, width), style)));
    }
    if let Some(edition) = app.editions.get(app.edition_cursor)
        && is_home_edition(&edition.label())
    {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            plan::HOME_OOBE_CAVEAT,
            Style::default().fg(theme::YELLOW),
        )));
    }
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        "Editions come from the install image metadata.",
        theme::muted(),
    )));
    frame.render_widget(Paragraph::new(lines).block(block(title, true)), area);
    return false;
}

fn tweaks_pane(frame: &mut Frame, sidebar: Rect, list: Rect, app: &DeployApp) -> bool {
    let focus_categories = app.tweaks_focus == TweaksFocus::Categories;
    let sidebar_title = widgets::pane_title("Categories", sidebar.width, None);
    let inner = block(sidebar_title.clone(), focus_categories).inner(sidebar);
    let width = inner.width as usize;
    let height = inner.height as usize;
    let offset = ui_layout::window(app.tweaks.category, 0, height.max(1));
    let mut sidebar_lines: Vec<Line> = Vec::new();
    for (index, pack) in app.tweaks.packs.iter().enumerate().skip(offset).take(height) {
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
            false,
        ));
    }
    frame.render_widget(
        Paragraph::new(sidebar_lines).block(block(sidebar_title, focus_categories)),
        sidebar,
    );
    let Some(pack) = app.tweaks.packs.get(app.tweaks.category) else {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled("No tweak packs.", theme::muted())))
                .block(block(
                    widgets::pane_title("Tweaks", list.width, None),
                    true,
                )),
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
                let base = if current && focus {
                    theme::selected(true)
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
                lines.push(widgets::tweak_row_line(
                    width,
                    &tweak.name,
                    spans,
                    right,
                    base,
                    current && focus,
                    app.tick,
                    &mut active,
                ));
            }
        }
    }
    frame.render_widget(Paragraph::new(lines).block(list_block), list);
    return active;
}

fn account_pane(frame: &mut Frame, area: Rect, app: &mut DeployApp) -> bool {
    let title = widgets::pane_title("Local account", area.width, None);
    let inner = block(title.clone(), true).inner(area);
    let width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    push_wrapped(&mut lines, ACCOUNT_NOTE, width, theme::muted());
    push_wrapped(&mut lines, plan::HOME_OOBE_CAVEAT, width, theme::muted());
    lines.push(Line::default());
    for field in [
        AccountField::Username,
        AccountField::Password,
        AccountField::Confirm,
        AccountField::Locale,
        AccountField::Keyboard,
    ] {
        let active = field == app.field;
        let (value, default_value) = match field {
            AccountField::Username => (app.username.clone(), false),
            AccountField::Password => ("*".repeat(app.password.chars().count()), false),
            AccountField::Confirm => ("*".repeat(app.password_confirm.chars().count()), false),
            AccountField::Locale => (app.locale_label(), app.locale.is_none()),
            AccountField::Keyboard => (app.keyboard_label(), app.keyboard.is_empty()),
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
        lines.push(Line::from(Span::styled(model::elide(&text, width), style)));
    }
    frame.render_widget(Paragraph::new(lines).block(block(title, true)), area);
    return false;
}

fn wipe_pane(frame: &mut Frame, area: Rect, app: &mut DeployApp) -> bool {
    let title = widgets::pane_title("Existing contents", area.width, None);
    let inner = block(title.clone(), true).inner(area);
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
                disk.content_label()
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
        block_lines.push(Line::from(Span::styled(
            model::elide(&text, width),
            style,
        )));
        push_wrapped(
            &mut block_lines,
            &format!("    {}", option.detail()),
            width.max(1),
            theme::muted(),
        );
        let start = line_cursor;
        line_cursor += block_lines.len();
        blocks.push((start, line_cursor, block_lines));
    }
    let total = line_cursor;
    let viewport = (inner.height as usize)
        .saturating_sub(header.len())
        .max(1);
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
fn confirm_pane(frame: &mut Frame, area: Rect, app: &mut DeployApp) -> bool {
    let title = widgets::pane_title(
        "Erase disk confirmation",
        area.width,
        Some(theme::RED),
    );
    let inner = block(title.clone(), true).inner(area);
    let width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    for line in app.wipe_lines() {
        let style = if line.starts_with("All data")
            || line.starts_with("Only your selected")
            || line.starts_with("Existing content")
            || line.starts_with("Wipe method")
        {
            theme::oneway_style()
        } else if line.starts_with("  ") {
            Style::default().fg(theme::MUTED)
        } else {
            theme::text()
        };
        push_wrapped(&mut lines, &line, width.max(1), style);
    }
    let inner_height = inner.height as usize;
    let body_height = inner_height.saturating_sub(1);
    let max_scroll = lines.len().saturating_sub(body_height);
    app.confirm_scroll = app.confirm_scroll.min(max_scroll);
    let mut visible: Vec<Line<'static>> = Vec::new();
    if body_height > 0 {
        visible.extend(
            lines
                .into_iter()
                .skip(app.confirm_scroll)
                .take(body_height),
        );
    }
    if inner_height > 0 {
        visible.push(Line::from(Span::styled(
            if max_scroll > 0 {
                "Y/Enter erase this disk    N/Esc back    ↑↓ scroll"
            } else {
                "Y/Enter erase this disk    N/Esc back"
            },
            Style::default()
                .fg(theme::YELLOW)
                .add_modifier(Modifier::BOLD),
        )));
    }
    frame.render_widget(Paragraph::new(visible).block(block(title, true)), area);
    return false;
}
fn shell_pane(frame: &mut Frame, area: Rect, _app: &mut DeployApp) -> bool {
    let title = widgets::pane_title("WinPE console", area.width, None);
    let lines = vec![
        Line::from(Span::styled(SHELL_LINE_1, theme::text())),
        Line::default(),
        Line::from(Span::styled(SHELL_LINE_2, theme::muted())),
    ];
    frame.render_widget(Paragraph::new(lines).block(block(title, true)), area);
    return false;
}

fn firmware_pane(frame: &mut Frame, area: Rect, _app: &mut DeployApp) -> bool {
    let title = widgets::pane_title(
        "Unsupported firmware",
        area.width,
        Some(theme::RED),
    );
    let lines = vec![
        Line::from(Span::styled(FIRMWARE_LINE, theme::oneway_style())),
        Line::default(),
        Line::from(Span::styled(FIRMWARE_REBOOT, theme::text())),
    ];
    frame.render_widget(Paragraph::new(lines).block(block(title, true)), area);
    return false;
}

fn about_content(app: &DeployApp, width: usize) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    match app.screen {
        Screen::Tweaks => {
            if let Some((category, tweak_index)) = app.tweaks.hovered()
                && let Some(pack) = app.tweaks.packs.get(category)
                && let Some(tweak) = pack.tweak.get(tweak_index)
            {
                let about = About {
                    pack,
                    tweak,
                    eval: None,
                    os: app.tweaks.os,
                    build: app.tweaks.build,
                };
                push_about(&mut lines, &about, width);
            } else {
                lines.push(Line::from(Span::styled(
                    "Select a tweak to read about it.",
                    theme::dimmed(),
                )));
            }
        }
        Screen::Disk => {
            push_wrapped(&mut lines, "Target disk", width, theme::title());
            if let Some(disk) = app.disks.get(app.disk_cursor) {
                push_wrapped(
                    &mut lines,
                    &format!("Disk {}: {}", disk.number, disk.model),
                    width,
                    theme::text(),
                );
                push_wrapped(
                    &mut lines,
                    &format!(
                        "{} · {} · {}",
                        format_size(disk.size_bytes),
                        disk.bus.label(),
                        if disk.removable {
                            "removable"
                        } else {
                            "fixed"
                        }
                    ),
                    width,
                    theme::muted(),
                );
                push_wrapped(
                    &mut lines,
                    &disk.content_label(),
                    width,
                    theme::muted(),
                );
            } else {
                push_wrapped(
                    &mut lines,
                    "No physical disks found.",
                    width,
                    Style::default().fg(theme::RED),
                );
            }
        }
        Screen::Layout => {
            let kinds = LayoutKind::ALL;
            if let Some(kind) = kinds.get(app.layout.cursor) {
                push_wrapped(&mut lines, kind.label(), width, theme::title());
                push_wrapped(&mut lines, kind.description(), width, theme::text());
            }
        }
        Screen::Edition => {
            if let Some(edition) = app.editions.get(app.edition_cursor) {
                push_wrapped(&mut lines, &edition.label(), width, theme::title());
                if !edition.edition_id.is_empty() {
                    push_wrapped(
                        &mut lines,
                        &format!("Edition ID: {}", edition.edition_id),
                        width,
                        theme::muted(),
                    );
                }
                if let Some(build) = edition.build {
                    push_wrapped(
                        &mut lines,
                        &format!("Build: {}", model::build_label(build)),
                        width,
                        theme::muted(),
                    );
                }
                lines.push(Line::default());
                let description = if edition.description.trim().is_empty() {
                    "No description in image metadata."
                } else {
                    edition.description.as_str()
                };
                push_wrapped(&mut lines, description, width, theme::text());
                if is_home_edition(&edition.label()) {
                    lines.push(Line::default());
                    push_wrapped(
                        &mut lines,
                        plan::HOME_OOBE_CAVEAT,
                        width,
                        Style::default().fg(theme::YELLOW),
                    );
                }
            } else {
                push_wrapped(
                    &mut lines,
                    plan::NO_EDITIONS_MESSAGE,
                    width,
                    Style::default().fg(theme::RED),
                );
            }
        }
        Screen::Account => {
            push_wrapped(&mut lines, "Local account", width, theme::title());
            push_wrapped(
                &mut lines,
                "Username: up to 20 characters. Letters, digits, . _ - and spaces are allowed. It can't end with a period or use a reserved device name.",
                width,
                theme::muted(),
            );
            push_wrapped(
                &mut lines,
                "Password: up to 127 characters and no control characters. Both entries must match. It is stored only in the protected answer file.",
                width,
                theme::muted(),
            );
            push_wrapped(
                &mut lines,
                &format!(
                    "Locale/region: {} — picked from a searchable list of names. If not set, Windows uses its default.",
                    app.locale_label()
                ),
                width,
                theme::muted(),
            );
            push_wrapped(
                &mut lines,
                &format!(
                    "Keyboard layout: {} — picked from a searchable list of names (Tab toggles multiple layouts). If not set, Windows uses its default.",
                    app.keyboard_label()
                ),
                width,
                theme::muted(),
            );
            push_wrapped(
                &mut lines,
                plan::HOME_OOBE_CAVEAT,
                width,
                Style::default().fg(theme::YELLOW),
            );
        }
        Screen::Wipe => {
            push_wrapped(&mut lines, "Existing contents", width, theme::title());
            push_wrapped(&mut lines, WIPE_NOTE, width, theme::muted());
        }
        Screen::Confirm => {
            push_wrapped(&mut lines, "Erase disk confirmation", width, theme::title());
            push_wrapped(
                &mut lines,
                "Nothing is changed until you confirm.",
                width,
                theme::muted(),
            );
        }
        Screen::Shell => {
            push_wrapped(&mut lines, "WinPE console", width, theme::title());
            push_wrapped(
                &mut lines,
                "No disk changes are made in Shell mode.",
                width,
                theme::muted(),
            );
        }
        Screen::FirmwareBlocked => {
            push_wrapped(
                &mut lines,
                "Unsupported firmware",
                width,
                theme::title().fg(theme::RED),
            );
            push_wrapped(&mut lines, "No disk was touched.", width, theme::muted());
        }
    }
    return lines;
}

fn about_pane(frame: &mut Frame, area: Rect, app: &mut DeployApp) {
    let key = app.about_cursor_key();
    if app.about_key != Some(key) {
        app.about_key = Some(key);
        app.about_scroll = 0;
    }
    let mut scroll = app.about_scroll;
    let inner = widgets::about_pane(frame, area, &mut scroll, |width| about_content(app, width));
    app.about_scroll = scroll;
    app.about_rect = Some(inner);
}

fn full_about(frame: &mut Frame, area: Rect, app: &mut DeployApp) {
    let mut scroll = app.about_full_scroll;
    widgets::full_about(frame, area, &mut scroll, |width| about_content(app, width));
    app.about_full_scroll = scroll;
}

fn help_overlay(frame: &mut Frame, area: Rect) {
    let help = help_lines();
    widgets::help_overlay(frame, area, &help);
}

fn picker_overlay(frame: &mut Frame, area: Rect, app: &mut DeployApp) {
    let Some(picker) = &mut app.picker else {
        return;
    };
    let rect = ui_layout::overlay(area, 76, 20);
    let title = match picker.kind {
        PickerKind::Locale => format!(" {} · {} ", picker.kind.title(), picker.matches.len()),
        PickerKind::Keyboard => format!(
            " {} · {} selected · {} ",
            picker.kind.title(),
            picker.selected.len(),
            picker.matches.len()
        ),
    };
    let hint = match picker.kind {
        PickerKind::Locale => " Type to search · ↑↓ move · Enter select · Esc cancel ",
        PickerKind::Keyboard => {
            " Type to search · ↑↓ move · Tab toggle · Enter apply · Esc cancel "
        }
    };
    let picker_block = block(Line::from(Span::styled(title, theme::title())), true).title(
        Line::from(Span::styled(hint, theme::dimmed())).right_aligned(),
    );
    let inner = picker_block.inner(rect);
    let width = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let query = format!("Search: {}_", picker.query);
    lines.push(Line::from(Span::styled(
        model::elide(&query, width),
        theme::text(),
    )));
    lines.push(Line::default());
    let list_height = (inner.height as usize).saturating_sub(2).max(1);
    picker.offset = ui_layout::window(picker.cursor, picker.offset, list_height);
    if picker.matches.is_empty() {
        lines.push(Line::from(Span::styled("No matches.", theme::dimmed())));
    } else {
        for (row, index) in picker
            .matches
            .iter()
            .enumerate()
            .skip(picker.offset)
            .take(list_height)
        {
            let name = match picker.kind {
                PickerKind::Locale => intl::LOCALES.get(*index).map(|entry| entry.name),
                PickerKind::Keyboard => intl::KEYBOARDS.get(*index).map(|entry| entry.name),
            }
            .unwrap_or("");
            let current = row == picker.cursor;
            let marker = if current { ">" } else { " " };
            let checkbox = match picker.kind {
                PickerKind::Locale => "",
                PickerKind::Keyboard => {
                    if picker.selected.contains(index) {
                        "[x] "
                    } else {
                        "[ ] "
                    }
                }
            };
            let text = format!("{marker} {checkbox}{name}");
            let style = if current {
                theme::selected(true).add_modifier(Modifier::BOLD)
            } else {
                theme::text()
            };
            lines.push(Line::from(Span::styled(model::elide(&text, width), style)));
        }
    }
    frame.render_widget(Clear, rect);
    frame.render_widget(Paragraph::new(lines).block(picker_block), rect);
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::tui::deploy::app::{AccountField, DeployApp, DeployModal, Screen};
    use crate::deploy::detect::FirmwareMode;
    use crate::deploy::disks::{Bus, Disk, Volume};
    use crate::deploy::editions::Edition;
    use crate::deploy::plan::InteractionTier;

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
            size_bytes: 500 * crate::deploy::layout::GIB,
            bus: Bus::Nvme,
            removable: false,
            partitioned: true,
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
                build: None,
            },
            Edition {
                index: 2,
                name: String::from("Windows 11 Pro"),
                edition_id: String::from("Professional"),
                display_name: String::from("Windows 11 Pro"),
                description: String::new(),
                build: None,
            },
        ];
        return DeployApp::new(
            vec![pack],
            vec![disk],
            editions,
            Some(InteractionTier::Guided),
            None,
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
        assert!(text.contains("mode: Guided"));
        assert!(text.contains("Test NVMe"));
        assert!(text.contains("Target disk"));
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
        assert!(text.contains("Partition plan"));
        app.screen = Screen::Account;
        let text = render(&mut app, 120, 32);
        assert!(text.contains("Local account"));
        assert!(text.contains("Username"));
        assert!(text.contains("Locale/region"));
        assert!(text.contains("Keyboard layout"));
        assert!(text.contains("Windows default"));
        assert!(text.contains("Windows Home still"));
        assert!(text.contains("Locale/region: Windows default"), "{text}");
        assert!(text.contains("Keyboard layout: Windows"), "{text}");
        app.about_forced = true;
        let wide_account = render(&mut app, 240, 40);
        assert!(wide_account.contains(
            "Windows Home still needs internet access to finish setup."
        ));
        app.about_forced = false;
        app.screen = Screen::Wipe;
        let text = render(&mut app, 140, 40);
        assert!(text.contains("Quick — remove partitions"));
        assert!(text.contains("Overwrite — zero every sector"));
        assert!(text.contains("Secure erase — drive firmware erase"));
        assert!(text.contains("Preserve — keep your selected old files"));
        assert!(text.contains("Cancel deploy"));
        assert!(text.contains("never falls back to"));
        app.screen = Screen::Confirm;
        let text = render(&mut app, 140, 40);
        assert!(text.contains("Erase disk confirmation"));
        assert!(text.contains("Wipe method: Secure erase"));
        assert!(text.contains("Other disks are not touched"));
        app.screen = Screen::Shell;
        let text = render(&mut app, 100, 24);
        assert!(text.contains("WinPE console"));
        app.screen = Screen::FirmwareBlocked;
        let text = render(&mut app, 100, 24);
        assert!(text.contains("UEFI/GPT mode"));
    }

    #[test]
    fn wipe_screen_scrolls_to_keep_cursor_and_details_visible() {
        let mut app = app();
        app.screen = Screen::Wipe;
        app.wipe_cursor = 0;
        let top = render(&mut app, 80, 24);
        assert!(top.contains("Quick — remove partitions"), "{top}");
        assert!(!top.contains("Cancel deploy"), "{top}");
        app.wipe_cursor = app.wipe_options().len() - 1;
        let bottom = render(&mut app, 80, 24);
        assert!(bottom.contains("Cancel deploy"), "{bottom}");
        assert!(bottom.contains("Stop and change nothing."), "{bottom}");
        return;
    }

    #[test]
    fn confirm_screen_wraps_scrolls_and_keeps_prompt_visible() {
        let mut app = app();
        app.screen = Screen::Wipe;
        app.wipe_cursor = 2;
        app.confirm_wipe();
        assert_eq!(app.screen, Screen::Confirm);
        let wide = render(&mut app, 200, 40);
        assert!(wide.contains("firmware support"), "{wide}");
        assert!(wide.contains("nothing falls back"), "{wide}");
        assert!(wide.contains("Y/Enter erase this disk"), "{wide}");
        let narrow = render(&mut app, 80, 24);
        assert!(narrow.contains("Y/Enter erase this disk"), "{narrow}");
        assert!(narrow.contains("↑↓ scroll"), "{narrow}");
        app.confirm_scroll = 999;
        let scrolled = render(&mut app, 80, 24);
        assert!(scrolled.contains("All data on this disk is erased."), "{scrolled}");
        assert!(scrolled.contains("Y/Enter erase this disk"), "{scrolled}");
        app.confirm_scroll = 0;
        app.handle_key(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Char('j'),
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        assert_eq!(app.confirm_scroll, 1);
        app.handle_key(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Char('k'),
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        assert_eq!(app.confirm_scroll, 0);
        return;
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
        app.about_forced = true;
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
        app.modal = Some(DeployModal::Help);
        let _ = render(&mut app, 40, 12);
        let _ = render(&mut app, 12, 6);
        app.modal = Some(DeployModal::FullAbout);
        let _ = render(&mut app, 40, 12);
        let _ = render(&mut app, 12, 6);
        app.modal = Some(DeployModal::FullLog);
        let _ = render(&mut app, 40, 12);
        let _ = render(&mut app, 12, 6);
        app.modal = None;
        app.screen = Screen::Account;
        app.field = AccountField::Locale;
        app.handle_key(ratatui::crossterm::event::KeyEvent::new(
            ratatui::crossterm::event::KeyCode::Enter,
            ratatui::crossterm::event::KeyModifiers::NONE,
        ));
        assert!(app.picker.is_some());
        let _ = render(&mut app, 40, 12);
        let _ = render(&mut app, 24, 10);
        let _ = render(&mut app, 12, 6);
    }

    #[test]
    fn about_pane_toggles_and_full_about_has_scroll_hint() {
        let mut wide_app = app();
        wide_app.screen = Screen::Tweaks;
        let wide = render(&mut wide_app, 140, 30);
        assert!(wide.contains("About"));
        assert!(wide.contains("I about  Shift+I full"));
        let mut narrow = app();
        narrow.screen = Screen::Tweaks;
        let hidden = render(&mut narrow, 80, 24);
        assert!(!hidden.contains("I about  Shift+I full"));
        narrow.about_forced = true;
        let shown = render(&mut narrow, 80, 24);
        assert!(shown.contains("I about  Shift+I full"));
        assert!(shown.contains("Telemetry off"));
        wide_app.modal = Some(DeployModal::FullAbout);
        let full = render(&mut wide_app, 80, 24);
        assert!(full.contains("↑↓ scroll"));
        assert!(full.contains("Telemetry off"));
        wide_app.modal = Some(DeployModal::Help);
        let help = render(&mut wide_app, 120, 40);
        assert!(help.contains("Show or hide the About pane"));
        assert!(help.contains("full-screen About pane"));
    }

    #[test]
    fn wipe_screen_omits_preserve_without_windows_and_confirm_warns_home() {
        let mut home = app();
        home.disk_index = 0;
        home.editions[0].display_name = String::from("Windows 11 Home");
        home.edition_index = 0;
        home.screen = Screen::Edition;
        home.edition_cursor = 0;
        let edition_text = render(&mut home, 140, 32);
        assert!(edition_text.contains("Windows Home still needs internet"));
        home.screen = Screen::Confirm;
        let confirm_text = render(&mut home, 140, 40);
        assert!(confirm_text.contains("Windows Home still needs internet"));
        let mut data_only = app();
        data_only.disk_index = 0;
        data_only.disks[0].volumes.clear();
        data_only.disks[0].partitioned = true;
        data_only.screen = Screen::Wipe;
        let wipe_text = render(&mut data_only, 140, 40);
        assert!(wipe_text.contains("Quick — remove partitions"));
        assert!(!wipe_text.contains("Preserve — keep your selected old files"));
        assert!(wipe_text.contains("Cancel deploy"));
    }

    #[test]
    fn footer_and_help_hints_list_shared_keys() {
        let mut app = app();
        app.screen = Screen::Wipe;
        let footer = render(&mut app, 160, 32);
        assert!(footer.contains("? help"));
        assert!(footer.contains("I about"));
        assert!(footer.contains("I full"));
        assert!(footer.contains("L log"));
        app.modal = Some(DeployModal::Help);
        let help = render(&mut app, 140, 40);
        assert!(help.contains("locale/region"));
        assert!(help.contains("keyboard layout"));
        assert!(help.contains("toggle the highlighted layout"));
        assert!(help.contains("clear marked layouts"));
        assert!(help.contains("Quick / Overwrite / Secure erase"));
    }

    #[test]
    fn overflowing_tweak_name_scrolls_while_hovered() {
        let mut app = app();
        app.screen = Screen::Tweaks;
        let pack = std::sync::Arc::make_mut(&mut app.tweaks.packs);
        pack[0].tweak[0].name = String::from(
            "Telemetry: an extremely long tweak name that cannot possibly fit in the list column",
        );
        app.notice = Some(String::from("ok"));
        app.tick = 0;
        let start = render(&mut app, 140, 30);
        assert!(app.marquee_active);
        app.tick = crate::tui::marquee::PAUSE_TICKS + 10;
        let moved = render(&mut app, 140, 30);
        assert_ne!(start, moved);
    }

    #[test]
    fn overflowing_footer_notice_scrolls() {
        let mut app = app();
        app.notice = Some(String::from(
            "this notice is deliberately longer than the terminal width so the footer has to scroll",
        ));
        app.tick = 0;
        let start = render(&mut app, 80, 24);
        assert!(app.marquee_active);
        app.tick = crate::tui::marquee::PAUSE_TICKS + 10;
        let moved = render(&mut app, 80, 24);
        assert_ne!(start, moved);
    }

    fn key(code: ratatui::crossterm::event::KeyCode) -> ratatui::crossterm::event::KeyEvent {
        return ratatui::crossterm::event::KeyEvent::new(
            code,
            ratatui::crossterm::event::KeyModifiers::NONE,
        );
    }

    #[test]
    fn account_screen_lists_credentials_locale_and_keyboard() {
        let mut app = app();
        app.screen = Screen::Account;
        app.field = AccountField::Confirm;
        let text = render(&mut app, 120, 32);
        assert!(text.contains("Username"), "{text}");
        assert!(text.contains("Password"), "{text}");
        assert!(text.contains("Confirm password"), "{text}");
        assert!(text.contains("Locale/region"), "{text}");
        assert!(text.contains("Keyboard layout"), "{text}");
        assert!(text.contains("Windows default"), "{text}");
        assert!(text.contains("Enter/Space picker or continue"), "{text}");
        let narrow = render(&mut app, 24, 10);
        assert!(!narrow.is_empty());
    }

    #[test]
    fn picker_overlay_searches_human_names_and_updates_account_rows() {
        let mut app = app();
        app.screen = Screen::Account;
        app.field = AccountField::Locale;
        app.handle_key(key(ratatui::crossterm::event::KeyCode::Enter));
        let text = render(&mut app, 120, 32);
        assert!(text.contains("Locale/region"), "{text}");
        assert!(text.contains("Search:"), "{text}");
        assert!(text.contains("Afrikaans (South Africa)"), "{text}");
        assert!(text.contains("Type to search"), "{text}");
        for ch in "german".chars() {
            app.handle_key(key(ratatui::crossterm::event::KeyCode::Char(ch)));
        }
        let filtered = render(&mut app, 120, 32);
        assert!(filtered.contains("German (Germany)"), "{filtered}");
        assert!(!filtered.contains("Afrikaans (South Africa)"), "{filtered}");
        assert!(!filtered.contains("de-DE"), "{filtered}");
        assert!(!filtered.contains("0407"), "{filtered}");
        app.handle_key(key(ratatui::crossterm::event::KeyCode::Enter));
        let selected = render(&mut app, 120, 32);
        assert!(selected.contains("German (Germany)"), "{selected}");
        assert_eq!(app.field, AccountField::Keyboard);

        app.handle_key(key(ratatui::crossterm::event::KeyCode::Char(' ')));
        for ch in "dvorak".chars() {
            app.handle_key(key(ratatui::crossterm::event::KeyCode::Char(ch)));
        }
        let keyboard = render(&mut app, 120, 32);
        assert!(keyboard.contains("[ ] United States-Dvorak"), "{keyboard}");
        assert!(!keyboard.contains("0409"), "{keyboard}");
        app.handle_key(key(ratatui::crossterm::event::KeyCode::Tab));
        let marked = render(&mut app, 120, 32);
        assert!(marked.contains("[x] United States-Dvorak"), "{marked}");
        app.handle_key(key(ratatui::crossterm::event::KeyCode::Enter));
        let done = render(&mut app, 120, 32);
        assert!(done.contains("German (Germany)"), "{done}");
        assert!(done.contains("United States-Dvorak"), "{done}");
    }
}

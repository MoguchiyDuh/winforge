mod about;
mod panes;
#[cfg(test)]
mod tests;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use crate::deploy::intl;
use crate::deploy::layout::{LayoutKind, format_size};
use crate::tui::deploy::app::{
    AccountField, DeployApp, DeployModal, PickerKind, Screen, help_lines,
};
use crate::tui::deploy::draw::about::{about_pane, full_about};
use crate::tui::deploy::draw::panes::{
    account_pane, disk_pane, edition_pane, firmware_pane, layout_pane, review_pane, shell_pane,
    tweaks_pane, unlock_pane, wipe_pane,
};
use crate::tui::layout as ui_layout;
use crate::tui::widgets::{self, block};
use crate::tui::{model, theme};

const LOG_MIN_HEIGHT: u16 = 35;

pub fn draw(frame: &mut Frame, app: &mut DeployApp) {
    let area = frame.area();
    app.marquee_active = false;
    app.about_rect = None;
    let mut shell = ui_layout::shell(area);
    if area.height < LOG_MIN_HEIGHT {
        shell.body.height += shell.log.height;
        shell.log.height = 0;
    }
    header_line(frame, shell.header, app);
    let about_shown = ui_layout::about_visible(shell.body.width, app.about_forced);
    let active = match app.screen {
        Screen::Disk => framed_pane(frame, shell.body, app, about_shown, disk_pane),
        Screen::Layout => framed_pane(frame, shell.body, app, about_shown, layout_pane),
        Screen::Edition => framed_pane(frame, shell.body, app, about_shown, edition_pane),
        Screen::Tweaks => tweaks_screen(frame, shell.body, app, about_shown),
        Screen::Account => framed_pane(frame, shell.body, app, about_shown, account_pane),
        Screen::Wipe => framed_pane(frame, shell.body, app, about_shown, wipe_pane),
        Screen::Unlock => framed_pane(frame, shell.body, app, about_shown, unlock_pane),
        Screen::Review => framed_pane(frame, shell.body, app, about_shown, review_pane),
        Screen::Shell => framed_pane(frame, shell.body, app, about_shown, shell_pane),
        Screen::FirmwareBlocked => framed_pane(frame, shell.body, app, about_shown, firmware_pane),
    };
    if active {
        app.marquee_active = true;
    }
    if shell.log.height > 0 {
        widgets::log_pane(frame, shell.log);
    }
    if footer_line(frame, shell.footer, app) {
        app.marquee_active = true;
    }
    if let Some(modal) = app.modal {
        match modal {
            DeployModal::Help => help_overlay(frame, area, &mut app.about_full_scroll),
            DeployModal::FullLog => {
                widgets::full_log(frame, area, &mut app.log_scroll, &mut app.log_x);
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
    let searching = app.screen == Screen::Tweaks && app.search.is_some();
    let mut spans = widgets::brand_spans();
    spans.push(Span::styled(" · ", theme::dimmed()));
    if app.screen == Screen::Tweaks
        && let Some(search) = app.search.as_ref()
    {
        spans.push(Span::styled(
            search.header_label(),
            Style::default()
                .fg(theme::YELLOW)
                .add_modifier(Modifier::BOLD),
        ));
        if let Some(tweak) = search.current().and_then(|hit| {
            return app
                .tweaks
                .packs
                .get(hit.pack)
                .and_then(|pack| pack.tweak.get(hit.tweak));
        }) {
            spans.push(Span::styled(format!("  {}", tweak.name), theme::text()));
        }
    } else {
        spans.push(Span::styled(
            format!("mode: {}", app.tier_label()),
            Style::default().fg(tier_color),
        ));
    }
    if searching {
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
        return;
    }
    if matches!(app.screen, Screen::Tweaks | Screen::Review) {
        let area = Rect {
            width: area.width.saturating_sub(1),
            ..area
        };
        let _ = widgets::header_bar(frame, area, spans, app.tweaks.active_tier());
        return;
    }
    if !app.firmware.is_uefi() {
        spans.push(Span::styled(" · firmware: ", theme::dimmed()));
        spans.push(Span::styled(
            app.firmware.label(),
            Style::default().fg(theme::YELLOW),
        ));
    }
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
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn key_hints(app: &DeployApp) -> &'static str {
    if let Some(picker) = &app.picker {
        return match picker.kind {
            PickerKind::Locale => "Type to search  ↑↓ move  Enter select  Esc cancel",
            PickerKind::Keyboard => "Type to search  ↑↓ move  Tab toggle  Enter apply  Esc cancel",
        };
    }
    return match app.screen {
        Screen::Disk => "j/k move  Enter select  t mode  q quit  ? help",
        Screen::Layout if app.layout.editing_size => {
            if app.layout.kind == LayoutKind::Advanced {
                "Type size  d data  Enter apply  Esc cancel  ? help"
            } else {
                "Type size  Enter apply  Esc cancel  ? help"
            }
        }
        Screen::Layout => "j/k move  Enter choose  Esc back  q quit  ? help",
        Screen::Edition => "j/k move  Enter select  Esc back  q quit  ? help",
        Screen::Tweaks => match &app.search {
            Some(search) if search.is_editing() => "Type to search  Enter accept  Esc cancel",
            Some(_) => "Space toggle  n/N match  Enter next  Esc clear  ? help",
            None => "Space toggle  1/2/3 preset  / search  Enter next  Esc back  ? help",
        },
        Screen::Account => match app.field {
            AccountField::Username | AccountField::Password | AccountField::Confirm => {
                "Tab next field  Enter continue  Esc back"
            }
            AccountField::Locale | AccountField::Keyboard => {
                "Enter/Space pick  Tab next field  Esc back"
            }
            AccountField::Encryption => "h/l change  Enter continue  Esc back  ? help",
        },
        Screen::Wipe => "j/k move  Enter choose  Esc back  q quit  ? help",
        Screen::Unlock => "Type the 48 digits  Enter unlock  Esc back  ? help",
        Screen::Review => "Enter start  Esc back  s save  j/k scroll  ? help",
        Screen::Shell => "Enter open  t mode  q quit  ? help",
        Screen::FirmwareBlocked => "Enter/q quit  ? help",
    };
}

fn footer_line(frame: &mut Frame, area: Rect, app: &DeployApp) -> bool {
    let (right, style) = match app.notice.as_deref() {
        Some(notice) => (notice.to_string(), Style::default().fg(theme::YELLOW)),
        None => (key_hints(app).to_string(), theme::dimmed()),
    };
    return widgets::footer_bar(frame, area, Vec::new(), &right, style, app.tick);
}

fn help_overlay(frame: &mut Frame, area: Rect, scroll: &mut usize) {
    let help = help_lines();
    widgets::help_overlay(frame, area, &help, scroll);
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
    let picker_block = block(Line::from(Span::styled(title, theme::title())), true)
        .title(Line::from(Span::styled(hint, theme::dimmed())).right_aligned());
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

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::deploy::layout::{LayoutKind, format_size};
use crate::tui::about::About;
use crate::tui::deploy::app::{DeployApp, Screen};
use crate::tui::deploy::draw::panes::{UNLOCK_NOTE, WIPE_NOTE};
use crate::tui::deploy::plan;
use crate::tui::widgets::{self, push_about, push_wrapped};
use crate::tui::{model, theme};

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
                        if disk.removable { "removable" } else { "fixed" }
                    ),
                    width,
                    theme::muted(),
                );
                push_wrapped(&mut lines, &app.contents(disk), width, theme::muted());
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
                push_wrapped(
                    &mut lines,
                    &app.edition_title(app.edition_cursor),
                    width,
                    theme::title(),
                );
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
            let unset = if app.preserves() {
                "If not set, it stays as before."
            } else {
                "If not set, Windows uses its default."
            };
            push_wrapped(&mut lines, "Local account", width, theme::title());
            push_wrapped(
                &mut lines,
                "Username: up to 20 characters. Letters, digits, . _ - and spaces are allowed. It can't end with a period or use a reserved device name.",
                width,
                theme::muted(),
            );
            push_wrapped(
                &mut lines,
                "Password: up to 127 characters and no control characters. Both entries must match.",
                width,
                theme::muted(),
            );
            push_wrapped(
                &mut lines,
                &format!(
                    "Locale/region: {} — picked from a searchable list of names. {unset}",
                    app.locale_label()
                ),
                width,
                theme::muted(),
            );
            push_wrapped(
                &mut lines,
                &format!(
                    "Keyboard layout: {} — picked from a searchable list of names (Tab toggles multiple layouts). {unset}",
                    app.keyboard_label()
                ),
                width,
                theme::muted(),
            );
            push_wrapped(
                &mut lines,
                &format!(
                    "Disk encryption: {}. Automatic leaves a clean install unencrypted and keeps an existing BitLocker setup when you preserve your files. On turns on BitLocker and saves the recovery key to the USB stick; it needs a TPM. Space or h/l changes it.",
                    app.encryption_label()
                ),
                width,
                theme::muted(),
            );
        }
        Screen::Wipe => {
            push_wrapped(&mut lines, "Existing contents", width, theme::title());
            push_wrapped(&mut lines, WIPE_NOTE, width, theme::muted());
        }
        Screen::Unlock => {
            push_wrapped(&mut lines, "Recovery key", width, theme::title());
            push_wrapped(&mut lines, UNLOCK_NOTE, width, theme::muted());
        }
        Screen::Review => {
            let title = if app.erases() {
                "Erase disk confirmation"
            } else {
                "Review"
            };
            push_wrapped(&mut lines, title, width, theme::title());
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

pub(super) fn about_pane(frame: &mut Frame, area: Rect, app: &mut DeployApp) {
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

pub(super) fn full_about(frame: &mut Frame, area: Rect, app: &mut DeployApp) {
    let mut scroll = app.about_full_scroll;
    widgets::full_about(frame, area, &mut scroll, |width| about_content(app, width));
    app.about_full_scroll = scroll;
}

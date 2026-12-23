use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

use crate::tui::about::About;
use crate::tui::apps::{self, Cell, WingetEntry};
use crate::tui::model::{self, Row};
use crate::tui::widgets::{self, block, push_about, push_wrapped};
use crate::tui::{App, Focus, Mark, Screen, layout, marquee, modal, theme, usb};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalButton {
    Confirm,
    Cancel,
}

pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let shell = layout::shell(area);
    app.regions.sidebar = Rect::default();
    app.regions.list = Rect::default();
    app.regions.about = None;
    app.regions.presets.clear();
    app.regions.apps = None;
    app.regions.modal_buttons.clear();
    app.marquee_active = false;
    header(frame, shell.header, app);
    let about_shown = layout::about_visible(shell.body.width, app.about_forced);
    let body = layout::body(shell.body, about_shown);
    sidebar(frame, body.sidebar, app);
    match app.screen {
        Screen::Category(_) => list_pane(frame, body.list, app),
        Screen::Apps => apps_pane(frame, body.list, app),
        Screen::Activate => activate_pane(frame, body.list, app),
    }
    let about_rect = match body.about {
        Some(rect) => Some((rect, false)),
        None => layout::about_overlay(body.list, about_shown).map(|rect| (rect, true)),
    };
    if let Some((rect, overlay)) = about_rect {
        if overlay {
            frame.render_widget(Clear, rect);
        }
        about_pane(frame, rect, app);
    }
    app.regions.log = widgets::log_pane(frame, shell.log);
    footer(frame, shell.footer, app);
    if let Some(modal) = app.modal.as_ref() {
        match modal {
            modal::Modal::Help => help_overlay(frame, area, &mut app.about_full_scroll),
            modal::Modal::FullLog => {
                widgets::full_log(frame, area, &mut app.log_scroll, &mut app.log_x)
            }
            modal::Modal::FullAbout => full_about(frame, area, app),
            modal::Modal::Quit => quit_overlay(frame, area, app),
            modal::Modal::Usb => usb::draw(frame, area, app),
            modal::Modal::Confirm { .. } => confirm_overlay(frame, area, app),
            modal::Modal::Unavailable { .. } => unavailable_overlay(frame, area, app),
        }
    }
}

fn header(frame: &mut Frame, area: Rect, app: &mut App) {
    let active = app.tweaks.active_tier();
    let search = match app.search.as_ref() {
        Some(search) if search.is_editing() || !search.is_empty() => search.header_label(),
        _ => String::new(),
    };
    let mut left = widgets::brand_spans();
    left.push(Span::styled(" · ", theme::dimmed()));
    left.push(Span::styled(
        model::system_label(app.tweaks.os, app.tweaks.build, &app.edition),
        theme::text(),
    ));
    if !search.is_empty() {
        left.push(Span::styled(" · ", theme::dimmed()));
        left.push(Span::styled(
            search,
            Style::default()
                .fg(theme::YELLOW)
                .add_modifier(Modifier::BOLD),
        ));
        if let Some(hit) = app.search.as_ref().and_then(super::search::Search::current)
            && let Some(tweak) = app
                .tweaks
                .packs
                .get(hit.pack)
                .and_then(|pack| pack.tweak.get(hit.tweak))
        {
            left.push(Span::styled(format!("  {}", tweak.name), theme::text()));
        }
    }
    if app.foreign_user.is_some() {
        left.push(Span::styled(
            "  HKCU applies to the admin account",
            Style::default().fg(theme::RED),
        ));
    }
    app.regions.presets = widgets::header_bar(frame, area, left, active);
}

fn sidebar(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.focus == Focus::Sidebar;
    let title = widgets::pane_title("Categories", area.width, None);
    let inner = block(title, focused).inner(area);
    let height = inner.height as usize;
    let len = app.sidebar_len();
    let offset = layout::window(app.sidebar_index(), 0, height);
    let mut lines: Vec<Line> = Vec::new();
    for index in offset..(offset + height).min(len) {
        lines.push(sidebar_row(app, index, inner.width as usize, focused));
    }
    let widget = Paragraph::new(lines).block(block(
        widgets::pane_title("Categories", area.width, None),
        focused,
    ));
    frame.render_widget(widget, area);
    app.regions.sidebar = inner;
    app.regions.sidebar_offset = offset;
    app.sidebar_offset = offset;
}

fn sidebar_row(app: &App, index: usize, width: usize, focused: bool) -> Line<'static> {
    let current = app.sidebar_index();
    let hit_pack = index < app.tweaks.packs.len()
        && app
            .search
            .as_ref()
            .is_some_and(|search| !search.is_empty() && search.pack_has_hits(index));
    let (label, right) = if index < app.tweaks.packs.len() {
        let pack = &app.tweaks.packs[index];
        let counts = app.evals_for(pack);
        let mut label = pack.meta.title.clone();
        if pack.meta.id == "security" {
            label.push(' ');
            label.push_str(theme::g().danger);
        }
        let total = counts.total().saturating_sub(counts.na);
        (label, format!("{}/{}", counts.on, total))
    } else if index == app.tweaks.packs.len() {
        (String::new(), String::new())
    } else if index == app.tweaks.packs.len() + 1 {
        (String::from("Apps"), String::new())
    } else {
        (String::from("Activate"), String::new())
    };
    if label.is_empty() {
        let rule = theme::g().rule.repeat(width);
        return Line::from(Span::styled(rule, theme::dimmed()));
    }
    return widgets::category_row(&label, &right, width, index == current, focused, hit_pack);
}

fn list_pane(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.focus == Focus::List;
    let Some(index) = app.category() else {
        return;
    };
    let Some(pack) = app.tweaks.packs.get(index) else {
        return;
    };
    let counts = app.evals_for(pack);
    let mut title = vec![
        Span::styled(format!(" {} ", pack.meta.title), theme::title()),
        Span::styled(
            format!("{} on · {} off", counts.on, counts.off),
            theme::muted(),
        ),
    ];
    if counts.na > 0 {
        title.push(Span::styled(
            format!(" · {} n/a", counts.na),
            theme::dimmed(),
        ));
    }
    if counts.partly > 0 {
        title.push(Span::styled(
            format!(" · {} partly", counts.partly),
            Style::default().fg(theme::YELLOW),
        ));
    }
    if counts.checking > 0 {
        title.push(Span::styled(
            format!(" · {} checking", counts.checking),
            theme::dimmed(),
        ));
    }
    let rows = model::rows(pack);
    let inner = block(Line::from(title.clone()), focused).inner(area);
    let height = inner.height as usize;
    app.list_height = height.max(1);
    let offset = layout::window(app.tweaks.cursor, app.list_offset, height);
    app.list_offset = offset;
    let width = inner.width as usize;
    let tick = app.tick;
    let mut active = false;
    let mut lines = Vec::new();
    for (position, row) in rows.iter().enumerate().skip(offset).take(height) {
        let current = focused && position == app.tweaks.cursor;
        lines.push(match row {
            Row::Group(name) => widgets::group_row(name, width, current),
            Row::Tweak(tweak) => tweak_row(app, index, *tweak, width, current, tick, &mut active),
        });
    }
    if active {
        app.marquee_active = true;
    }
    frame.render_widget(
        Paragraph::new(lines).block(block(Line::from(title), focused)),
        area,
    );
    app.regions.list = inner;
    app.regions.list_offset = offset;
}

fn tweak_row(
    app: &App,
    pack_index: usize,
    tweak_index: usize,
    width: usize,
    current: bool,
    tick: usize,
    active: &mut bool,
) -> Line<'static> {
    let Some(pack) = app.tweaks.packs.get(pack_index) else {
        return Line::default();
    };
    let Some(tweak) = pack.tweak.get(tweak_index) else {
        return Line::default();
    };
    let selected = app.tweaks.selection.contains(&tweak.id);
    let eval = app.eval(tweak);
    let na = model::na_reason(tweak, app.tweaks.os, app.tweaks.build, eval);
    let (glyph, glyph_color) = if na.is_some() {
        (theme::g().na, theme::DIMMED)
    } else {
        match eval {
            Some(eval) => theme::status_glyph(eval.status),
            None => theme::checking(),
        }
    };
    let hit = app
        .search
        .as_ref()
        .is_some_and(|search| !search.is_empty() && search.contains(pack_index, tweak_index));
    let base = if current {
        if hit {
            theme::selected(true)
                .fg(theme::YELLOW)
                .add_modifier(Modifier::BOLD)
        } else {
            theme::selected(true)
        }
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
    spans.push(Span::raw(" "));
    spans.push(Span::styled(glyph, Style::default().fg(glyph_color)));
    if let Some(mark) = app.mark(&tweak.id) {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            mark_glyph(mark, app),
            Style::default().fg(mark_color(mark)),
        ));
    }
    if model::danger(tweak, &pack.meta.id) {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(theme::g().danger, theme::danger_style()));
    }
    spans.push(Span::raw(" "));
    let mut right: Vec<(String, Style)> = Vec::new();
    let (tag, tag_color) = theme::preset_tag(tweak.preset);
    right.push((tag.to_string(), Style::default().fg(tag_color)));
    if let Some((glyph, color)) = theme::needs_glyph(tweak.needs) {
        right.push((glyph.to_string(), Style::default().fg(color)));
    }
    if tweak.oneway() {
        right.push((String::from("one-way"), theme::oneway_style()));
    }
    if let Some(reason) = &na {
        right.push((reason.clone(), Style::default().fg(theme::DIMMED)));
    }
    let (line, overflows) =
        widgets::tweak_row_line(width, &tweak.name, spans, right, base, current, tick);
    *active |= overflows;
    return line;
}

fn mark_glyph(mark: Mark, app: &App) -> &'static str {
    return match mark {
        Mark::Queued => theme::g().checking,
        Mark::Running => app.spinner(),
        Mark::Done => "+",
        Mark::Skipped => "-",
        Mark::Failed => "x",
    };
}

fn mark_color(mark: Mark) -> ratatui::style::Color {
    return match mark {
        Mark::Queued => theme::DIMMED,
        Mark::Running => theme::CYAN,
        Mark::Done => theme::GREEN,
        Mark::Skipped => theme::YELLOW,
        Mark::Failed => theme::RED,
    };
}

fn about_content(app: &App, width: usize) -> Vec<Line<'static>> {
    let mut lines: Vec<Line> = Vec::new();
    match app.screen {
        Screen::Category(_) => match app.tweaks.hovered() {
            Some((index, tweak_index)) => {
                if let Some(pack) = app.tweaks.packs.get(index)
                    && let Some(tweak) = pack.tweak.get(tweak_index)
                {
                    let about = About {
                        pack,
                        tweak,
                        eval: app.eval(tweak),
                        os: app.tweaks.os,
                        build: app.tweaks.build,
                    };
                    push_about(&mut lines, &about, width);
                }
            }
            None => lines.push(Line::from(Span::styled(
                "Select a tweak to read about it.",
                theme::dimmed(),
            ))),
        },
        Screen::Apps => {
            let grid = app.apps.grid(app.list_height);
            match app.apps.hovered_cell(&grid) {
                Some(Cell::Winget(entry)) => {
                    let title = match entry {
                        WingetEntry::Install => "Install WinGet",
                        WingetEntry::Repair => "Repair WinGet",
                    };
                    let meta = match entry {
                        WingetEntry::Install => "WinGet is missing.",
                        WingetEntry::Repair => "WinGet isn't working.",
                    };
                    push_wrapped(&mut lines, title, width, theme::title());
                    push_wrapped(&mut lines, meta, width, theme::muted());
                    lines.push(Line::default());
                    let desc = match entry {
                        WingetEntry::Install => {
                            "WinGet is not installed on this PC. winforge downloads the signed Microsoft WinGet package and its dependencies, so it also works on LTSC and Server images without the Store. Needs internet and administrator rights."
                        }
                        WingetEntry::Repair => {
                            "WinGet is installed but does not run. winforge repairs it by reinstalling the signed Microsoft WinGet package and resetting the sources. Needs internet and administrator rights."
                        }
                    };
                    push_wrapped(&mut lines, desc, width, theme::text());
                    lines.push(Line::default());
                    if app.apps.winget_busy {
                        let status = format!("{} working…", app.spinner());
                        push_wrapped(&mut lines, &status, width, Style::default().fg(theme::CYAN));
                    }
                    if let Some(result) = app.apps.winget_result.as_deref() {
                        let style = if result.contains("failed") || result.starts_with("FAILED") {
                            Style::default().fg(theme::RED)
                        } else {
                            Style::default().fg(theme::GREEN)
                        };
                        push_wrapped(&mut lines, result, width, style);
                    }
                }
                Some(Cell::App { group, app: index }) => {
                    if let Some(selected) = app.apps.app(group, index) {
                        push_wrapped(&mut lines, &selected.name, width, theme::title());
                        let mark = app.apps.mark_for(selected);
                        push_wrapped(&mut lines, &apps::mark_label(&mark), width, theme::muted());
                        lines.push(Line::default());
                        push_wrapped(&mut lines, &selected.desc, width, theme::text());
                        lines.push(Line::default());
                        push_wrapped(
                            &mut lines,
                            &format!("ID: {}", selected.id),
                            width,
                            theme::dimmed(),
                        );
                        let source = selected
                            .source
                            .unwrap_or(crate::schema::AppSource::Winget)
                            .label();
                        push_wrapped(
                            &mut lines,
                            &format!("Source: {source}"),
                            width,
                            theme::dimmed(),
                        );
                        if let Some(fallback) = &selected.fallback {
                            let alt = fallback
                                .source
                                .unwrap_or(crate::schema::AppSource::Winget)
                                .label();
                            let detail = match fallback.source {
                                Some(crate::schema::AppSource::Github) => {
                                    fallback.repo.as_deref().map_or_else(
                                        || alt.to_string(),
                                        |repo| format!("{alt} ({repo})"),
                                    )
                                }
                                Some(crate::schema::AppSource::Msstore) => fallback
                                    .id
                                    .as_deref()
                                    .map_or_else(|| alt.to_string(), |id| format!("{alt} ({id})")),
                                _ => fallback
                                    .id
                                    .as_deref()
                                    .map_or_else(|| alt.to_string(), |id| format!("{alt} ({id})")),
                            };
                            push_wrapped(
                                &mut lines,
                                &format!("fallback: {detail}"),
                                width,
                                theme::dimmed(),
                            );
                        }
                        if app
                            .apps
                            .scan
                            .as_ref()
                            .and_then(|scan| scan.active_source(selected))
                            == Some(crate::winget::ActiveSource::Fallback)
                        {
                            let via = selected
                                .fallback_source()
                                .unwrap_or(crate::schema::AppSource::Winget)
                                .label();
                            push_wrapped(
                                &mut lines,
                                &format!("installed via: {via} (fallback)"),
                                width,
                                theme::dimmed(),
                            );
                        }
                        if let Some(result) = app.apps.results.get(&selected.id) {
                            let style = if result.starts_with("FAILED") {
                                Style::default().fg(theme::RED)
                            } else {
                                Style::default().fg(theme::GREEN)
                            };
                            push_wrapped(&mut lines, result, width, style);
                        }
                    }
                }
                _ => lines.push(Line::from(Span::styled(
                    "No app under the cursor.",
                    theme::dimmed(),
                ))),
            }
        }
        Screen::Activate => {
            push_wrapped(
                &mut lines,
                "Activation opens in a separate window. Nothing is changed until you choose an option there.",
                width,
                theme::text(),
            );
        }
    }
    return lines;
}

fn about_pane(frame: &mut Frame, area: Rect, app: &mut App) {
    let key = match app.screen {
        Screen::Category(index) => Some((Screen::Category(index), app.tweaks.cursor)),
        Screen::Apps => Some((Screen::Apps, app.apps.cursor)),
        Screen::Activate => Some((Screen::Activate, 0)),
    };
    if app.about_key != key {
        app.about_key = key;
        app.about_scroll = 0;
    }
    let mut scroll = app.about_scroll;
    let inner = widgets::about_pane(frame, area, &mut scroll, |width| about_content(app, width));
    app.about_scroll = scroll;
    app.regions.about = Some(inner);
}

fn full_about(frame: &mut Frame, area: Rect, app: &mut App) {
    let mut scroll = app.about_full_scroll;
    widgets::full_about(frame, area, &mut scroll, |width| about_content(app, width));
    app.about_full_scroll = scroll;
}

fn apps_pane(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.focus == Focus::List;
    let badge = match &app.apps.winget {
        Some(crate::winget::WingetStatus::Ready { version }) => {
            let version = version
                .as_deref()
                .map(|version| format!(" {version}"))
                .unwrap_or_default();
            (
                format!("WinGet ok{version} "),
                Style::default().fg(theme::GREEN),
            )
        }
        Some(crate::winget::WingetStatus::Broken) => (
            String::from("WinGet broken "),
            Style::default().fg(theme::RED),
        ),
        Some(crate::winget::WingetStatus::Missing) => (
            String::from("WinGet missing "),
            Style::default().fg(theme::RED),
        ),
        None => (String::from("WinGet … "), theme::dimmed()),
    };
    let title = Line::from(vec![
        Span::styled(" Apps ", theme::title()),
        Span::styled(badge.0, badge.1),
    ]);
    let inner = block(title.clone(), focused).inner(area);
    let height = inner.height as usize;
    let grid = app.apps.grid(height);
    let columns = ((inner.width as usize) / layout::APPS_COLUMN_WIDTH as usize).max(1);
    let column_width = (inner.width as usize / columns).max(1);
    let (cursor_column, _) = grid.loc(app.apps.cursor).unwrap_or((0, 0));
    let mut offset = app.apps.col_offset;
    if cursor_column < offset {
        offset = cursor_column;
    } else if cursor_column >= offset + columns {
        offset = cursor_column + 1 - columns;
    }
    app.apps.col_offset = offset;
    let tick = app.tick;
    let mut active = false;
    let mut lines: Vec<Line> = Vec::new();
    for row in 0..height {
        let mut spans: Vec<Span> = Vec::new();
        for column in 0..columns {
            let cell = grid
                .columns
                .get(offset + column)
                .and_then(|cells| cells.get(row));
            let current =
                app.apps.cursor == grid.flat_of(offset + column, row).unwrap_or(usize::MAX);
            let mut text_spans = match cell {
                Some(Cell::Header { title, count, .. }) => {
                    let style = Style::default()
                        .fg(theme::CYAN)
                        .add_modifier(Modifier::BOLD);
                    let text = format!(" {title} [{count}]");
                    vec![Span::styled(
                        model::padded(&text, "", column_width),
                        if current {
                            style.bg(theme::SELECT_BG)
                        } else {
                            style
                        },
                    )]
                }
                Some(Cell::Winget(entry)) => {
                    let busy = app.apps.winget_busy;
                    let mut spans = vec![Span::styled("[!]", Style::default().fg(theme::ORANGE))];
                    if busy {
                        spans.push(Span::styled(
                            format!(" {}", app.spinner()),
                            Style::default().fg(theme::CYAN),
                        ));
                    } else {
                        spans.push(Span::raw("  "));
                    }
                    spans.push(Span::raw(" "));
                    let text = entry.title();
                    let prefix: usize = spans.iter().map(ratatui::prelude::Span::width).sum();
                    let room = column_width.saturating_sub(prefix + 1).max(6);
                    let name = if current {
                        let (shown, overflows) = marquee::render(text, room, tick);
                        if overflows {
                            active = true;
                        }
                        shown
                    } else {
                        model::elide(text, room)
                    };
                    let color = match entry {
                        WingetEntry::Install => theme::YELLOW,
                        WingetEntry::Repair => theme::ORANGE,
                    };
                    spans.push(Span::styled(
                        name,
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    ));
                    pad_spans(&mut spans, column_width);
                    spans
                }
                Some(Cell::App { group, app: index }) => {
                    let Some(entry) = app.apps.app(*group, *index) else {
                        continue;
                    };
                    let selected = app.apps.selected.contains(&entry.id);
                    let mark = app.apps.mark_for(entry);
                    let mut spans = vec![Span::styled(
                        if selected { "[x]" } else { "[ ]" },
                        if selected {
                            Style::default().fg(theme::GREEN)
                        } else {
                            Style::default().fg(theme::DIMMED)
                        },
                    )];
                    if let Some(progress) = app.mark(&entry.id) {
                        spans.push(Span::styled(
                            format!(" {}", mark_glyph(progress, app)),
                            Style::default().fg(mark_color(progress)),
                        ));
                    } else {
                        spans.push(Span::raw("  "));
                    }
                    spans.push(Span::raw(" "));
                    let (state_text, state_style) = match &mark {
                        apps::Mark::Installed(_) => {
                            (String::from("installed"), Style::default().fg(theme::GREEN))
                        }
                        apps::Mark::Update(version) => (
                            format!("update {version}"),
                            Style::default().fg(theme::YELLOW),
                        ),
                        apps::Mark::Unknown => {
                            (String::from("unknown"), Style::default().fg(theme::DIMMED))
                        }
                        apps::Mark::Missing => (String::new(), theme::dimmed()),
                    };
                    let prefix: usize = spans.iter().map(ratatui::prelude::Span::width).sum();
                    let state_width = model::width(&state_text);
                    let room = column_width.saturating_sub(prefix + state_width + 1).max(6);
                    let name = if current {
                        let (shown, overflows) = marquee::render(&entry.name, room, tick);
                        if overflows {
                            active = true;
                        }
                        shown
                    } else {
                        model::elide(&entry.name, room)
                    };
                    let used = prefix + model::width(&name);
                    spans.push(Span::styled(name, theme::text()));
                    if !state_text.is_empty() {
                        let gap = column_width
                            .saturating_sub(1)
                            .saturating_sub(used + state_width);
                        spans.push(Span::raw(" ".repeat(gap.max(1))));
                        spans.push(Span::styled(state_text, state_style));
                        spans.push(Span::raw(" "));
                    }
                    pad_spans(&mut spans, column_width);
                    spans
                }
                None => vec![Span::raw(" ".repeat(column_width))],
            };
            if current {
                for span in &mut text_spans {
                    let style = span.style.bg(theme::SELECT_BG);
                    *span = span.clone().style(style);
                }
            }
            spans.extend(text_spans);
        }
        lines.push(Line::from(spans));
    }
    if active {
        app.marquee_active = true;
    }
    frame.render_widget(Paragraph::new(lines).block(block(title, focused)), area);
    app.regions.apps = Some((inner, offset, columns));
    app.regions.list = inner;
    app.regions.list_offset = 0;
    app.list_height = height.max(1);
}

fn pad_spans(spans: &mut Vec<Span<'static>>, width: usize) {
    let used: usize = spans.iter().map(ratatui::prelude::Span::width).sum();
    if used < width {
        spans.push(Span::raw(" ".repeat(width - used)));
    }
}

fn activate_pane(frame: &mut Frame, area: Rect, app: &mut App) {
    let lines = vec![
        Line::from(Span::styled(" Activate Windows ", theme::title())),
        Line::default(),
        Line::from(Span::styled(
            "Enter opens massgravel MAS in a new window.",
            theme::text(),
        )),
        Line::from(Span::styled(
            "winforge does not activate anything by itself.",
            theme::muted(),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines).block(block(
            widgets::pane_title("Activate", area.width, None),
            app.focus == Focus::List,
        )),
        area,
    );
}

fn footer(frame: &mut Frame, area: Rect, app: &mut App) {
    let mut spans = widgets::legend_spans();
    let right = if app
        .search
        .as_ref()
        .is_some_and(super::search::Search::is_editing)
    {
        (
            String::from("Enter accept  Esc cancel"),
            Style::default().fg(theme::YELLOW),
        )
    } else if let Some(notice) = &app.notice {
        (notice.clone(), Style::default().fg(theme::YELLOW))
    } else {
        let keys = match app.screen {
            Screen::Apps => {
                "Space select  Enter install  F fallback  U update  D uninstall  r WinGet  / find  p USB  ? help"
            }
            Screen::Activate => "Enter open MAS  p USB  ? help  q quit",
            Screen::Category(_) => {
                "Space toggle  a all  A everywhere  Enter apply  u/U undo/all  p USB  ? help"
            }
        };
        (keys.to_string(), theme::dimmed())
    };
    let (generation, pending) = app.checking();
    if generation > 0 && pending > 0 {
        spans.push(Span::styled(
            format!(" {pending} checks queued "),
            theme::dimmed(),
        ));
    }
    if app.key_pending() {
        spans.push(Span::styled(" g ", Style::default().fg(theme::CYAN)));
    }
    if widgets::footer_bar(frame, area, spans, &right.0, right.1, app.tick) {
        app.marquee_active = true;
    }
}

fn confirm_overlay(frame: &mut Frame, area: Rect, app: &mut App) {
    let Some(modal::Modal::Confirm {
        plan,
        lines,
        oneway,
        armed,
    }) = app.modal.as_ref()
    else {
        return;
    };
    let (verb, color) = match plan {
        modal::Plan::Tweak { mode, .. } => (
            mode.verb().to_string(),
            if *mode == modal::Mode::Apply {
                theme::CYAN
            } else {
                theme::YELLOW
            },
        ),
        modal::Plan::App { mode, .. } => (mode.verb().to_string(), theme::CYAN),
        modal::Plan::Cancel => (String::from("Cancel queued jobs"), theme::YELLOW),
    };
    let mut body: Vec<Line> = Vec::new();
    for line in lines {
        let style = if line.starts_with("risky") {
            theme::danger_style()
        } else if line.starts_with("one-way") {
            theme::oneway_style()
        } else {
            theme::text()
        };
        body.push(Line::from(Span::styled(line.clone(), style)));
    }
    body.push(Line::default());
    if *oneway {
        if *armed {
            body.push(Line::from(Span::styled(
                "Press y again to confirm the one-way tweaks.",
                theme::oneway_style(),
            )));
        } else {
            body.push(Line::from(Span::styled(
                "One-way tweaks can't be undone.",
                theme::oneway_style(),
            )));
        }
    } else {
        body.push(Line::from(Span::styled(
            "Nothing is changed until you confirm.",
            theme::muted(),
        )));
    }
    let width = 64.min(area.width.saturating_sub(2)).max(20);
    let height = (body.len() as u16 + 3)
        .min(area.height.saturating_sub(2))
        .max(4);
    let capacity = height.saturating_sub(3) as usize;
    body.truncate(capacity);
    let rect = layout::overlay(area, width, height);
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(color))
        .title(Line::from(Span::styled(
            format!(" {verb} "),
            theme::title().fg(color),
        )));
    frame.render_widget(Paragraph::new(body).block(block), rect);
    let buttons_y = rect.y + rect.height.saturating_sub(2);
    let confirm = Rect {
        x: rect.x + 2,
        y: buttons_y,
        width: 14,
        height: 1,
    };
    let cancel = Rect {
        x: rect.x + 18,
        y: buttons_y,
        width: 13,
        height: 1,
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "( y confirm )",
            Style::default().fg(theme::GREEN),
        ))),
        confirm,
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "( n cancel )",
            Style::default().fg(theme::RED),
        ))),
        cancel,
    );
    app.regions
        .modal_buttons
        .push((confirm, ModalButton::Confirm));
    app.regions
        .modal_buttons
        .push((cancel, ModalButton::Cancel));
}

fn quit_overlay(frame: &mut Frame, area: Rect, app: &mut App) {
    let selected = app.tweaks.selection.ids().len();
    let body = vec![
        Line::from(Span::styled(
            format!("{selected} tweaks are selected. Nothing was applied."),
            theme::text(),
        )),
        Line::default(),
        Line::from(Span::styled(
            "Quit anyway? Y / N",
            Style::default().fg(theme::YELLOW),
        )),
    ];
    let rect = layout::overlay(area, 56, 8);
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::YELLOW))
        .title(Line::from(Span::styled(" Confirm quit ", theme::title())));
    frame.render_widget(Paragraph::new(body).block(block), rect);
    let confirm = Rect {
        x: rect.x + 2,
        y: rect.y + 4,
        width: 14,
        height: 1,
    };
    let cancel = Rect {
        x: rect.x + 18,
        y: rect.y + 4,
        width: 13,
        height: 1,
    };
    app.regions
        .modal_buttons
        .push((confirm, ModalButton::Confirm));
    app.regions
        .modal_buttons
        .push((cancel, ModalButton::Cancel));
}

fn unavailable_overlay(frame: &mut Frame, area: Rect, app: &mut App) {
    let Some(modal::Modal::Unavailable { lines }) = app.modal.as_ref() else {
        return;
    };
    let mut body: Vec<Line> = Vec::new();
    for line in lines {
        body.push(Line::from(Span::styled(line.clone(), theme::text())));
    }
    body.push(Line::default());
    body.push(Line::from(Span::styled(
        "Esc close",
        Style::default().fg(theme::RED),
    )));
    let width = 70.min(area.width.saturating_sub(2)).max(24);
    let height = (body.len() as u16 + 2)
        .min(area.height.saturating_sub(2))
        .max(4);
    let rect = layout::overlay(area, width, height);
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::RED))
        .title(Line::from(Span::styled(
            " Undo information unreadable ",
            theme::title().fg(theme::RED),
        )));
    frame.render_widget(Paragraph::new(body).block(block), rect);
}

fn help_overlay(frame: &mut Frame, area: Rect, scroll: &mut usize) {
    let help = modal::help_lines();
    widgets::help_overlay(frame, area, &help, scroll);
}

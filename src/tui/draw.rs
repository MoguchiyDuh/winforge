use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

use crate::select::Tier;
use crate::sys;
use crate::tui::about::{self, About, Role};
use crate::tui::apps::{self, Cell, WingetEntry};
use crate::tui::model::{self, Row};
use crate::tui::{layout, marquee, modal, theme, App, Focus, Mark, Screen};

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
    let body = layout::body(shell.body);
    sidebar(frame, body.sidebar, app);
    match app.screen {
        Screen::Category(_) => list_pane(frame, body.list, app),
        Screen::Apps => apps_pane(frame, body.list, app),
        Screen::Activate => activate_pane(frame, body.list, app),
    }
    let about_rect = match body.about {
        Some(rect) => Some((rect, false)),
        None => {
            if layout::about_visible(shell.body.width, app.about_forced) {
                let width = 34.min(body.list.width.saturating_sub(10));
                Some((
                    Rect {
                        x: body.list.x + body.list.width.saturating_sub(width),
                        y: body.list.y,
                        width,
                        height: body.list.height,
                    },
                    true,
                ))
            } else {
                None
            }
        }
    };
    if let Some((rect, overlay)) = about_rect {
        if overlay {
            frame.render_widget(Clear, rect);
        }
        about_pane(frame, rect, app);
    }
    log_pane(frame, shell.log, app);
    footer(frame, shell.footer, app);
    if let Some(modal) = app.modal.as_ref() {
        match modal {
            modal::Modal::Help => help_overlay(frame, area),
            modal::Modal::FullLog => full_log(frame, area, app),
            modal::Modal::Quit => quit_overlay(frame, area, app),
            modal::Modal::Confirm { .. } => confirm_overlay(frame, area, app),
            modal::Modal::Unavailable { .. } => unavailable_overlay(frame, area, app),
        }
    }
}

fn block(title: Line<'static>, focused: bool) -> Block<'static> {
    return Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::border(focused))
        .title(title);
}

fn pane_title(text: &str, width: u16) -> Line<'static> {
    return Line::from(Span::styled(
        model::elide(text, width.saturating_sub(2) as usize),
        theme::title(),
    ));
}

fn header(frame: &mut Frame, area: Rect, app: &mut App) {
    let tiers = [Tier::Min, Tier::Std, Tier::Max];
    let mut widths: Vec<u16> = Vec::new();
    for tier in tiers {
        widths.push(model::tier_button(tier).chars().count() as u16 + 4);
    }
    let total = widths.iter().sum::<u16>() + 2 * (tiers.len() as u16 - 1);
    let buttons_left = area.x + area.width.saturating_sub(total);
    let active = model::active_tier(&app.packs, &app.selection, app.os, app.build);
    let search = match app.search.as_ref() {
        Some(search) if !search.is_empty() => search.label(),
        _ => String::new(),
    };
    let mut left = vec![
        Span::styled(" winforge ", theme::title().fg(theme::CYAN)),
        Span::styled(
            concat!("v", env!("CARGO_PKG_VERSION")).to_string(),
            theme::dimmed(),
        ),
        Span::styled(" · ", theme::dimmed()),
        Span::styled(
            model::system_label(app.os, app.build, &app.edition),
            theme::text(),
        ),
        Span::styled(" · ", theme::dimmed()),
    ];
    if app.admin {
        left.push(Span::styled("admin", Style::default().fg(theme::GREEN)));
    } else {
        left.push(Span::styled("no admin", Style::default().fg(theme::RED)));
    }
    if !search.is_empty() {
        left.push(Span::styled("  ", theme::dimmed()));
        left.push(Span::styled(search, Style::default().fg(theme::YELLOW)));
    }
    if app.foreign_user.is_some() {
        left.push(Span::styled(
            "  HKCU = admin account",
            Style::default().fg(theme::RED),
        ));
    }
    let left_area = Rect {
        x: area.x,
        y: area.y,
        width: buttons_left.saturating_sub(area.x),
        height: 1,
    };
    frame.render_widget(Paragraph::new(Line::from(left)), left_area);
    let mut x = buttons_left;
    for (index, tier) in tiers.iter().enumerate() {
        let label = format!(" {} ", model::tier_button(*tier));
        let width = widths[index];
        let rect = Rect {
            x,
            y: area.y,
            width,
            height: 1,
        };
        let style = if active == Some(*tier) {
            Style::default()
                .bg(theme::SELECT_BG)
                .fg(theme::CYAN)
                .add_modifier(Modifier::BOLD)
        } else if app.hover_tier == Some(*tier) {
            Style::default().fg(theme::TEXT).bg(theme::SELECT_BG)
        } else {
            Style::default().fg(theme::MUTED)
        };
        let text = format!("({label})");
        frame.render_widget(Paragraph::new(Line::from(Span::styled(text, style))), rect);
        app.regions.presets.push((rect, *tier));
        x += width + 2;
    }
}

fn sidebar(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.focus == Focus::Sidebar;
    let title = pane_title(" Categories ", area.width);
    let inner = block(title, focused).inner(area);
    let height = inner.height as usize;
    let len = app.sidebar_len();
    let offset = layout::window(app.sidebar_index(), 0, height);
    let mut lines: Vec<Line> = Vec::new();
    for index in offset..(offset + height).min(len) {
        lines.push(sidebar_row(app, index, inner.width as usize, focused));
    }
    let widget = Paragraph::new(lines).block(block(
        pane_title(" Categories ", area.width),
        focused,
    ));
    frame.render_widget(widget, area);
    app.regions.sidebar = inner;
    app.regions.sidebar_offset = offset;
    app.sidebar_offset = offset;
}

fn sidebar_row(app: &App, index: usize, width: usize, focused: bool) -> Line<'static> {
    let current = app.sidebar_index();
    let style = if focused && index == current {
        theme::selected(true)
    } else if index == current {
        Style::default().fg(theme::TEXT).bg(theme::SELECT_BG)
    } else {
        theme::muted()
    };
    let (label, right) = if index < app.packs.len() {
        let pack = &app.packs[index];
        let counts = app.evals_for(pack);
        let mut label = pack.meta.title.clone();
        if pack.meta.id == "security" {
            label.push(' ');
            label.push_str(theme::g().danger);
        }
        let total = counts.total().saturating_sub(counts.na);
        (label, format!("{}/{}", counts.on, total))
    } else if index == app.packs.len() {
        (String::new(), String::new())
    } else if index == app.packs.len() + 1 {
        (String::from("Apps"), String::new())
    } else {
        (String::from("Activate"), String::new())
    };
    if label.is_empty() {
        let rule = theme::g().rule.repeat(width);
        return Line::from(Span::styled(rule, theme::dimmed()));
    }
    return Line::from(Span::styled(model::padded(&label, &right, width), style));
}

fn list_pane(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.focus == Focus::List;
    let Some(index) = app.category() else {
        return;
    };
    let Some(pack) = app.packs.get(index) else {
        return;
    };
    let counts = app.evals_for(pack);
    let mut title = vec![
        Span::styled(format!(" {} ", pack.meta.title), theme::title()),
        Span::styled(format!("{} on · {} off", counts.on, counts.off), theme::muted()),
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
    let offset = layout::window(app.cursor, app.list_offset, height);
    app.list_offset = offset;
    let width = inner.width as usize;
    let tick = app.tick;
    let mut active = false;
    let mut lines = Vec::new();
    for (position, row) in rows.iter().enumerate().skip(offset).take(height) {
        let current = focused && position == app.cursor;
        lines.push(match row {
            Row::Group(name) => group_row(name, width, current),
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

fn group_row(name: &str, width: usize, current: bool) -> Line<'static> {
    let style = if current {
        theme::selected(true).add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme::MUTED)
            .add_modifier(Modifier::BOLD)
    };
    return Line::from(Span::styled(model::elide(&format!(" {name}"), width), style));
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
    let Some(pack) = app.packs.get(pack_index) else {
        return Line::default();
    };
    let Some(tweak) = pack.tweak.get(tweak_index) else {
        return Line::default();
    };
    let selected = app.selection.contains(&tweak.id);
    let eval = app.eval(tweak);
    let na = model::na_reason(tweak, app.os, app.build, eval);
    let (glyph, glyph_color) = if na.is_some() {
        (theme::g().na, theme::DIMMED)
    } else {
        match eval {
            Some(eval) => theme::status_glyph(eval.status),
            None => theme::checking(),
        }
    };
    let base = if current {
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
    let prefix_width: usize = spans.iter().map(|span| span.width()).sum();
    let right_width = right
        .iter()
        .map(|(text, _)| model::width(text))
        .sum::<usize>()
        + right.len().saturating_sub(1);
    let name_room = width
        .saturating_sub(prefix_width + right_width + 1)
        .max(4);
    let name = if current {
        let (shown, overflows) = marquee::render(&tweak.name, name_room, tick);
        if overflows {
            *active = true;
        }
        shown
    } else {
        model::elide(&tweak.name, name_room)
    };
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
    return Line::from(spans).style(base);
}

fn mark_glyph(mark: Mark, app: &App) -> &'static str {
    return match mark {
        Mark::Queued => theme::g().checking,
        Mark::Running => app.spinner(),
        Mark::Done => "✓",
        Mark::Skipped => "–",
        Mark::Failed => "✗",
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

fn about_pane(frame: &mut Frame, area: Rect, app: &mut App) {
    let focused = false;
    let inner = block(Line::from(Span::styled(" About ", theme::title())), focused).inner(area);
    let width = inner.width as usize;
    let key = match app.screen {
        Screen::Category(index) => Some((Screen::Category(index), app.cursor)),
        Screen::Apps => Some((Screen::Apps, app.apps.cursor)),
        Screen::Activate => Some((Screen::Activate, 0)),
    };
    if app.about_key != key {
        app.about_key = key;
        app.about_scroll = 0;
    }
    let mut lines: Vec<Line> = Vec::new();
    match app.screen {
        Screen::Category(pack_index) => match app.hovered_tweak() {
            Some((index, tweak_index)) => {
                if let Some(pack) = app.packs.get(index)
                    && let Some(tweak) = pack.tweak.get(tweak_index)
                {
                    let about = About {
                        pack,
                        tweak,
                        eval: app.eval(tweak),
                        os: app.os,
                        build: app.build,
                    };
                    for line in about.styled(width) {
                        let style = match line.role {
                            Role::Title => theme::title(),
                            Role::Muted => theme::muted(),
                            Role::Text => theme::text(),
                        };
                        lines.push(Line::from(Span::styled(line.text, style)));
                    }
                }
                let _ = pack_index;
            }
            None => lines.push(Line::from(Span::styled(
                "select a tweak to read about it",
                theme::dimmed(),
            ))),
        },
        Screen::Apps => {
            let grid = app.apps.grid(app.list_height);
            match app.apps.hovered_cell(&grid) {
                Some(Cell::Winget(entry)) => {
                    let title = match entry {
                        WingetEntry::Install => "Install winget",
                        WingetEntry::Repair => "Repair winget",
                    };
                    let meta = match entry {
                        WingetEntry::Install => "winget missing",
                        WingetEntry::Repair => "winget broken",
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
                        let status = format!("{} working...", app.spinner());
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
                            &format!("id: {}", selected.id),
                            width,
                            theme::dimmed(),
                        );
                        let source = match selected.source {
                            Some(crate::schema::AppSource::Msstore) => "msstore",
                            Some(crate::schema::AppSource::Github) => "github",
                            _ => "winget",
                        };
                        push_wrapped(
                            &mut lines,
                            &format!("source: {source}"),
                            width,
                            theme::dimmed(),
                        );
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
                    "no app under the cursor",
                    theme::dimmed(),
                ))),
            }
        }
        Screen::Activate => {
            push_wrapped(
                &mut lines,
                "Activation options are opened in a separate window. Nothing is changed until you choose an option there.",
                width,
                theme::text(),
            );
        }
    }
    let height = inner.height as usize;
    let max_scroll = lines.len().saturating_sub(height);
    let scroll = app.about_scroll.min(max_scroll);
    app.about_scroll = scroll;
    let title = if max_scroll > 0 {
        Line::from(vec![
            Span::styled(" About ", theme::title()),
            Span::styled(
                format!("{}/{} ", scroll + 1, max_scroll + 1),
                theme::dimmed(),
            ),
        ])
    } else {
        Line::from(Span::styled(" About ", theme::title()))
    };
    let visible: Vec<Line> = lines.into_iter().skip(scroll).collect();
    frame.render_widget(Paragraph::new(visible).block(block(title, focused)), area);
    app.regions.about = Some(inner);
}

fn push_wrapped(lines: &mut Vec<Line<'static>>, text: &str, width: usize, style: Style) {
    for part in about::wrap_any(text, width) {
        lines.push(Line::from(Span::styled(part, style)));
    }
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
                format!("winget ✓{version} "),
                Style::default().fg(theme::GREEN),
            )
        }
        Some(crate::winget::WingetStatus::Broken) => (
            String::from("winget ✗ broken "),
            Style::default().fg(theme::RED),
        ),
        Some(crate::winget::WingetStatus::Missing) => (
            String::from("winget ✗ missing "),
            Style::default().fg(theme::RED),
        ),
        None => (String::from("winget … "), theme::dimmed()),
    };
    let title = Line::from(vec![
        Span::styled(" apps ", theme::title()),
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
            let current = app.apps.cursor
                == grid
                    .flat_of(offset + column, row)
                    .unwrap_or(usize::MAX);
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
                    let mut spans = vec![Span::styled(
                        "[!]",
                        Style::default().fg(theme::ORANGE),
                    )];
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
                    let prefix: usize = spans.iter().map(|span| span.width()).sum();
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
                    let prefix: usize = spans.iter().map(|span| span.width()).sum();
                    let state_width = model::width(&state_text);
                    let room = column_width
                        .saturating_sub(prefix + state_width + 1)
                        .max(6);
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
                for span in text_spans.iter_mut() {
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
    frame.render_widget(
        Paragraph::new(lines).block(block(title, focused)),
        area,
    );
    app.regions.apps = Some((inner, offset, columns));
    app.regions.list = inner;
    app.regions.list_offset = 0;
    app.list_height = height.max(1);
}

fn pad_spans(spans: &mut Vec<Span<'static>>, width: usize) {
    let used: usize = spans.iter().map(|span| span.width()).sum();
    if used < width {
        spans.push(Span::raw(" ".repeat(width - used)));
    }
}

fn activate_pane(frame: &mut Frame, area: Rect, app: &mut App) {
    let lines = vec![
        Line::from(Span::styled(" activate windows ", theme::title())),
        Line::default(),
        Line::from(Span::styled(
            "ENTER opens massgravel MAS in a new window",
            theme::text(),
        )),
        Line::from(Span::styled(
            "winforge does not activate anything by itself",
            theme::muted(),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines).block(block(
            pane_title(" activate ", area.width),
            app.focus == Focus::List,
        )),
        area,
    );
}

fn log_pane(frame: &mut Frame, area: Rect, app: &mut App) {
    let inner = block(Line::from(""), false).inner(area);
    let height = inner.height as usize;
    let lines: Vec<Line> = sys::log_tail(height)
        .into_iter()
        .map(|line| {
            let text = model::compact(&line);
            Line::from(Span::styled(
                model::elide(&text, inner.width as usize),
                theme::log_style(&line),
            ))
        })
        .collect();
    let title = Line::from(vec![Span::styled(" log ", theme::title())]);
    let widget = Paragraph::new(lines).block(
        block(title.clone(), false)
            .title(Line::from(Span::styled(" L = full log ", theme::dimmed())).right_aligned()),
    );
    frame.render_widget(widget, area);
    app.regions.log = inner;
}

fn footer(frame: &mut Frame, area: Rect, app: &mut App) {
    let glyphs = theme::g();
    let mut spans = vec![
        Span::styled(format!(" {}{} on ", glyphs.applied, ""), Style::default().fg(theme::GREEN)),
        Span::styled(format!("{} off ", glyphs.default), theme::muted()),
        Span::styled(format!("{} partly ", glyphs.mixed), Style::default().fg(theme::YELLOW)),
        Span::styled(format!("{} n/a ", glyphs.na), theme::dimmed()),
        Span::styled(format!("{} reboot ", glyphs.reboot), Style::default().fg(theme::YELLOW)),
        Span::styled(format!("{} risky ", glyphs.danger), theme::danger_style()),
    ];
    let right = if let Some(search) = app.search.as_ref() {
        (
            format!("/{}  {}", search.query(), search.label()),
            Style::default().fg(theme::YELLOW),
        )
    } else if let Some(banner) = &app.banner {
        (banner.clone(), Style::default().fg(theme::GREEN))
    } else if let Some(notice) = &app.notice {
        (notice.clone(), Style::default().fg(theme::YELLOW))
    } else if let Some(tier) = app.hover_tier {
        (
            model::preset_hint(&app.packs, app.os, app.build, tier),
            Style::default().fg(theme::CYAN),
        )
    } else {
        let keys = match app.screen {
            Screen::Apps => "space sel  enter install  U update  D uninstall  e essentials  r winget  / find  ? help",
            Screen::Activate => "enter opens MAS  ? help  q quit",
            Screen::Category(_) => "space sel  a all  A everywhere  enter apply  u undo  / find  ? help",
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
    let left_width: usize = spans.iter().map(|span| span.width()).sum();
    let room = (area.width as usize).saturating_sub(left_width + 1).max(4);
    spans.push(Span::raw(" "));
    let text = model::compact(&right.0);
    let (shown, overflows) = marquee::render(&text, room, app.tick);
    if overflows {
        app.marquee_active = true;
    }
    spans.push(Span::styled(shown, right.1));
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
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
        modal::Plan::Cancel => (String::from("cancel queued jobs"), theme::YELLOW),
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
                "press y again to confirm the one-way items",
                theme::oneway_style(),
            )));
        } else {
            body.push(Line::from(Span::styled(
                "one-way items cannot be undone",
                theme::oneway_style(),
            )));
        }
    } else {
        body.push(Line::from(Span::styled(
            "nothing is changed until you confirm",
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
    app.regions.modal_buttons.push((confirm, ModalButton::Confirm));
    app.regions.modal_buttons.push((cancel, ModalButton::Cancel));
}

fn quit_overlay(frame: &mut Frame, area: Rect, app: &mut App) {
    let selected = app.selection.ids().len();
    let body = vec![
        Line::from(Span::styled(
            format!("{selected} tweaks are selected; nothing was applied"),
            theme::text(),
        )),
        Line::default(),
        Line::from(Span::styled(
            "quit anyway? y / n",
            Style::default().fg(theme::YELLOW),
        )),
    ];
    let rect = layout::overlay(area, 56, 8);
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::YELLOW))
        .title(Line::from(Span::styled(" confirm quit ", theme::title())));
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
    app.regions.modal_buttons.push((confirm, ModalButton::Confirm));
    app.regions.modal_buttons.push((cancel, ModalButton::Cancel));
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
        "esc = close",
        Style::default().fg(theme::RED),
    )));
    let width = 70.min(area.width.saturating_sub(2)).max(24);
    let height = (body.len() as u16 + 2).min(area.height.saturating_sub(2)).max(4);
    let rect = layout::overlay(area, width, height);
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme::RED))
        .title(Line::from(Span::styled(
            " undo journal unreadable ",
            theme::title().fg(theme::RED),
        )));
    frame.render_widget(Paragraph::new(body).block(block), rect);
}

fn help_overlay(frame: &mut Frame, area: Rect) {
    let help = modal::help_lines();
    let key_width = 20usize;
    let mut max_text = 0usize;
    for (keys, text) in &help {
        max_text = max_text.max(model::width(keys).max(key_width) + model::width(text));
    }
    let natural = max_text + 4;
    let width = natural
        .min(area.width.saturating_sub(2) as usize)
        .max(30) as u16;
    let inner_width = width.saturating_sub(2) as usize;
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(Span::styled(" keys ", theme::title())));
    lines.push(Line::default());
    for (keys, text) in &help {
        let text_width = model::width(text);
        let padding = key_width.saturating_sub(model::width(keys));
        let first_room = inner_width.saturating_sub(key_width).max(1);
        if text_width <= first_room {
            lines.push(Line::from(vec![
                Span::styled(format!("{keys}{}", " ".repeat(padding)), Style::default().fg(theme::CYAN)),
                Span::styled(text.clone(), theme::text()),
            ]));
            continue;
        }
        let wrapped = about::wrap_any(text, first_room);
        for (index, part) in wrapped.into_iter().enumerate() {
            if index == 0 {
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("{keys}{}", " ".repeat(padding)),
                        Style::default().fg(theme::CYAN),
                    ),
                    Span::styled(part, theme::text()),
                ]));
            } else {
                lines.push(Line::from(vec![
                    Span::styled(" ".repeat(key_width.min(inner_width)), theme::text()),
                    Span::styled(part, theme::text()),
                ]));
            }
        }
    }
    let height = (lines.len() as u16 + 2)
        .min(area.height.saturating_sub(2))
        .max(5);
    let rect = layout::overlay(area, width, height);
    frame.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::border(true))
        .title(Line::from(Span::styled(" help ", theme::title())));
    frame.render_widget(Paragraph::new(lines).block(block), rect);
}

fn full_log(frame: &mut Frame, area: Rect, app: &mut App) {
    let rect = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: area.height,
    };
    frame.render_widget(Clear, rect);
    let inner = block(Line::from(""), false).inner(rect);
    let height = inner.height as usize;
    let all = sys::log_tail(500);
    let end = all.len().saturating_sub(app.log_scroll);
    let start = end.saturating_sub(height);
    let lines: Vec<Line> = all[start..end]
        .iter()
        .map(|line| {
            let text = model::compact(line);
            Line::from(Span::styled(
                model::elide(&text, inner.width as usize),
                theme::log_style(line),
            ))
        })
        .collect();
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::border(true))
        .title(Line::from(Span::styled(" log ", theme::title())))
        .title(
            Line::from(Span::styled(" j/k scroll · esc close ", theme::dimmed())).right_aligned(),
        );
    frame.render_widget(Paragraph::new(lines).block(block), rect);
}

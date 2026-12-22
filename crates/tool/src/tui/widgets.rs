use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

use crate::select::Tier;
use crate::sys;
use crate::tui::about::{About, wrap_any};
use crate::tui::{layout, marquee, model, theme};

pub fn block(title: Line<'static>, focused: bool) -> Block<'static> {
    return Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::border(focused))
        .title(title);
}

pub fn pane_title(text: &str, width: u16, color: Option<Color>) -> Line<'static> {
    let mut style = theme::title();
    if let Some(color) = color {
        style = style.fg(color);
    }
    let title = format!(" {text} ");
    return Line::from(Span::styled(
        model::elide(&title, width.saturating_sub(2) as usize),
        style,
    ));
}

pub fn brand_spans() -> Vec<Span<'static>> {
    return vec![
        Span::styled(" winforge ", theme::title().fg(theme::CYAN)),
        Span::styled(
            concat!("v", env!("CARGO_PKG_VERSION")).to_string(),
            theme::dimmed(),
        ),
    ];
}

pub fn header_bar(
    frame: &mut Frame,
    area: Rect,
    left: Vec<Span<'static>>,
    active: Option<Tier>,
) -> Vec<(Rect, Tier)> {
    let tiers = [Tier::Min, Tier::Std, Tier::Max];
    let mut widths: Vec<u16> = Vec::new();
    for tier in tiers {
        widths.push(model::tier_button(tier).chars().count() as u16 + 4);
    }
    let total = widths.iter().sum::<u16>() + 2 * (tiers.len() as u16 - 1);
    let buttons_left = area.x + area.width.saturating_sub(total);
    let left_area = Rect {
        x: area.x,
        y: area.y,
        width: buttons_left.saturating_sub(area.x),
        height: 1,
    };
    frame.render_widget(Paragraph::new(Line::from(left)), left_area);
    let mut regions = Vec::with_capacity(tiers.len());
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
        } else {
            Style::default().fg(theme::MUTED)
        };
        let text = format!("({label})");
        frame.render_widget(Paragraph::new(Line::from(Span::styled(text, style))), rect);
        regions.push((rect, *tier));
        x += width + 2;
    }
    return regions;
}

pub fn legend_spans() -> Vec<Span<'static>> {
    let glyphs = theme::g();
    return vec![
        Span::styled(
            format!(" {} on ", glyphs.applied),
            Style::default().fg(theme::GREEN),
        ),
        Span::styled(format!("{} off ", glyphs.default), theme::muted()),
        Span::styled(
            format!("{} partly ", glyphs.mixed),
            Style::default().fg(theme::YELLOW),
        ),
        Span::styled(format!("{} n/a ", glyphs.na), theme::dimmed()),
        Span::styled(
            format!("{} reboot ", glyphs.reboot),
            Style::default().fg(theme::YELLOW),
        ),
        Span::styled(format!("{} risky ", glyphs.danger), theme::danger_style()),
    ];
}

pub fn footer_bar(
    frame: &mut Frame,
    area: Rect,
    mut left: Vec<Span<'static>>,
    right: &str,
    right_style: Style,
    tick: usize,
) -> bool {
    let left_width: usize = left.iter().map(ratatui::prelude::Span::width).sum();
    let room = (area.width as usize).saturating_sub(left_width + 1).max(4);
    let text = model::compact(right);
    let (shown, overflows) = marquee::render(&text, room, tick);
    left.push(Span::raw(" "));
    left.push(Span::styled(shown, right_style));
    frame.render_widget(Paragraph::new(Line::from(left)), area);
    return overflows;
}

pub fn category_row(
    label: &str,
    right: &str,
    width: usize,
    current: bool,
    focused: bool,
    highlight: bool,
) -> Line<'static> {
    let style = if focused && current {
        theme::selected(true)
    } else if current {
        Style::default().fg(theme::TEXT).bg(theme::SELECT_BG)
    } else if highlight {
        Style::default().fg(theme::YELLOW)
    } else {
        theme::muted()
    };
    return Line::from(Span::styled(model::padded(label, right, width), style));
}

pub fn group_row(name: &str, width: usize, current: bool) -> Line<'static> {
    let style = if current {
        theme::selected(true).add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme::MUTED)
            .add_modifier(Modifier::BOLD)
    };
    return Line::from(Span::styled(
        model::elide(&format!(" {name}"), width),
        style,
    ));
}

pub fn tweak_row_line(
    width: usize,
    name: &str,
    mut prefix: Vec<Span<'static>>,
    right: Vec<(String, Style)>,
    base: Style,
    current: bool,
    tick: usize,
) -> (Line<'static>, bool) {
    let prefix_width: usize = prefix.iter().map(ratatui::prelude::Span::width).sum();
    let right_width = right
        .iter()
        .map(|(text, _)| model::width(text))
        .sum::<usize>()
        + right.len().saturating_sub(1);
    let room = width.saturating_sub(prefix_width + right_width + 1).max(4);
    let (shown, overflows) = if current {
        marquee::render(name, room, tick)
    } else {
        (model::elide(name, room), false)
    };
    let used = prefix_width + model::width(&shown);
    prefix.push(Span::styled(shown, base));
    let gap = width.saturating_sub(used + right_width);
    if gap > 0 {
        prefix.push(Span::raw(" ".repeat(gap)));
    }
    for (index, (text, style)) in right.into_iter().enumerate() {
        if index > 0 {
            prefix.push(Span::raw(" "));
        }
        prefix.push(Span::styled(text, style));
    }
    return (Line::from(prefix).style(base), overflows);
}

pub fn push_wrapped(lines: &mut Vec<Line<'static>>, text: &str, width: usize, style: Style) {
    for part in wrap_any(text, width) {
        lines.push(Line::from(Span::styled(part, style)));
    }
}

pub fn push_about(lines: &mut Vec<Line<'static>>, about: &About, width: usize) {
    for line in about.styled(width) {
        lines.push(Line::from(Span::styled(line.text, line.role.style())));
    }
}

pub fn about_pane(
    frame: &mut Frame,
    area: Rect,
    scroll: &mut usize,
    content: impl FnOnce(usize) -> Vec<Line<'static>>,
) -> Rect {
    let inner = block(Line::from(Span::styled(" About ", theme::title())), false).inner(area);
    let lines = content(inner.width as usize);
    let height = inner.height as usize;
    let max_scroll = lines.len().saturating_sub(height);
    let clamped = (*scroll).min(max_scroll);
    *scroll = clamped;
    let title = if max_scroll > 0 {
        Line::from(vec![
            Span::styled(" About ", theme::title()),
            Span::styled(
                format!("{}/{} ", clamped + 1, max_scroll + 1),
                theme::dimmed(),
            ),
        ])
    } else {
        Line::from(Span::styled(" About ", theme::title()))
    };
    let visible: Vec<Line> = lines.into_iter().skip(clamped).collect();
    let mut pane = block(title, false);
    if area.width >= 32 {
        pane = pane.title(
            Line::from(Span::styled(" i about  I full about ", theme::dimmed())).right_aligned(),
        );
    }
    frame.render_widget(Paragraph::new(visible).block(pane), area);
    return inner;
}

pub fn full_about(
    frame: &mut Frame,
    area: Rect,
    scroll: &mut usize,
    content: impl FnOnce(usize) -> Vec<Line<'static>>,
) {
    frame.render_widget(Clear, area);
    let inner = block(Line::from(""), false).inner(area);
    let width = inner.width as usize;
    let height = inner.height as usize;
    let lines = content(width);
    let max_scroll = lines.len().saturating_sub(height);
    let clamped = (*scroll).min(max_scroll);
    *scroll = clamped;
    let title = if max_scroll > 0 {
        format!(" About  {}/{} ", clamped + 1, max_scroll + 1)
    } else {
        String::from(" About ")
    };
    let pane = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::border(true))
        .title(Line::from(Span::styled(title, theme::title())))
        .title(
            Line::from(Span::styled(" ↑↓ scroll · Esc close ", theme::dimmed())).right_aligned(),
        );
    let visible: Vec<Line> = lines.into_iter().skip(clamped).take(height).collect();
    frame.render_widget(Paragraph::new(visible).block(pane), area);
}

pub fn log_pane(frame: &mut Frame, area: Rect) -> Rect {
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
    let title = Line::from(vec![Span::styled(" Log ", theme::title())]);
    let widget = Paragraph::new(lines).block(
        block(title, false)
            .title(Line::from(Span::styled(" L full log ", theme::dimmed())).right_aligned()),
    );
    frame.render_widget(widget, area);
    return inner;
}

pub fn full_log(frame: &mut Frame, area: Rect, scroll: &mut usize, x: &mut usize) {
    frame.render_widget(Clear, area);
    let inner = block(Line::from(""), false).inner(area);
    let height = inner.height as usize;
    let width = inner.width as usize;
    let all = sys::log_tail(500);
    *scroll = (*scroll).min(all.len().saturating_sub(height));
    let end = all.len().saturating_sub(*scroll);
    let start = end.saturating_sub(height);
    let texts: Vec<String> = all.iter().map(|line| model::compact(line)).collect();
    let max_width = texts
        .iter()
        .map(|text| model::width(text))
        .max()
        .unwrap_or(0);
    *x = (*x).min(max_width.saturating_sub(width));
    let x = *x;
    let lines: Vec<Line> = (start..end)
        .map(|index| {
            let shown = if width == 0 {
                String::new()
            } else {
                marquee::window(&texts[index], width, x)
            };
            Line::from(Span::styled(shown, theme::log_style(&all[index])))
        })
        .collect();
    let pane = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::border(true))
        .title(Line::from(Span::styled(" Log ", theme::title())))
        .title(
            Line::from(Span::styled(
                " ↑↓ scroll · ←→ pan · PgUp / PgDn page · Esc close ",
                theme::dimmed(),
            ))
            .right_aligned(),
        );
    frame.render_widget(Paragraph::new(lines).block(pane), area);
}

pub fn help_overlay(frame: &mut Frame, area: Rect, help: &[(String, String)], scroll: &mut usize) {
    let key_width = help
        .iter()
        .map(|(keys, _)| model::width(keys))
        .max()
        .unwrap_or(0)
        .min(area.width.saturating_sub(24) as usize);
    let mut max_text = 0usize;
    for (keys, text) in help {
        max_text = max_text.max(model::width(keys).max(key_width) + model::width(text));
    }
    let natural = max_text + 4;
    let width = natural.min(area.width.saturating_sub(2) as usize).max(30) as u16;
    let inner_width = width.saturating_sub(2) as usize;
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(Span::styled(" Keys ", theme::title())));
    lines.push(Line::default());
    for (keys, text) in help {
        let text_width = model::width(text);
        let padding = key_width.saturating_sub(model::width(keys));
        let first_room = inner_width.saturating_sub(key_width).max(1);
        if text_width <= first_room {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("{keys}{}", " ".repeat(padding)),
                    Style::default().fg(theme::CYAN),
                ),
                Span::styled(text.clone(), theme::text()),
            ]));
            continue;
        }
        let wrapped = wrap_any(text, first_room);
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
    *scroll = (*scroll).min(
        lines
            .len()
            .saturating_sub(rect.height.saturating_sub(2) as usize),
    );
    lines.drain(..*scroll);
    let help_block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::border(true))
        .title(Line::from(Span::styled(" Help ", theme::title())));
    frame.render_widget(Paragraph::new(lines).block(help_block), rect);
}

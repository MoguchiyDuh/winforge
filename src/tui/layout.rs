use ratatui::layout::{Constraint, Layout, Rect};

pub const SIDEBAR_WIDTH: u16 = 24;
pub const ABOUT_BREAKPOINT: u16 = 110;
pub const HEADER_HEIGHT: u16 = 1;
pub const FOOTER_HEIGHT: u16 = 1;
pub const LOG_HEIGHT: u16 = 8;
pub const APPS_COLUMN_WIDTH: u16 = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shell {
    pub header: Rect,
    pub body: Rect,
    pub log: Rect,
    pub footer: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Body {
    pub sidebar: Rect,
    pub list: Rect,
    pub about: Option<Rect>,
}

pub fn shell(area: Rect) -> Shell {
    let log_height = LOG_HEIGHT.min(area.height.saturating_sub(3));
    let [header, body, log, footer] = Layout::vertical([
        Constraint::Length(HEADER_HEIGHT),
        Constraint::Min(3),
        Constraint::Length(log_height),
        Constraint::Length(FOOTER_HEIGHT),
    ])
    .areas(area);
    return Shell {
        header,
        body,
        log,
        footer,
    };
}

pub fn body(area: Rect, show_about: bool) -> Body {
    let sidebar_width = SIDEBAR_WIDTH.min(area.width.saturating_sub(20));
    let [sidebar, rest] =
        Layout::horizontal([Constraint::Length(sidebar_width), Constraint::Min(20)]).areas(area);
    if !show_about || area.width < ABOUT_BREAKPOINT {
        return Body {
            sidebar,
            list: rest,
            about: None,
        };
    }
    let about_width = (rest.width * 28 / 100).clamp(28, 44);
    let [list, about] =
        Layout::horizontal([Constraint::Min(40), Constraint::Length(about_width)]).areas(rest);
    return Body {
        sidebar,
        list,
        about: Some(about),
    };
}

pub fn about_visible(width: u16, toggled: bool) -> bool {
    return (width >= ABOUT_BREAKPOINT) != toggled;
}

pub fn about_split(area: Rect, show_about: bool) -> (Rect, Option<Rect>, bool) {
    if !show_about {
        return (area, None, false);
    }
    if area.width >= ABOUT_BREAKPOINT {
        let about_width = (area.width as usize * 28 / 100).clamp(28, 44) as u16;
        let [content, about] =
            Layout::horizontal([Constraint::Min(40), Constraint::Length(about_width)])
                .areas(area);
        return (content, Some(about), false);
    }
    let Some(rect) = about_overlay(area, true) else {
        return (area, None, false);
    };
    return (area, Some(rect), true);
}

pub fn about_overlay(area: Rect, show_about: bool) -> Option<Rect> {
    if !show_about || area.width >= ABOUT_BREAKPOINT {
        return None;
    }
    let width = 34.min(area.width.saturating_sub(10));
    if width == 0 {
        return None;
    }
    return Some(Rect {
        x: area.x + area.width.saturating_sub(width),
        y: area.y,
        width,
        height: area.height,
    });
}

pub fn overlay(area: Rect, max_width: u16, max_height: u16) -> Rect {
    let width = max_width.min(area.width.saturating_sub(2)).max(10);
    let height = max_height.min(area.height.saturating_sub(2)).max(3);
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    return Rect {
        x,
        y,
        width,
        height,
    };
}

pub fn row_at(area: Rect, offset: usize, x: u16, y: u16) -> Option<usize> {
    if x < area.x || x >= area.x + area.width || y < area.y || y >= area.y + area.height {
        return None;
    }
    return Some(offset + (y - area.y) as usize);
}

pub fn index_at(area: Rect, offset: usize, x: u16, y: u16, len: usize) -> Option<usize> {
    let index = row_at(area, offset, x, y)?;
    if index >= len {
        return None;
    }
    return Some(index);
}

pub fn window(cursor: usize, offset: usize, height: usize) -> usize {
    if height == 0 {
        return 0;
    }
    if cursor < offset {
        return cursor;
    }
    if cursor >= offset + height {
        return cursor + 1 - height;
    }
    return offset;
}

pub fn column_at(area: Rect, columns: usize, x: u16, y: u16) -> Option<(usize, u16)> {
    if columns == 0 || x < area.x || x >= area.x + area.width {
        return None;
    }
    if y < area.y || y >= area.y + area.height {
        return None;
    }
    let column_width = (area.width / columns as u16).max(1);
    let offset = x - area.x;
    let column = (offset / column_width) as usize;
    if column >= columns {
        return None;
    }
    return Some((column, y - area.y));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(width: u16, height: u16) -> Rect {
        return Rect::new(0, 0, width, height);
    }

    #[test]
    fn shell_splits_four_bands() {
        let shell = shell(area(120, 40));
        assert_eq!(shell.header, Rect::new(0, 0, 120, 1));
        assert_eq!(shell.log, Rect::new(0, 31, 120, 8));
        assert_eq!(shell.footer, Rect::new(0, 40 - 1, 120, 1));
        assert_eq!(shell.body.height, 30);
    }

    #[test]
    fn shell_shrinks_the_log_on_short_terminals() {
        let shell = shell(area(100, 6));
        assert!(shell.log.height >= 1);
        assert!(shell.body.height >= 1);
        assert_eq!(
            shell.header.height + shell.body.height + shell.log.height + shell.footer.height,
            6
        );
    }

    #[test]
    fn about_collapses_below_the_breakpoint() {
        let wide = body(area(140, 40), true);
        assert!(wide.about.is_some());
        assert_eq!(wide.sidebar.width, SIDEBAR_WIDTH);
        let narrow = body(area(100, 40), false);
        assert!(narrow.about.is_none());
        assert_eq!(narrow.list.width, 100 - SIDEBAR_WIDTH);
        let at_breakpoint = body(area(110, 40), true);
        assert!(at_breakpoint.about.is_some());
        let hidden = body(area(140, 40), false);
        assert!(hidden.about.is_none());
        assert_eq!(hidden.list.width, 140 - SIDEBAR_WIDTH);
    }

    #[test]
    fn about_width_stays_in_range() {
        for width in [110u16, 120, 160, 200] {
            let about = body(area(width, 40), true).about.unwrap();
            assert!(about.width >= 28 && about.width <= 44, "{width}");
        }
    }

    #[test]
    fn about_visibility_follows_the_breakpoint_and_override() {
        assert!(!about_visible(109, false));
        assert!(about_visible(110, false));
        assert!(about_visible(80, true));
        assert!(!about_visible(80, false));
        assert!(!about_visible(110, true));
        assert!(!about_visible(160, true));
    }

    #[test]
    fn overlay_is_centred_and_clipped() {
        let rect = overlay(area(100, 30), 60, 20);
        assert_eq!(rect.width, 60);
        assert_eq!(rect.height, 20);
        assert_eq!(rect.x, 20);
        assert_eq!(rect.y, 5);
        let small = overlay(area(20, 8), 60, 20);
        assert!(small.width <= 18);
        assert!(small.height <= 6);
    }

    #[test]
    fn row_hit_testing_uses_the_scroll_offset() {
        let list = Rect::new(24, 2, 60, 10);
        assert_eq!(row_at(list, 0, 30, 2), Some(0));
        assert_eq!(row_at(list, 5, 30, 2), Some(5));
        assert_eq!(row_at(list, 5, 30, 11), Some(14));
        assert_eq!(row_at(list, 0, 30, 12), None);
        assert_eq!(row_at(list, 0, 10, 2), None);
        assert_eq!(index_at(list, 0, 30, 5, 3), None);
        assert_eq!(index_at(list, 0, 30, 2, 3), Some(0));
    }

    #[test]
    fn window_follows_the_cursor() {
        assert_eq!(window(0, 0, 10), 0);
        assert_eq!(window(9, 0, 10), 0);
        assert_eq!(window(10, 0, 10), 1);
        assert_eq!(window(3, 5, 10), 3);
        assert_eq!(window(20, 5, 10), 11);
        assert_eq!(window(3, 0, 0), 0);
    }

    #[test]
    fn column_hit_testing_splits_the_width() {
        let apps = Rect::new(24, 2, 80, 10);
        assert_eq!(column_at(apps, 2, 24, 2), Some((0, 0)));
        assert_eq!(column_at(apps, 2, 64, 4), Some((1, 2)));
        assert_eq!(column_at(apps, 2, 24 + 80 - 1, 2), Some((1, 0)));
        assert_eq!(column_at(apps, 0, 24, 2), None);
        assert_eq!(column_at(apps, 2, 23, 2), None);
        assert_eq!(column_at(apps, 2, 24, 12), None);
    }
}

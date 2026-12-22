use crate::tui::model;

pub const TICK_MS: u64 = 50;
pub const PAUSE_TICKS: usize = 20;
pub const SPEED_NUM: usize = 8;
pub const SPEED_DEN: usize = 20;

pub fn travel_ticks(overflow: usize) -> usize {
    return overflow
        .saturating_mul(SPEED_DEN)
        .div_ceil(SPEED_NUM)
        .max(1);
}

pub fn offset(tick: usize, overflow: usize) -> usize {
    if overflow == 0 {
        return 0;
    }
    let travel = travel_ticks(overflow);
    let cycle = 2 * (PAUSE_TICKS + travel);
    let phase = tick % cycle;
    if phase < PAUSE_TICKS {
        return 0;
    }
    if phase < PAUSE_TICKS + travel {
        let elapsed = phase - PAUSE_TICKS + 1;
        return ((elapsed * SPEED_NUM) / SPEED_DEN).min(overflow);
    }
    if phase < 2 * PAUSE_TICKS + travel {
        return overflow;
    }
    let elapsed = phase - (2 * PAUSE_TICKS + travel) + 1;
    let moved = ((elapsed * SPEED_NUM) / SPEED_DEN).min(overflow);
    return overflow - moved;
}

pub fn window(text: &str, width: usize, offset: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut col = 0usize;
    let mut used = 0usize;
    let mut started = false;
    for ch in text.chars() {
        let step = model::char_width(ch);
        if step == 0 {
            if started && used < width {
                out.push(ch);
            }
            continue;
        }
        if col + step <= offset {
            col += step;
            continue;
        }
        if col < offset {
            let visible = col + step - offset;
            for _ in 0..visible {
                if used < width {
                    out.push(' ');
                    used += 1;
                }
            }
            col += step;
            started = true;
            continue;
        }
        if used + step > width {
            break;
        }
        out.push(ch);
        used += step;
        col += step;
        started = true;
    }
    while used < width {
        out.push(' ');
        used += 1;
    }
    return out;
}

pub fn render(text: &str, width: usize, tick: usize) -> (String, bool) {
    let total = model::width(text);
    if total <= width {
        return (text.to_string(), false);
    }
    if width == 0 {
        return (String::new(), true);
    }
    return (window(text, width, offset(tick, total - width)), true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_does_not_overflow() {
        let (shown, over) = render("hello", 5, 0);
        assert_eq!(shown, "hello");
        assert!(!over);
        let (shown, over) = render("hello", 10, 0);
        assert_eq!(shown, "hello");
        assert!(!over);
    }

    #[test]
    fn marquee_pauses_at_both_ends() {
        let overflow = 8;
        for tick in 0..PAUSE_TICKS {
            assert_eq!(offset(tick, overflow), 0, "start pause {tick}");
        }
        let travel = travel_ticks(overflow);
        let end_pause = PAUSE_TICKS + travel;
        for tick in end_pause..end_pause + PAUSE_TICKS {
            assert_eq!(offset(tick, overflow), overflow, "end pause {tick}");
        }
    }

    #[test]
    fn marquee_scrolls_at_eight_columns_per_second_and_reverses() {
        let overflow = 8;
        let travel = travel_ticks(overflow);
        assert_eq!(travel, 20);
        let at = |tick: usize| offset(tick, overflow);
        assert_eq!(at(PAUSE_TICKS), 0);
        assert_eq!(at(PAUSE_TICKS + travel - 1), overflow);
        let after_ten_ticks = at(PAUSE_TICKS + 10);
        assert!((4..=5).contains(&after_ten_ticks));
        let reverse_start = 2 * PAUSE_TICKS + travel;
        assert_eq!(at(reverse_start), overflow);
        assert_eq!(at(reverse_start + travel - 1), 0);
        let cycle = 2 * (PAUSE_TICKS + travel);
        assert_eq!(at(cycle), 0);
    }

    #[test]
    fn marquee_needs_no_travel_for_zero_overflow() {
        assert_eq!(offset(0, 0), 0);
        assert_eq!(offset(30, 0), 0);
    }

    #[test]
    fn marquee_window_slides_and_pads() {
        let shown = window("abcdefghij", 4, 0);
        assert_eq!(shown, "abcd");
        let shown = window("abcdefghij", 4, 3);
        assert_eq!(shown, "defg");
        let shown = window("abcdefghij", 4, 6);
        assert_eq!(shown, "ghij");
        let shown = window("abc", 5, 0);
        assert_eq!(shown, "abc  ");
    }

    #[test]
    fn marquee_is_unicode_width_correct() {
        let text = "宽度文字说明";
        assert_eq!(model::width(text), 12);
        let shown = window(text, 4, 0);
        assert_eq!(model::width(&shown), 4);
        assert_eq!(shown, "宽度");
        let shown = window(text, 5, 1);
        assert_eq!(model::width(&shown), 5);
        let (shown, over) = render(text, 4, 0);
        assert!(over);
        assert_eq!(model::width(&shown), 4);
        let combined = "e\u{301}x";
        assert_eq!(model::width(combined), 2);
        assert_eq!(window(combined, 2, 0), "e\u{301}x");
    }

    #[test]
    fn render_uses_the_tick_only_when_overflowing() {
        let text = "a long overflowing notice";
        let (at_start, over) = render(text, 8, 0);
        assert!(over);
        assert_eq!(at_start, "a long o");
        let (slid, _) = render(
            text,
            8,
            PAUSE_TICKS + travel_ticks(model::width(text) - 8) - 1,
        );
        assert_ne!(slid, at_start);
        assert_eq!(model::width(&slid), 8);
    }
}

//! Convert a Ratatui buffer into a self-contained frame for the bounded PTY writer.
//! A dropped frame must not be a prerequisite for displaying the next one.
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style, Stylize},
    text::Line,
    widgets::Widget,
};
use std::{env, fmt::Write};
use unicode_width::UnicodeWidthStr;

pub(super) const BG: Color = Color::Rgb(27, 28, 44);
pub(super) const SURFACE: Color = Color::Rgb(37, 39, 60);
pub(super) const SELECT: Color = Color::Rgb(53, 62, 89);
pub(super) const EDGE: Color = Color::Rgb(104, 113, 149);
pub(super) const MUTED: Color = Color::Rgb(160, 170, 199);
pub(super) const TEXT: Color = Color::Rgb(221, 227, 250);
pub(super) const GREEN: Color = Color::Rgb(164, 226, 163);
pub(super) const MINT: Color = Color::Rgb(117, 221, 207);
pub(super) const BLUE: Color = Color::Rgb(143, 194, 255);
pub(super) const LILAC: Color = Color::Rgb(198, 168, 255);
pub(super) const YELLOW: Color = Color::Rgb(252, 212, 135);
pub(super) const RED: Color = Color::Rgb(255, 143, 162);

/// Keep the primary action and the exit visible before filling optional hints.
pub(super) fn shortcut_bar(
    area: Rect,
    buf: &mut Buffer,
    actions: &[(&str, &str)],
    trailing: &[(&str, &str)],
) {
    let span = |(key, label): &(&str, &str)| key.width() + label.width() + 3;
    let mut room = usize::from(area.width);
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut add = |parts: &mut Vec<_>, item: &(&str, &str)| {
        let (key, desc) = item;
        if span(item) <= room {
            room -= span(item);
            parts.extend([
                format!(" {key} ").fg(YELLOW).bold(),
                format!("{desc} ").fg(TEXT),
            ]);
        }
    };
    if let Some(primary) = actions.first() {
        add(&mut left, primary);
    }
    // Allocate the rightmost key first (normally Q or Ctrl+]).
    for key in trailing.iter().rev() {
        let start = right.len();
        add(&mut right, key);
        right.rotate_left(start);
    }
    for key in actions.iter().skip(1) {
        add(&mut left, key);
    }
    buf.set_style(area, Style::new().bg(SURFACE));
    left.push(" ".repeat(room).into());
    left.extend(right);
    Line::from(left).render(area, buf);
}

fn color(out: &mut String, channel: u8, c: Color, rgb: bool) {
    if rgb && let Color::Rgb(r, g, b) = c {
        write!(out, ";{channel};2;{r};{g};{b}").unwrap();
        return;
    }
    let index = match c {
        BG => 234,
        SURFACE => 235,
        SELECT => 24,
        EDGE => 103,
        MUTED => 146,
        TEXT => 189,
        GREEN => 150,
        MINT => 80,
        BLUE => 117,
        LILAC => 183,
        YELLOW => 222,
        RED => 210,
        Color::Indexed(index) => index,
        Color::Rgb(r, g, b) => 16 + (r / 43) * 36 + (g / 43) * 6 + b / 43,
        _ => return,
    };
    write!(out, ";{channel};5;{index}").unwrap();
}

pub(super) fn encode(buf: &Buffer) -> String {
    let rgb = matches!(env::var("COLORTERM").as_deref(), Ok("truecolor" | "24bit"));
    let colors = env::var_os("NO_COLOR").is_none_or(|s| s.is_empty());
    let mut out = String::from("\x1b[H\x1b[0m");

    for (y, row) in buf
        .content
        .chunks(usize::from(buf.area.width).max(1))
        .enumerate()
    {
        if y != 0 {
            out.push_str("\x1b[0m\x1b[K\r\n");
        }
        encode_row(&mut out, row, rgb, colors);
    }
    out.push_str("\x1b[0m\x1b[J");
    out
}

pub(super) fn encode_row(out: &mut String, row: &[ratatui::buffer::Cell], rgb: bool, colors: bool) {
    let mut prev = (Color::Reset, Color::Reset, false);
    let mut next = 0;
    for (x, cell) in row.iter().enumerate() {
        if x < next {
            continue;
        }
        let bold = cell.modifier.contains(Modifier::BOLD);
        // Don't repeat color attributes on padding, or resend a background
        // for each adjacent span of a different foreground color.
        let fg = if !colors || cell.symbol() == " " {
            prev.0
        } else {
            cell.fg
        };
        let bg = if colors || cell.bg == SELECT {
            cell.bg
        } else {
            Color::Reset
        };
        if prev != (fg, bg, bold) {
            out.push_str(if bold { "\x1b[1" } else { "\x1b[22" });
            if fg != prev.0 {
                color(out, 38, fg, rgb);
            }
            if bg != prev.1 {
                if colors {
                    color(out, 48, bg, rgb);
                } else {
                    out.push_str(if bg == SELECT { ";7" } else { ";27" });
                }
            }
            out.push('m');
            prev = (fg, bg, bold);
        }
        out.push_str(cell.symbol());
        next = x + cell.symbol().width().max(1);
    }
}

#[test]
fn wide_cells_dont_shift_the_right_edge() {
    use ratatui::{layout::Rect, style::Style};
    let mut buf = Buffer::empty(Rect::new(0, 0, 7, 1));
    buf.set_string(0, 0, "台A测试", Style::default());
    assert!(encode(&buf).contains("台A测试\x1b[0m"));
}

#[test]
fn narrow_footer_prioritizes_the_action_and_exit() {
    for width in [28, 42, 80, 120] {
        let area = Rect::new(0, 0, width, 1);
        let mut buf = Buffer::empty(area);
        shortcut_bar(
            area,
            &mut buf,
            &[("M", "Monitor"), ("Enter", "Info"), ("/", "Search")],
            &[("?", "Help"), ("Q", "Detach")],
        );
        let row: String = buf.content.iter().map(|c| c.symbol()).collect();
        assert!(row.starts_with(" M Monitor ") && row.ends_with(" Q Detach "));
        if width >= 42 {
            assert!(row.ends_with(" ? Help  Q Detach "));
        }
    }
}

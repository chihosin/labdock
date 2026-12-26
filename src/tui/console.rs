//! The device owns a virtual terminal, never the rows used for host controls.
use super::{Input, Key, Terminal, field, paint::*};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style, Stylize},
    text::{Line, Span},
    widgets::Widget,
};
use serde_json::Value;
use std::{
    env,
    fmt::Write as _,
    io::{self, Write},
    num::NonZeroU16,
    time::{Duration, Instant},
};
use vt100::Parser;

pub(crate) struct ConsoleView {
    device: String,
    live: Parser,
    observer_keys: Input,
    history: Option<(Parser, String)>,
    notice: Option<(String, Instant)>,
    previous: Option<Buffer>,
    dirty: bool,
    size: Rect,
    rgb: bool,
    colors: bool,
}

fn viewport(size: Rect) -> (NonZeroU16, NonZeroU16) {
    (
        NonZeroU16::new(size.height.saturating_sub(3)).unwrap_or(NonZeroU16::MIN),
        NonZeroU16::new(size.width).unwrap_or(NonZeroU16::MIN),
    )
}

fn dimensions() -> Rect {
    let (rows, cols) = Terminal::size();
    Rect::new(0, 0, cols.min(512) as u16, rows.min(256) as u16)
}

fn ink(color: vt100::Color, default: Color) -> Color {
    match color {
        vt100::Color::Default => default,
        vt100::Color::Idx(n @ 0..=15) => [
            BG, RED, GREEN, YELLOW, BLUE, LILAC, MINT, TEXT, MUTED, RED, GREEN, YELLOW, BLUE,
            LILAC, MINT, TEXT,
        ][n as usize],
        vt100::Color::Idx(n) => Color::Indexed(n),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn feed(parser: &mut Parser, data: &[u8]) {
    // Match the host TTY's newline translation for LF-only firmware.
    for part in data.split_inclusive(|b| *b == b'\n') {
        if let Some(line) = part.strip_suffix(b"\n") {
            parser.process(line);
            parser.process(b"\r\n");
        } else {
            parser.process(part);
        }
    }
}

impl ConsoleView {
    fn label(row: &Value) -> String {
        let name = ["alias", "name", "id"]
            .map(|k| field(row, k))
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        format!("{}  ·  {}", name, field(row, "path"))
    }
    pub fn enter(row: &Value) -> io::Result<Self> {
        let size = dimensions();
        let (rows, cols) = viewport(size);
        let device = Self::label(row);
        let view = Self {
            device,
            observer_keys: Input::default(),
            live: Parser::new(rows, cols, 0),
            history: None,
            notice: None,
            previous: None,
            dirty: true,
            size,
            rgb: matches!(env::var("COLORTERM").as_deref(), Ok("truecolor" | "24bit")),
            colors: env::var_os("NO_COLOR").is_none_or(|s| s.is_empty()),
        };
        io::stdout()
            .lock()
            .write_all(b"\x1b[?1049h\x1b[?25l\x1b[?7l\x1b[2J")?;
        Ok(view)
    }

    // Decode complete keys only while observing. An arrow or Home sequence
    // can end in a printable letter. Never decode an interactive shell byte.
    pub fn observer_key(&mut self, byte: u8) -> Option<u8> {
        self.observer_keys.feed(&[byte]);
        while let Some(key) = self.observer_keys.next() {
            if let Key::Text(c) = key
                && c.is_ascii()
            {
                return Some(c as u8);
            }
        }
        None
    }
    pub fn clear_keys(&mut self) {
        self.observer_keys = Input::default();
    }
    pub fn disconnect(&mut self) {
        self.clear_keys();
        self.history = None;
        self.notice = None;
        self.dirty = true;
    }
    pub fn reconnected(&mut self, row: &Value, uncertain: bool) {
        self.device = Self::label(row);
        let (rows, cols) = viewport(self.size);
        self.live = Parser::new(rows, cols, 0);
        self.note(
            if uncertain {
                "Reconnected · reset delivery unknown"
            } else {
                "Reconnected · output gap"
            }
            .into(),
        );
    }

    pub fn data(&mut self, data: &[u8]) {
        feed(&mut self.live, data);
        self.dirty |= self.history.is_none();
    }
    pub fn history(&mut self, data: &[u8], truncated: bool) {
        let (rows, cols) = viewport(self.size);
        let mut parser = Parser::new(rows, cols, 1024);
        feed(&mut parser, data);
        let label = format!(
            "[History · {} B{}]",
            data.len(),
            if truncated { " · truncated" } else { "" }
        );
        self.history = Some((parser, label));
        self.dirty = true;
    }
    pub fn history_key(&mut self, key: u8) -> bool {
        let Some((parser, _)) = &mut self.history else {
            return false;
        };
        self.dirty = true;
        let screen = parser.screen_mut();
        let offset = screen.scrollback();
        let step = usize::from(screen.size().0.get()).saturating_sub(1).max(1);
        match key.to_ascii_lowercase() {
            b'k' => screen.set_scrollback(offset + step),
            b'j' => screen.set_scrollback(offset.saturating_sub(step)),
            b'q' | b' ' | 20 => self.history = None,
            _ => {}
        }
        key != 20
    }
    pub fn note(&mut self, text: String) {
        self.notice = Some((text, Instant::now() + Duration::from_secs(4)));
        self.dirty = true;
    }
    pub fn changed(&mut self) {
        self.dirty = true;
    }

    pub fn render(&mut self, state: &Value, prefix: bool) -> io::Result<()> {
        let size = dimensions();
        if size != self.size {
            self.size = size;
            let (rows, cols) = viewport(size);
            self.live.set_size(rows, cols);
            if let Some((parser, _)) = &mut self.history {
                parser.set_size(rows, cols);
            }
            self.previous = None;
            self.dirty = true;
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|(_, end)| Instant::now() >= *end)
        {
            self.notice = None;
            self.dirty = true;
        }
        if !self.dirty {
            return Ok(());
        }
        let screen = self
            .history
            .as_ref()
            .map(|(p, _)| p)
            .unwrap_or(&self.live)
            .screen();
        let mut buf = Buffer::empty(size);
        buf.set_style(size, Style::new().fg(TEXT).bg(BG));
        for y in 0..size.height.saturating_sub(3) {
            for x in 0..size.width {
                let Some(c) = screen.cell(y, x) else { continue };
                if c.is_wide_continuation() {
                    continue;
                }
                let mut fg = ink(c.fgcolor(), if c.dim() { MUTED } else { TEXT });
                let mut bg = ink(c.bgcolor(), BG);
                if c.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                let dest = &mut buf[(x, y + 1)];
                if c.has_contents() {
                    dest.set_symbol(c.contents());
                }
                dest.set_fg(fg).set_bg(bg);
                if c.bold() {
                    dest.set_style(Style::new().bold());
                }
            }
        }
        let title = self
            .history
            .as_ref()
            .map(|(_, s)| s.as_str())
            .or_else(|| self.notice.as_ref().map(|(s, _)| s.as_str()));
        bars(
            &mut buf,
            state,
            &self.device,
            title,
            prefix,
            self.history.is_some(),
        );
        let mut out = String::from("\x1b[?25l");
        if self.previous.is_none() {
            out.push_str("\x1b[2J");
        }
        let w = usize::from(size.width);
        for (y, row) in buf.content.chunks(w).enumerate() {
            if self
                .previous
                .as_ref()
                .is_some_and(|old| &old.content[y * w..(y + 1) * w] == row)
            {
                continue;
            }
            write!(out, "\x1b[{};1H\x1b[0m", y + 1).unwrap();
            encode_row(&mut out, row, self.rgb, self.colors);
        }
        out.push_str("\x1b[0m");
        if state["can_write"] == true
            && self.history.is_none()
            && !screen.hide_cursor()
            && size.height > 3
        {
            let (y, x) = screen.cursor_position();
            write!(
                out,
                "\x1b[{};{}H\x1b[?25h",
                2 + y.min(size.height - 4),
                1 + x.min(size.width - 1)
            )
            .unwrap();
        }
        let mut stdout = io::stdout().lock();
        stdout.write_all(out.as_bytes())?;
        stdout.flush()?;
        self.previous = Some(buf);
        self.dirty = false;
        Ok(())
    }
}

impl Drop for ConsoleView {
    fn drop(&mut self) {
        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(b"\x1b[0m\x1b[?7h\x1b[?25h\x1b[?1049l");
        let _ = stdout.flush();
    }
}

fn bars(
    buf: &mut Buffer,
    state: &Value,
    device: &str,
    title: Option<&str>,
    prefix: bool,
    history: bool,
) {
    let Rect {
        width: w,
        height: h,
        ..
    } = buf.area;
    let writer = state["can_write"] == true;
    let waiting = state["requested"] == true;
    let request = writer && state["request_id"].is_string();
    let owner = if state["writer"].is_string() {
        field(state, "writer")
    } else {
        "free".into()
    };
    let (mode, accent, key) = if writer {
        ("Interactive", GREEN, "Release")
    } else if waiting {
        ("Requesting", YELLOW, "Cancel")
    } else {
        (
            "Watching",
            BLUE,
            if state["writer"].is_string() {
                "Request"
            } else {
                "Take input"
            },
        )
    };
    let row = |y| Rect::new(0, y, w, 1);
    if h >= 3 {
        buf.set_style(row(0), Style::new().bg(SURFACE));
        let settings = &state["settings"];
        let mut left = vec![Span::styled(" LabDock ", Style::new().fg(MINT).bold())];
        if let Some(text) = title {
            left.push(Span::styled(
                format!(" {text}"),
                Style::new().fg(YELLOW).bold(),
            ));
        } else {
            left.push(Span::styled(format!(" {device}"), Style::new().fg(TEXT)));
        }
        let right = if w >= 62 {
            format!(
                " {}  {}{}{} ",
                settings["baudrate"].as_u64().unwrap_or(115200),
                settings["bytesize"].as_u64().unwrap_or(8),
                settings["parity"].as_str().unwrap_or("N"),
                settings["stopbits"].as_f64().unwrap_or(1.0)
            )
        } else {
            String::new()
        };
        let split = w.saturating_sub(right.len() as u16);
        Line::from(left).render(Rect::new(0, 0, split, 1), buf);
        if !right.is_empty() {
            buf.set_string(split, 0, right, Style::new().fg(MUTED));
        }
    }
    let status = row(h.saturating_sub(2));
    buf.set_style(status, Style::new().bg(SURFACE));
    if state["reconnecting"] == true {
        let label = if state["join_only"] == true {
            "Waiting for console"
        } else {
            "Reconnecting"
        };
        let warning = if state["uncertain"] == true {
            "Reset delivery unknown"
        } else {
            "Output gap"
        };
        Line::from(vec![
            format!(" ● {label}  {}s ", state["remaining"])
                .fg(YELLOW)
                .bold(),
            format!(" {warning}").fg(MUTED),
        ])
        .render(status, buf);
        if h >= 2 {
            Line::from(vec![
                " Ctrl+] ".fg(YELLOW).bold(),
                "Detach  ·  Input disabled".fg(TEXT),
            ])
            .render(row(h - 1), buf);
        }
        return;
    }
    let mut spans = vec![
        format!(" ● {mode} ").fg(accent).bold(),
        " Writer ".fg(MUTED),
        owner.fg(TEXT).bold(),
    ];
    if request {
        spans.push(format!("  ← {} requests input", field(state, "requester")).fg(YELLOW));
    } else if w >= 48 {
        spans.extend([
            "   Observers ".fg(MUTED),
            state["observers"].to_string().fg(LILAC).bold(),
        ]);
    }
    Line::from(spans).render(status, buf);
    if h < 2 {
        return;
    }
    let mut hints = Vec::new();
    let back = if history {
        hints.extend([("K/J", "Page up/down"), ("Space", "Live")]);
        "Ctrl+]"
    } else if prefix {
        if request {
            hints.push(("Y/N", "Accept/Deny"));
        }
        hints.extend([("W", key), ("H", "History")]);
        if writer {
            hints.extend([
                ("R", "Reset"),
                ("P", "Bootloader"),
                ("D/d", "DTR"),
                ("S/s", "RTS"),
            ]);
        }
        "Ctrl+]"
    } else if writer {
        if request {
            hints.push(("Ctrl+T Y/N", "Accept/Deny"));
        }
        hints.extend([
            ("Ctrl+T W", "Release"),
            ("Ctrl+T H", "History"),
            ("Ctrl+T", "Controls"),
            ("Ctrl+C", "Interrupt"),
        ]);
        "Ctrl+]"
    } else {
        hints.extend([("W", key), ("H", "History")]);
        "Q"
    };
    shortcut_bar(row(h - 1), buf, &hints, &[(back, "Back")]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lines(buf: &Buffer) -> Vec<String> {
        buf.content
            .chunks(buf.area.width as usize)
            .map(|row| row.iter().map(|c| c.symbol()).collect())
            .collect()
    }

    #[test]
    fn fixed_rows_follow_ownership_and_width() {
        for width in [1, 24, 48, 80, 132] {
            let mut buf = Buffer::empty(Rect::new(0, 0, width, 10));
            let mut state = json!({"writer":"MacBook","can_write":false,"observers":1});
            bars(&mut buf, &state, "S3", None, false, false);
            let rows = lines(&buf);
            if width >= 48 {
                assert!(rows[8].contains("Watching") && rows[8].contains("MacBook"));
                assert!(rows[9].contains("W Request") && rows[9].contains("Q Back"));
            }
            state["can_write"] = json!(true);
            state["requester"] = json!("Desk");
            state["request_id"] = json!("opaque");
            buf.reset();
            bars(&mut buf, &state, "S3", None, false, false);
            let rows = lines(&buf);
            if width >= 80 {
                assert!(rows[8].contains("Interactive") && rows[8].contains("Desk"));
                assert!(rows[9].contains("Ctrl+T Y/N"));
            }
        }
    }

    #[test]
    fn device_clears_and_cursor_motion_stay_in_viewport() {
        let (rows, cols) = viewport(Rect::new(0, 0, 60, 9));
        let mut term = Parser::new(rows, cols, 0);
        feed(&mut term, &b"log\r\n".repeat(200));
        feed(&mut term, b"\x1b[2J\x1b[H\x1b[1;3");
        feed(&mut term, b"2ms3:~$ \x1b[mlab statxs\x1b[2Du");
        assert_eq!(term.screen().contents(), "s3:~$ lab status");
        assert_eq!(
            ink(term.screen().cell(0, 0).unwrap().fgcolor(), TEXT),
            GREEN
        );
        feed(&mut term, b"\x1b[999;1Hlast\x1b]52;c;QUJD\x07");
        assert_eq!(term.screen().cursor_position(), (5, 4));
        assert!(term.screen().contents().ends_with("last"));
    }
}

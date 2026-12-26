//! Shared macOS and Linux workspace. Only the terminal writer sees escape sequences.
mod overlays;
use super::{
    Mode, Panel, Prompt, board_label, field, group,
    paint::{self, *},
};
use ratatui::{
    buffer::Buffer,
    layout::{
        Constraint::{Fill, Length, Percentage},
        Layout, Rect,
    },
    style::{Color, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, BorderType, Cell, List, Padding, Paragraph, Row, Table, Widget},
};
use serde_json::Value;
use std::{collections::BTreeSet, io};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

fn clip(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.into();
    }
    if w == 0 {
        return String::new();
    }
    let mut used = 1;
    let mut text: String = s
        .chars()
        .take_while(|c| {
            used += c.width().unwrap_or(0);
            used <= w
        })
        .collect();
    text.push('…');
    text
}
fn bytes(n: f64) -> String {
    let mut n = n;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB"] {
        if n < 1024.0 || unit == "TiB" {
            return if unit == "B" || n >= 100.0 {
                format!("{n:.0} {unit}")
            } else {
                format!("{n:.1} {unit}")
            };
        }
        n /= 1024.;
    }
    unreachable!()
}
fn traffic(row: &Value, key: &str) -> f64 {
    row["traffic"][key].as_f64().unwrap_or_default().max(0.)
}
pub(super) fn rates(rows: &[Value]) -> [f64; 2] {
    ["rx_bps", "tx_bps"].map(|k| rows.iter().map(|r| traffic(r, k)).sum())
}
fn status(r: &Value) -> String {
    if r["published"] == false {
        return "paused".into();
    }
    if r["operation"] == "serial" {
        return "in use".into();
    }
    if r["operation"].is_string() {
        return field(r, "operation");
    }
    if r["pending"] == true {
        return "pending".into();
    }
    if r["discovery_state"] == "unknown" {
        return "unknown".into();
    }
    field(r, "state")
}
fn kind(r: &Value) -> &'static str {
    if r["kind"] == "probe" {
        if field(r, "id").starts_with("jtag-") {
            "JTAG"
        } else {
            "Probe"
        }
    } else {
        "Serial"
    }
}

fn usb_name(row: &Value) -> String {
    let alias = field(row, "alias");
    if !alias.is_empty() {
        return alias;
    }
    let mut name = field(row, "name");
    if name.is_empty() || field(row, "path").starts_with("fixture:") {
        return super::title(row);
    }
    // Generic USB discovery appends the model for the full inspector.
    if let Some(model) = row["usb_model"].as_str()
        && let Some(product) = name.strip_suffix(&format!(" ({model})"))
        && !product.is_empty()
    {
        name.truncate(product.len());
    }
    name
}

fn device_type(row: &Value) -> &'static str {
    match (row["kind"].as_str(), row["usb_functions"][1].as_str()) {
        (Some("serial"), Some("CMSIS-DAP")) => "CDC+DAP",
        (Some("serial"), Some("JTAG")) => "CDC+JTAG",
        _ => kind(row),
    }
}

// Keep the distinguishing suffix in the manual publication picker.
fn picker_name(row: &Value, width: usize) -> String {
    let alias = field(row, "alias");
    if !alias.is_empty() {
        return alias;
    }
    let id = field(row, "id");
    let name = field(row, "name");
    if !name.is_empty()
        && width >= 11
        && let Some(suffix) = id.strip_prefix("serial-")
        && suffix.len() == 20
        && suffix.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return format!("{} · {}", clip(&name, width - 7), &suffix[16..]);
    }
    id
}

fn functions(r: &Value) -> String {
    r["usb_functions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(super::clean)
        .collect::<Vec<_>>()
        .join(" + ")
}

fn usb_tree(r: &Value) -> String {
    let route = field(r, "usb_path");
    match route.split_once('-') {
        Some((bus, path)) => {
            let mut ports = path.split('.').peekable();
            let mut text = format!("Bus {bus}");
            while let Some(port) = ports.next() {
                text.push_str(if ports.peek().is_some() {
                    " › Hub "
                } else {
                    " › Port "
                });
                text.push_str(port);
            }
            text
        }
        None => String::new(),
    }
}

fn task_symbol(state: &str) -> &'static str {
    match state {
        "succeeded" => "✓",
        "failed" => "×",
        "running" => "▶",
        "uploading" => "↑",
        "interrupted" => "!",
        "cancelled" => "–",
        _ => "?",
    }
}

fn ink(state: &str) -> Color {
    match state {
        "online" | "succeeded" | "Listening" | "Attached" => GREEN,
        "offline" | "failed" | "error" | "STALE" | "removed" => RED,
        "running" | "uploading" | "in use" | "serial" => MINT,
        "paused" | "cancelled" | "unknown" => MUTED,
        _ => YELLOW,
    }
}

fn frame(name: &str, active: bool) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(if active { GREEN } else { EDGE })
        .title_top(
            format!(" {name} ")
                .fg(if active { GREEN } else { TEXT })
                .bold(),
        )
        .padding(Padding::horizontal(1))
}

fn offset(pos: usize, len: usize, count: usize) -> usize {
    pos.saturating_sub(count / 2).min(len.saturating_sub(count))
}

fn focus(active: bool) -> Style {
    if active {
        Style::new().bg(SELECT).bold()
    } else {
        Style::new().bg(SURFACE)
    }
}

impl Panel {
    pub(super) fn draw(&mut self) -> io::Result<()> {
        let size = super::Terminal::size();
        if self.rendered == Some(size) {
            return Ok(());
        }
        // Leave one cell for terminals that immediately wrap at the right edge.
        let area = Rect::new(
            0,
            0,
            size.1.saturating_sub(1).clamp(1, 512) as u16,
            size.0.clamp(1, 256) as u16,
        );
        let mut buf = Buffer::empty(area);
        buf.set_style(area, Style::new().fg(TEXT).bg(BG));
        self.render(area, &mut buf);
        let next = paint::encode(&buf);
        if self.previous != next {
            if !self.term.as_ref().unwrap().send(next.clone())? {
                return Ok(());
            }
            self.previous = next;
        }
        self.rendered = Some(size);
        Ok(())
    }

    fn render(&mut self, area: Rect, buf: &mut Buffer) {
        if area.width < 28 || area.height < 6 {
            Paragraph::new("Resize terminal · Q quit")
                .fg(YELLOW)
                .render(area, buf);
            return;
        }
        let select = self.mode == Mode::Select;
        let wide = area.width >= 75 && area.height >= if select { 14 } else { 19 };
        let head = if area.height >= 12 { 2 } else { 1 };
        let foot = if area.height >= 11 { 2 } else { 1 };
        let [header, body, footer] =
            Layout::vertical([Length(head), Fill(1), Length(foot)]).areas(area);
        self.header(header, wide, buf);
        if self.client_page {
            self.draw_clients(body, buf);
            self.footer(footer, buf);
            return;
        }
        if wide {
            let width = if select {
                body.width / 2
            } else {
                (body.width * 38 / 100).clamp(31, 60)
            };
            let [left, right] = Layout::horizontal([Length(width), Fill(1)]).areas(body);
            if select {
                self.devices(left, buf);
                let [top, bottom] =
                    Layout::vertical([Length(8.min(right.height.saturating_sub(4))), Fill(1)])
                        .areas(right);
                self.inspector(top, buf);
                self.publication(bottom, buf);
            } else {
                let traffic = if left.height < 19 {
                    4
                } else {
                    (left.height / 3).clamp(6, 20)
                };
                let [list, charts] = Layout::vertical([Fill(1), Length(traffic)]).areas(left);
                self.devices(list, buf);
                self.traffic(charts, buf);
                let height = if right.height >= 21
                    && self.device().is_some_and(|r| r["usb_path"].is_string())
                {
                    9
                } else if right.height >= 19 {
                    8
                } else {
                    6
                };
                let [details, tasks, events] = Layout::vertical([
                    Length(height),
                    Fill(if self.tab == 1 { 2 } else { 1 }),
                    Fill(if self.tab == 2 { 2 } else { 1 }),
                ])
                .areas(right);
                self.inspector(details, buf);
                self.jobs(tasks, buf);
                self.events(events, buf);
            }
        } else {
            match self.tab {
                1 => self.jobs(body, buf),
                2 => self.events(body, buf),
                _ if body.height >= 9 => {
                    let [list, details] =
                        Layout::vertical([Fill(1), Length(if body.height >= 14 { 7 } else { 5 })])
                            .areas(body);
                    self.devices(list, buf);
                    self.inspector(details, buf);
                }
                _ => self.devices(body, buf),
            }
        }
        self.footer(footer, buf);
        if self.help || self.inspect.is_some() {
            self.dialog(body, buf);
        } else if matches!(self.prompt, Some(Prompt::Labels { .. })) {
            self.editor(body, buf);
        }
    }

    fn header(&self, area: Rect, wide: bool, buf: &mut Buffer) {
        let local = self
            .endpoint
            .parse::<std::net::SocketAddr>()
            .is_ok_and(|a| a.ip().is_loopback());
        let (role, scope) = match self.mode {
            Mode::Viewer if self.managed() => ("Dashboard", "MANAGE"),
            Mode::Viewer => ("Viewer", "READ ONLY"),
            mode => (
                if mode == Mode::Select {
                    "Publish"
                } else {
                    "Host"
                },
                if local { "LOCAL ONLY" } else { "TAILSCALE" },
            ),
        };
        let state = if self.stale {
            "STALE"
        } else if self.draining {
            "draining"
        } else {
            match self.mode {
                Mode::Select => "Select interfaces",
                Mode::Viewer
                    if self.instance.is_empty()
                        && self.rows.is_empty()
                        && self.tasks.is_empty() =>
                {
                    "Connecting"
                }
                Mode::Viewer => "Attached",
                Mode::Owner if self.automatic => "Listening · Auto",
                Mode::Owner => "Listening",
            }
        };
        let top = area.rows().next().unwrap();
        buf.set_style(top, Style::new().bg(SURFACE));
        let mut lhs = vec![];
        if area.width >= 75 {
            lhs.extend([" LabDock ".fg(BLUE).bold(), " / ".fg(EDGE)]);
        }
        lhs.extend([
            format!(" {role}  ").fg(TEXT).bold(),
            format!("● {state}").fg(ink(state)),
        ]);
        let mut rhs = vec![
            format!(" {scope} ")
                .fg(if local || self.mode == Mode::Viewer {
                    MUTED
                } else {
                    MINT
                })
                .bold(),
        ];
        if !self.network.is_empty() {
            rhs.insert(0, format!("{}  ", self.network).fg(MINT));
        }
        if Line::from(lhs.clone()).width()
            + Line::from(rhs.clone()).width()
            + self.endpoint.len()
            + 4
            <= usize::from(area.width)
        {
            rhs.insert(0, format!("{}  ", self.endpoint).fg(BLUE));
        }
        let right = Line::from(rhs);
        let [a, b] = Layout::horizontal([Fill(1), Length(right.width() as u16)]).areas(top);
        Line::from(lhs).render(a, buf);
        right.render(b, buf);
        if area.height == 1 {
            return;
        }
        let next = area.rows().nth(1).unwrap();
        if self.mode == Mode::Select {
            Line::from(vec![
                format!(" {} selected", self.selected.len())
                    .fg(GREEN)
                    .bold(),
                format!("  ·  {} shown", self.visible().len()).fg(MUTED),
                "  ·  Only selected interfaces will be published".fg(MUTED),
            ])
            .render(next, buf);
        } else if !wide {
            let tabs = ["1 Devices", "2 Tasks", "3 Log"]
                .into_iter()
                .enumerate()
                .map(|(i, name)| {
                    if self.tab == i {
                        format!(" {name} ").fg(GREEN).bold()
                    } else {
                        format!(" {name} ").fg(MUTED)
                    }
                })
                .collect::<Vec<_>>();
            Line::from(tabs).render(next, buf);
        } else {
            let count = |include: fn(&Value) -> bool| {
                self.rows
                    .iter()
                    .filter(|r| include(r))
                    .map(group)
                    .collect::<BTreeSet<_>>()
                    .len()
            };
            let groups = count(|_| true);
            let published = count(|r| r["published"] != false);
            let online = count(|r| r["state"] == "online");
            let busy = count(|r| r["operation"].is_string());
            let active = self
                .tasks
                .iter()
                .filter(|t| matches!(t["state"].as_str(), Some("running" | "uploading")))
                .count();
            let mut stats = vec![];
            if let Some(rows) = &self.clients {
                let n = rows.iter().filter(|r| r["code"].is_string()).count();
                if n > 0 {
                    stats.push(format!(" 4 Clients · {n} pending   ").fg(YELLOW).bold());
                }
            }
            for (value, name, color) in [
                (groups, if groups == 1 { "device" } else { "devices" }, TEXT),
                (published, "published", BLUE),
                (online, "online", GREEN),
                (busy, "in use", MINT),
                (active, "active tasks", YELLOW),
            ] {
                stats.extend([
                    format!(" {value} ").fg(color).bold(),
                    format!("{name}   ").fg(MUTED),
                ]);
            }
            Line::from(stats).render(next, buf);
        }
    }

    fn draw_clients(&self, area: Rect, buf: &mut Buffer) {
        let rows = self.clients.as_deref().unwrap_or_default();
        let block = frame("4 Clients", true).title_top(
            Line::from(format!(
                " {} pending · {} paired ",
                rows.iter().filter(|r| r["code"].is_string()).count(),
                rows.iter().filter(|r| !r["code"].is_string()).count()
            ))
            .right_aligned()
            .fg(MUTED),
        );
        let inner = block.inner(area);
        block.render(area, buf);
        if rows.is_empty() {
            Paragraph::new("No clients · run labdock pair on the new workstation")
                .fg(MUTED)
                .render(inner, buf);
            return;
        }
        let n = usize::from(inner.height.saturating_sub(2)).max(1);
        let start = offset(self.client_pos, rows.len(), n);
        let wide = inner.width >= 74;
        let mut lines = vec![];
        for (i, r) in rows.iter().enumerate().skip(start).take(n) {
            let selected = i == self.client_pos;
            let code = field(r, "code");
            let state = if !code.is_empty() {
                format!("{} {:>3}s", code, r["seconds"].as_u64().unwrap_or_default())
            } else {
                "Paired".to_string()
            };
            let mut spans = vec![
                if selected {
                    "› ".fg(GREEN)
                } else {
                    "  ".into()
                },
                format!("{state:<16}")
                    .fg(if code.is_empty() { MINT } else { YELLOW })
                    .bold(),
            ];
            if wide {
                spans.push(format!("{:<18}", field(r, "ip")).fg(MUTED));
            }
            if r["id"] == self.client_id {
                spans.push("You · ".fg(BLUE));
            }
            spans.push(field(r, "name").fg(TEXT));
            let line = Line::from(spans);
            lines.push(if selected { line.bg(SURFACE) } else { line });
        }
        if let Some(row) = rows.get(self.client_pos) {
            lines.push(
                Line::from(format!("  {}   {}", field(row, "ip"), field(row, "id"))).fg(MUTED),
            );
        }
        Paragraph::new(lines).render(inner, buf)
    }
    fn devices(&mut self, area: Rect, buf: &mut Buffer) {
        let select = self.mode == Mode::Select;
        let active = self.tab == 0;
        let mut block = frame(
            if select {
                "Publish devices"
            } else {
                "1 Devices"
            },
            active,
        );
        let inner = block.inner(area);
        self.page[0] = inner.height.into();
        let rows = self.visible();
        let mut groups = std::collections::BTreeMap::new();
        for r in &self.rows {
            *groups.entry(group(r)).or_insert(0usize) += 1;
        }
        let pos = self.cursor[0];
        if !self.filter.is_empty() {
            block = block.title_bottom(
                format!(
                    " /{} ",
                    clip(&self.filter, usize::from(inner.width.saturating_sub(12)))
                )
                .fg(YELLOW),
            );
        }
        block = block.title_bottom(
            Line::from(format!(" {} / {} ", (pos + 1).min(rows.len()), rows.len()))
                .right_aligned()
                .fg(MUTED),
        );
        block.render(area, buf);
        if rows.is_empty() {
            let lines = if self.filter.is_empty() {
                vec![
                    "No devices".fg(TEXT).bold(),
                    if self.automatic {
                        "Plug in a USB serial device"
                    } else {
                        "Connect supported hardware"
                    }
                    .fg(MUTED),
                    "R  Refresh".fg(BLUE),
                ]
            } else {
                vec![
                    "No matching devices".fg(TEXT),
                    "Esc  Clear filter".fg(MUTED),
                ]
            };
            Paragraph::new(lines.into_iter().map(Line::from).collect::<Vec<_>>())
                .render(inner, buf);
            return;
        }
        let count = usize::from(inner.height);
        let start = offset(pos, rows.len(), count);
        let name_width = if select {
            0
        } else {
            rows.iter()
                .map(|r| usb_name(r).width())
                .max()
                .unwrap_or_default()
                .min(usize::from(inner.width.saturating_sub(14)))
        };
        let list = rows
            .iter()
            .enumerate()
            .skip(start)
            .take(count)
            .map(|(i, r)| {
                let key = group(r);
                let n = groups[&key];
                let state = if self.folded.contains(&key)
                    && n > 1
                    && self.rows.iter().any(|member| {
                        member["kind"] == "probe"
                            && member["operation"].is_string()
                            && group(member) == key
                    }) {
                    "in use".to_owned()
                } else {
                    status(r)
                };
                let selected = i == pos;
                let mut spans = vec![if selected {
                    "› ".fg(GREEN)
                } else {
                    "  ".into()
                }];
                let label = device_type(r);
                let color = if r["kind"] == "probe" { LILAC } else { BLUE };
                if select {
                    spans.push(if self.selected.contains(&field(r, "id")) {
                        "[x] ".fg(GREEN)
                    } else {
                        "[ ] ".fg(MUTED)
                    });
                    let route = field(r, "usb_path");
                    if !route.is_empty() && usize::from(inner.width) >= route.width() + 24 {
                        spans.push(format!("{route:<7}  ").fg(MUTED));
                    }
                    if inner.width >= 26 {
                        let width = if r["usb_functions"].is_array() { 8 } else { 6 };
                        spans.push(format!("{label:<width$} ").fg(color));
                    }
                    let used = spans.iter().map(Span::width).sum::<usize>();
                    let remaining = usize::from(inner.width).saturating_sub(used);
                    let state_tag =
                        state != "online" && !state.is_empty() && remaining >= state.width() + 12;
                    let w = if state_tag {
                        remaining - state.width() - 1
                    } else {
                        remaining
                    };
                    let name = clip(&picker_name(r, w), w);
                    let padding = remaining.saturating_sub(name.width() + state.width());
                    spans.push(name.fg(if !selected && state == "offline" {
                        MUTED
                    } else {
                        TEXT
                    }));
                    if state_tag {
                        spans.push(format!("{}{state}", " ".repeat(padding)).fg(ink(&state)));
                    }
                } else {
                    spans.push(
                        match state.as_str() {
                            "online" => "● ",
                            "offline" => "○ ",
                            "paused" => "Ⅱ ",
                            "in use" => "◆ ",
                            _ => "! ",
                        }
                        .fg(ink(&state)),
                    );
                    let name = clip(&usb_name(r), name_width);
                    let padding = name_width.saturating_sub(name.width()) + 2;
                    spans.push(name.fg(if !selected && state == "offline" {
                        MUTED
                    } else {
                        TEXT
                    }));
                    spans.push(" ".repeat(padding).into());
                    spans.push(label.fg(color));
                }
                let line = Line::from(spans);
                if selected {
                    line.style(focus(active))
                } else {
                    line
                }
            });
        List::new(list).render(inner, buf);
    }

    fn inspector(&self, area: Rect, buf: &mut Buffer) {
        let mut block = frame("Selected interface", false);
        let inner = block.inner(area);
        let Some(r) = self.device() else {
            block.render(area, buf);
            Paragraph::new("Select an interface to inspect it")
                .fg(MUTED)
                .render(inner, buf);
            return;
        };
        let state = status(r);
        if area.width >= 38 {
            block = block.title_top(
                Line::from(format!(" {} · {state} ", kind(r)))
                    .fg(ink(&state))
                    .right_aligned(),
            );
        }
        let id = field(r, "id");
        let key = group(r);
        if r["alias_ambiguous"] == true {
            block = block.title_bottom(" Ambiguous alias ".fg(RED));
        } else if key != id {
            block = block.title_bottom(
                format!(
                    " USB · {} ",
                    clip(&key, inner.width.saturating_sub(7).into())
                )
                .fg(MUTED),
            );
        }
        block.render(area, buf);
        let muted = |k: &str| format!("{k:<12}").fg(MUTED);
        let alias = field(r, "alias");
        let board = board_label(r);
        let labels = [alias, board]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" / ");
        let name = field(r, "name");
        let has_labels = !labels.is_empty();
        let mut rows = vec![Line::from(vec![muted("Interface"), id.fg(BLUE).bold()])];
        let offline = r["state"] == "offline";
        let path = if offline {
            "Waiting for the same identity".to_string()
        } else {
            field(r, "path")
        };
        let owner = if r["controller"].is_string() {
            field(r, "controller")
        } else {
            "—".into()
        };
        rows.push(Line::from(vec![
            muted(if labels.is_empty() {
                "Device"
            } else {
                "Labels"
            }),
            if labels.is_empty() {
                name.clone().fg(TEXT)
            } else {
                labels.fg(YELLOW)
            },
        ]));
        rows.push(Line::from(vec![
            muted("Path"),
            path.fg(if offline { RED } else { TEXT }),
        ]));
        let tree = usb_tree(r);
        if !tree.is_empty() {
            let roles = functions(r);
            if inner.height >= 7 {
                let mut line = vec![muted("USB tree"), tree.fg(BLUE)];
                if !roles.is_empty() {
                    line.push(format!("   ·   {roles}").fg(LILAC));
                }
                rows.push(Line::from(line));
            } else if let Some(line) = rows.last_mut() {
                line.push_span(format!("   ·   USB {}", field(r, "usb_path")).fg(BLUE));
            }
        }
        if self.mode == Mode::Select {
            rows.push(Line::from(vec![
                muted("Publication"),
                if self.selected.contains(&field(r, "id")) {
                    "Selected".fg(GREEN)
                } else {
                    "Not selected".fg(MUTED)
                },
            ]));
        } else {
            if let Some(c) = r.get("console") {
                let name = if c["writer"].is_string() {
                    field(c, "writer")
                } else {
                    "free".into()
                };
                rows.push(Line::from(vec![
                    muted("Writer"),
                    name.fg(MINT),
                    format!(
                        "  ·  {} watching  ·  {} baud",
                        c["observers"], c["settings"]["baudrate"]
                    )
                    .fg(TEXT),
                ]));
            } else {
                rows.push(Line::from(vec![
                    muted("Controller"),
                    owner.fg(TEXT),
                    format!("  {}", field(r, "session_state")).fg(MINT),
                ]));
            }
            rows.push(Line::from(vec![
                muted("Traffic"),
                format!("RX {}  ", bytes(traffic(r, "rx_bytes"))).fg(MINT),
                format!("TX {}", bytes(traffic(r, "tx_bytes"))).fg(LILAC),
            ]));
        }
        if !name.is_empty() && rows.len() < usize::from(inner.height) && has_labels {
            rows.insert(2, Line::from(vec![muted("Device"), name.fg(TEXT)]));
        } else if rows.len() < usize::from(inner.height) && self.mode != Mode::Select {
            rows.push(Line::from(vec![
                muted("Rate"),
                format!("RX {}/s  ", bytes(traffic(r, "rx_bps"))).fg(MINT),
                format!("TX {}/s", bytes(traffic(r, "tx_bps"))).fg(LILAC),
            ]));
        }
        Paragraph::new(rows).render(inner, buf);
    }

    fn publication(&self, area: Rect, buf: &mut Buffer) {
        let block = frame("Selected for publication", false).title_bottom(
            Line::from(format!(" {} / 32 ", self.selected.len()))
                .right_aligned()
                .fg(if self.selected.len() > 32 { RED } else { MUTED }),
        );
        let inner = block.inner(area);
        block.render(area, buf);
        if self.selected.is_empty() {
            Paragraph::new(vec![
                "No interfaces selected".fg(MUTED).into(),
                "Space or Enter to select".fg(BLUE).into(),
            ])
            .render(inner, buf);
            return;
        }
        let max = usize::from(inner.height);
        let mut rows = self
            .rows
            .iter()
            .filter(|r| self.selected.contains(&field(r, "id")))
            .map(|r| {
                let state = status(r);
                Line::from(vec![
                    format!("{state:<9}").fg(ink(&state)),
                    field(r, "id").fg(TEXT),
                ])
            })
            .collect::<Vec<_>>();
        if max > 0 && rows.len() > max {
            rows[max - 1] = Line::from(format!("+ {} more", rows.len() + 1 - max)).fg(MUTED);
        }
        List::new(rows).render(inner, buf);
    }

    fn traffic(&self, area: Rect, buf: &mut Buffer) {
        let block = frame("Serial traffic", false);
        let inner = block.inner(area);
        block.render(area, buf);
        let current = self.rates.back().copied().unwrap_or_default();
        let halves: [Rect; 2] = Layout::vertical([Percentage(50), Percentage(50)]).areas(inner);
        for (index, (name, color, key)) in [("RX", MINT, "rx_bytes"), ("TX", LILAC, "tx_bytes")]
            .into_iter()
            .enumerate()
        {
            let total = bytes(self.rows.iter().map(|r| traffic(r, key)).sum());
            let peak = self.rates.iter().map(|r| r[index]).fold(0., f64::max);
            let mut lines = halves[index].rows();
            if let Some(line) = lines.next() {
                let mut parts = vec![
                    format!("{name}  {}/s", bytes(current[index]))
                        .fg(color)
                        .bold(),
                    format!("   Σ {total}").fg(TEXT),
                ];
                let peak = format!("   peak {}/s", bytes(peak));
                if parts.iter().map(Span::width).sum::<usize>() + peak.width()
                    <= usize::from(line.width)
                {
                    parts.push(peak.fg(MUTED));
                }
                Line::from(parts).render(line, buf);
            }
            let chart = Rect::new(
                halves[index].x,
                halves[index].y + 1,
                halves[index].width,
                halves[index].height.saturating_sub(1),
            );
            plot(
                buf,
                chart,
                self.rates.iter().rev().map(|v| v[index]),
                peak,
                color,
            );
        }
    }

    fn jobs(&mut self, area: Rect, buf: &mut Buffer) {
        let active = self.tab == 1;
        let follow = if self.follow {
            "following latest"
        } else {
            "pinned"
        };
        let mut block = frame("2 Tasks", active);
        if area.width > 31 {
            block = block.title_top(
                Line::from(format!(" {follow} "))
                    .right_aligned()
                    .fg(if self.follow { MUTED } else { YELLOW }),
            );
        }
        let inner = block.inner(area);
        block.render(area, buf);
        let header = inner.height >= 4 && !self.tasks.is_empty();
        let count = usize::from(inner.height) - usize::from(header);
        self.page[1] = count;
        if self.tasks.is_empty() {
            Paragraph::new(Line::from(vec![
                "No tasks".fg(MUTED),
                "  ·  Waiting for a client".fg(EDGE),
            ]))
            .render(inner, buf);
            return;
        }
        let pos = self.cursor[1];
        let start = offset(pos, self.tasks.len(), count);
        let extended = inner.width >= 63;
        let state_width = 5;
        let space = inner
            .width
            .saturating_sub(state_width + 3 + if extended { 7 } else { 0 });
        let if_width = space.saturating_sub(36).max(space.min(24) / 2).min(32);
        let id_width = (space - if_width).min(36);
        let columns = [
            Length(state_width),
            Length(if_width),
            Length(id_width),
            Fill(1),
        ];
        let rows = self
            .tasks
            .iter()
            .enumerate()
            .skip(start)
            .take(count)
            .map(|(i, t)| {
                let state = field(t, "state");
                let elapsed = match (t["created"].as_f64(), t["finished"].as_f64()) {
                    (Some(a), Some(b)) if (b - a) < 1.0 => {
                        format!("{:.0}ms", (b - a).max(0.) * 1000.)
                    }
                    (Some(a), Some(b)) => format!("{:.1}s", b - a),
                    _ => "—".into(),
                };
                let marker = match (i == pos && active, t["archived"] == true) {
                    (true, true) => "›↶",
                    (false, true) => " ↶",
                    (true, false) => "› ",
                    _ => "  ",
                };
                let row = Row::new([
                    Cell::from(format!("{marker} {}", task_symbol(&state))).fg(ink(&state)),
                    Cell::from(clip(&field(t, "interface"), usize::from(if_width))),
                    Cell::from(clip(&field(t, "id"), usize::from(id_width))).fg(BLUE),
                    Cell::from(if extended { elapsed } else { String::new() }).fg(MUTED),
                ]);
                if i == pos && (active || !self.follow) {
                    row.style(focus(active))
                } else {
                    row
                }
            });
        let mut table = Table::new(rows, columns);
        if header {
            table = table.header(
                Row::new([
                    "State",
                    "Interface",
                    "Task ID",
                    if extended { "Elapsed" } else { "" },
                ])
                .fg(MUTED),
            );
        }
        Widget::render(table, inner, buf);
    }

    fn events(&mut self, area: Rect, buf: &mut Buffer) {
        let active = self.tab == 2;
        let pos = self.cursor[2];
        let block = frame(
            if area.width >= 32 {
                "3 Log · UTC"
            } else {
                "3 Log"
            },
            active,
        )
        .title_top(
            Line::from(format!(
                " {} / {} ",
                (pos + 1).min(self.log.len()),
                self.log.len()
            ))
            .right_aligned()
            .fg(MUTED),
        );
        let inner = block.inner(area);
        let count = usize::from(inner.height);
        self.page[2] = count;
        block.render(area, buf);
        let start = offset(pos, self.log.len(), count);
        let list = self
            .log
            .iter()
            .enumerate()
            .skip(start)
            .take(count)
            .map(|(i, event)| {
                let at = event.at;
                let time = if inner.width >= 28 {
                    format!("{:02}:{:02}:{:02}  ", at.hour(), at.minute(), at.second())
                } else {
                    String::new()
                };
                let message = clip(
                    &event.message,
                    usize::from(inner.width).saturating_sub(2 + time.len()),
                );
                let (kind, rest) = message.split_once("  ").unwrap_or((&message, ""));
                let marker = if active && i == pos { "› " } else { "  " };
                let color = match kind {
                    "running" | "succeeded" | "failed" | "uploading" | "Listening" => ink(kind),
                    _ if kind.contains("unavailable") => RED,
                    _ => BLUE,
                };
                let line = Line::from(vec![
                    marker.fg(color),
                    time.fg(MUTED),
                    kind.to_owned().fg(color),
                    format!("  {rest}").fg(TEXT),
                ]);
                if active && i == pos {
                    line.style(focus(true))
                } else {
                    line
                }
            });
        List::new(list).render(inner, buf);
    }
}

// Braille packs two chronological samples and four vertical levels per cell.
// The newest sample sits at the right edge, with a dotted idle baseline.
fn plot(
    buf: &mut Buffer,
    area: Rect,
    mut newest: impl Iterator<Item = f64>,
    peak: f64,
    color: Color,
) {
    let scale = |v: f64| {
        if peak > 0. {
            (v / peak * f64::from(area.height) * 4.).ceil() as u16
        } else {
            0
        }
    };
    const LEFT: [u8; 5] = [0, 64, 68, 70, 71];
    const RIGHT: [u8; 5] = [0, 128, 160, 176, 184];
    for x in (area.left()..area.right()).rev() {
        let right = scale(newest.next().unwrap_or_default());
        let left = scale(newest.next().unwrap_or_default());
        for row in 0..area.height {
            let level = |height: u16| usize::from(height.saturating_sub(row * 4).min(4));
            let dots = LEFT[level(left)] | RIGHT[level(right)];
            let cell = &mut buf[(x, area.bottom() - 1 - row)];
            if dots != 0 {
                cell.set_char(char::from_u32(0x2800 + u32::from(dots)).unwrap())
                    .set_fg(color);
            } else if row == 0 {
                cell.set_char('·').set_fg(EDGE);
            }
        }
    }
}

#[test]
fn distinguish_similar_adapters() {
    let row =
        serde_json::json!({"id":"serial-0000000000000000abcd","name":"ESP USB Serial/JTAG CDC"});
    assert_eq!(usb_name(&row), "ESP USB Serial/JTAG CDC");
    let text = picker_name(&row, 16);
    assert_eq!(text.width(), 16);
    assert!(text.starts_with("ESP") && text.ends_with("abcd"));
}

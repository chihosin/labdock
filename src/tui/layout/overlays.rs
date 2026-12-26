use super::*;
use ratatui::widgets::Clear;

fn modal(body: Rect, buf: &mut Buffer, name: &str, width: u16, height: u16) -> Rect {
    let area = body.centered(
        Length(width.min(body.width)),
        Length(height.min(body.height)),
    );
    buf.set_style(body, Style::new().fg(EDGE).bg(BG).not_bold());
    // Clear the underlying glyph if the left edge intersects a wide character.
    if area.x > body.x {
        for y in area.top()..area.bottom() {
            let cell = &mut buf[(area.x - 1, y)];
            if cell.symbol().width() > 1 {
                cell.set_symbol(" ");
            }
        }
    }
    Clear.render(area, buf);
    let block = frame(name, true).style(Style::new().fg(TEXT).bg(SURFACE));
    let inner = block.inner(area);
    block.render(area, buf);
    inner
}

fn tail(input: &str, w: usize) -> String {
    let mut s = input;
    while s.width() > w && !s.is_empty() {
        s = &s[s.chars().next().unwrap().len_utf8()..];
    }
    format!("{s}▏")
}
fn wrap(text: &str, w: usize) -> Vec<String> {
    let mut lines = vec![];
    let mut width = 0;
    let mut line = String::new();
    for c in text.chars() {
        let size = c.width().unwrap_or(0);
        if width + size > w && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
            width = 0
        }
        line.push(c);
        width += size;
    }
    lines.push(line);
    lines
}

fn task_details(task: &Value) -> Vec<(&'static str, String)> {
    let text = |k| {
        let v = field(task, k);
        if v.is_empty() { "-".to_string() } else { v }
    };
    let timestamp = |k: &str| {
        task[k]
            .as_f64()
            .and_then(|v| {
                time::OffsetDateTime::from_unix_timestamp_nanos((v * 1e9).round() as i128).ok()
            })
            .map(|v| {
                format!(
                    "{} {:02}:{:02}:{:02}.{:03} UTC",
                    v.date(),
                    v.hour(),
                    v.minute(),
                    v.second(),
                    v.millisecond()
                )
            })
            .unwrap_or_else(|| "-".into())
    };
    let verify = if task["fixture_only"] == true && task["state"] == "succeeded" {
        "synthetic readback".to_string()
    } else {
        text("verification")
    };
    let write = match task["programmed"].as_bool() {
        Some(true) => "written",
        Some(false) => "already matched",
        None => "unconfirmed",
    };
    vec![
        (
            "Status",
            format!(
                "{}    {}    {} bytes",
                text("state"),
                text("target"),
                task["bytes"].as_u64().unwrap_or(0)
            ),
        ),
        (
            "Source",
            if task["archived"] == true {
                "Previous instance"
            } else {
                "Current instance"
            }
            .into(),
        ),
        ("Interface", text("interface")),
        ("Created", timestamp("created")),
        ("Finished", timestamp("finished")),
        ("Programming", write.into()),
        ("Verification", verify),
        ("Boot", "not confirmed by this task".into()),
        ("Result", text("message")),
    ]
}

impl Panel {
    pub(super) fn dialog(&mut self, body: Rect, buf: &mut Buffer) {
        let mut lines = vec![];
        let heading = if let Some(id) = &self.inspect
            && self.tab == 0
        {
            if let Some(r) = self.rows.iter().find(|r| r["id"] == *id) {
                for (k, v) in [
                    ("Name", field(r, "name")),
                    ("Alias", field(r, "alias")),
                    ("Board", board_label(r)),
                    ("Type", kind(r).to_owned()),
                    ("Path", field(r, "path")),
                    ("USB tree", usb_tree(r)),
                    ("Functions", functions(r)),
                    ("State", status(r)),
                    ("Discovery", field(r, "discovery_state")),
                    ("Session", field(r, "session_state")),
                    ("Owner", field(r, "controller")),
                    ("Group", group(r)),
                ] {
                    if !v.is_empty() {
                        lines.push((k, v));
                    }
                }
                lines.push((
                    "Traffic",
                    format!(
                        "RX {:.0} B    TX {:.0} B",
                        traffic(r, "rx_bytes"),
                        traffic(r, "tx_bytes")
                    ),
                ));
                for other in &self.rows {
                    if group(other) == group(r) && other["id"] != *id {
                        lines.push((
                            "Related",
                            format!("{}  {}  {}", kind(other), field(other, "id"), status(other)),
                        ));
                    }
                }
            } else {
                lines.push(("", "Device no longer listed".into()))
            }
            format!("Device details   {id}")
        } else if self.tab == 2
            && let Some(msg) = &self.inspect
        {
            lines.push(("", msg.clone()));
            "Event details".into()
        } else if let Some(id) = &self.inspect {
            if let Some(task) = self.tasks.iter().find(|t| t["id"] == *id) {
                lines = task_details(task)
            } else {
                lines.push(("", "Task no longer retained".into()))
            }
            format!("Task details   {id}")
        } else {
            lines.push((
                "Navigate",
                "↑/↓ or J/K move   PgUp/PgDn page   Home/End jump".into(),
            ));
            if self.mode == Mode::Select {
                lines.push((
                    "Publish",
                    "Space/Enter toggle   S or Ctrl+Enter start   Esc cancel".into(),
                ));
            } else {
                lines.push((
                    "Panels",
                    "1/D Devices   2/T Tasks   3/L Log   ←/→ or Tab/Shift+Tab cycle".into(),
                ));
                if self.clients.is_some() {
                    lines.push((
                        "Clients",
                        "4 open/close   A approve   D reject or revoke".into(),
                    ));
                }
                lines.push((
                    "Details",
                    "Enter inspect   Esc back   Space fold USB group".into(),
                ));
                if self.mode == Mode::Viewer {
                    lines.push((
                        "Monitor",
                        "M watch serial   W request input   H history   Q back".into(),
                    ));
                    lines.push((
                        "Typing",
                        "Ctrl+T then W release, H history, Y/N handoff   Ctrl+] back".into(),
                    ));
                }
            }
            lines.push((
                "Search",
                "/ filter devices   Enter apply   Esc clear filter".into(),
            ));
            if self.mode != Mode::Viewer || self.managed() {
                lines.push((
                    "Labels",
                    "E edit   Tab change field   Ctrl+U clear   Enter save".into(),
                ));
            }
            if self.publishable {
                lines.push(("USB", "P pause or enable a device for clients".into()));
            }
            if self.mode != Mode::Select {
                lines.push((
                    "Tasks",
                    "Esc latest   ✓ done   × failed   ▶ running   ↑ upload   ! interrupted   ↶ history".into(),
                ));
                lines.push((
                    "Service",
                    if self.managed() {
                        "R refresh   C copy address   X restart when idle"
                    } else {
                        "R refresh   C copy address"
                    }
                    .into(),
                ));
                lines.push((
                    "Exit",
                    if self.mode == Mode::Owner {
                        "Q drain   Q again when idle to stop"
                    } else {
                        "Q detach   Service keeps running"
                    }
                    .into(),
                ));
            } else {
                lines.push(("Selection", "R rescan   Q cancel".into()));
            }
            "Shortcuts".into()
        };
        let width = body.width.min(88);
        let content = usize::from(width.saturating_sub(4));
        let mut rows: Vec<_> = wrap(&heading, content)
            .into_iter()
            .map(|s| Line::from(s).fg(BLUE).bold())
            .collect();
        for (label, text) in lines {
            let color = match label {
                "Boot" => YELLOW,
                "Programming" if text == "unconfirmed" => YELLOW,
                "Verification" => MINT,
                "Status" => ink(text.split_whitespace().next().unwrap_or("")),
                _ => TEXT,
            };
            let indent = if label.is_empty() { 0 } else { 14 };
            for (i, part) in wrap(&text, content.saturating_sub(indent))
                .into_iter()
                .enumerate()
            {
                let key = if i == 0 { label } else { "" };
                rows.push(Line::from(vec![
                    format!("{key:<indent$}").fg(if self.help { YELLOW } else { MUTED }),
                    part.fg(color),
                ]));
            }
        }
        let area = modal(
            body,
            buf,
            if self.help { "Help" } else { "Inspector" },
            width,
            rows.len().saturating_add(2).min(18) as u16,
        );
        self.offset = self
            .offset
            .min(rows.len().saturating_sub(usize::from(area.height)));
        Paragraph::new(rows)
            .scroll((self.offset as u16, 0))
            .render(area, buf);
    }

    pub(super) fn editor(&self, body: Rect, buf: &mut Buffer) {
        let Some(Prompt::Labels {
            id,
            alias,
            board,
            editing_board,
        }) = &self.prompt
        else {
            return;
        };
        let area = modal(body, buf, "Edit labels", 62, 7);
        let mut rows = vec![];
        if area.height >= 3 {
            rows.push(Line::from(id.as_str()).fg(BLUE));
        }
        if area.height >= 4 {
            rows.push(Line::default());
        }
        for (name, input, active) in [
            ("Alias:", alias, !editing_board),
            ("Board:", board, *editing_board),
        ] {
            if !active && area.height <= 1 {
                continue;
            }
            let field = if active {
                tail(input, usize::from(area.width.saturating_sub(10)))
            } else {
                clip(input, usize::from(area.width.saturating_sub(9)))
            };
            let line = Line::from(vec![
                format!(" {name:<8}").fg(if active { GREEN } else { MUTED }),
                field.fg(TEXT),
            ]);
            rows.push(if active { line.bg(SELECT).bold() } else { line });
        }
        Paragraph::new(rows).render(area, buf);
    }

    pub(super) fn footer(&self, area: Rect, buf: &mut Buffer) {
        let dialog = self.help || self.inspect.is_some();
        let select = self.mode == Mode::Select;
        let editing = matches!(self.prompt, Some(Prompt::Labels { .. }));
        let search = matches!(self.prompt, Some(Prompt::Search(..)));
        let notice = if self.unpaired {
            "STALE · pairing required · Q then labdock pair <address>"
        } else if self.stale {
            "STALE · snapshot unavailable · R retry"
        } else if !self.notice.is_empty() {
            &self.notice
        } else if self.scan_failed {
            "USB scan failed · X to restart LabDock"
        } else if self.draining {
            if self.busy() {
                "Admission closed · waiting for active operations"
            } else {
                "Admission closed · idle"
            }
        } else {
            ""
        };
        let info = if search {
            Line::from(vec![
                " Search: ".fg(GREEN).bold(),
                tail(&self.filter, usize::from(area.width.saturating_sub(11))).fg(TEXT),
            ])
        } else if !notice.is_empty() {
            Line::from(format!(" {notice}")).fg(YELLOW)
        } else if self.client_page {
            Line::from(" Match the code and address before approving · ↑↓ select").fg(MUTED)
        } else if editing {
            Line::from(" Tab switches fields   ·   Ctrl+U clears the current field").fg(MUTED)
        } else if dialog {
            Line::from(" ↑↓ Scroll   ·   PgUp / PgDn   ·   Home / End").fg(MUTED)
        } else if select {
            Line::from(" Ctrl+Enter or S to start   ·   R to rescan").fg(MUTED)
        } else if self.tab == 1
            && let Some(t) = self.task()
        {
            Line::from(vec![
                format!(" {}  ", field(t, "id")).fg(BLUE),
                if t["archived"] == true {
                    "History  ".fg(YELLOW)
                } else {
                    "".fg(MUTED)
                },
                format!("{}  ", field(t, "state")).fg(ink(&field(t, "state"))),
                field(t, "message").fg(MUTED),
            ])
        } else if self.tab == 2 {
            Line::from(format!(
                " {}",
                self.log
                    .get(self.cursor[2])
                    .map_or("", |event| event.message.as_str())
            ))
            .fg(MUTED)
        } else if !self.filter.is_empty() {
            Line::from(vec![
                format!(" /{} ", self.filter).fg(YELLOW),
                " Esc clears the filter".fg(MUTED),
            ])
        } else {
            let mut nav = String::from(" 1 Devices   2 Tasks   3 Log");
            if self.clients.is_some() {
                nav.push_str("   4 Clients");
            }
            if area.width >= 75 {
                nav.push_str("     ←/→ Tab switch   ↑/↓ move");
            }
            Line::from(nav).fg(MUTED)
        };
        if area.height > 1 || search || !notice.is_empty() {
            info.render(area.rows().next().unwrap(), buf);
            if area.height == 1 {
                return;
            }
        }
        let mut keys = vec![];
        let mut trailing = vec![];
        if self.confirm.is_some() {
            keys.push(("Y", "Confirm"));
            trailing.push(("Esc", "Cancel"));
        } else if self.client_page {
            if let Some(client) = self
                .clients
                .as_ref()
                .and_then(|rows| rows.get(self.client_pos))
                && client["id"] != self.client_id
                && !self.pending
                && !self.stale
                && !self.draining
            {
                if client["code"].is_string() {
                    keys.extend([("A", "Approve"), ("D", "Reject")]);
                } else {
                    keys.push(("D", "Revoke"));
                }
            }
            trailing.push(("Esc", "Back"));
        } else if dialog {
            trailing.push(("Esc", "Back"));
        } else if editing || search {
            keys.extend([
                ("Enter", if editing { "Save" } else { "Apply" }),
                ("Ctrl+U", "Clear"),
            ]);
            trailing.push(("Esc", "Cancel"));
            if editing {
                keys.push(("Tab", "Field"));
            }
        } else if select {
            keys.extend([
                ("Space", "Toggle"),
                ("S", "Start"),
                ("/", "Search"),
                ("E", "Edit"),
                ("R", "Refresh"),
            ]);
            trailing.extend([("?", "Help"), ("Esc", "Cancel")]);
        } else {
            let exit = if self.mode == Mode::Viewer {
                "Detach"
            } else if self.draining {
                "Stop when idle"
            } else {
                "Drain"
            };
            trailing.extend([("?", "Help"), ("Q", exit)]);
            let ready = !self.pending && !self.stale && !self.draining;
            if self.tab == 0 {
                let selected = self.device();
                if self.mode == Mode::Viewer && ready && Self::monitor_target(selected).is_ok() {
                    keys.push(("M", "Monitor"));
                }
                if selected.is_some() {
                    keys.push(("Enter", "Info"));
                }
                keys.push(("/", "Search"));
                if let Some(row) = selected {
                    if ready && (self.mode == Mode::Owner || self.managed()) {
                        keys.push(("E", "Edit"));
                        if self.publishable {
                            keys.push((
                                "P",
                                if row["published"] == false {
                                    "Enable"
                                } else {
                                    "Pause"
                                },
                            ));
                        }
                    }
                    let id = group(row);
                    if self.rows.iter().filter(|r| group(r) == id).nth(1).is_some() {
                        keys.push((
                            "Space",
                            if self.folded.contains(&id) {
                                "Expand"
                            } else {
                                "Fold"
                            },
                        ));
                    }
                }
            } else {
                keys.extend([
                    ("Enter", "Details"),
                    (
                        "Esc",
                        if self.tab == 1 {
                            "Follow latest"
                        } else {
                            "Latest"
                        },
                    ),
                ]);
            }
            if self.clients.is_some()
                && (!self.filter.is_empty() || self.tab != 0 || !notice.is_empty())
            {
                keys.push(("4", "Clients"));
            }
            keys.extend([("R", "Refresh"), ("C", "Copy")]);
            if self.managed() && ready {
                keys.push(("X", "Restart"));
            }
        }
        shortcut_bar(area.rows().next_back().unwrap(), buf, &keys, &trailing);
    }
}

#[test]
fn unicode_columns() {
    assert_eq!(clip("工作台", 5), "工作…");
    assert_eq!(wrap("A设备", 3), ["A设", "备"]);
    assert_eq!(tail("a工作台", 4), "作台▏");
    for width in 0..16 {
        assert!(clip("调试器 e\u{301}", width).width() <= width);
    }
}

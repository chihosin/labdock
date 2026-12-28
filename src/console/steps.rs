use super::{Capture, Console, Profile, open, resolve};
use crate::{
    Result,
    agent::{Delivery, Run, has},
    network, serial, wire,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io::Read, time::Duration};
use tokio::{
    net::TcpStream,
    time::{Instant, timeout_at},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    seq: usize,
    send: String,
    expect: String,
    #[serde(skip)]
    uint: bool,
    fail: String,
    end: String,
    timeout_ms: u64,
}

impl Console {
    pub fn collecting(&self) -> bool {
        self.background
            && (self.monitor || self.watch)
            && self.steps.is_none()
            && self.command.is_none()
    }
    async fn sequence(&self) -> Result<Vec<Step>> {
        if self.follow || self.replay || self.reset || self.action.is_some() || self.log.is_some() {
            return Err("unsupported".into());
        }
        let steps: Vec<Step> = if let Some(path) = &self.steps {
            if self.command.is_some()
                || self.expect.is_some()
                || self.end.is_some()
                || self.fail.is_some()
            {
                return Err("invalid_steps".into());
            }
            let mut buf = Vec::new();
            if path.as_os_str() == "-" {
                loop {
                    let mut fd = libc::pollfd {
                        fd: 0,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    if unsafe { libc::poll(&mut fd, 1, 0) } == 0 {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                        continue;
                    }
                    let mut b = [0; 4096];
                    let n = unsafe { libc::read(0, b.as_mut_ptr().cast(), b.len()) };
                    if n < 0 {
                        return Err(std::io::Error::last_os_error().into());
                    }
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&b[..n as usize]);
                    if buf.len() > 65536 {
                        break;
                    }
                }
            } else {
                if !path.symlink_metadata()?.is_file() {
                    return Err("invalid_steps".into());
                }
                std::fs::File::open(path)?
                    .take(65537)
                    .read_to_end(&mut buf)?;
            }
            if buf.len() > 65536 {
                return Err("invalid_steps".into());
            }
            serde_json::from_slice(&buf).map_err(|_| "invalid_steps")?
        } else if let Some(cmd) = &self.command {
            let expect = if let Some(field) = &self.expect_uint {
                if field.is_empty()
                    || field.len() > 64
                    || !field.bytes().enumerate().all(|(i, b)| {
                        b.is_ascii_alphabetic() || b == b'_' || (i > 0 && b.is_ascii_digit())
                    })
                {
                    return Err("invalid_steps".into());
                }
                format!("{field}=")
            } else {
                self.expect.clone().ok_or("invalid_steps")?
            };
            vec![Step {
                seq: 1,
                send: cmd.clone(),
                expect,
                uint: self.expect_uint.is_some(),
                end: self.end.clone().ok_or("invalid_steps")?,
                fail: self.fail.clone().unwrap_or_else(|| "ERROR".into()),
                timeout_ms: 30000,
            }]
        } else {
            if self.strong_id
                || self.duration.is_none() && !self.check
                || self.expect.is_some()
                || self.fail.is_some()
                || self.end.is_some()
            {
                return Err("invalid_steps".into());
            }
            return Ok(Vec::new());
        };
        if self.watch || self.monitor || self.duration.is_some() || !(1..=64).contains(&steps.len())
        {
            return Err("invalid_steps".into());
        }
        for (i, s) in steps.iter().enumerate() {
            if i + 1 != s.seq
                || !(1..=300000).contains(&s.timeout_ms)
                || [&s.send, &s.expect, &s.end, &s.fail]
                    .iter()
                    .any(|v| v.is_empty() || v.len() > 4096)
                || s.send.chars().any(char::is_control)
                || s.end.chars().any(char::is_control)
                || s.expect.trim().is_empty()
                || s.expect == s.send
                || steps[..i].iter().any(|p| p.send == s.send)
            {
                return Err("invalid_steps".into());
            }
        }
        Ok(steps)
    }

    pub async fn bounded(
        self,
        addr: &str,
        controller: String,
        profile: Profile,
        run: &mut Run,
    ) -> Result<()> {
        let steps = self.sequence().await?;
        let duration = self.duration.map(Duration::try_from_secs_f64).transpose()?;
        if duration.is_some_and(|v| v.is_zero() || v.as_secs() > 86400) {
            return Err("invalid_steps".into());
        }
        let name = self
            .interface
            .or_else(|| profile.interface.clone())
            .ok_or("not_found")?;
        let settings = self.line.settings(profile)?;
        if serial::control::has_lines(&settings)
            || settings["baudrate"] == 1200
            || settings["rtscts"] == true
        {
            return Err("unsupported".into());
        }
        run.summary["completed"] = json!(0);
        run.summary["steps"] = json!(steps.len());
        let mut socket = network::connect(addr).await?;
        let mut query = json!({"op":"list","v":1});
        if !self.check {
            query["then"] = json!("serial");
        }
        wire::send(&mut socket, &query).await?;
        let inv = wire::receive(&mut socket, 30).await?;
        if inv["event"] == "error" {
            return Err(inv.to_string().into());
        }
        if self.check {
            run.summary["check"] = json!("blocked");
        }
        let (row, id) = crate::labels::select(&inv, &name)?;
        if self.check && row["discovery_state"] != "fresh" {
            run.summary["check"] = json!("unknown");
            return Err("unknown".into());
        }
        if self.strong_id
            && (name != id
                || row["strong_identity"] != true
                || row["discovery_state"] != "fresh"
                || row["pending"] != false
                || row.get("operation") != Some(&Value::Null)
                || inv["draining"] != false)
        {
            return Err("blocked".into());
        }
        run.bind(&inv, row, addr)?;
        if !has(row, "serial") || row["pending"] == true {
            return Err("blocked".into());
        }
        let mut req = json!({"v":1,"op":"serial","controller":controller,"interface":id,"close_on_gap":true,"settings":settings});
        let idle = resolve(&mut req, &inv, true)?;
        if self.watch || self.monitor {
            if !inv["features"]
                .as_array()
                .is_some_and(|v| v.iter().any(|x| x == "shared_console"))
            {
                return Err("unsupported".into());
            }
            let session = &row["console"]["session"];
            if !session.is_string() && (self.watch || !idle) {
                return Err("busy".into());
            }
            req["console"] = json!(if self.watch { "watch" } else { "monitor" });
            req["session"] = session.clone();
            if session.is_string() {
                if self
                    .line
                    .baudrate
                    .is_some_and(|v| row["console"]["settings"]["baudrate"] != v)
                {
                    return Err("blocked".into());
                }
                req["settings"] = json!({});
            }
        } else if !idle {
            return Err("busy".into());
        }
        if self.check {
            run.summary["check"] = json!("ready");
            run.summary["runtime"] = json!(["lease", "handle"]);
            return Ok(());
        }
        let mut capture =
            Capture::open(run.dir.join("rx.bin"), self.log_limit.unwrap_or(64 << 20))?;
        use std::os::unix::fs::MetadataExt;
        let meta = capture.file.metadata()?;
        run.detail["stream"] = json!([meta.dev(), meta.ino()]);
        run.detail["raw"] = json!({"rx.bin":null});
        run.summary["stage"] = json!("open");
        run.detail["steps"] = json!([]);
        run.save()?;
        let stream = if inv["continue_serial"] == true {
            wire::send(&mut socket, &req).await?;
            let ready = wire::receive(&mut socket, 30).await?;
            super::connected(&mut socket, ready, false).await?;
            socket
        } else {
            drop(socket);
            open(addr, &req, false).await?
        };
        let socket = stream.into_std()?;
        run.serial = Some(TcpStream::from_std(socket.try_clone()?)?);
        let mut stream = TcpStream::from_std(socket)?;
        run.summary["cleanup"] = json!("unconfirmed");
        run.summary["stage"] = json!("observe");
        run.save()?;
        if let Some(d) = duration {
            observe(&mut stream, &mut capture, run, d).await?;
        } else {
            run.summary["stage"] = json!("boundary");
            wire::send(&mut stream, &json!({"v":1,"op":"ping"})).await?;
            let first = wire::receive(&mut stream, 30).await?;
            if first["event"] == "data" {
                append(&mut capture, &first)?;
                return Err("unattributed".into());
            }
            if first["event"] != "pong" {
                return Err("gap".into());
            }
            for step in &steps {
                run.summary["step"] = json!(step.seq);
                run.summary["stage"] = json!("write");
                run.delivery = Delivery::Unknown;
                let start = capture.file.metadata()?.len();
                let trace = json!({"seq":step.seq,"start":start,"command_sha256":crate::agent::digest(step.send.as_bytes())});
                run.detail["steps"].as_array_mut().unwrap().push(trace);
                run.save()?;
                let until = Instant::now() + Duration::from_millis(step.timeout_ms);
                if let Ok(reply) =
                    timeout_at(until, exchange(&mut stream, &mut capture, run, step)).await
                {
                    if let Reply::Uint(value) = reply? {
                        run.summary["value"] = json!(value);
                    }
                } else if run.delivery == Delivery::Acknowledged {
                    return Err("application_timeout".into());
                } else {
                    return Err("delivery_unknown".into());
                }
                run.summary["completed"] = json!(step.seq);
                run.detail["steps"][step.seq - 1]["end"] = json!(capture.file.metadata()?.len());
            }
        }
        capture.file.sync_all().map_err(|_| "incomplete_evidence")?;
        Ok(())
    }
}

async fn observe(
    stream: &mut TcpStream,
    log: &mut Capture,
    run: &mut Run,
    d: Duration,
) -> Result<()> {
    let until = Instant::now() + d;
    let mut heartbeat = tokio::time::interval(Duration::from_secs(10));
    heartbeat.tick().await;
    let mut stop = tokio::time::interval(Duration::from_millis(100));
    let (mut rx, mut tx) = stream.split();
    loop {
        let recv = wire::receive(&mut rx, 45);
        tokio::pin!(recv);
        let frame = loop {
            tokio::select! {
                _=tokio::time::sleep_until(until)=>return Ok(()),
                _=stop.tick(),if run.detail["collector"]==true=>{
                    if run.dir.join("stop").exists(){run.summary["stopped"]=json!(true);return Ok(())}
                },
                _=heartbeat.tick()=>wire::send(&mut tx,&json!({"v":1,"op":"ping"})).await?,
                f=&mut recv=>break f.map_err(|_|"gap")?,
            }
        };
        match frame["event"].as_str() {
            Some("pong") => {}
            Some("console") if frame["can_write"] == false => {
                run.detail["session"] = frame["session"].clone();
            }
            Some("data") => {
                append(log, &frame)?;
                run.summary["bytes"] = json!(log.file.metadata()?.len());
            }
            _ => return Err("gap".into()),
        }
    }
}

fn append(log: &mut Capture, frame: &Value) -> Result<Vec<u8>> {
    let b = STANDARD.decode(
        frame["data"]
            .as_str()
            .filter(|s| s.len() <= 65536)
            .ok_or("gap")?,
    )?;
    log.append(&b).map_err(|_| "incomplete_evidence")?;
    Ok(b)
}

enum Reply {
    Exact,
    Uint(u64),
}

async fn exchange(
    stream: &mut TcpStream,
    log: &mut Capture,
    run: &mut Run,
    s: &Step,
) -> Result<Reply> {
    wire::send(
        stream,
        &json!({"v":1,"op":"write","id":s.seq,"data":STANDARD.encode(format!("{}\n",s.send))}),
    )
    .await
    .map_err(|_| "delivery_unknown")?;
    let mut view = View::default();
    let mut matched = None;
    let mut closing = false;
    loop {
        if matched.is_some() && run.delivery == Delivery::Acknowledged && !closing {
            wire::send(stream, &json!({"v":1,"op":"ping"}))
                .await
                .map_err(|_| "gap")?;
            closing = true;
        }
        let frame = wire::receive(stream, 45).await.map_err(|_| {
            if run.delivery == Delivery::Unknown {
                "delivery_unknown"
            } else {
                "gap"
            }
        })?;
        match frame["event"].as_str() {
            Some("ack") if frame["id"] == s.seq && run.delivery == Delivery::Unknown => {
                run.delivery = Delivery::Acknowledged;
                run.summary["stage"] = json!("reply");
            }
            Some("data") => {
                view.feed(&append(log, &frame)?)?;
                matched = view.matches(s)?;
            }
            Some("pong") if closing => return matched.ok_or_else(|| "unattributed".into()),
            _ => return Err("gap".into()),
        }
    }
}

#[derive(Default)]
struct View {
    text: Vec<u8>,
    escape: u8,
    cr: bool,
}
impl View {
    fn feed(&mut self, bytes: &[u8]) -> Result<()> {
        for &b in bytes {
            if self.text.len() >= 65536 {
                return Err("unattributed".into());
            }
            match (self.escape, b) {
                (0, 27) => self.escape = 1,
                (1, b'[') => self.escape = 2,
                (2, 0x40..=0x7e) => self.escape = 0,
                (2, 0x20..=0x3f) => {}
                (0, b'\n') if self.cr => self.cr = false,
                (0, _) => {
                    self.cr = b == b'\r';
                    self.text.push(if self.cr { b'\n' } else { b });
                }
                _ => return Err("unattributed".into()),
            }
        }
        Ok(())
    }
    fn matches(&self, s: &Step) -> Result<Option<Reply>> {
        let text = match std::str::from_utf8(&self.text) {
            Ok(v) => v,
            Err(e) if e.error_len().is_none() => return Ok(None),
            Err(_) => return Err("unattributed".into()),
        };
        if text.contains(&s.fail) {
            return Err("application_failure".into());
        }
        let Some((echo, body)) = text.trim_start_matches('\n').split_once('\n') else {
            return Ok(None);
        };
        if echo != s.send {
            return Err("unattributed".into());
        }
        let Some(body) = body.strip_suffix(&s.end) else {
            return Ok(None);
        };
        if body.contains(&format!("\n{}", s.end)) {
            return Err("unattributed".into());
        }
        let body = body.strip_suffix('\n').ok_or("unattributed")?;
        let reply = if s.uint {
            let digits = body
                .strip_prefix(&s.expect)
                .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
                .ok_or("unattributed")?;
            if body == s.send {
                return Err("unattributed".into());
            }
            Reply::Uint(digits.parse().map_err(|_| "unattributed")?)
        } else if body == s.expect {
            Reply::Exact
        } else {
            return Err("unattributed".into());
        };
        Ok((self.escape == 0).then_some(reply))
    }
}

use super::*;
use crate::debug::arm::{self, Command};

fn registers(frame: &Value) -> Result<[u32; 17]> {
    let regs: [u32; 17] = serde_json::from_value(frame["registers"].clone())?;
    if regs[15] & 1 != 0 || frame["pc"] != regs[15] || regs[16] & (1 << 24) == 0 {
        return Err("invalid registers".into());
    }
    Ok(regs)
}

fn arm_context(xpsr: u32) -> Value {
    let ipsr = xpsr & 0x1ff;
    let kind = match ipsr {
        0 => "thread",
        2 => "nmi",
        3 => "hard_fault",
        4 => "mem_manage",
        5 => "bus_fault",
        6 => "usage_fault",
        7 => "secure_fault",
        11 => "svc",
        12 => "debug_monitor",
        14 => "pend_sv",
        15 => "sys_tick",
        16.. => return json!({"ipsr":ipsr,"kind":"irq","irq":ipsr-16}),
        _ => "reserved",
    };
    json!({"ipsr":ipsr,"kind":kind})
}

fn packet(cmd: &str, regs: &[u32; 17], action: &mut Option<Command>) -> Option<String> {
    if let Some(payload) = cmd.strip_prefix("qRcmd,") {
        return Some(monitor(payload, "nrf54l15", regs[15]));
    }
    let reply = match cmd {
        "?" | "\x03" => "T05thread:1;",
        "qC" => "QC1",
        "qAttached" => "1",
        "qfThreadInfo" => "m1",
        "qsThreadInfo" => "l",
        "vCont?" => "vCont;c;s",
        "Hg0" | "Hc0" | "Hg1" | "Hc1" | "Hc-1" | "T1" | "QStartNoAckMode" => "OK",
        "g" => {
            let mut bytes: Vec<_> = regs[..16].iter().flat_map(|v| v.to_le_bytes()).collect();
            bytes.extend([0; 100]);
            bytes.extend(regs[16].to_le_bytes());
            return Some(hex(&bytes));
        }
        "s" | "vCont;s" | "vCont;s:1" | "vCont;s:1;c" => {
            *action = Some(Command::Step);
            return None;
        }
        "c" | "vCont;c" | "vCont;c:1" => {
            *action = Some(Command::Continue);
            return None;
        }
        "D" | "D;1" => {
            *action = Some(Command::Detach);
            return None;
        }
        _ if cmd.starts_with("qSupported") => "PacketSize=4000;QStartNoAckMode+;hwbreak+",
        _ if cmd.starts_with('p') => {
            let id = match usize::from_str_radix(&cmd[1..], 16) {
                Ok(25) => 16,
                Ok(n @ 0..=15) => n,
                _ => return Some("E01".into()),
            };
            return Some(hex(&regs[id].to_le_bytes()));
        }
        _ if cmd.starts_with('m') => {
            if let Some((a, n)) = cmd[1..].split_once(',')
                && let (Ok(address), Ok(length)) =
                    (u32::from_str_radix(a, 16), u32::from_str_radix(n, 16))
                && arm::readable(address, length)
            {
                *action = Some(Command::Read { address, length });
                return None;
            }
            "E01"
        }
        _ if ["Z1,", "z1,", "Z0,", "z0,"]
            .iter()
            .any(|s| cmd.starts_with(s)) =>
        {
            if let Some((a, "2" | "4")) = cmd[3..].split_once(',')
                && let Ok(address) = u32::from_str_radix(a, 16)
            {
                let bp = Command::Breakpoint {
                    address,
                    enabled: cmd.starts_with('Z'),
                };
                if bp.allowed(false) {
                    *action = Some(bp);
                    return None;
                }
            }
            "E01"
        }
        _ if cmd.starts_with(['P', 'G', 'M', 'X', 'Z', 'z', 's', 'c', 'k', 'R'])
            || cmd.starts_with("vCont;")
            || cmd.starts_with("vFlash")
            || cmd.starts_with("qRcmd") =>
        {
            "E01"
        }
        _ => "",
    };
    Some(reply.into())
}

impl Gdb {
    async fn arm(
        &mut self,
        state: &Value,
        last: Option<&Command>,
        edits: arm::Edits,
    ) -> Result<Command> {
        if state["event"] == "running" {
            loop {
                match timeout(Duration::from_millis(5), self.local.read_u8()).await {
                    Err(_) => return Ok(Command::Poll),
                    Ok(Ok(3)) => return Ok(Command::Interrupt),
                    Ok(Ok(b'+')) => continue,
                    _ => return Err("GDB disconnected".into()),
                }
            }
        }
        let regs = registers(state)?;
        match last {
            Some(Command::Read { .. }) => {
                // validate_data already checked the hex encoding and requested length.
                self.reply(state["data"].as_str().ok_or("invalid read")?)
                    .await?
            }
            Some(Command::Register { .. } | Command::Write { .. }) => self.reply("OK").await?,
            Some(Command::Breakpoint { .. }) => {
                self.reply(if state["data"] == true { "OK" } else { "E01" })
                    .await?
            }
            Some(Command::Interrupt) => self.reply("T02thread:1;").await?,
            Some(_) => self.reply("T05thread:1;").await?,
            None => (),
        }
        loop {
            let byte = self.local.read_u8().await?;
            let mut out = vec![];
            let mut action = None;
            self.parser.parse(byte, &mut out, |p| {
                if matches!(p.first(), Some(b'P' | b'M' | b'X')) {
                    let cmd = match edit(p) {
                        Some(Edit::Register { index, value }) => Command::Register { index, value },
                        Some(Edit::Write { address, bytes }) => Command::Write { address, bytes },
                        _ => return Some("E01".into()),
                    };
                    if !edits.permits(&cmd) {
                        return Some("E01".into());
                    }
                    action = Some(cmd);
                    return None;
                }
                packet(std::str::from_utf8(p).unwrap_or(""), &regs, &mut action)
            })?;
            self.local.write_all(&out).await?;
            if let Some(cmd) = action {
                return Ok(cmd);
            }
        }
    }
}

async fn read_reply(
    stream: &mut TcpStream,
    previous: Option<&Command>,
    instance: Uuid,
    grant: Uuid,
    stop: u32,
) -> Result<(Value, Vec<Value>)> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use sha2::{Digest, Sha256};
    let Some(Command::Ram {
        request,
        address,
        length,
    }) = previous
    else {
        return Ok((wire::receive(stream, 20).await?, vec![]));
    };
    let mut sha = Sha256::new();
    let mut frames = vec![];
    for offset in (0..*length).step_by(4096) {
        let part = wire::receive(stream, if offset == 0 { 90 } else { 10 }).await?;
        if part["event"] != "ram_data"
            || part["offset"] != offset
            || part["request"] != *request
            || part["grant"] != grant.to_string()
            || part["instance_id"] != instance.to_string()
            || part["core"] != 0
            || part["stop"] != stop
        {
            return Err("misordered RAM transfer".into());
        }
        let bytes = STANDARD.decode(part["bytes"].as_str().ok_or("missing RAM data")?)?;
        if bytes.len() != (*length - offset).min(4096) as usize {
            return Err("RAM length mismatch".into());
        }
        sha.update(bytes);
        frames.push(part);
    }
    let frame = wire::receive(stream, 10).await?;
    if frame["data"]
        != json!({"request":request,"address":address,"size":length,"sha256":hex(&sha.finalize())})
    {
        return Err("RAM digest mismatch".into());
    }
    Ok((frame, frames))
}

fn validate_data(state: &Value, previous: Option<&Command>) -> Result<()> {
    let data = &state["data"];
    let bytes = |s: &Value, n: u32| {
        s.as_str()
            .is_some_and(|v| v.len() == 2 * n as usize && v.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    let batch = |results: &Value, reads: &[arm::Range]| {
        results.as_array().is_some_and(|v| {
            v.len() == reads.len() && v.iter().zip(reads).all(|(b, r)| bytes(b, r.length))
        })
    };
    let ok = match previous {
        Some(Command::StepSnapshot {
            request,
            registers,
            reads,
        }) => {
            data["request"] == *request
                && batch(&data["reads"], reads)
                && data["registers"]
                    == json!(
                        registers
                            .iter()
                            .map(|r| state["registers"][*r as usize].clone())
                            .collect::<Vec<_>>()
                    )
        }
        Some(Command::Register { index, value }) => {
            data == &json!({"index":index,"value":value})
                && state["registers"][*index as usize] == *value
        }
        Some(Command::Write { address, bytes }) => {
            data == &json!({"address":address,"length":bytes.len()})
        }
        Some(Command::Read { length, .. }) => bytes(data, *length),
        Some(Command::Batch { reads }) => batch(data, reads),
        Some(Command::Breakpoint { .. }) => data.is_boolean(),
        Some(Command::Ram { .. }) => true,
        _ => data.is_null(),
    };
    if !ok {
        return Err("mismatched ARM operation reply".into());
    }
    Ok(())
}

pub(super) async fn control(
    mut stream: TcpStream,
    instance: Uuid,
    grant: Uuid,
    interface: &str,
    policy: arm::Policy,
    mut listener: Option<TcpListener>,
) -> Result<()> {
    let mut stop = 1;
    let mut last = None;
    let mut gdb: Option<Gdb> = None;
    let mut nonce = Uuid::nil();
    let mut last_request = 0;
    let mut writes = 0u64;
    let mut sent = std::time::Instant::now();
    loop {
        let (mut frame, chunks) = progress(
            read_reply(&mut stream, last.as_ref(), instance, grant, stop),
            || {
                last.as_ref()
                    .map(|cmd| json!(cmd)["op"].clone())
                    .unwrap_or(json!("attach"))
            },
            None,
        )
        .await?;
        let next_nonce: Uuid = serde_json::from_value(frame["nonce"].clone())?;
        let active = frame["event"] == "running";
        let may_run = matches!(last, Some(Command::Continue | Command::Poll));
        if !active
            && (may_run
                || matches!(
                    last,
                    Some(Command::Step | Command::StepSnapshot { .. } | Command::Interrupt)
                ))
        {
            stop += 1
        }
        if frame["grant"] != grant.to_string()
            || frame["instance_id"] != instance.to_string()
            || frame["core"] != 0
            || frame["stop"] != stop
            || frame["target"] != "nrf54l15"
            || frame["v"] != 1
            || next_nonce == nonce
            || next_nonce.is_nil()
            || if active {
                !may_run
            } else {
                frame["event"] != "stopped"
            }
        {
            return Err("invalid ARM state".into());
        }
        if active {
            frame.as_object_mut().unwrap().remove("arm_context");
        } else {
            frame["arm_context"] = arm_context(registers(&frame)?[16]);
        }
        validate_data(&frame, last.as_ref())?;
        if let Some(cmd) = &last
            && let Some(driver) = frame["driver_us"].as_u64()
        {
            let op = json!(cmd)["op"].clone();
            let elapsed = sent.elapsed().as_micros() as u64;
            frame["op"] = op.clone();
            frame["elapsed_us"] = json!(elapsed);
            if gdb.is_some() {
                let summary = json!({"event":frame["event"],"reason":frame["reason"],"breakpoints_used":frame["breakpoints"].as_array().map(Vec::len),
                    "op":op,"driver_us":driver,"elapsed_us":elapsed,"arm_context":frame["arm_context"]});
                eprintln!("{summary}");
            }
        }
        nonce = next_nonce;
        for part in chunks {
            println!("{part}")
        }
        let next = async {
            if let Some(socket) = listener.take() {
                println!(
                    "{}",
                    json!({"host":"127.0.0.1","port":socket.local_addr()?.port(),"grant":grant,"stop":stop,"breakpoint_capacity":frame["breakpoint_capacity"],"arm_context":frame["arm_context"]})
                );
                let (local, _) = socket.accept().await?;
                local.set_nodelay(true)?;
                gdb = Some(Gdb {
                    local,
                    parser: Parser::default(),
                });
            }
            if let Some(client) = &mut gdb {
                client.arm(&frame, last.as_ref(), policy.edits).await
            } else {
                arm::parse(&frame, input(&frame, true).await?)
                    .ok_or_else(|| "invalid ARM command".into())
            }
        };
        let mut peek = [0u8; 1];
        let cmd = tokio::select! {
        _=stream.peek(&mut peek)=>return Err("unexpected server event".into()),
        r=timeout(Duration::from_secs(10),next)=>r??,
        };
        if !policy.edits.permits(&cmd) {
            return Err("ARM edit not granted".into());
        }
        if matches!(cmd, Command::Register { .. } | Command::Write { .. }) {
            writes += 1;
        }
        if let Some(id) = cmd.request() {
            if id <= last_request {
                return Err("stale request".into());
            }
            last_request = id;
        }
        let mut msg = serde_json::to_value(&cmd)?;
        for key in ["v", "grant", "nonce", "core", "stop"] {
            msg[key] = frame[key].clone()
        }
        sent = std::time::Instant::now();
        wire::send(&mut stream, &msg).await?;
        if cmd == Command::Detach {
            break;
        }
        last = Some(cmd);
    }
    let end = wire::receive(&mut stream, 20).await?;
    let data = &end["data"];
    if end["event"] != "debug_result"
        || end["grant"] != grant.to_string()
        || end["instance_id"] != instance.to_string()
        || end["interface"] != interface
        || end["action"] != policy.action()
        || data["exit"]["system_reset"] != policy.reset_on_detach
        || data["exit"]["reset_seen"] != policy.reset_on_detach
        || end["released"] != true
        || data["abandoned"] != false
        || data["entry_halted"] != policy.from_halt
        || (policy.hold_on_detach && data["held_verified"] != true)
        || data["power_released"] != true
        || data["disconnected"] != true
        || data["exit"]["running"] != !policy.hold_on_detach
        || data["stops"] != stop
        || (writes != 0 || data.get("writes").is_some()) && data["writes"] != writes
    {
        return Err("unconfirmed release".into());
    }
    if let Some(mut client) = gdb {
        client.reply("OK").await?
    }
    println!("{end}");
    Ok(())
}

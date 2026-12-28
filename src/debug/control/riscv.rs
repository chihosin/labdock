use super::*;
use crate::debug::riscv::{Access, Op};
use std::time::Instant;

fn number(s: &str) -> Option<u32> {
    u32::from_str_radix(s, 16).ok()
}
fn command(packet: &[u8]) -> Option<Op> {
    if matches!(packet.first(), Some(b'P' | b'M' | b'X')) {
        return Some(match edit(packet)? {
            Edit::Write { address, bytes } => Op::Write { address, bytes },
            Edit::Register { index, value } => Op::Register { index, value },
        });
    }
    let s = std::str::from_utf8(packet).ok()?;
    Some(match s {
        "s" | "vCont;s" | "vCont;s:1" | "vCont;s:1;c" => Op::Step,
        "c" | "vCont;c" | "vCont;c:1" => Op::Continue,
        "D" | "D;1" => Op::Detach,
        _ if s.starts_with(['Z', 'z']) => {
            let mut fields = s[1..].split(',');
            if !matches!(fields.next()?, "0" | "1") {
                return None;
            }
            let address = number(fields.next()?)?;
            if !matches!(fields.next()?, "2" | "4") || fields.next().is_some() {
                return None;
            }
            Op::Breakpoint {
                address,
                enabled: s.starts_with('Z'),
            }
        }
        _ if s.starts_with('m') => {
            let (a, n) = s[1..].split_once(',')?;
            let length = number(n)?;
            if length > 8192 {
                return None;
            }
            Op::Read {
                address: number(a)?,
                length,
            }
        }
        _ => return None,
    })
}

impl Gdb {
    async fn next_op(&mut self, target: &str, registers: &[u32]) -> Result<Op> {
        loop {
            let byte = self.local.read_u8().await?;
            let mut out = vec![];
            let mut op = None;
            self.parser.parse(byte, &mut out, |packet| {
                op = command(packet);
                if op.is_some() {
                    return None;
                }
                let s = std::str::from_utf8(packet).unwrap_or("X");
                if let Some(payload) = s.strip_prefix("qRcmd,") {
                    return Some(monitor(payload, target, registers[32]));
                }
                Some(
                    match s {
                        "?" | "\x03" => "T05thread:1;",
                        "qC" => "QC1",
                        "qAttached" => "1",
                        "qfThreadInfo" => "m1",
                        "qsThreadInfo" => "l",
                        "vCont?" => "vCont;c;s",
                        "Hg0" | "Hc0" | "Hg1" | "Hc1" | "Hc-1" | "T1" | "QStartNoAckMode" => "OK",
                        "g" => {
                            return Some(hex(&registers
                                .iter()
                                .flat_map(|v| v.to_le_bytes())
                                .collect::<Vec<_>>()));
                        }
                        _ if s.starts_with('p') => {
                            return Some(
                                number(&s[1..])
                                    .and_then(|i| registers.get(i as usize))
                                    .map(|r| hex(&r.to_le_bytes()))
                                    .unwrap_or_else(|| "E01".into()),
                            );
                        }
                        _ if s.starts_with("qSupported") => {
                            "PacketSize=4000;QStartNoAckMode+;hwbreak+"
                        }
                        _ if s.starts_with([
                            'Z', 'z', 'm', 'M', 'X', 'P', 'G', 's', 'c', 'R', 'k',
                        ]) || s.starts_with("vCont;")
                            || s.starts_with("vFlash")
                            || s.starts_with("qRcmd") =>
                        {
                            "E01"
                        }
                        _ => "",
                    }
                    .into(),
                )
            })?;
            self.local.write_all(&out).await?;
            if let Some(op) = op {
                return Ok(op);
            }
        }
    }
}

struct Session<'a> {
    halt_only: bool,
    stream: wire::DebugLink<'a>,
    instance: Uuid,
    grant: Uuid,
    target: &'static str,
    frame: Value,
    stop: u64,
    seq: u64,
    steps: u64,
    writes: u64,
    registers: Vec<u32>,
}

impl Session<'_> {
    async fn receive(&mut self, op: Option<&Op>) -> Result<()> {
        let f = progress(
            self.stream.read(30),
            || {
                op.map(|cmd| json!(cmd)["op"].clone())
                    .unwrap_or(json!("attach"))
            },
            Some(self.seq),
        )
        .await?;
        if f["instance_id"] != self.instance.to_string() || f["grant"] != self.grant.to_string() {
            return Err(wire::invalid().into());
        }
        if op == Some(&Op::Detach) {
            let d = &f["data"];
            if f["event"] != "debug_result"
                || f["action"] != "interactive"
                || f["released"] != true
                || d["steps"] != self.steps
                || d["writes"] != self.writes
                || d["seq"] != self.seq
                || d["stop"] != self.stop
                || d["running"] != true
                || d["abandoned"] != false
                || d["core"] != 0
            {
                return Err(wire::invalid().into());
            }
            self.frame = f;
            return Ok(());
        }
        let event = f["event"].as_str().ok_or_else(wire::invalid)?;
        let valid = match op {
            None => event == "stopped" && f["reason"] == "attach",
            Some(Op::Step) => event == "stopped" && f["reason"] == "step",
            Some(Op::Poll) => {
                event == "running" || event == "stopped" && f["reason"] == "breakpoint"
            }
            Some(Op::Continue) => event == "running",
            Some(Op::Interrupt) => {
                event == "stopped"
                    && matches!(f["reason"].as_str(), Some("interrupt" | "breakpoint"))
            }
            Some(Op::Read { address, length }) => {
                event == "memory"
                    && f["address"] == *address
                    && f["bytes"].as_array().is_some_and(|v| {
                        v.len() == *length as usize
                            && v.iter().all(|x| x.as_u64().is_some_and(|b| b < 256))
                    })
            }
            Some(Op::Register { index, value }) => {
                event == "stopped"
                    && f["reason"] == "register"
                    && f["registers"][*index as usize] == *value
            }
            Some(Op::Write { address, bytes }) => {
                event == "written" && f["address"] == *address && f["length"] == bytes.len()
            }
            Some(Op::Breakpoint { address, enabled }) => {
                event == "rejected"
                    || event == "breakpoint" && f["address"] == *address && f["enabled"] == *enabled
            }
            _ => false,
        };
        if event == "stopped" {
            if !matches!(op, Some(Op::Register { .. })) {
                self.stop += 1;
            }
            if !self.halt_only {
                let r: Vec<u32> = serde_json::from_value(f["registers"].clone())?;
                if r.len() != 33 || r[0] != 0 || !r[32].is_multiple_of(2) || r[32] != f["pc"] {
                    return Err(wire::invalid().into());
                }
                self.registers = r;
            }
        }
        if !valid
            || f["seq"] != self.seq
            || f["stop"] != self.stop
            || f["core"] != 0
            || f["target"] != self.target
            || (!self.halt_only && !f["driver_us"].is_u64())
            || f["nonce"] == self.frame["nonce"]
            || !serde_json::from_value::<Uuid>(f["nonce"].clone())
                .is_ok_and(|nonce| !nonce.is_nil())
        {
            return Err(wire::invalid().into());
        }
        self.frame = f;
        Ok(())
    }

    async fn issue(&mut self, op: &Op) -> Result<()> {
        let req = json!({"v":1,"instance_id":self.instance,"grant":self.grant,"nonce":self.frame["nonce"],"seq":self.seq,"core":0,"stop":self.stop,"command":op});
        self.stream.write(&req).await?;
        if *op != Op::Detach {
            self.seq += 1;
        }
        self.receive(Some(op)).await?;
        match op {
            Op::Step => self.steps += 1,
            Op::Write { .. } | Op::Register { .. } => self.writes += 1,
            _ => {}
        }
        Ok(())
    }

    async fn execute(&mut self, op: &Op) -> Result<Value> {
        let start = Instant::now();
        if let Op::Read { address, length } = *op {
            let mut bytes = Vec::new();
            let mut driver = 0u64;
            let mut notice = start;
            for offset in (0..length).step_by(4096) {
                self.issue(&Op::Read {
                    address: address + offset,
                    length: (length - offset).min(4096),
                })
                .await?;
                bytes.extend(serde_json::from_value::<Vec<u8>>(
                    self.frame["bytes"].take(),
                )?);
                driver = driver
                    .checked_add(self.frame["driver_us"].as_u64().ok_or_else(wire::invalid)?)
                    .ok_or_else(wire::invalid)?;
                if bytes.len() < length as usize && notice.elapsed() >= Duration::from_secs(1) {
                    eprintln!(
                        "{}",
                        json!({"event":"reading_memory","seq":self.seq,"completed":bytes.len(),"total":length,"elapsed_ms":start.elapsed().as_millis(),"driver_us":driver,"replay":false})
                    );
                    notice = Instant::now();
                }
            }
            self.frame["address"] = json!(address);
            self.frame["bytes"] = json!(bytes);
            self.frame["driver_us"] = json!(driver);
        } else {
            self.issue(op).await?;
        }
        let mut output = self.frame.clone();
        if *op != Op::Detach {
            output["op"] = json!(op)["op"].clone();
            output["elapsed_us"] = json!(start.elapsed().as_micros() as u64);
        }
        Ok(output)
    }
}

enum Input {
    Single(Op),
    Batch(Value),
}

// Preflight the entire batch before issuing the first target request. Each
// operation still consumes its own nonce, including after a successful step.
fn batch(v: &Value, access: Access) -> Option<Vec<Op>> {
    let ops: Vec<Op> = serde_json::from_value(v["operations"].clone()).ok()?;
    if !(1..=16).contains(&ops.len()) || json!({"op":"batch","operations":ops}) != *v {
        return None;
    }
    let mut bytes = 0;
    for op in &ops {
        if !access.allows(op, false) {
            return None;
        }
        bytes += match op {
            Op::Read { length, .. } => *length,
            Op::Write { bytes, .. } => bytes.len() as u32,
            Op::Register { .. } | Op::Breakpoint { .. } | Op::Step => 0,
            _ => return None,
        };
        if bytes > 65536 {
            return None;
        }
    }
    Some(ops)
}

impl Session<'_> {
    async fn run_batch(&mut self, ops: Vec<Op>) -> Result<()> {
        let mut done = 0;
        let mut status = "completed";
        let cancel = tokio::signal::ctrl_c();
        tokio::pin!(cancel);
        for (index, op) in ops.iter().enumerate() {
            let result = {
                let request = self.execute(op);
                tokio::pin!(request);
                tokio::select! {
                    biased;
                    _=&mut cancel=>{status="cancelled";request.await}
                    reply=&mut request=>reply,
                }
            };
            match result {
                Ok(mut frame) => {
                    if frame["event"] == "rejected" {
                        status = "rejected";
                    } else {
                        done += 1;
                    }
                    frame["batch_index"] = json!(index);
                    println!("{frame}");
                    if status != "completed" {
                        break;
                    }
                }
                Err(e) => {
                    println!(
                        "{}",
                        json!({"event":"batch","status":"outcome_unknown","completed":done,"index":index,"replay":false})
                    );
                    return Err(e);
                }
            }
        }
        println!(
            "{}",
            json!({"event":"batch","status":status,"completed":done,"total":ops.len(),"stop":self.stop,"core":0})
        );
        Ok(())
    }
}

fn stdin_lines() -> tokio::sync::mpsc::Receiver<std::io::Result<String>> {
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    std::thread::spawn(move || {
        use std::io::{BufRead, Read};
        let mut input = std::io::stdin().lock();
        loop {
            let mut line = String::new();
            let result = match (&mut input).take(32769).read_line(&mut line) {
                Ok(0) => break,
                Ok(n) if n <= 32768 && line.ends_with('\n') => Ok(line),
                Ok(_) => Err(wire::invalid()),
                Err(e) => Err(e),
            };
            let invalid = result.is_err();
            if tx.blocking_send(result).is_err() || invalid {
                break;
            }
        }
    });
    rx
}

pub(super) async fn run(
    stream: wire::DebugLink<'_>,
    instance: Uuid,
    grant: Uuid,
    access: Access,
    mut listener: Option<TcpListener>,
    interface: &str,
) -> Result<()> {
    let mut s = Session {
        halt_only: access.halt_only,
        stream,
        instance,
        grant,
        target: access.target.name(),
        frame: Value::Null,
        seq: 0,
        steps: 0,
        writes: 0,
        stop: 0,
        registers: Vec::new(),
    };
    s.receive(None).await?;
    if access.halt_only {
        let result = s.execute(&Op::Detach).await?;
        let expected = if s.target == "esp32c3" {
            0x5c25
        } else {
            0xdc25
        };
        if result["interface"] != interface
            || result["data"]["idcode"]
                .as_u64()
                .is_none_or(|v| v > u64::from(u32::MAX) || v & 0x0fffffff != expected)
        {
            return Err(wire::invalid().into());
        }
        println!("{result}");
        return Ok(());
    }
    let mut gdb = None;
    let mut input = listener.is_none().then(stdin_lines);
    if input.is_some() {
        println!("{}", s.frame);
    } else if let Some(slots) = s.frame["breakpoint_capacity"].as_u64() {
        eprintln!("{}", json!({"event":"breakpoint_capacity","slots":slots}));
    }
    let mut running_since = None;
    let mut last_notice = Instant::now();
    loop {
        let running = running_since.is_some();
        let next = async {
            if let Some(socket) = listener.take() {
                println!(
                    "{}",
                    json!({"host":"127.0.0.1","port":socket.local_addr()?.port(),"grant":grant,"stop":s.stop})
                );
                let (local, _) = socket.accept().await?;
                local.set_nodelay(true)?;
                gdb = Some(Gdb {
                    local,
                    parser: Parser::default(),
                });
            }
            if let Some(client) = &mut gdb {
                if running {
                    return tokio::select! {
                        code=client.local.read_u8()=>match code?{3=>Ok(Input::Single(Op::Interrupt)),b'+'=>Ok(Input::Single(Op::Poll)),_=>Err(wire::invalid().into())},
                        _=tokio::time::sleep(Duration::from_millis(25))=>Ok(Input::Single(Op::Poll))
                    };
                }
                return client
                    .next_op(s.target, &s.registers)
                    .await
                    .map(Input::Single);
            }
            let line = tokio::select! {
                line=input.as_mut().unwrap().recv()=>line,
                _=tokio::time::sleep(Duration::from_millis(25)),if running=>return Ok(Input::Single(Op::Poll)),
                _=tokio::signal::ctrl_c()=>return Ok(Input::Single(if running {Op::Interrupt}else{Op::Detach})),
            };
            let Some(line) = line else {
                return Ok(Input::Single(Op::Detach));
            };
            let mut v: Value = serde_json::from_str(&line?)?;
            if v["core"] != 0 || v["stop"] != s.stop {
                return Err("stale command".into());
            }
            let fields = v.as_object_mut().ok_or_else(wire::invalid)?;
            fields.remove("stop");
            fields.remove("core");
            if v["op"] == "batch" {
                return Ok(Input::Batch(v));
            }
            let op: Op = serde_json::from_value(v.clone())?;
            if json!(op) != v {
                return Err(wire::invalid().into());
            }
            Ok(Input::Single(op))
        };
        let mut probe = [0];
        let op = tokio::select! {
            _=s.stream.stream.peek(&mut probe)=>return Err(wire::invalid().into()),
            r=timeout(Duration::from_secs(115),next)=>r??,
        };
        let op = match op {
            Input::Single(op) => op,
            Input::Batch(v) => {
                if !running && let Some(ops) = batch(&v, access) {
                    s.run_batch(ops).await?;
                } else {
                    println!(
                        "{}",
                        json!({"event":"batch","status":"rejected","completed":0,"stop":s.stop,"core":0})
                    );
                }
                continue;
            }
        };
        if !access.allows(&op, running) {
            if let Some(client) = &mut gdb {
                client.reply("E01").await?;
            } else {
                println!("{}", json!({"event":"rejected","stop":s.stop,"core":0}));
            }
            continue;
        }
        let mut v = s.execute(&op).await?;
        if op == Op::Detach {
            if v["interface"] != interface {
                return Err(wire::invalid().into());
            }
            if let Some(client) = &mut gdb {
                client.reply("OK").await?;
            }
            println!("{v}");
            return Ok(());
        }
        if op == Op::Continue {
            running_since = Some(Instant::now());
            last_notice = Instant::now();
        }
        let still_running = v["event"] == "running";
        if running && !still_running {
            v["wait_ms"] = json!(running_since.take().unwrap().elapsed().as_millis());
        }
        if op == Op::Poll && still_running && last_notice.elapsed() < Duration::from_secs(1) {
            continue;
        }
        if still_running {
            last_notice = Instant::now();
            v["running_ms"] = json!(running_since.unwrap().elapsed().as_millis());
        }
        if let Some(client) = &mut gdb {
            eprintln!(
                "{}",
                json!({"event":v["event"],"breakpoints_used":v["breakpoints"].as_array().map(Vec::len),"op":v["op"],"reason":v["reason"],"seq":s.seq,"elapsed_us":v["elapsed_us"],"driver_us":v["driver_us"],"running_ms":v["running_ms"],"wait_ms":v["wait_ms"]})
            );
            if still_running {
                continue;
            }
            let reply = match op {
                Op::Read { .. } => hex(&serde_json::from_value::<Vec<u8>>(v["bytes"].take())?),
                Op::Register { .. } | Op::Write { .. } | Op::Breakpoint { .. } => {
                    if v["event"] == "rejected" {
                        "E01"
                    } else {
                        "OK"
                    }
                    .to_owned()
                }
                _ => if v["reason"] == "interrupt" {
                    "T02thread:1;"
                } else {
                    "T05thread:1;"
                }
                .to_owned(),
            };
            client.reply(&reply).await?;
        } else {
            println!("{v}");
        }
    }
}

#[test]
fn rsp_requests_preserve_byte_order_and_scope() {
    assert_eq!(
        command(b"Pa=78563412"),
        Some(Op::Register {
            index: 10,
            value: 0x12345678
        })
    );
    assert_eq!(
        command(b"X3fc81000,3:\x00\xff#"),
        Some(Op::Write {
            address: 0x3fc81000,
            bytes: vec![0, 255, 35]
        })
    );
    assert_eq!(
        command(b"M3fc81000,2:014a"),
        Some(Op::Write {
            address: 0x3fc81000,
            bytes: vec![1, 74]
        })
    );
    assert_eq!(
        command(b"Z1,42000002,2"),
        Some(Op::Breakpoint {
            address: 0x42000002,
            enabled: true
        })
    );
    assert_eq!(
        command(b"z0,42000002,4"),
        Some(Op::Breakpoint {
            address: 0x42000002,
            enabled: false
        })
    );
    for bad in [
        "P1=ff",
        "Z2,42000002,2",
        "M3fc81000,4:aa",
        "X3fc81000,4:abc",
        "m0,2001",
        "s42",
    ] {
        assert_eq!(command(bad.as_bytes()), None);
    }
}

#[test]
fn batches_check_every_access_and_bound_total_output() {
    let access: Access = serde_json::from_value(json!({"target":"esp32c3"})).unwrap();
    let read = json!({"op":"read","address":0x3fc80000,"length":65536});
    let allowed =
        |operations: Value| batch(&json!({"op":"batch","operations":operations}), access).is_some();
    assert!(allowed(json!([read,{"op":"step"}])));
    assert!(!allowed(json!([read, read])));
    for invalid in [
        json!({"op":"detach"}),
        json!({"op":"register","index":1,"value":2}),
        json!({"op":"continue"}),
        json!({"op":"step","core":1}),
    ] {
        assert!(!allowed(json!([{"op":"step"},invalid])));
    }
}

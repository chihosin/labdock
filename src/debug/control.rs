mod arm;
mod riscv;
mod xtensa;
use super::rsp::Parser;
use crate::{
    Result, hex,
    network::{connect, request},
    wire,
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use uuid::Uuid;

enum Edit {
    Register { index: u8, value: u32 },
    Write { address: u32, bytes: Vec<u8> },
}

fn decode(s: &str) -> Option<Vec<u8>> {
    if !s.bytes().all(|c| c.is_ascii_hexdigit()) || !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

// Only called while stopped. These replies consume no target operation or nonce.
fn monitor(payload: &str, target: &str, pc: u32) -> String {
    let command = (payload.len() <= 2 * "show target".len())
        .then(|| decode(payload))
        .flatten();
    let text = match command.as_deref() {
        Some(b"help") => "help, status, show target, show cores\n".to_string(),
        Some(b"status") => format!("Halted at 0x{pc:08x}\n"),
        Some(b"show target") => format!("Target {target}\n"),
        Some(b"show cores") => "Selected core 0\n".to_string(),
        _ => return "E01".to_string(),
    };
    hex(text.as_bytes())
}

fn edit(packet: &[u8]) -> Option<Edit> {
    fn number(s: &str) -> Option<u32> {
        u32::from_str_radix(s, 16).ok()
    }
    if let Some(raw) = packet.strip_prefix(b"X") {
        let pos = raw.iter().position(|&v| v == b':')?;
        let (a, n) = std::str::from_utf8(&raw[..pos]).ok()?.split_once(',')?;
        let bytes = &raw[pos + 1..];
        return (bytes.len() == number(n)? as usize).then_some(Edit::Write {
            address: number(a)?,
            bytes: bytes.to_vec(),
        });
    }
    let s = std::str::from_utf8(packet).ok()?;
    Some(match s {
        _ if s.starts_with('P') => {
            let (r, v) = s[1..].split_once('=')?;
            Edit::Register {
                index: u8::try_from(number(r)?).ok()?,
                value: u32::from_le_bytes(decode(v)?.try_into().ok()?),
            }
        }
        _ if s.starts_with('M') => {
            let (a, rest) = s[1..].split_once(',')?;
            let (n, data) = rest.split_once(':')?;
            let bytes = decode(data)?;
            if bytes.len() != number(n)? as usize {
                return None;
            }
            Edit::Write {
                address: number(a)?,
                bytes,
            }
        }
        _ => return None,
    })
}

async fn progress<T>(
    future: impl std::future::Future<Output = T>,
    operation: impl Fn() -> Value,
    seq: Option<u64>,
) -> T {
    let start = std::time::Instant::now();
    tokio::pin!(future);
    loop {
        tokio::select! {
            result=&mut future=>return result,
            _=tokio::time::sleep(Duration::from_secs(1))=>{
                let notice=json!({"event":"waiting_for_reply","op":operation(),"seq":seq,
                    "elapsed_ms":start.elapsed().as_millis(),"replay":false});
                eprintln!("{notice}");
            }
        }
    }
}

struct Gdb {
    local: TcpStream,
    parser: Parser,
}

impl Gdb {
    async fn reply(&mut self, body: &str) -> Result<()> {
        let mut out = Vec::new();
        self.parser.reply(body, &mut out);
        self.local.write_all(&out).await?;
        Ok(())
    }

    async fn decision(&mut self, stop: &Value) -> Result<bool> {
        let registers: Vec<u32> = serde_json::from_value(stop["registers"].clone())?;
        let xtensa = stop["target"] == "esp32s3";
        let (base, words) = if xtensa {
            (
                stop["sp"].as_u64().ok_or("missing SP")? as usize - 16,
                &stop["spill"],
            )
        } else if let Some(policy) = stop.get("riscv") {
            (
                policy["address"].as_u64().ok_or("missing RAM address")? as usize,
                &stop["ram"],
            )
        } else if stop["target"] == "esp32c3" {
            (0x3fc8b798, &stop["ram"])
        } else {
            (0x4080ce80, &stop["ram"])
        };
        let memory: Vec<u32> = serde_json::from_value(words.clone())?;
        let ram: Vec<_> = memory.iter().flat_map(|v| v.to_le_bytes()).collect();
        loop {
            let b = self.local.read_u8().await?;
            let mut out = Vec::new();
            let mut action = None;
            self.parser.parse(b, &mut out, |packet| {
                let cmd = std::str::from_utf8(packet).unwrap_or("invalid");
                let reply = match cmd {
                    "?" | "\x03" => "T05thread:1;",
                    "qC" => "QC1",
                    "qAttached" => "1",
                    "qfThreadInfo" => "m1",
                    "qsThreadInfo" => "l",
                    "vCont?" => "vCont;s",
                    "Hg0" | "Hc0" | "Hg1" | "Hc1" | "Hc-1" | "T1" | "QStartNoAckMode" => "OK",
                    "g" if xtensa => return Some(xtensa::packet(stop, None)),
                    "g" => {
                        return Some(hex(&registers
                            .iter()
                            .flat_map(|v| v.to_le_bytes())
                            .collect::<Vec<_>>()));
                    }
                    "s" | "vCont;s" | "vCont;s:1" | "vCont;s:1;c" if can_step(stop) => {
                        action = Some(true);
                        return None;
                    }
                    "D" | "D;1" => {
                        action = Some(false);
                        return None;
                    }
                    _ if cmd.starts_with("qSupported") => "PacketSize=4000;QStartNoAckMode+",
                    _ if xtensa && cmd.starts_with('p') => {
                        return Some(
                            usize::from_str_radix(&cmd[1..], 16)
                                .map(|i| xtensa::packet(stop, Some(i)))
                                .unwrap_or_else(|_| "E01".into()),
                        );
                    }
                    _ if cmd.starts_with('p') => {
                        return Some(
                            usize::from_str_radix(&cmd[1..], 16)
                                .ok()
                                .and_then(|id| registers.get(id))
                                .map(|v| hex(&v.to_le_bytes()))
                                .unwrap_or_else(|| "E01".into()),
                        );
                    }
                    _ if cmd.starts_with('m') => {
                        return Some(
                            memory_read(base, &ram, &cmd[1..]).unwrap_or_else(|| "E01".into()),
                        );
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
                Some(reply.to_owned())
            })?;
            self.local.write_all(&out).await?;
            if let Some(step) = action {
                return Ok(step);
            }
        }
    }
}

fn memory_read(base: usize, ram: &[u8], cmd: &str) -> Option<String> {
    let (addr, len) = cmd.split_once(',')?;
    let offset = usize::from_str_radix(addr, 16).ok()?.checked_sub(base)?;
    let end = offset.checked_add(usize::from_str_radix(len, 16).ok()?)?;
    Some(hex(ram.get(offset..end)?))
}

fn can_step(stop: &Value) -> bool {
    if let Some(policy) = stop.get("riscv") {
        matches!((stop["stop"].as_u64(),policy["steps"].as_u64()),(Some(n),Some(limit)) if n>0 && n<=limit && limit<=16)
    } else if stop["target"] == "esp32s3" {
        matches!((stop["stop"].as_u64(),stop["steps"].as_u64()),(Some(n),Some(limit)) if n>0 && n<=limit && limit<=16)
    } else {
        stop["stop"] == 1
    }
}

fn valid(
    frame: &Value,
    instance: Uuid,
    grant: Uuid,
    stop: u32,
    target: &str,
    initial: Option<(u32, u32)>,
) -> bool {
    let c3 = target == "esp32c3";
    let marker = if c3 { 0x420031dc } else { 0x42002d48 };
    let pc = marker + 4 * (stop - 1);
    let regs = &frame["registers"];
    let (ra, stack) = if c3 {
        (0x420008be, 0x3fc89720..0x3fc8a720)
    } else {
        (0x42000018, 0x4080ad60..0x4080bd60)
    };
    if (c3 || frame.get("target").is_some()) && frame["target"] != target
        || regs[1] != ra
        || !regs[2].as_u64().is_some_and(|s| stack.contains(&s))
    {
        return false;
    }
    if let Some((a0, sp)) = initial {
        if regs[10] != a0.wrapping_add(1) || regs[2] != sp || (c3 && frame["ram"] != json!([a0])) {
            return false;
        }
    } else if frame["ram"] != json!([]) {
        return false;
    }
    frame["event"] == "stopped"
        && frame["core"] == 0
        && frame["stop"] == stop
        && frame["grant"] == grant.to_string()
        && frame["instance_id"] == instance.to_string()
        && frame["pc"] == pc
        && frame["registers"][32] == pc
        && frame["registers"].as_array().is_some_and(|r| {
            r.len() == 33
                && r[0] == 0
                && r.iter()
                    .all(|v| v.as_u64().is_some_and(|n| n <= u32::MAX as u64))
        })
        && (c3
            || frame["ram"].as_array().is_some_and(|r| {
                r.len() == if stop == 1 { 0 } else { 64 }
                    && r.iter()
                        .enumerate()
                        .all(|(i, v)| *v == 0xc6000000u32 ^ (i as u32).wrapping_mul(0x9e3779b9))
            }))
}

async fn input(stop: &Value, explicit: bool) -> Result<Value> {
    println!("{stop}");
    let (sender, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        use std::io::{BufRead, Read};
        let mut line = String::new();
        let _ = sender.send(
            std::io::stdin()
                .lock()
                .take(1025)
                .read_line(&mut line)
                .map(|_| line),
        );
    });
    let line = rx.await??;
    if line.is_empty() {
        if explicit {
            return Err("explicit detach required".into());
        }
        return Ok(json!({"op":"detach","stop":stop["stop"],"core":stop["core"]}));
    }
    if line.len() > 1024 || !line.ends_with('\n') {
        return Err("invalid command".into());
    }
    Ok(serde_json::from_str(&line)?)
}
async fn native(stop: &Value) -> Result<bool> {
    let cmd = input(stop, stop["target"] == "esp32s3").await?;
    if cmd["core"] != stop["core"]
        || cmd["stop"] != stop["stop"]
        || cmd.as_object().is_none_or(|m| m.len() != 3)
    {
        return Err("stale or invalid command".into());
    }
    match cmd["op"].as_str() {
        Some("step") if can_step(stop) => Ok(true),
        Some("detach") => Ok(false),
        _ => Err("unsupported command".into()),
    }
}

pub(crate) async fn run(
    addr: &str,
    controller: String,
    interface: String,
    (target, core): (&str, Option<u8>),
    grant: Uuid,
    mut policy: super::arm::Policy,
    mut listener: Option<TcpListener>,
) -> Result<()> {
    let target = crate::physical_target(target);
    let action = policy.action();
    if target != "esp32s3" && core.is_some() {
        return Err("explicit --core required only for S3 sessions".into());
    }
    if action != "session" && target != "nrf54l15" {
        return Err("exit policy only supported on R2".into());
    }
    let inv = request(addr, json!({"v":1,"op":"list"})).await?;
    let instance: Uuid = serde_json::from_value(inv["instance_id"].clone())?;
    let (row, interface) = crate::labels::select(&inv, &interface)?;
    if let Some(edits) = row.get("edits") {
        policy.edits = serde_json::from_value(edits.clone())?;
        if target != "nrf54l15" || !policy.edits.valid() {
            return Err("invalid ARM permissions".into());
        }
    }
    let access = row
        .get("access")
        .map(|v| serde_json::from_value::<crate::debug::riscv::Access>(v.clone()))
        .transpose()?;
    let dual = target == "esp32s3" && core.is_none();
    let action = if dual {
        if access.is_some()
            || row.get("core").is_some()
            || !inv["features"]
                .as_array()
                .is_some_and(|f| f.iter().any(|v| v == "v2_s3_dual"))
        {
            return Err("dual S3 grant or explicit --core required".into());
        }
        "dual"
    } else if let Some(a) = access {
        if !a.valid()
            || a.target.name() != target
            || action != "session"
            || (a.halt_only && listener.is_some())
        {
            return Err("invalid interactive grant".into());
        }
        "interactive"
    } else {
        action
    };
    if !matches!(target, "esp32c3" | "esp32s3" | "esp32c6" | "nrf54l15")
        || core.is_some_and(|id| row["core"] != id)
        || !super::physical_inventory(&inv)
        || grant.is_nil()
        || instance.is_nil()
        || row["target"] != target
        || row["identity"] != interface
        || row["strong_identity"] != true
        || row["grant"] != grant.to_string()
        || row["capabilities"] != json!([action])
    {
        return Err("unapproved session".into());
    }
    let app = row
        .get("riscv")
        .map(|v| serde_json::from_value::<crate::debug::riscv::Policy>(v.clone()))
        .transpose()?;
    let steps = if let Some(policy) = app {
        if !policy.valid() || policy.name() != target {
            return Err("invalid RISC-V grant".into());
        }
        u32::from(policy.steps)
    } else if core.is_some() {
        row["steps"]
            .as_u64()
            .filter(|v| (1..=16).contains(v))
            .ok_or("invalid S3 step grant")? as u32
    } else {
        1
    };
    let mut stream = connect(addr).await?;
    let mut unknown = format!("outcome_unknown for {grant}, do not replay");
    if let Some(id) = core {
        unknown.push_str(&format!(
            ", S3 core {id} may be halted, reconcile before reconnecting"
        ));
    }
    let mut req = json!({"v":1,"op":"debug_once","action":action,"target":target,
        "controller":controller,"grant":grant,"expected_instance_id":instance,"expected_identity":interface,"interface":interface});
    if let Some(id) = core {
        req["core"] = json!(id);
    }
    if dual {
        let limits: [u8; 2] = serde_json::from_value(row["steps"].clone())?;
        if limits.iter().any(|n| *n > 16) {
            return Err("invalid per-core budget".into());
        }
        wire::send(&mut stream,&json!({"v":1,"op":"upgrade","version":2,"purpose":"s3_dual","expected_instance_id":instance})).await?;
        if wire::receive(&mut stream, 15).await?
            != json!({"v":1,"event":"upgraded","version":2,"purpose":"s3_dual","instance_id":instance})
        {
            return Err("S3 upgrade rejected before attach".into());
        }
        let mut link = wire::DebugLink::new(&mut stream, true, true);
        unknown.push_str(", check both S3 cores and the host receipt");
        link.write(&req).await.map_err(|_| unknown.clone())?;
        return xtensa::dual(link, instance, grant, &interface, limits, listener)
            .await
            .map_err(|e| format!("{unknown}: {e}").into());
    }
    if let Some(access) = access {
        let v2 = inv["features"]
            .as_array()
            .is_some_and(|v| v.iter().any(|f| f == "v2_riscv_debug"));
        if v2 {
            wire::send(&mut stream,&json!({"v":1,"op":"upgrade","version":2,"purpose":"riscv_debug","expected_instance_id":instance})).await?;
            if wire::receive(&mut stream, 15).await?
                != json!({"v":1,"event":"upgraded","version":2,"purpose":"riscv_debug","instance_id":instance})
            {
                return Err("debug upgrade rejected before attach".into());
            }
        }
        let mut link = wire::DebugLink::new(&mut stream, true, v2);
        link.write(&req).await.map_err(|_| unknown.clone())?;
        return riscv::run(link, instance, grant, access, listener, &interface)
            .await
            .map_err(|e| format!("{unknown}: {e}").into());
    }
    wire::send(&mut stream, &req)
        .await
        .map_err(|_| unknown.clone())?;
    if target == "nrf54l15" {
        return arm::control(stream, instance, grant, &interface, policy, listener)
            .await
            .map_err(|e| format!("{unknown}: {e}").into());
    }
    let mut gdb: Option<Gdb> = None;
    let mut issued = 0;
    let mut initial = None;
    let mut last_pc = Value::Null;
    let mut nonces = Vec::new();
    for stop in 1..=steps + 1 {
        let state = wire::receive(&mut stream, 20)
            .await
            .map_err(|_| unknown.clone())?;
        let approved = if let Some(policy) = app {
            let pc = state["pc"].as_u64();
            let word = |v: &Value| v.as_u64().is_some_and(|n| n <= u32::MAX as u64);
            state["event"] == "stopped"
                && state["stop"] == stop
                && state["core"] == 0
                && state["grant"] == grant.to_string()
                && state["instance_id"] == instance.to_string()
                && state["target"] == target
                && state["riscv"] == json!(policy)
                && state["cause"] == if stop == 1 { 2 } else { 4 }
                && pc.is_some_and(|v| {
                    v.is_multiple_of(2) && (stop != 1 || v == u64::from(policy.breakpoint))
                })
                && state["registers"].as_array().is_some_and(|r| {
                    r.len() == 33 && r[0] == 0 && r[32] == state["pc"] && r.iter().all(word)
                })
                && state["ram"]
                    .as_array()
                    .is_some_and(|r| r.len() == usize::from(policy.words) && r.iter().all(word))
        } else {
            match core {
                None => {
                    state.get("riscv").is_none()
                        && valid(&state, instance, grant, stop, target, initial)
                }
                Some(id) => {
                    state["event"] == "stopped"
                        && state["stop"] == stop
                        && state["grant"] == grant.to_string()
                        && state["instance_id"] == instance.to_string()
                        && state.get("riscv").is_none()
                        && super::xtensa::valid_stop(&state, id, steps)
                }
            }
        };
        let nonce =
            serde_json::from_value::<Uuid>(state["nonce"].clone()).map_err(|_| unknown.clone())?;
        if !approved || nonce.is_nil() || nonces.contains(&nonce) {
            return Err(unknown.into());
        }
        nonces.push(nonce);
        if app.is_some() {
            last_pc = state["pc"].clone();
        }
        if app.is_none() && core.is_none() && stop == 1 {
            initial = Some((
                serde_json::from_value(state["registers"][10].clone())?,
                serde_json::from_value(state["registers"][2].clone())?,
            ));
        }
        let next = async {
            if let Some(socket) = listener.take() {
                println!(
                    "{}",
                    json!({"host":"127.0.0.1","port":socket.local_addr()?.port(),"grant":grant,"stop":stop})
                );
                let (local, _) = socket.accept().await?;
                local.set_nodelay(true)?;
                gdb = Some(Gdb {
                    local,
                    parser: Parser::default(),
                });
            }
            if let Some(client) = &mut gdb {
                if stop > 1 {
                    client.reply("T05thread:1;").await?;
                }
                client.decision(&state).await
            } else {
                native(&state).await
            }
        };
        let mut probe = [0u8; 1];
        let step = tokio::select! {
            _=stream.peek(&mut probe)=>return Err(unknown.into()),
            decision=timeout(Duration::from_secs(10),next)=>decision
                .map_err(|_| format!("{unknown}, session expired"))?
                .map_err(|e| format!("{unknown}: {e}"))?,
        };
        if step {
            issued += 1;
        }
        wire::send(&mut stream,&json!({"v":1,"op":if step{"step"}else{"detach"},"core":state["core"],"stop":stop,"grant":grant,"nonce":state["nonce"]})).await.map_err(|_|unknown.clone())?;
        if !step {
            break;
        }
    }
    let end = wire::receive(&mut stream, 20)
        .await
        .map_err(|_| unknown.clone())?;
    if end["event"] != "debug_result"
        || end["grant"] != grant.to_string()
        || end["instance_id"] != instance.to_string()
        || end["action"] != "session"
        || end["interface"] != interface
        || end["released"] != true
        || end["data"]["abandoned"] != false
        || match core {
            Some(id) => {
                end["data"]["core"] != id
                    || end["data"]["running"] != true
                    || end["data"]["steps"] != issued
            }
            None if app.is_some() => {
                end["data"]["core"] != 0
                    || end["data"]["running"] != true
                    || end["data"]["steps"] != issued
                    || end["data"]["riscv"] != row["riscv"]
                    || end["data"]["pc"] != last_pc
            }
            None if target == "esp32c3" => {
                let data = &end["data"];
                let step = &data["step"];
                let (a0, sp) = initial.ok_or_else(|| unknown.clone())?;
                data["core"] != 0
                    || data["running"] != true
                    || if issued == 0 {
                        step["detached"] != true
                    } else {
                        step["cause"] != 4
                            || step["pc"] != json!([0x420031dc, 0x420031e0])
                            || step["a0"] != json!([a0, a0.wrapping_add(1)])
                            || step["ram"] != json!([a0])
                            || step["ra"] != 0x420008be
                            || step["sp"] != sp
                    }
            }
            None => {
                let step = &end["data"]["operation"]["step"];
                let (a0, sp) = initial.ok_or_else(|| unknown.clone())?;
                crate::debug::riscv::validate_c6(&end["data"], issued != 0).is_err()
                    || (issued != 0 && (step["a0"][0] != a0 || step["sp"] != sp))
            }
        }
    {
        return Err(unknown.into());
    }
    if let Some(mut client) = gdb {
        client.reply("OK").await?;
    }
    println!("{end}");
    Ok(())
}

pub(crate) fn decision(snapshot: &Value, cmd: &Value) -> Option<bool> {
    if cmd.as_object()?.len() != 6
        || cmd["v"] != 1
        || cmd["grant"] != snapshot["grant"]
        || cmd["nonce"] != snapshot["nonce"]
        || cmd["stop"] != snapshot["stop"]
        || cmd["core"] != snapshot["core"]
    {
        return None;
    }
    match cmd["op"].as_str()? {
        "step" if can_step(snapshot) => Some(true),
        "detach" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn s3_grant_binds_budget_and_core() {
        let mut cmd = json!({"v":1,"op":"step","stop":2,"core":1,"grant":Uuid::new_v4(),"nonce":Uuid::new_v4()});
        let mut state = cmd.clone();
        state["target"] = json!("esp32s3");
        state["steps"] = json!(2);
        assert_eq!(decision(&state, &cmd), Some(true));
        cmd["core"] = json!(0);
        assert_eq!(decision(&state, &cmd), None);
        cmd["core"] = json!(1);
        state["stop"] = json!(3);
        assert_eq!(decision(&state, &cmd), None);
        cmd["stop"] = json!(3);
        assert_eq!(decision(&state, &cmd), None);
        cmd["op"] = json!("detach");
        assert_eq!(decision(&state, &cmd), Some(false));
    }

    #[test]
    fn one_command_per_stop() {
        let mut cmd = json!({"v":1,"op":"step","stop":1,"core":0,"grant":Uuid::new_v4(),"nonce":Uuid::new_v4()});
        let first = cmd.clone();
        assert_eq!(decision(&first, &cmd), Some(true));
        for (k, v) in [
            ("op", json!("resume")),
            ("nonce", json!(Uuid::new_v4())),
            ("grant", json!(Uuid::new_v4())),
            ("stop", json!(2)),
            ("core", json!(1)),
            ("extra", json!(1)),
        ] {
            let mut wrong = cmd.clone();
            wrong[k] = v;
            assert_eq!(decision(&first, &wrong), None);
        }
        cmd["stop"] = json!(2);
        let second = cmd.clone();
        assert_eq!(decision(&second, &cmd), None);
        cmd["op"] = json!("detach");
        assert_eq!(decision(&second, &cmd), Some(false));
        assert_eq!(
            memory_read(0x4080ce80, &[1, 2, 3, 4], "4080ce81,2"),
            Some("0203".into())
        );
        for bad in [
            "4080ce7f,1",
            "4080ce84,1",
            "60008048,4",
            "4080ce81,ffffffffffffffff",
        ] {
            assert_eq!(memory_read(0x4080ce80, &[1, 2, 3, 4], bad), None);
        }
    }
}

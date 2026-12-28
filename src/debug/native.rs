use super::Session;
use crate::{
    Result,
    network::{connect, request},
    service::error,
    wire,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};
use uuid::Uuid;

const LIMIT: usize = 16384;

async fn receive(stream: &mut TcpStream, kind: u8) -> io::Result<(u64, Value)> {
    timeout(Duration::from_secs(45), async {
        let len = stream.read_u32().await? as usize;
        if !(13..=LIMIT + 12).contains(&len) || stream.read_u32().await? != (kind as u32) << 24 {
            return Err(wire::invalid());
        }
        let id = stream.read_u64().await?;
        let mut payload = vec![0; len - 12];
        stream.read_exact(&mut payload).await?;
        let msg: Value = serde_json::from_slice(&payload)?;
        if !msg.is_object() || id == 0 {
            return Err(wire::invalid());
        }
        Ok((id, msg))
    })
    .await?
}

async fn send(stream: &mut TcpStream, kind: u8, id: u64, msg: &Value) -> io::Result<()> {
    let mut bytes = vec![0; 16];
    serde_json::to_writer(&mut bytes, msg)?;
    let len = bytes.len() - 4;
    if len > LIMIT + 12 {
        return Err(wire::invalid());
    }
    bytes[..4].copy_from_slice(&(len as u32).to_be_bytes());
    bytes[4] = kind;
    bytes[8..16].copy_from_slice(&id.to_be_bytes());
    timeout(Duration::from_secs(15), stream.write_all(&bytes)).await??;
    Ok(())
}

pub(super) async fn serve(
    stream: &mut TcpStream,
    session: &mut Session,
    session_id: Uuid,
) -> io::Result<()> {
    let mut last = 0;
    loop {
        let (id, msg) = receive(stream, 4).await?;
        let start = Instant::now();
        let mut result = if id <= last
            || msg.get("id").is_some_and(|v| *v != id)
            || msg["session"] != session_id.to_string()
        {
            error("stale_operation")
        } else {
            last = id;
            if msg["op"] == "read_bulk" {
                if session.running || msg["stop"] != session.stop {
                    error("stale_stop")
                } else if msg["address"] != super::RAM
                    || msg["length"] != super::RAM_LEN
                    || ((session.cores > 1 || msg.get("core").is_some())
                        && msg["core"]
                            .as_u64()
                            .is_none_or(|c| c >= session.cores as u64))
                {
                    error("invalid_range")
                } else {
                    let memory = Session::ram(super::RAM, super::RAM_LEN).unwrap();
                    let digest = crate::hex(&Sha256::digest(&memory));
                    for (index, chunk) in memory.chunks(wire::CHUNK).enumerate() {
                        let mut data = Vec::with_capacity(20 + chunk.len());
                        data.extend(((chunk.len() + 16) as u32).to_be_bytes());
                        data.extend([6, 0, 0, 0]);
                        data.extend(id.to_be_bytes());
                        data.extend(((index * wire::CHUNK) as u32).to_be_bytes());
                        data.extend(chunk);
                        timeout(Duration::from_secs(15), stream.write_all(&data)).await??;
                    }
                    json!({"event":"bulk","length":memory.len(),"stop":session.stop,"sha256":digest})
                }
            } else {
                session.operate(&msg)
            }
        };
        result["backend_ns"] = json!(start.elapsed().as_nanos());
        result["session"] = json!(session_id);
        send(stream, 5, id, &result).await?;
        if result["event"] == "detached" {
            return Ok(());
        }
    }
}

fn valid_chain(target: &str, data: &Value) -> bool {
    let Some(cores) = data["cores"].as_array() else {
        return false;
    };
    if data["target"] != target {
        return false;
    }
    match target {
        "esp32c3" => cores.len() == 1 && cores[0]["core"] == 0 && cores[0]["idcode"] == 0x5c25,
        "esp32s3" => {
            cores.len() == 2
                && cores.iter().enumerate().all(|(id, c)| {
                    c["core"] == id
                        && c["idcode"] == 0x120034e5
                        && c["power"].as_u64().is_some_and(|n| n <= 255)
                })
        }
        _ => false,
    }
}

pub async fn client(
    addr: &str,
    controller: String,
    interface: String,
    target: String,
    once: Option<String>,
    core: Option<u8>,
    (mut summary, check): (Option<&mut crate::agent::Run>, bool),
) -> Result<()> {
    let inventory = request(addr, json!({"v":1,"op":"list"})).await?;
    if let Some(op) = once {
        if check && let Some(run) = summary.as_deref_mut() {
            run.summary["check"] = json!("blocked");
        }
        if !super::physical_inventory(&inventory) {
            return Err("unsupported: physical debug".into());
        }
        let instance: Uuid = serde_json::from_value(inventory["instance_id"].clone())?;
        let (device, interface) = crate::labels::select(&inventory, &interface)?;
        if let Some(run) = summary.as_deref_mut() {
            run.summary["stage"] = json!("inventory");
            if device["discovery_state"] != "fresh" {
                if check {
                    run.summary["check"] = json!("unknown");
                }
                return Err("unknown".into());
            }
            run.bind(&inventory, device, addr)?;
            if device["pending"] == true || !device["operation"].is_null() {
                return Err("busy".into());
            }
        }
        let target = crate::physical_target(&target);
        let needs_core = target == "esp32s3" && matches!(op.as_str(), "step" | "snapshot");
        if !matches!(
            (target, op.as_str()),
            ("nrf54l15", "inspect" | "reset" | "digest")
                | ("esp32c3" | "esp32s3", "step" | "inspect")
                | ("esp32s3", "snapshot" | "dual-snapshot")
                | ("esp32c6", "step")
                | ("esp", "rom-reset")
        ) || needs_core != core.is_some()
            || core.is_some_and(|id| device["core"] != id)
            || device["strong_identity"] != true
            || device["identity"] != interface
            || device["target"] != target
            || device["capabilities"] != json!([op])
        {
            return Err("operation not granted".into());
        }
        let grant: Uuid = serde_json::from_value(device["grant"].clone())?;
        if grant.is_nil() || instance.is_nil() {
            return Err("invalid debug identity".into());
        }
        if let Some(run) = summary.as_deref_mut() {
            run.summary["action"] = json!(op);
            run.summary["chip"] = json!(target);
            run.summary["core"] = json!(core);
            run.detail["grant"] = json!(grant);
            if let Some(id) = run.selection {
                let selection = crate::agent::load(id)?;
                if selection["summary"]["check"] == "ready"
                    && (selection["detail"]["grant"] != json!(grant)
                        || selection["summary"]["action"] != op
                        || selection["summary"]["chip"] != target
                        || selection["summary"]["core"] != json!(core))
                {
                    return Err("blocked".into());
                }
            }
            if check {
                run.summary["check"] = json!("ready");
                run.summary["runtime"] = json!(["lease", "handle", "grant"]);
                return Ok(());
            }
            run.summary["stage"] = json!("debug");
            run.summary["health"] = json!("unknown");
            run.summary["released"] = Value::Null;
        }
        let mut stream = connect(addr).await?;
        let mut req = json!({"v":1,"op":"debug_once","action":op,"controller":controller,"interface":interface,
            "target":target,"expected_identity":device["identity"],"expected_instance_id":instance,"grant":grant});
        if let Some(id) = core {
            req["core"] = json!(id);
        }
        let unknown = format!("outcome_unknown for {grant}, do not replay");
        if let Some(run) = summary.as_deref_mut() {
            run.delivery = crate::agent::Delivery::Unknown;
            run.save()?;
        }
        wire::send(&mut stream, &req)
            .await
            .map_err(|_| unknown.clone())?;
        let report = wire::receive(&mut stream, if op == "digest" { 320 } else { 30 })
            .await
            .map_err(|_| unknown.clone())?;
        if let Some(run) = summary.as_deref_mut() {
            run.detail["debug"] = report.clone();
        }
        if report["event"] == "error" {
            return Err(report.to_string().into());
        }
        if report["event"] != "debug_result"
            || report["grant"] != grant.to_string()
            || report["instance_id"] != instance.to_string()
            || report["released"] != true
            || report["action"] != op
            || report["interface"] != interface
            || !report["data"].is_object()
            || core.is_some_and(|id| {
                let v = &report["data"];
                v["core"] != id
                    || v["running"] != true
                    || v["before"]["core"] != id
                    || !v["before"]["pc"].is_u64()
                    || v["step"] != (op == "step")
                    || (op == "step"
                        && (v["after"]["core"] != id
                            || v["after"]["cause"] != 1
                            || !v["after"]["pc"].is_u64()
                            || v["after"]["pc"] == v["before"]["pc"]))
            })
            || (op == "dual-snapshot" && !crate::debug::xtensa::valid_pair(&report["data"]))
            || (op == "inspect"
                && matches!(target, "esp32c3" | "esp32s3")
                && !valid_chain(target, &report["data"]))
            || (op == "step"
                && target == "esp32c3"
                && (report["data"]["core"] != 0
                    || report["data"]["running"] != true
                    || report["data"]["step"]["cause"] != 4
                    || report["data"]["step"]["pc"] != json!([0x420031dc, 0x420031e0])))
            || (op == "rom-reset"
                && (target != "esp"
                    || report["data"]["reset"] != true
                    || (device.get("wake_target").is_some()
                        && report["data"]["chip"] != device["wake_target"])
                    || report["data"]["address"] != device["address"]
                    || report["data"]["size"] != device["size"]
                    || !report["data"]["address"].as_u64().is_some_and(|a| {
                        a.is_multiple_of(4096)
                            && a.checked_add(report["data"]["size"].as_u64().unwrap_or(u64::MAX))
                                .is_some_and(|end| end <= 0x400000)
                    })
                    || !matches!(
                        report["data"]["chip"].as_str(),
                        Some("esp32c3" | "esp32s3" | "esp32c6")
                    )
                    || !report["data"]["size"]
                        .as_u64()
                        .is_some_and(|v| (4096..=0x400000).contains(&v) && v.is_multiple_of(4096))
                    || !report["data"]["md5"].as_str().is_some_and(|v| {
                        v.len() == 32 && v.bytes().all(|b| b.is_ascii_hexdigit())
                    })))
            || (op == "digest"
                && (target != "nrf54l15"
                    || report["data"]["running"] != true
                    || report["data"]["address"]
                        != device.get("address").cloned().unwrap_or(json!(0x20000))
                    || device
                        .get("size")
                        .is_some_and(|n| report["data"]["size"] != *n)
                    || !matches!(report["data"]["address"].as_u64(), Some(0 | 0x20000))
                    || (report["data"]["address"] == 0 && device.get("size").is_none())
                    || report["data"]["power_released"] != true
                    || report["data"]["disconnected"] != true
                    || !report["data"]["size"].as_u64().is_some_and(|n| {
                        u32::try_from(n).is_ok_and(|size| {
                            crate::image::rram_extent(report["data"]["address"] == 0, size)
                        })
                    })
                    || !report["data"]["sha256"].as_str().is_some_and(|h| {
                        h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())
                    })))
            || match (target, op.as_str()) {
                ("nrf54l15", "inspect") => {
                    crate::debug::arm::validate_r2(&report["data"], "r2-ficr", false).is_err()
                }
                ("nrf54l15", "reset") => {
                    crate::debug::arm::validate_r2(&report["data"], "r2-reset", true).is_err()
                }
                ("esp32c6", "step") => {
                    crate::debug::riscv::validate_c6(&report["data"], true).is_err()
                }
                _ => false,
            }
        {
            return Err(unknown.into());
        }
        if let Some(run) = summary {
            let data = &report["data"];
            let step = &data["operation"]["step"];
            let pc = [
                &data["after"]["pc"],
                &step["pc"][1],
                &data["step"]["pc"][1],
                &data["pc"],
            ]
            .into_iter()
            .find_map(Value::as_u64);
            let cause = [
                &step["cause"],
                &data["after"]["cause"],
                &data["cause_after"],
                &data["step"]["cause"],
            ]
            .into_iter()
            .find_map(Value::as_u64);
            let slots = data["breakpoints"].as_array().map(Vec::len);
            run.summary["pc"] = json!(pc);
            run.summary["exception"] = json!(cause);
            run.summary["reason"] = json!(op);
            run.summary["breakpoints"] = json!(slots);
            run.summary["released"] = json!(true);
            run.summary["exit"] = json!("detach");
            run.summary["running"] = json!(
                data["running"]
                    .as_bool()
                    .or(data["exit"]["running"].as_bool())
            );
            run.delivery = crate::agent::Delivery::Acknowledged;
            if slots.is_some_and(|n| n > 0) {
                return Err("incomplete".into());
            }
            return Ok(());
        }
        println!("{report}");
        return Ok(());
    }
    if inventory["fixture_only"] != true
        || !inventory["features"]
            .as_array()
            .is_some_and(|features| features.iter().any(|v| v == "fixture_debug"))
    {
        return Err("unsupported: native debug".into());
    }
    let mut stream = connect(addr).await?;
    wire::send(&mut stream,&json!({"v":1,"op":"upgrade","version":2,"purpose":"fixture_debug",
        "controller":controller,"interface":interface,"target":target,"expected_instance_id":inventory["instance_id"]})).await?;
    let ready = wire::receive(&mut stream, 30).await?;
    if ready["event"] != "upgraded"
        || ready["version"] != 2
        || ready["purpose"] != "fixture_debug"
        || ready["instance_id"] != inventory["instance_id"]
        || !ready["session"].is_string()
    {
        return Err("debug admission refused".into());
    }
    println!("{ready}");
    let mut input = BufReader::new(tokio::io::stdin());
    loop {
        let mut line = Vec::new();
        let n = (&mut input)
            .take(LIMIT as u64)
            .read_until(b'\n', &mut line)
            .await?;
        if n == 0 {
            return Ok(());
        }
        if n >= LIMIT {
            return Err("command too large".into());
        }
        let mut cmd: Value = serde_json::from_slice(&line)?;
        let id = cmd["id"]
            .as_u64()
            .filter(|i| *i > 0)
            .ok_or("positive id required")?;
        if cmd.get("session").is_some_and(|s| s != &ready["session"]) {
            return Err("wrong session".into());
        }
        cmd["session"] = ready["session"].clone();
        send(&mut stream, 4, id, &cmd)
            .await
            .map_err(|_| "outcome_unknown")?;
        let (got, mut reply) = timeout(Duration::from_secs(45), response(&mut stream, id, &cmd))
            .await
            .map_err(|_| "outcome_unknown")?
            .map_err(|_| "outcome_unknown")?;
        if got != id || reply["session"] != ready["session"] {
            return Err("outcome_unknown".into());
        }
        reply["id"] = json!(id);
        println!("{reply}");
        if reply["event"] == "detached" {
            return Ok(());
        }
    }
}

async fn response(stream: &mut TcpStream, id: u64, cmd: &Value) -> io::Result<(u64, Value)> {
    let mut hash = Sha256::new();
    let mut count = 0usize;
    loop {
        let n = stream.read_u32().await? as usize;
        if !(13..=wire::CHUNK + 16).contains(&n) {
            return Err(wire::invalid());
        }
        let tag = stream.read_u32().await?;
        if stream.read_u64().await? != id {
            return Err(wire::invalid());
        }
        match tag {
            0x06000000 if cmd["op"] == "read_bulk" && n > 16 && count + n - 16 <= 65536 => {
                if stream.read_u32().await? as usize != count {
                    return Err(wire::invalid());
                }
                let mut bytes = vec![0; n - 16];
                stream.read_exact(&mut bytes).await?;
                count += bytes.len();
                hash.update(&bytes);
            }
            0x05000000 if n <= LIMIT + 12 => {
                let mut data = vec![0; n - 12];
                stream.read_exact(&mut data).await?;
                let reply: Value = serde_json::from_slice(&data)?;
                if (count > 0
                    || reply["event"] == "bulk"
                    || (cmd["op"] == "read_bulk" && reply["event"] != "error"))
                    && (reply["event"] != "bulk"
                        || count != 65536
                        || reply["length"] != count
                        || reply["stop"] != cmd["stop"]
                        || reply["sha256"] != crate::hex(&hash.finalize()))
                {
                    return Err(wire::invalid());
                }
                return Ok((id, reply));
            }
            _ => return Err(wire::invalid()),
        }
    }
}

#[test]
fn esp_inspection_requires_each_physical_tap() {
    let mut data = json!({"target":"esp32s3","cores":[
        {"core":0,"idcode":0x120034e5,"power":95},{"core":1,"idcode":0x120034e5,"power":95}
    ]});
    assert!(valid_chain("esp32s3", &data));
    assert!(!valid_chain("esp32c3", &data));
    data["cores"][1]["core"] = json!(0);
    assert!(!valid_chain("esp32s3", &data));
    data["cores"].as_array_mut().unwrap().pop();
    assert!(!valid_chain("esp32s3", &data));
    assert!(valid_chain(
        "esp32c3",
        &json!({"target":"esp32c3","cores":[{"core":0,"idcode":0x5c25}]})
    ));
}

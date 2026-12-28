pub(crate) mod arm;
pub(crate) mod control;
mod native;
pub(crate) mod riscv;
mod rsp;
pub(crate) mod xtensa;

use crate::{hex, registry::Registry, service::error, wire};
pub use native::client;
use serde_json::{Value, json};
use std::io;
use tokio::net::TcpStream;
use uuid::Uuid;

fn physical_inventory(inventory: &Value) -> bool {
    inventory["event"] == "inventory"
        && inventory["fixture_only"] == false
        && inventory["features"]
            .as_array()
            .is_some_and(|items| items.iter().any(|v| v == "debug_once"))
}

const RAM: u64 = 0x20000000;
const RAM_LEN: u64 = 65536;

struct Session {
    cores: usize,
    steps: [u32; 2],
    stop: u64,
    running: bool,
    breakpoint: Option<u32>,
}

impl Session {
    fn new(target: &str) -> Option<Self> {
        let cores = match target {
            "fixture-arm" | "fixture-c3" | "fixture-c6" => 1,
            "fixture-s3" => 2,
            _ => return None,
        };
        Some(Self {
            cores,
            steps: [0; 2],
            stop: 1,
            running: false,
            breakpoint: None,
        })
    }

    fn pc(&self, core: usize) -> u32 {
        8 + 2 * (self.steps[core] % 2048)
    }

    fn ram(addr: u64, len: u64) -> Option<Vec<u8>> {
        if addr < RAM || addr.checked_add(len)? > RAM + RAM_LEN {
            return None;
        }
        Some((addr..addr + len).map(|x| x as u8).collect())
    }

    fn advance(&mut self, core: usize) {
        self.steps[core] = self.steps[core].wrapping_add(1);
        self.stop += 1;
    }

    fn set_breakpoint(&mut self, address: u32, enabled: bool) -> bool {
        if self.breakpoint.is_some_and(|current| current != address) {
            return false;
        }
        self.breakpoint = enabled.then_some(address);
        true
    }

    fn operate(&mut self, msg: &Value) -> Value {
        let op = msg["op"].as_str().unwrap_or("");
        if op == "detach" {
            return json!({"event":"detached","running":self.running});
        }
        if op == "interrupt" || op == "halt" {
            if self.running {
                self.running = false;
                self.stop += 1
            }
            return json!({"event":"stopped","stop":self.stop,"reason":"halt"});
        }
        if self.running || msg["stop"] != self.stop {
            return error("stale_stop");
        }
        if op == "continue" {
            self.stop += 1;
            self.running = true;
            return json!({"event":"running"});
        }
        let core = match msg.get("core") {
            Some(n) if n.as_u64().is_some_and(|n| n < self.cores as u64) => {
                n.as_u64().unwrap() as usize
            }
            None if self.cores == 1 => 0,
            _ => return error("invalid_core"),
        };
        if op == "breakpoint" {
            let Some(addr) = msg["address"]
                .as_u64()
                .filter(|a| (8..4104).contains(a) && a % 2 == 0)
            else {
                return error("invalid");
            };
            let enabled = match msg.get("enabled") {
                Some(Value::Bool(value)) => *value,
                None => true,
                _ => return error("invalid"),
            };
            if !self.set_breakpoint(addr as u32, enabled) {
                return error("unavailable");
            }
            self.stop += 1;
            return json!({"event":"stopped","stop":self.stop});
        }
        if !matches!(op, "registers" | "read_memory" | "step") {
            return error("unsupported");
        }
        let memory = match (msg.get("address"), msg.get("length")) {
            (None, None) if op != "read_memory" => Vec::new(),
            (Some(a), Some(n)) => {
                let Some(data) = n
                    .as_u64()
                    .filter(|n| (1..=4096).contains(n))
                    .and_then(|n| Self::ram(a.as_u64()?, n))
                else {
                    return error("invalid_range");
                };
                data
            }
            _ => return error("invalid_range"),
        };
        if op == "step" {
            self.advance(core)
        }
        json!({"event":"stopped","core":core,"stop":self.stop,"pc":self.pc(core),
            "reason":if op=="step"{"step"}else{"halt"},"registers":&self.steps[..self.cores],"memory":hex(&memory)})
    }
}

pub async fn serve(
    stream: &mut TcpStream,
    request: &Value,
    registry: &Registry,
    instance: Uuid,
) -> io::Result<()> {
    let target = request["target"].as_str().unwrap_or("");
    let native = request["op"] == "upgrade";
    if request["interface"] != "probe-fixture"
        || request.get("cmsis_dap_limit_packets").is_some()
        || (!native && target != "fixture-arm")
        || request.as_object().unwrap().keys().any(|key| {
            !matches!(
                key.as_str(),
                "v" | "op"
                    | "interface"
                    | "target"
                    | "controller"
                    | "version"
                    | "purpose"
                    | "expected_instance_id"
            )
        })
    {
        return wire::send(stream, &error("unsupported")).await;
    }
    let Some(mut session) = Session::new(target) else {
        return wire::send(stream, &error("unsupported")).await;
    };
    let owner = request["controller"].as_str().unwrap_or("");
    let _lease = match registry.acquire("probe-fixture", owner, "debug") {
        Ok(l) => l,
        Err(code) => return wire::send(stream, &error(code)).await,
    };
    if native {
        let id = Uuid::new_v4();
        wire::send(
            stream,
            &json!({"v":1,"event":"upgraded","version":2,"purpose":"fixture_debug",
            "instance_id":instance,"session":id,"stop":session.stop,"cores":session.cores}),
        )
        .await?;
        native::serve(stream, &mut session, id).await
    } else {
        wire::send(
            stream,
            &json!({"v":1,"event":"ready","controller":owner,"interface":"probe-fixture"}),
        )
        .await?;
        rsp::serve(stream, &mut session).await
    }
}

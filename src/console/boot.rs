use super::{Capture, open, pin};
use crate::{Result, agent::Run, network, wire};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{net::TcpStream, task::JoinHandle, time::timeout};

pub(crate) struct Boot {
    reader: JoinHandle<bool>,
    budget: Duration,
}

impl Drop for Boot {
    fn drop(&mut self) {
        self.reader.abort()
    }
}

impl Boot {
    pub async fn arm(
        addr: &str,
        msg: &Value,
        marker: String,
        millis: u64,
        run: &mut Run,
    ) -> Result<Self> {
        if marker.trim().is_empty() || marker.len() > 256 || marker.chars().any(char::is_control) {
            return Err("invalid marker".into());
        }
        let mut req = json!({"v":1,"op":"serial","close_on_gap":true,"settings":{"baudrate":115200},
            "interface":msg["interface"],"controller":msg["controller"],"handoff_grant":msg["task_id"],
            "expected_instance_id":msg["expected_instance_id"],"expected_identity":msg["expected_identity"]});
        let log = Capture::open(run.dir.join("boot.bin"), 64 << 20)?;
        let stream = open(addr, &req, false).await?;
        run.summary["boot"] = json!("unknown");
        run.summary["health"] = json!("unknown");
        run.summary["capture_complete"] = json!(false);
        run.detail["raw"] = json!({"boot.bin":null});
        let addr = addr.to_owned();
        let reader = tokio::spawn(async move {
            watch(stream, &addr, &mut req, log, marker.as_bytes())
                .await
                .unwrap_or(false)
        });
        Ok(Self {
            reader,
            budget: Duration::from_millis(millis),
        })
    }

    pub async fn finish(mut self, run: &mut Run) -> Result<()> {
        run.summary["stage"] = json!("boot");
        run.save()?;
        if !matches!(timeout(self.budget, &mut self.reader).await, Ok(Ok(true))) {
            return Err("incomplete".into());
        }
        run.summary["boot"] = json!("observed");
        Ok(())
    }
}

async fn watch(
    mut stream: TcpStream,
    addr: &str,
    req: &mut Value,
    mut log: Capture,
    marker: &[u8],
) -> Result<bool> {
    let mut fresh = false;
    let mut line = Vec::new();
    loop {
        let frame = wire::receive(&mut stream, 330).await?;
        match frame["event"].as_str() {
            Some("state")
                if !fresh
                    && frame["state"] == "paused"
                    && frame["reception_gap"] == true
                    && frame["reason"] == "programming" =>
            {
                drop(stream);
                req.as_object_mut().unwrap().remove("handoff_grant");
                loop {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let inv = network::request(addr, json!({"v":1,"op":"list"})).await?;
                    if pin(req, &inv)? {
                        let (row, _) = crate::labels::select(
                            &inv,
                            req["interface"].as_str().ok_or("missing interface")?,
                        )?;
                        if row["discovery_state"] != "fresh"
                            || row["strong_identity"] != true
                            || row["pending"] != false
                        {
                            return Ok(false);
                        }
                        req["console"] = json!("monitor");
                        req["session"] = Value::Null;
                        stream = open(addr, req, false).await?;
                        fresh = true;
                        break;
                    }
                }
            }
            Some("data") => {
                if !fresh {
                    continue;
                }
                let b = STANDARD.decode(frame["data"].as_str().ok_or("gap")?)?;
                log.append(&b)?;
                for byte in b {
                    if byte == b'\n' {
                        if line.strip_suffix(b"\r").unwrap_or(&line) == marker {
                            log.file.sync_all()?;
                            return Ok(true);
                        }
                        line.clear()
                    } else if line.len() <= marker.len() + 1 {
                        line.push(byte)
                    }
                }
            }
            Some("console") if fresh && frame["can_write"] == false => {}
            Some("pong") => {}
            _ => return Ok(false),
        }
    }
}

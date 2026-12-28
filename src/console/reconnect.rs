//! A lost USB attachment ends the host lease. Only monitoring may resume,
//! on a fresh session pinned to the original service and strong interface.
use super::{connected, resolve};
use crate::{Result, network::connect, serial::control::framing, wire};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::net::TcpStream;

pub(super) struct Link<'a> {
    pub addr: &'a str,
    pub row: &'a Value,
    pub request: Value,
    pub fixture: bool,
}

pub(super) fn device_gap(frame: &Value) -> bool {
    // A subscriber dropped for backpressure also receives "waiting", but
    // without a device-loss reason. Never reopen for that or a network EOF.
    frame["event"] == "state"
        && frame["state"] == "waiting"
        && frame["reception_gap"] == true
        && matches!(
            frame["reason"].as_str(),
            Some("device lost" | "fixture disconnected")
        )
}

impl Link<'_> {
    fn prepare<'a>(&mut self, inv: &'a Value, previous: &Value) -> Result<Option<&'a Value>> {
        if inv["draining"] == true || inv["fixture_only"] != self.fixture {
            return Err("host unavailable".into());
        }
        let idle = resolve(&mut self.request, inv, self.fixture)?;
        let req = &mut self.request;
        let Some(row) = inv["interfaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == req["interface"])
        else {
            return Ok(None);
        };
        if row["state"] != "online" || row["discovery_state"] != "fresh" {
            return Ok(None);
        }
        if row["pending"] == true || row["kind"] != "serial" || row["published"] == false {
            return Err("serial interface unavailable".into());
        }
        let session = &row["console"]["session"];
        let watch = req["console"] == "watch";
        let settings = framing(&previous["settings"]);
        if session.is_string() {
            if session == &previous["session"] {
                return Ok(None);
            }
            if framing(&row["console"]["settings"]) != settings {
                return Err("active console uses different settings".into());
            }
            req["settings"] = json!({});
        } else if watch || !idle {
            return Ok(None);
        } else {
            req["settings"] = settings;
        }
        req["session"] = session.clone();
        req["console"] = json!(if watch { "watch" } else { "monitor" });
        req.as_object_mut().unwrap().remove("replay");
        Ok(Some(row))
    }

    pub async fn recover(
        &mut self,
        state: &Value,
        structured: bool,
        keyboard: bool,
        view: &mut Option<crate::tui::ConsoleView>,
        uncertain: bool,
    ) -> Result<Option<(TcpStream, Value, Value)>> {
        use super::shared::read_key;
        use tokio::time::{Instant, interval, sleep_until};
        let mut input = interval(Duration::from_millis(20));
        let mut redraw = interval(Duration::from_millis(100));
        let fullscreen = view.is_some();
        let until = Instant::now() + Duration::from_secs(15);
        let mut waiting = json!({"reconnecting":true, "join_only":self.request["console"]=="watch",
                    "settings":state["settings"],"uncertain":uncertain});
        if structured {
            println!(
                "{}",
                json!({"v":1,"event":"gap","reception_gap":true,
                        "reconnecting":true,"delivery_unknown":uncertain})
            );
        } else if let Some(ui) = view {
            ui.disconnect();
        } else {
            eprintln!("Reception gap · waiting up to 15s for the same device");
            if uncertain {
                eprintln!("Reset delivery unknown");
            }
        }
        let resume = self.resume(state, structured);
        tokio::pin!(resume);
        loop {
            tokio::select! {
                _=sleep_until(until)=>return Err("device reconnect timed out".into()),
                _=input.tick(),if keyboard=>{
                    while let Some(key)=read_key()? {
                        if key==0x1d || key==3 {return Ok(None)}
                    }
                }
                _=redraw.tick(),if fullscreen=>{
                    let left=(until.saturating_duration_since(Instant::now()).as_millis()).div_ceil(1000);
                    if waiting["remaining"] != left as u64 {
                        waiting["remaining"]=json!(left as u64);
                        view.as_mut().unwrap().changed();
                    }
                    view.as_mut().unwrap().render(&waiting,false)?;
                }
                result=&mut resume=>return result.map(Some),
            }
        }
    }

    async fn resume(
        &mut self,
        previous: &Value,
        structured: bool,
    ) -> Result<(TcpStream, Value, Value)> {
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let inv = {
                let mut stream = connect(self.addr).await?;
                wire::send(&mut stream, &json!({"v":1,"op":"list"})).await?;
                wire::receive(&mut stream, 15).await?
            };
            if inv["event"] == "error" && inv["code"] == "discovery_failed" {
                continue;
            }
            let Some(row) = self.prepare(&inv, previous)? else {
                continue;
            };
            let mut stream = connect(self.addr).await?;
            wire::send(&mut stream, &self.request).await?;
            let ready = wire::receive(&mut stream, 10).await?;
            // Other monitors may have won the open between list and serial.
            if ready["event"] == "error"
                && matches!(
                    ready["code"].as_str(),
                    Some(
                        "busy"
                            | "offline"
                            | "discovery_failed"
                            | "no_active_console"
                            | "session_changed"
                    )
                )
            {
                continue;
            }
            if ready["interface"] != self.request["interface"] {
                return Err(format!("reconnect failed: {ready}").into());
            }
            connected(&mut stream, ready, structured).await?;
            let state = wire::receive(&mut stream, 10).await?;
            if state["event"] != "console"
                || state["can_write"] != false
                || !state["session"].is_string()
                || state["session"] == previous["session"]
                || (self.request["session"].is_string()
                    && self.request["session"] != state["session"])
                || framing(&state["settings"]) != framing(&previous["settings"])
            {
                return Err("unexpected console after reconnect".into());
            }
            return Ok((stream, state, row.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reopen_by_identity_without_replaying_lines_or_claims() {
        let instance = uuid::Uuid::new_v4();
        let row = json!({"id":"s3","kind":"serial","path":"/dev/old","state":"online",
            "identity":"unique","strong_identity":true,"discovery_state":"fresh"});
        let mut link = Link {
            addr: "",
            row: &row,
            fixture: false,
            request: json!({"interface":"s3",
            "expected_identity":"unique","expected_instance_id":instance,"console":"interactive"}),
        };
        let previous =
            json!({"session":"old","settings":{"baudrate":115200,"rts":true,"dtr":true}});
        let mut inv = json!({"event":"inventory","instance_id":instance,"features":["serial_close_on_gap"],
            "fixture_only":false,"interfaces":[]});
        assert!(link.prepare(&inv, &previous).unwrap().is_none());
        inv["interfaces"] = json!([row]);
        inv["interfaces"][0]["path"] = json!("/dev/new");
        assert_eq!(
            link.prepare(&inv, &previous).unwrap().unwrap()["path"],
            "/dev/new"
        );
        assert_eq!(link.request["console"], "monitor");
        assert_eq!(link.request["settings"], json!({"baudrate":115200}));
        for (k, v) in [
            ("strong_identity", json!(false)),
            ("identity", json!("another")),
            ("pending", json!(true)),
        ] {
            let mut other = inv.clone();
            other["interfaces"][0][k] = v;
            assert!(link.prepare(&other, &previous).is_err());
        }
        inv["instance_id"] = json!(uuid::Uuid::new_v4());
        assert!(link.prepare(&inv, &previous).is_err());
    }

    #[test]
    fn subscriber_eviction_and_overrun_do_not_open_a_port() {
        let mut frame = json!({"event":"state","state":"waiting","reception_gap":true});
        assert!(!device_gap(&frame));
        frame["reason"] = json!("overrun or counter lost");
        assert!(!device_gap(&frame));
        frame["reason"] = json!("device lost");
        assert!(device_gap(&frame));
    }
}

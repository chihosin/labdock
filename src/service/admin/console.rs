//! Short rpcd calls represent a single, expiring attachment to the normal
//! console. Tokens stay out of inventory and the device identity stays local.
use super::{Request, Response, Service, fail};
use crate::{service::shared, wire};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    sync::{atomic::Ordering, mpsc::SyncSender},
    time::Duration,
};
use tokio::{io::DuplexStream, sync::mpsc, task::JoinSet, time::Instant};
use uuid::Uuid;

type Reply = SyncSender<Response>;
fn respond(tx: Reply, reply: Value) {
    let _ = tx.send(Response { reply, scan: None });
}

#[derive(Default)]
pub(super) struct Bindings(BTreeMap<String, (Value, Uuid)>);
impl Bindings {
    pub fn refresh(&mut self, rows: &mut [Value]) {
        let mut old = std::mem::take(&mut self.0);
        for row in rows {
            if row["kind"] != "serial"
                || row["state"] != "online"
                || row["published"] == false
                || !row["identity"].is_string()
            {
                continue;
            }
            let id = row["id"].as_str().unwrap().to_owned();
            let binding = old
                .remove(&id)
                .filter(|(identity, _)| *identity == row["identity"])
                .unwrap_or_else(|| (row["identity"].clone(), Uuid::new_v4()));
            row["binding"] = json!(binding.1);
            self.0.insert(id, binding);
        }
    }
    pub fn parse(&self, req: &mut Value) -> Result<(), &'static str> {
        let mut data: Value =
            serde_json::from_str(req["input"]["payload"].as_str().ok_or("invalid")?)
                .map_err(|_| "invalid")?;
        if matches!(data["action"].as_str(), Some("watch" | "monitor")) {
            let (identity, key) = self
                .0
                .get(data["id"].as_str().ok_or("invalid")?)
                .ok_or("identity")?;
            if data["binding"] != key.to_string() {
                return Err("identity");
            }
            data["identity"] = identity.clone();
        }
        req["input"] = data;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Tabs(BTreeMap<String, mpsc::Sender<Request>>);
impl Tabs {
    pub fn dispatch(
        &mut self,
        req: Value,
        tx: Reply,
        service: &Service,
        clients: &mut JoinSet<io::Result<()>>,
    ) {
        self.0.retain(|_, sender| !sender.is_closed());
        let data = &req["input"];
        let mode = data["action"].as_str().unwrap_or("");
        if !matches!(mode, "monitor" | "watch") {
            if let Some(sender) = data["token"].as_str().and_then(|k| self.0.get(k)) {
                if let Err(e) = sender.try_send(Request(data.clone(), tx)) {
                    respond(e.into_inner().1, fail("busy"));
                }
            } else {
                respond(tx, fail("expired"))
            }
            return;
        }
        if (mode == "monitor" && !data["baudrate"].is_null() && !data["baudrate"].is_u64())
            || data["instance"] != service.instance.to_string()
            || (mode == "watch") != data["session"].is_string()
        {
            return respond(tx, fail("session_changed"));
        }
        if service.draining.load(Ordering::Acquire)
            || !service.locks.iter().all(super::Directory::intact)
        {
            return respond(tx, fail("busy"));
        }
        let Ok(permit) = service.streams.clone().try_acquire_owned() else {
            return respond(tx, fail("busy"));
        };
        let token = Uuid::new_v4().to_string();
        let (sender, inbox) = mpsc::channel(1);
        self.0.insert(token.clone(), sender);
        let name = format!("LuCI-{}", &Uuid::new_v4().to_string()[..6]);
        let mut open = json!({"op":"serial","console":mode,"controller":name,"interface":data["id"],
            "expected_identity":data["identity"],"expected_instance_id":service.instance,
            "session":data["session"],"settings":{},"close_on_gap":true});
        if mode == "monitor" {
            open["settings"]["baudrate"] = json!(data["baudrate"].as_u64().unwrap_or(115200));
        }
        let current = service.clone();
        clients.spawn(async move {
            let _permit = permit;
            let (host, client) = tokio::io::duplex(65536);
            let backend = shared::serve(host, open, &current, None);
            let tab = attach(client, token, tx, inbox);
            let (result, _) = tokio::join!(backend, tab);
            result
        });
    }
}

async fn attach(
    mut stream: DuplexStream,
    token: String,
    tx: Reply,
    mut inbox: mpsc::Receiver<Request>,
) -> io::Result<()> {
    let ready = wire::receive(&mut stream, 3).await?;
    if ready["event"] != "ready" {
        respond(tx, fail(ready["code"].as_str().unwrap_or("unavailable")));
        return Ok(());
    }
    let connected = wire::receive(&mut stream, 3).await?;
    let mut state = wire::receive(&mut stream, 3).await?;
    if connected["state"] != "connected" || state["event"] != "console" {
        return Err(wire::invalid());
    }
    let mut seq = 0u64;
    respond(tx, json!({"ok":true,"token":token,"state":state,"seq":seq}));
    let (mut rx, mut out) = tokio::io::split(stream);
    let mut bytes = Vec::new();
    let mut events = Vec::new();
    let mut idle = Instant::now() + LEASE;
    let mut ping = tokio::time::interval(Duration::from_secs(10));
    loop {
        let incoming = wire::receive(&mut rx, 45);
        tokio::pin!(incoming);
        let frame = loop {
            tokio::select! {
                _=tokio::time::sleep_until(idle)=>return Ok(()),
                _=ping.tick()=>wire::send(&mut out,&json!({"v":1,"op":"ping"})).await?,
                result=&mut incoming=>break result?,
                call=inbox.recv()=>{
                    let Some(Request(data,tx))=call else{return Ok(())};
                    if data["session"]!=state["session"]||data["seq"]!=seq{
                        respond(tx,fail("session_changed"));continue;
                    }
                    if data["action"]=="close" {
                        respond(tx,json!({"ok":true}));return Ok(());
                    }
                    if data["action"]!="poll"{
                        let Some(frame)=command(&data,seq) else{respond(tx,fail("invalid"));continue;};
                        wire::send(&mut out,&frame).await?;
                    }
                    seq+=1;
                    idle=Instant::now()+LEASE;
                    respond(tx,json!({"ok":true,"state":state,"seq":seq,"data":STANDARD.encode(&bytes),"events":events}));
                    bytes.clear();
                    events.clear();
                }
            }
        };
        match frame["event"].as_str() {
            Some("data") => {
                let chunk = STANDARD
                    .decode(frame["data"].as_str().ok_or_else(wire::invalid)?)
                    .map_err(|_| wire::invalid())?;
                if bytes.len() + chunk.len() > 48 * 1024 {
                    return Err(wire::invalid());
                }
                bytes.extend(chunk);
            }
            Some("console") => state = frame,
            Some("history" | "ack" | "denied") if events.len() < 8 => events.push(frame),
            Some("pong") => {}
            _ => return Err(wire::invalid()),
        }
    }
}

const LEASE: Duration = Duration::from_secs(12);

fn command(data: &Value, seq: u64) -> Option<Value> {
    let mut frame = json!({"v":1,"session":data["session"],"epoch":data["epoch"],"id":seq});
    match data["action"].as_str()? {
        "write" => {
            let text = data["text"].as_str()?;
            if text.is_empty() || text.len() > 1024 {
                return None;
            }
            frame["op"] = json!("write");
            frame["data"] = json!(STANDARD.encode(text));
        }
        "replay" => frame["op"] = json!("replay"),
        "request" | "cancel" | "accept" | "deny" | "release" => {
            frame["op"] = json!("writer");
            frame["action"] = data["action"].clone();
            frame["request_id"] = data["request_id"].clone();
        }
        _ => return None,
    }
    Some(frame)
}

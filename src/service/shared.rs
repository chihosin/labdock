//! One backend lease per console. Only the session loop can change the
//! writer or submit a frame to the backend. TCP clients have separate queues.
use super::{Service, error};
use crate::{management::Auth, serial, wire};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, DuplexStream},
    sync::mpsc,
    time::{Instant, interval},
};
use uuid::Uuid;

#[derive(Clone, Default)]
pub(crate) struct Consoles(Arc<Mutex<BTreeMap<String, Room>>>);
#[derive(Clone)]
struct Room {
    input: mpsc::Sender<Event>,
    identity: Value,
    status: Value,
}
impl Consoles {
    pub fn status(&self, id: &str) -> Option<Value> {
        self.0.lock().unwrap().get(id).map(|r| r.status.clone())
    }
}
struct Peer {
    name: String,
    auth: Option<Uuid>,
    out: mpsc::Sender<Arc<Vec<u8>>>,
}
impl Peer {
    fn send(&self, frame: &Value) -> bool {
        wire::encode(frame).is_ok_and(|data| self.out.try_send(Arc::new(data)).is_ok())
    }
}
enum Event {
    Join(Uuid, Peer, bool, bool),
    Input(Uuid, Value),
    Leave(Uuid),
}

// Dropping an overflowing subscriber never holds up the physical RX loop.
async fn connection(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    input: mpsc::Sender<Event>,
    name: String,
    auth: Option<Auth>,
    writer: bool,
    replay: bool,
) -> io::Result<()> {
    let (mut rx, mut tx) = tokio::io::split(stream);
    let (out, mut frames) = mpsc::channel(32);
    let key = Uuid::new_v4();
    input
        .send(Event::Join(
            key,
            Peer {
                name,
                auth: auth.as_ref().map(|a| a.id),
                out,
            },
            writer,
            replay,
        ))
        .await
        .map_err(|_| wire::invalid())?;
    let read = async {
        loop {
            let frame = wire::receive(&mut rx, 45).await?;
            if frame["op"] == "close" {
                return Ok(());
            }
            input
                .send(Event::Input(key, frame))
                .await
                .map_err(|_| wire::invalid())?;
        }
    };
    let write = async {
        while let Some(frame) = frames.recv().await {
            wire::send_frame(&mut tx, &frame).await?;
        }
        wire::send(
            &mut tx,
            &json!({"v":1,"event":"state","state":"waiting","reception_gap":true}),
        )
        .await
    };
    let result = tokio::select! { r=read=>r,r=write=>r };
    let _ = input.send(Event::Leave(key)).await;
    result
}

pub(super) async fn serve(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    request: Value,
    service: &Service,
    auth: Option<Auth>,
) -> io::Result<()> {
    let interface = request["interface"].as_str().unwrap_or_default().to_owned();
    let id = interface.as_str();
    let mode = request["console"].as_str().unwrap_or_default();
    let writer = mode == "interactive";
    let settings = &request["settings"];
    if (request.get("replay").is_some() && (mode != "watch" || !request["replay"].is_boolean()))
        || request["close_on_gap"] != true
        || !matches!(request.get("session"), Some(Value::Null | Value::String(_)))
        || (request["session"].is_string() && !settings.as_object().is_some_and(|v| v.is_empty()))
        || id.is_empty()
        || !matches!(mode, "interactive" | "monitor" | "watch")
        || request["expected_instance_id"] != service.instance.to_string()
        || !request["expected_identity"].is_string()
        || (!service.physical && request["expected_identity"] != id)
        || request.get("handoff_grant").is_some()
        || !serial::valid(settings)
        || serial::control::has_lines(settings)
        || settings["rtscts"] == true
        || settings["baudrate"] == 1200
    {
        return wire::send(&mut stream, &error("invalid")).await;
    }
    let name = if let Some(key) = &auth {
        let Some(name) = service.access.as_ref().and_then(|a| a.client_name(key.id)) else {
            return wire::send(&mut stream, &error("forbidden")).await;
        };
        name
    } else {
        request["controller"]
            .as_str()
            .unwrap_or("local")
            .chars()
            .filter(|c| !c.is_control())
            .take(80)
            .collect()
    };
    let rooms = &service.endpoints.consoles;
    let existing = rooms.0.lock().unwrap().get(id).cloned();
    if let Some(room) = existing {
        if writer && room.status["writer"].is_string() {
            return wire::send(&mut stream, &error("busy")).await;
        }
        if room.identity != request["expected_identity"]
            || request["session"] != room.status["session"]
        {
            return wire::send(&mut stream, &error("session_changed")).await;
        }
        return connection(
            stream,
            room.input,
            name,
            auth,
            writer,
            request["replay"] == true,
        )
        .await;
    }
    if mode == "watch" || request["session"].is_string() {
        return wire::send(&mut stream, &error("no_active_console")).await;
    }

    // Keep the original physical validation, control, traffic accounting
    // and final close paths. No second socket or listener is needed.
    let (mut backend, mut front) = tokio::io::duplex(128 * 1024);
    let identity = request["expected_identity"].clone();
    let device = async move {
        if service.physical {
            crate::hardware::live::open_serial(
                &mut backend,
                request,
                service.instance,
                &service.endpoints,
                service.grants.clone(),
                &service.draining,
                || true,
            )
            .await
        } else {
            match service.endpoints.acquire(
                id,
                request["controller"].as_str().unwrap_or(""),
                "serial",
            ) {
                Ok(lease) => {
                    serial::echo(&mut backend, &request, lease, service.gaps.subscribe()).await
                }
                Err(code) => wire::send(&mut backend, &error(code)).await,
            }
        }
    };
    let router = async move {
        let ready = wire::receive(&mut front, 30).await?;
        if ready["event"] != "ready" {
            return wire::send(&mut stream, &ready).await;
        }
        let connected = wire::receive(&mut front, 10).await?;
        if connected["state"] != "connected" {
            return wire::send(&mut stream, &connected).await;
        }
        let (input, events) = mpsc::channel(32);
        let mut console = Session {
            rooms,
            id,
            connected,
            session: Uuid::new_v4(),
            history: History::default(),
            peers: BTreeMap::new(),
            writer: None,
            epoch: 0,
            request: None,
            pending: None,
        };
        let room = Room {
            input: input.clone(),
            identity,
            status: console.status(),
        };
        rooms.0.lock().unwrap().insert(id.into(), room);
        let first = connection(stream, input, name, auth, writer, false);
        let route = async move { console.run(&mut front, events, service).await };
        let (_, result) = tokio::join!(biased; first,route);
        result
    };
    // A failed backend must deliver EOF to the session, and vice versa.
    let (result, client) = tokio::join!(device, router);
    result.and(client)
}

// One bounded tail per open session, never shared across device opens.
const TAIL: usize = 16 * 1024;
#[derive(Default)]
struct History {
    bytes: VecDeque<u8>,
    truncated: bool,
}
impl History {
    fn append(&mut self, data: &[u8]) {
        let discard = (self.bytes.len() + data.len()).saturating_sub(TAIL);
        self.truncated |= discard != 0;
        self.bytes.drain(..discard.min(self.bytes.len()));
        self.bytes.extend(&data[data.len().saturating_sub(TAIL)..]);
    }
    fn frame(&mut self) -> Value {
        json!({"v":1,"event":"history","data":STANDARD.encode(self.bytes.make_contiguous()),"truncated":self.truncated})
    }
}

struct Session<'a> {
    rooms: &'a Consoles,
    id: &'a str,
    connected: Value,
    session: Uuid,
    history: History,
    peers: BTreeMap<Uuid, Peer>,
    writer: Option<Uuid>,
    epoch: u64,
    request: Option<(Uuid, Uuid, Instant)>,
    pending: Option<(Uuid, Value)>,
}
impl Drop for Session<'_> {
    fn drop(&mut self) {
        self.rooms
            .0
            .lock()
            .unwrap()
            .retain(|id, r| id != self.id || r.status["session"] != self.session.to_string());
    }
}
impl Session<'_> {
    fn status(&self) -> Value {
        let name = |id: Uuid| self.peers.get(&id).map(|p| p.name.clone());
        json!({"session":self.session,"epoch":self.epoch,"writer":self.writer.and_then(name),
            "observers":self.peers.len()-usize::from(self.writer.is_some()),
            "requester":self.request.and_then(|r|name(r.0)),
            "request_id":self.request.map(|r|r.1),"settings":self.connected["settings"]})
    }
    fn set_writer(&mut self, next: Option<Uuid>) {
        self.writer = next;
        self.request = None;
        self.epoch += 1;
    }
    fn remove(&mut self, key: Uuid) {
        self.peers.remove(&key);
        if self.writer == Some(key) {
            self.set_writer(None);
        }
        if self.request.is_some_and(|r| r.0 == key) {
            self.request = None;
        }
    }
    fn announce(&mut self) {
        loop {
            let status = self.status();
            self.rooms
                .0
                .lock()
                .unwrap()
                .get_mut(self.id)
                .unwrap()
                .status = status.clone();
            let mut failed = Vec::new();
            for (&key, peer) in &self.peers {
                let mut frame = status.clone();
                frame["v"] = json!(1);
                frame["event"] = json!("console");
                frame["can_write"] = json!(self.writer == Some(key));
                frame["requested"] = json!(self.request.is_some_and(|r| r.0 == key));
                if !peer.send(&frame) {
                    failed.push(key)
                }
            }
            if failed.is_empty() {
                return;
            }
            for key in failed {
                self.remove(key);
            }
        }
    }
    fn broadcast(&mut self, value: Vec<u8>) {
        let value = Arc::new(value);
        let failed: Vec<_> = self
            .peers
            .iter()
            .filter_map(|(&key, peer)| peer.out.try_send(value.clone()).err().map(|_| key))
            .collect();
        if !failed.is_empty() {
            for key in failed {
                self.remove(key);
            }
            self.announce();
        }
    }
    fn change(&mut self, key: Uuid, msg: &Value) -> Result<(), &'static str> {
        if self.pending.is_some() {
            return Err("busy");
        }
        match msg["action"].as_str() {
            Some("request") if self.writer.is_none() => self.set_writer(Some(key)),
            Some("request") if self.writer != Some(key) && self.request.is_none() => {
                self.request = Some((
                    key,
                    Uuid::new_v4(),
                    Instant::now() + Duration::from_secs(30),
                ));
            }
            Some("release") if self.writer == Some(key) => self.set_writer(None),
            Some("cancel") if self.request.is_some_and(|r| r.0 == key) => self.request = None,
            Some("accept" | "deny") if self.writer == Some(key) => {
                let Some((other, token, expires)) = self.request else {
                    return Err("expired");
                };
                if msg["request_id"] != token.to_string()
                    || Instant::now() >= expires
                    || self.peers[&other].out.is_closed()
                {
                    return Err("expired");
                }
                self.request = None;
                if msg["action"] == "accept" {
                    self.set_writer(Some(other));
                }
            }
            _ => return Err("busy"),
        }
        self.announce();
        Ok(())
    }
    fn expire(&mut self, now: Instant) {
        if self.request.is_some_and(|r| now >= r.2) {
            self.request = None;
            self.announce();
        }
    }

    fn admit(&mut self, key: Uuid, msg: &Value) -> Result<(), &'static str> {
        if msg["epoch"] != self.epoch || msg["session"] != self.session.to_string() {
            return Err("stale_writer");
        }
        if msg["op"] == "writer" {
            return self.change(key, msg);
        }
        if self.writer != Some(key) {
            return Err("read_only");
        }
        if self.pending.is_some() {
            return Err("busy");
        }
        if !(msg["id"].is_u64() || msg["id"].as_str().is_some_and(|v| v.len() <= 80)) {
            return Err("invalid");
        }
        match msg["op"].as_str() {
            Some("write" | "control") => {}
            Some("configure")
                if serial::control::has_lines(&msg["settings"])
                    && serial::control::framing(&msg["settings"])
                        .as_object()
                        .is_some_and(|s| s.is_empty()) => {}
            _ => return Err("unsupported"),
        }
        self.pending = Some((key, msg["id"].clone()));
        Ok(())
    }

    async fn handle(
        &mut self,
        event: Event,
        service: &Service,
        tx: &mut (impl tokio::io::AsyncWrite + Unpin),
    ) -> io::Result<()> {
        match event {
            Event::Join(key, peer, writer, replay) => {
                if writer && (self.writer.is_some() || self.pending.is_some()) {
                    peer.send(&error("busy"));
                    return Ok(());
                }
                peer.send(&json!({"v":1,"event":"ready","interface":self.id}));
                peer.send(&self.connected);
                self.peers.insert(key, peer);
                if writer {
                    self.set_writer(Some(key));
                }
                self.announce();
                if replay && let Some(peer) = self.peers.get(&key) {
                    peer.send(&self.history.frame());
                }
            }
            Event::Leave(key) => {
                self.remove(key);
                self.announce();
            }
            Event::Input(key, msg) => {
                let Some(peer) = self.peers.get(&key) else {
                    return Ok(());
                };
                if peer
                    .auth
                    .is_some_and(|id| !service.access.as_ref().is_some_and(|a| a.authorized(id)))
                {
                    self.remove(key);
                    self.announce();
                    return Ok(());
                }
                let reply = if msg["op"] == "ping" {
                    json!({"v":1,"event":"pong"})
                } else if msg["op"] == "replay" && msg["session"] == self.session.to_string() {
                    self.history.frame()
                } else {
                    match self.admit(key, &msg) {
                        Ok(()) if msg["op"] == "writer" => return Ok(()),
                        Ok(()) => return wire::send(tx, &msg).await,
                        Err(code) => json!({"v":1,"event":"denied","code":code,"id":msg["id"]}),
                    }
                };
                if !self.peers[&key].send(&reply) {
                    self.remove(key);
                    self.announce();
                }
            }
        }
        Ok(())
    }
    async fn run(
        &mut self,
        front: &mut DuplexStream,
        mut events: mpsc::Receiver<Event>,
        service: &Service,
    ) -> io::Result<()> {
        let (mut rx, mut tx) = tokio::io::split(front);
        let mut tick = interval(Duration::from_secs(1));
        let mut ping = interval(Duration::from_secs(10));
        let mut started = false;
        loop {
            let incoming = wire::receive_frame(&mut rx, 45);
            tokio::pin!(incoming);
            let (frame, encoded) = loop {
                tokio::select! {
                    res=&mut incoming=>break res?,
                    _=ping.tick()=>wire::send(&mut tx,&json!({"v":1,"op":"ping"})).await?,
                    _=tick.tick()=>self.expire(Instant::now()),
                    event=events.recv()=>{
                        let Some(event)=event else{return Ok(())};
                        started=true;
                        self.handle(event,service,&mut tx).await?;
                    }
                }
                if started && self.peers.is_empty() && self.pending.is_none() {
                    return Ok(());
                }
            };
            match frame["event"].as_str() {
                Some("pong") => {}
                Some("data") => {
                    let data = STANDARD
                        .decode(frame["data"].as_str().ok_or_else(wire::invalid)?)
                        .map_err(|_| wire::invalid())?;
                    self.history.append(&data);
                    self.broadcast(encoded)
                }
                Some("ack" | "error") if self.pending.is_some() => {
                    let (key, id) = self.pending.take().unwrap();
                    if frame["event"] == "error" && frame["code"] != "busy" {
                        self.broadcast(encoded);
                        return Ok(());
                    }
                    if frame["id"] != id {
                        return Err(wire::invalid());
                    }
                    if self
                        .peers
                        .get(&key)
                        .is_some_and(|p| p.out.try_send(Arc::new(encoded)).is_err())
                    {
                        self.remove(key);
                        self.announce();
                    }
                }
                _ => {
                    self.broadcast(encoded);
                    return Ok(());
                }
            }
            if started && self.peers.is_empty() && self.pending.is_none() {
                return Ok(());
            }
        }
    }
}

#[test]
fn slow_reader_and_expired_request_never_take_the_writer() {
    let rooms = Consoles::default();
    let (input, _events) = mpsc::channel(1);
    let id = "fixture";
    rooms.0.lock().unwrap().insert(
        id.into(),
        Room {
            input,
            identity: json!(id),
            status: Value::Null,
        },
    );
    let owner = Uuid::new_v4();
    let guest = Uuid::new_v4();
    let (fast, mut rx) = mpsc::channel(8);
    let (slow, mut stalled) = mpsc::channel(2);
    let mut s = Session {
        rooms: &rooms,
        id,
        connected: json!({}),
        session: Uuid::new_v4(),
        history: History::default(),
        peers: BTreeMap::from([
            (
                owner,
                Peer {
                    name: "owner".into(),
                    out: fast,
                    auth: None,
                },
            ),
            (
                guest,
                Peer {
                    name: "guest".into(),
                    out: slow,
                    auth: None,
                },
            ),
        ]),
        writer: Some(owner),
        epoch: 1,
        pending: None,
        request: None,
    };
    let request = json!({"op":"writer","action":"request","epoch":1,"session":s.session});
    s.admit(guest, &request).unwrap();
    let token = s.request.unwrap().1;
    s.expire(Instant::now() + Duration::from_secs(31));
    assert_eq!(
        s.change(owner, &json!({"action":"accept","request_id":token})),
        Err("expired")
    );
    assert_eq!(s.writer, Some(owner));
    s.broadcast(wire::encode(&json!({"event":"data"})).unwrap());
    assert_eq!(s.peers.len(), 1);
    assert_eq!(s.writer, Some(owner));
    assert!(stalled.is_closed());
    let decode = |data: Arc<Vec<u8>>| serde_json::from_slice::<Value>(&data[4..]).unwrap();
    assert_eq!(decode(stalled.try_recv().unwrap())["requested"], true);
    assert_eq!(decode(rx.try_recv().unwrap())["requester"], "guest");
    assert!(decode(rx.try_recv().unwrap())["requester"].is_null());
    assert_eq!(decode(rx.try_recv().unwrap())["event"], "data");
    assert_eq!(decode(rx.try_recv().unwrap())["observers"], 0);
}

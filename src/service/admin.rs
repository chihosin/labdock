//! Shared owner loop. Supervisor start/stop and drain stay on the local bridge.
mod console;
use super::{Registry, Service};
use crate::{Result, state::write_private};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    io::{self, Read},
    net::{Shutdown, SocketAddr},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{atomic::Ordering, mpsc::SyncSender},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc;
use uuid::Uuid;

const SOCKET: &str = "/tmp/labdock-stage/admin.sock";
const INIT: &str = "/etc/init.d/labdock";
const TIMEOUT: Duration = Duration::from_secs(3);

fn fail(code: &str) -> Value {
    json!({"ok":false,"error":code})
}

#[derive(clap::Args)]
pub(crate) struct Adapter {
    #[arg(long,default_value=SOCKET)]
    socket: PathBuf,
    verb: String,
    method: Option<String>,
}
impl Adapter {
    pub(crate) fn clients(socket: PathBuf, method: &str, input: Value) -> Result<Value> {
        Self {
            socket,
            verb: "call".into(),
            method: None,
        }
        .call(method, input)
    }
    pub(crate) fn run(self) -> Result<()> {
        let methods = json!({"console":{"payload":""},"clients":{},"client":{"revision":"","action":"","id":"","code":""},"status":{},"serial_transport":{"revision":"","enabled":false},"alias":{"revision":"","id":"","value":""},"publish":{"revision":"","ids":""},"drain":{"revision":""},"stop":{"revision":""},"start":{}});
        if self.verb == "list" {
            println!("{methods}");
            return Ok(());
        }
        let method = self
            .method
            .as_deref()
            .filter(|m| self.verb == "call" && methods.get(m).is_some())
            .ok_or("unknown method")?;
        // rpcd can keep stdin open until the child returns.
        let input = serde_json::Deserializer::from_reader(io::stdin().take(16384))
            .into_iter::<Value>()
            .next()
            .transpose()?
            .unwrap_or(json!({}));
        let reply = self
            .call(method, input)
            .unwrap_or_else(|_| fail("unavailable"));
        println!("{reply}");
        Ok(())
    }
    fn call(&self, method: &str, input: Value) -> Result<Value> {
        let reply = match UnixStream::connect(&self.socket) {
            Ok(mut client) => {
                client.set_read_timeout(Some(TIMEOUT))?;
                client.set_write_timeout(Some(TIMEOUT))?;
                serde_json::to_writer(&mut client, &json!({"method":method,"input":input}))?;
                client.shutdown(Shutdown::Write)?;
                serde_json::from_reader::<_, Value>(client.take(512 * 1024))?
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                match method {
                    "start" => json!({"ok":true}),
                    "status" => return Ok(json!({"ok":true,"running":false})),
                    _ => return Ok(fail("offline")),
                }
            }
            Err(e) => return Err(e.into()),
        };
        if method == "start" && self.socket == Path::new(SOCKET) {
            // The owner may already be waiting for its configured network.
            if fs::File::open("/etc/labdock/state/service.lock")?
                .try_lock()
                .is_err()
            {
                return Ok(fail("running"));
            }
        }
        if matches!(method, "stop" | "start")
            && reply["ok"] == true
            && (self.socket != Path::new(SOCKET)
                || !Command::new(INIT)
                    .arg(method)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()?
                    .success())
        {
            return Ok(fail("supervisor"));
        }
        Ok(reply)
    }
}

fn paused(dir: &Path) -> Result<BTreeSet<String>> {
    let path = dir.join("paused.json");
    let meta = match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        meta => meta?,
    };
    if !meta.is_file()
        || meta.mode() & 0o077 != 0
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.len() > 65536
    {
        return Err("invalid private publication file".into());
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
pub(super) fn restore(registry: &Registry, dir: Option<&Path>) -> Result<()> {
    if let Some(dir) = dir {
        registry.set_paused(&paused(dir)?)?;
    }
    Ok(())
}

fn pending(dir: &Path) -> Result<usize> {
    let mut count = 0;
    for file in fs::read_dir(dir)? {
        if file?.path().extension().is_some_and(|v| v == "pending") {
            count += 1
        }
    }
    Ok(count)
}

pub(super) struct Request(Value, SyncSender<Response>);
struct Response {
    reply: Value,
    scan: Option<Service>,
}
pub(super) struct Manager {
    pub requests: mpsc::Receiver<Request>,
    socket: Option<PathBuf>,
    address: SocketAddr,
    pub(super) revision: Uuid,
    tabs: console::Tabs,
    events: VecDeque<Value>,
    scans: std::sync::Arc<tokio::sync::Semaphore>,
}

impl Drop for Manager {
    fn drop(&mut self) {
        if let Some(path) = &self.socket {
            let _ = fs::remove_file(path);
        }
    }
}

impl Manager {
    pub fn new(dir: Option<&Path>, address: SocketAddr) -> Result<Self> {
        let (send, requests) = mpsc::channel(1);
        let socket = dir.map(|d| d.join("admin.sock"));
        if let Some(path) = &socket {
            if let Ok(meta) = path.symlink_metadata() {
                if !meta.file_type().is_socket() {
                    return Err("invalid management socket".into());
                }
                fs::remove_file(path)?;
            }
            let listener = UnixListener::bind(path)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            // One bounded request and at most one discovery at a time, off the data loop.
            std::thread::spawn(move || {
                let mut bindings = console::Bindings::default();
                for mut stream in listener.incoming().flatten() {
                    let result = exchange(&mut stream, &send, &mut bindings)
                        .unwrap_or_else(|_| fail("invalid"));
                    let _ = serde_json::to_writer(stream, &result);
                }
            });
        }
        let mut manager = Self {
            requests,
            socket,
            address,
            revision: Uuid::new_v4(),
            tabs: console::Tabs::default(),
            events: VecDeque::new(),
            scans: std::sync::Arc::new(tokio::sync::Semaphore::new(2)),
        };
        manager.record("start");
        Ok(manager)
    }

    pub(super) fn record(&mut self, name: &str) {
        let when = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.events.push_front(json!({"time":when,"action":name}));
        self.events.truncate(40);
    }

    pub fn handle(
        &mut self,
        Request(req, tx): Request,
        service: &mut Service,
        clients: &mut tokio::task::JoinSet<io::Result<()>>,
    ) {
        if req["method"] == "console" {
            return self.tabs.dispatch(req, tx, service, clients);
        }
        let _ = tx.send(self.apply(&req, service));
    }

    pub(super) fn changed(&mut self, method: &str) {
        self.revision = Uuid::new_v4();
        self.record(method);
    }

    pub(super) fn toggle(
        &mut self,
        service: &Service,
        id: &str,
        enabled: bool,
    ) -> std::result::Result<(), &'static str> {
        if service.draining.load(Ordering::Acquire) {
            return Err("busy");
        }
        if !service.storage_intact() {
            return Err("storage");
        }
        toggle(
            &service.endpoints,
            service.state.as_deref().ok_or("storage")?,
            id,
            enabled,
        )?;
        self.changed("publish");
        Ok(())
    }

    pub(super) fn client(&mut self, service: &mut Service, input: Value) -> Value {
        self.apply(&json!({"method":"client","input":input}), service)
            .reply
    }
    fn apply(&mut self, req: &Value, service: &mut Service) -> Response {
        let method = req["method"].as_str().unwrap_or("");
        let data = &req["input"];
        let dir = service.state.as_deref().unwrap();
        if !service.storage_intact() {
            service.freeze();
        }
        let mut scan = None;
        let reply = if method == "status" {
            scan = Some(service.clone());
            json!({"ok":true,"running":true,"revision":self.revision,"instance":service.instance,"endpoint":self.address,"events":self.events,"serial_transport":service.transport().status()})
        } else if method == "clients" {
            json!({"ok":true,"instance":service.instance,"revision":self.revision,"clients":service.access.as_ref().map(|a|a.view())})
        } else if method == "start" {
            fail("running")
        } else if data["revision"] != self.revision.to_string() {
            fail("conflict")
        } else if !service.storage_intact() {
            fail("storage")
        } else {
            let draining = service.draining.load(Ordering::Acquire);
            let busy = service
                .endpoints
                .list()
                .as_array()
                .unwrap()
                .iter()
                .any(|r| !r["operation"].is_null())
                || service.streams.available_permits() != 16;
            let action = match method {
                "drain"
                    if data["idle_only"] == true
                        && (draining || busy || pending(dir).ok() != Some(0)) =>
                {
                    Err("busy")
                }
                "drain" => {
                    service.freeze();
                    Ok(())
                }
                "stop" if !draining => Err("drain_first"),
                "stop" if busy || pending(dir).ok() != Some(0) => Err("busy"),
                "stop" => Ok(()),
                "client" if !draining => service
                    .access
                    .as_ref()
                    .ok_or("unavailable")
                    .and_then(|a| a.change(data)),
                _ if draining || (busy && !matches!(method, "publication" | "labels")) => {
                    Err("busy")
                }
                "serial_transport" if pending(dir).ok() != Some(0) => Err("busy"),
                "serial_transport" => data["enabled"]
                    .as_bool()
                    .ok_or("invalid")
                    .and_then(|enabled| service.transport().change(dir, enabled)),
                "restart" if pending(dir).ok() != Some(0) => Err("busy"),
                "restart" => Ok(()),
                "publication" => match (data["id"].as_str(), data["enabled"].as_bool()) {
                    (Some(id), Some(enabled)) => toggle(&service.endpoints, dir, id, enabled),
                    _ => Err("invalid"),
                },
                "labels" => match (
                    data["id"].as_str(),
                    data["alias"].as_str(),
                    data["board"].as_str(),
                ) {
                    (Some(id), Some(alias), Some(board)) => service
                        .edit(
                            id.into(),
                            crate::labels::LabelEdit {
                                alias: alias.trim().into(),
                                board: Some(board.trim().into()),
                            },
                        )
                        .map_err(|_| "invalid_labels"),
                    _ => Err("invalid"),
                },
                "alias" => match (data["id"].as_str(), data["value"].as_str()) {
                    (Some(id), Some(value)) => service
                        .edit(
                            id.into(),
                            crate::labels::LabelEdit {
                                alias: value.trim().into(),
                                board: None,
                            },
                        )
                        .map_err(|_| "invalid_alias"),
                    _ => Err("invalid"),
                },
                "publish" => publish(&service.endpoints, dir, data),
                _ => Err("invalid"),
            };
            match action {
                Ok(()) => {
                    self.changed(method);
                    json!({"ok":true})
                }
                Err(code) => fail(code),
            }
        };
        Response { reply, scan }
    }

    pub(super) async fn remote(
        &mut self,
        call: Remote,
        service: &mut Service,
        clients: &mut tokio::task::JoinSet<io::Result<()>>,
    ) -> bool {
        let Some(access) = service
            .access
            .as_ref()
            .filter(|a| a.authorized(call.auth.id))
        else {
            clients.spawn(call.send(fail("forbidden")));
            return false;
        };
        let method = call.body["method"].as_str().unwrap_or("");
        if method == "status" {
            let rows = access.view();
            let current = service.clone();
            let revision = self.revision;
            let instance = service.instance;
            let permit = self.scans.clone().try_acquire_owned();
            let draining = service.draining.load(Ordering::Acquire);
            clients.spawn(async move {
                // Even a stuck OS enumeration must leave the restart control reachable.
                // Hold the permit in the worker until the actual scan returns.
                let scan=async move {
                    let permit=permit.ok()?;
                    tokio::task::spawn_blocking(move || {
                        let _guard=permit;
                        current.snapshot()
                    }).await.ok().flatten()
                };
                let mut reply = tokio::time::timeout(Duration::from_secs(2),scan).await.ok().flatten()
                    .unwrap_or_else(|| json!({"event":"discovery_failed","instance_id":instance,"draining":draining}));
                reply["revision"] = json!(revision);
                reply["clients"]=rows;
                reply["client_id"]=json!(call.auth.id);
                call.send(reply).await
            });
            return false;
        }
        let reply = if method == "clients" {
            self.apply(&call.body, service).reply
        } else if method == "client"
            && (call.body["input"]["action"] == "rename")
                != (serde_json::from_value::<Uuid>(call.body["input"]["id"].clone()).ok()
                    == Some(call.auth.id))
        {
            // Renames apply only to this authenticated workstation. All
            // other client operations must refer to another identity.
            fail("self_change")
        } else if call.body["instance_id"] != service.instance.to_string() {
            fail("instance_changed")
        } else if matches!(method, "labels" | "publication" | "restart" | "client") {
            self.apply(&call.body, service).reply
        } else {
            fail("invalid")
        };
        if method == "restart" && reply["ok"] == true {
            service.freeze();
            let _ = tokio::time::timeout(TIMEOUT, call.send(reply)).await;
            return true;
        }
        clients.spawn(call.send(reply));
        false
    }
}

pub(super) struct Remote {
    pub stream: tokio::net::TcpStream,
    pub auth: crate::management::Auth,
    pub body: Value,
}
impl Remote {
    async fn send(mut self, mut reply: Value) -> io::Result<()> {
        reply["v"] = json!(1);
        crate::wire::send(&mut self.stream, &reply).await
    }
}

fn toggle(
    registry: &Registry,
    dir: &Path,
    id: &str,
    enabled: bool,
) -> std::result::Result<(), &'static str> {
    let disk = paused(dir).map_err(|_| "storage")?;
    registry.set_published(id, enabled, disk, |next| persist(dir, next))
}

fn publish(registry: &Registry, dir: &Path, data: &Value) -> std::result::Result<(), &'static str> {
    let rows = registry.list();
    let rows = rows.as_array().unwrap();
    let all: BTreeSet<_> = rows
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect();
    let payload = data["ids"].as_str().ok_or("invalid")?;
    let ids: Vec<String> = if registry.automatic {
        // A stale full selection must never pause a newly attached device.
        #[derive(serde::Deserialize)]
        struct Selection {
            known: BTreeSet<String>,
            enabled: Vec<String>,
        }
        let selection: Selection = serde_json::from_str(payload).map_err(|_| "conflict")?;
        if selection.known != all {
            return Err("conflict");
        }
        selection.enabled
    } else {
        serde_json::from_str(payload).map_err(|_| "invalid")?
    };
    let selected: BTreeSet<_> = ids.iter().cloned().collect();
    if !selected.is_subset(&all) || selected.len() != ids.len() {
        return Err("invalid");
    }
    let mut next = paused(dir).map_err(|_| "storage")?;
    for row in rows {
        let id = row["id"].as_str().unwrap();
        if next.contains(id) != (row["published"] == false) {
            return Err("conflict");
        }
    }
    next.retain(|id| !all.contains(id));
    next.extend(all.difference(&selected).cloned());
    persist(dir, &next)?;
    registry.set_paused(&next)
}
fn persist(dir: &Path, next: &BTreeSet<String>) -> std::result::Result<(), &'static str> {
    let bytes = serde_json::to_vec(next).map_err(|_| "storage")?;
    if bytes.len() > 65536 {
        return Err("storage");
    }
    // The owner loop admits no new lease between the idle check and this change.
    write_private(dir, "paused.json", &bytes).map_err(|_| "storage")?;
    Ok(())
}

fn exchange(
    stream: &mut UnixStream,
    send: &mpsc::Sender<Request>,
    bindings: &mut console::Bindings,
) -> Result<Value> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut req: Value = serde_json::from_reader(stream.take(32768))?;
    if req["method"] == "console"
        && let Err(code) = bindings.parse(&mut req)
    {
        return Ok(fail(code));
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    send.blocking_send(Request(req, tx))
        .map_err(|_| "shutdown")?;
    let Response { mut reply, scan } = rx.recv_timeout(TIMEOUT)?;
    if let Some(service) = scan {
        reply["pending"] = json!(pending(service.state.as_deref().unwrap())?);
        let mut snapshot = service.snapshot().ok_or("discovery")?;
        bindings.refresh(snapshot["interfaces"].as_array_mut().unwrap());
        for row in snapshot["interfaces"].as_array_mut().unwrap() {
            row.as_object_mut().unwrap().retain(|k, _| {
                matches!(
                    k.as_str(),
                    "id" | "binding"
                        | "kind"
                        | "group_id"
                        | "name"
                        | "alias"
                        | "board"
                        | "state"
                        | "operation"
                        | "controller"
                        | "console"
                        | "traffic"
                        | "session_state"
                        | "published"
                        | "pending"
                        | "discovery_state"
                )
            });
        }
        reply["mode"] = snapshot["mode"].take();
        reply["interfaces"] = snapshot["interfaces"].take();
        reply["draining"] = snapshot["draining"].take();
        reply["tasks"] = snapshot["tasks"].take();
        reply["history"] = snapshot["history"].take();
    }
    Ok(reply)
}

#[test]
fn automatic_publish_rejects_stale_selection_before_writing() {
    let mut registry = Registry::new(Some(&[]));
    registry.automatic = true;
    registry.reconcile(["original", "new"].into());
    for payload in [
        json!(["original"]),
        json!({"known":["original"],"enabled":[]}),
    ] {
        assert_eq!(
            publish(
                &registry,
                Path::new(""),
                &json!({"ids":payload.to_string()})
            ),
            Err("conflict")
        );
    }
    assert!(registry.acquire("new", "client", "serial").is_ok());
}

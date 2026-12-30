mod debug;
mod program;
use super::{
    binding::{self, Selection},
    grants::Grants,
    uart::Port,
};
use crate::{
    Result, hex,
    registry::{Lease, Registry},
    serial,
    service::error,
    wire,
};
pub(crate) use program::ApprovedUpload;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(target_os = "linux")]
use std::fs;
use std::sync::Arc;
use std::{collections::BTreeMap, io};
use tokio::{io::unix::AsyncFd, net::TcpStream};
use uuid::Uuid;

struct Endpoint {
    selection: Selection,
    esp: bool,
    record: Value,
}

// Kernel-assigned TTY indices are independent of the number of published boards.
#[cfg(any(target_os = "linux", test))]
fn acm_index(names: impl IntoIterator<Item = impl AsRef<str>>) -> Option<u32> {
    let mut names = names.into_iter();
    let first = names.next()?;
    let name = first.as_ref();
    let tty = name.strip_prefix("ttyACM")?.parse::<u32>().ok()?;
    (names.next().is_none() && name == format!("ttyACM{tty}")).then_some(tty)
}

#[test]
fn automatic_board_accepts_high_indices_but_requires_one_node() {
    assert_eq!(acm_index(["ttyACM0"]), Some(0));
    assert_eq!(acm_index(["ttyACM257"]), Some(257));
    assert_eq!(acm_index(["ttyACM0", "ttyACM32"]), None);
    assert_eq!(acm_index(["ttyACM01"]), None);
}

fn scan() -> Result<BTreeMap<String, Endpoint>> {
    let devices = binding::board_devices()?;
    #[cfg(target_os = "linux")]
    let nodes: Vec<_> = fs::read_dir("/sys/class/tty")?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            if !name.as_encoded_bytes().starts_with(b"ttyACM") {
                return None;
            }
            Some((
                entry.path().join("device").canonicalize().ok()?,
                name.into_string().ok()?,
            ))
        })
        .collect();
    let mut found = BTreeMap::new();
    for dev in &devices {
        let (esp, cdc, name) = match (dev.vendor_id(), dev.product_id()) {
            binding::DAP => (false, 1, "FoBE CMSIS-DAP CDC"),
            binding::ESP => (true, 0, "ESP USB Serial/JTAG CDC"),
            _ => continue,
        };
        let Some(serial) = dev.serial_number() else {
            continue;
        };
        if devices
            .iter()
            .filter(|other| {
                other.vendor_id() == dev.vendor_id()
                    && other.product_id() == dev.product_id()
                    && other
                        .serial_number()
                        .is_none_or(|s| s == serial || s.trim().is_empty())
            })
            .count()
            != 1
        {
            continue;
        }
        let compact = serial.replace(':', "");
        if compact.len() != 12
            || !compact.bytes().all(|b| b.is_ascii_hexdigit())
            || compact == "000000000000"
        {
            continue;
        }
        let Ok(serial_sha256) = binding::fingerprint(serial) else {
            continue;
        };
        #[cfg(target_os = "linux")]
        let (selection, path, interface) = {
            let Ok(sys) = dev.sysfs_path().canonicalize() else {
                continue;
            };
            let port = sys
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("invalid USB port")?
                .to_owned();
            let intf = sys.join(format!("{port}:1.{cdc}"));
            if !intf
                .join("driver")
                .canonicalize()
                .is_ok_and(|p| p.ends_with("cdc_acm"))
            {
                continue;
            }
            let Some(tty) = acm_index(
                nodes
                    .iter()
                    .filter_map(|(path, name)| (path == &intf).then_some(name)),
            ) else {
                continue;
            };
            let interface = match fs::read_to_string(intf.join("interface")) {
                Ok(name) => name.trim().to_owned(),
                Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
                Err(e) => return Err(e.into()),
            };
            let selection = Selection {
                port,
                bus: dev.busnum(),
                address: dev.device_address(),
                serial_sha256,
                tty,
            };
            (selection, format!("/dev/ttyACM{tty}"), interface)
        };
        #[cfg(target_os = "macos")]
        let (selection, path, interface) = {
            let Some(mapping) = super::macos::mapping(dev)? else {
                continue;
            };
            (
                Selection {
                    port: mapping.generation,
                    bus: 0,
                    address: dev.device_address(),
                    serial_sha256,
                    tty: 0,
                },
                mapping.callout,
                format!("cdc-{cdc}"),
            )
        };
        let identity = format!("{}:{serial}:{interface}", dev.vendor_id());
        let id = crate::registry::serial_id(&identity);
        let mut record = json!({"id":id,"kind":"serial","identity":identity,"strong_identity":true,
            "name":name,"path":path,"alias":"","alias_ambiguous":false,
            "state":"online","discovery_state":"fresh","capabilities":["serial"]});
        #[cfg(target_os = "linux")]
        let route = &selection.port;
        #[cfg(target_os = "macos")]
        let route = &serialport::Location::from_location_id(dev.location_id()).to_string();
        usb::annotate(
            &mut record,
            if esp { "303a:1001" } else { "1a86:7021" },
            route,
        );
        if !esp
            && serial.len() == 12
            && serial != "000000000000"
            && serial.bytes().all(|v| v.is_ascii_hexdigit())
        {
            record["usb_device_id"] = json!(format!(
                "usb-{}",
                &hex(&Sha256::digest(format!("1a86:7021:{serial}")))[..20]
            ));
        }
        if found
            .insert(
                id,
                Endpoint {
                    selection,
                    esp,
                    record,
                },
            )
            .is_some()
        {
            return Err("ambiguous identity".into());
        }
    }
    Ok(found)
}

mod usb;

// Only a positively identified composite board can be used for debug,
// programming or monitor handoff. Plain USB serial uses the kernel TTY.
enum SerialEndpoint {
    Board(Endpoint),
    Usb {
        key: Option<(bool, String)>,
        binding: binding::Binding,
        record: Value,
    },
}
impl SerialEndpoint {
    fn key(&self) -> Option<(bool, &str)> {
        match self {
            Self::Board(e) => Some((e.esp, &e.selection.serial_sha256)),
            Self::Usb { key, .. } => key.as_ref().map(|(esp, digest)| (*esp, digest.as_str())),
        }
    }
    fn board(&self) -> Option<&Endpoint> {
        match self {
            Self::Board(e) => Some(e),
            Self::Usb { .. } => None,
        }
    }
    fn into_board(self) -> Option<Endpoint> {
        match self {
            Self::Board(e) => Some(e),
            Self::Usb { .. } => None,
        }
    }
    fn record(&self) -> &Value {
        match self {
            Self::Board(e) => &e.record,
            Self::Usb { record, .. } => record,
        }
    }
}

fn serial_scan() -> Result<BTreeMap<String, SerialEndpoint>> {
    let ports: BTreeMap<_, _> = scan()?
        .into_iter()
        .map(|(id, e)| (id, SerialEndpoint::Board(e)))
        .collect();
    usb::extend(ports)
}

#[tokio::test]
async fn stalled_discovery_returns_an_error_instead_of_stale_inventory() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (mut server, _) = listener.accept().await.unwrap();
    let _busy = SCAN.lock().await;
    let registry = Registry::new(None);
    let draining = std::sync::atomic::AtomicBool::new(false);
    let list = handle(
        &mut server,
        json!({"op":"list"}),
        Uuid::new_v4(),
        &registry,
        &draining,
        None,
        Value::Null,
    );
    tokio::time::timeout(std::time::Duration::from_secs(4), list)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        wire::receive(&mut client, 1).await.unwrap(),
        error("discovery_failed")
    );
}

// Serialize scan and reconciliation so an older scan cannot roll back a
// newer observation. Never hold the registry lock while probing OS metadata.
static SCAN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn refresh(
    registry: &Registry,
    _scan: tokio::sync::MutexGuard<'_, ()>,
) -> Result<BTreeMap<String, SerialEndpoint>> {
    let endpoints = serial_scan()?;
    registry.reconcile(endpoints.keys().map(String::as_str).collect());
    Ok(endpoints)
}

// Match the Dashboard discovery budget. Queue outside the blocking pool and
// keep the lock in the worker if the caller times out during an OS scan.
async fn request_refresh(registry: &Registry) -> Option<BTreeMap<String, SerialEndpoint>> {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let scan = SCAN.lock().await;
        let target = registry.clone();
        tokio::task::spawn_blocking(move || refresh(&target, scan).ok())
            .await
            .ok()
            .flatten()
    })
    .await
    .ok()
    .flatten()
}

pub fn discover() -> Result<Value> {
    let rows: Vec<_> = serial_scan()?
        .into_values()
        .map(|e| {
            let mut record = e.record().clone();
            if let Some(board) = e.board() {
                record["serial_sha256"] = json!(board.selection.serial_sha256);
            }
            record
        })
        .collect();
    Ok(json!({"interfaces":rows}))
}

struct Session {
    port: Arc<std::sync::Mutex<Port>>,
    binding: Arc<binding::Binding>,
    _device: Option<nusb::Device>,
    lease: Lease,
}

fn open(
    lease: Lease,
    endpoint: SerialEndpoint,
    line: serial::Line,
    profile: serial::Profile,
) -> Result<Session> {
    let (binding, device) = match endpoint {
        SerialEndpoint::Board(e) if e.esp || profile == serial::Profile::Automatic => {
            (usb::board_binding(&e)?, None)
        }
        SerialEndpoint::Board(e) => {
            let (binding, device, _) = binding::open(&e.selection, e.esp)?;
            (binding, Some(device))
        }
        SerialEndpoint::Usb { binding, .. } => (binding, None),
    };
    binding.validate()?;
    let port = Port::open(
        &binding.tty,
        Some(line.baud),
        line.even,
        line.rtscts,
        profile,
        |f| binding.verify(f),
    )?;
    Ok(Session {
        port: Arc::new(std::sync::Mutex::new(port)),
        binding: Arc::new(binding),
        _device: device,
        lease,
    })
}

pub async fn handle(
    stream: &mut TcpStream,
    request: Value,
    instance: Uuid,
    registry: &Registry,
    draining: &std::sync::atomic::AtomicBool,
    grants: Option<Arc<Grants>>,
    tasks: Value,
) -> io::Result<()> {
    let purpose = request["purpose"].as_str().unwrap_or("");
    let v2 = request["op"] == "upgrade" && matches!(purpose, "riscv_debug" | "s3_dual");
    let mut link = wire::DebugLink::new(stream, false, v2);
    let request = if v2 {
        if request
            != json!({"v":1,"op":"upgrade","version":2,"purpose":purpose,"expected_instance_id":instance})
            || !grants.as_ref().is_some_and(|g| g.debug())
        {
            return wire::send(link.stream, &error("unsupported")).await;
        }
        wire::send(
            link.stream,
            &json!({"v":1,"event":"upgraded","version":2,"purpose":purpose,"instance_id":instance}),
        )
        .await?;
        let msg = link.read(15).await?;
        if msg["op"] != "debug_once"
            || msg["action"]
                != if purpose == "s3_dual" {
                    "dual"
                } else {
                    "interactive"
                }
            || msg["expected_instance_id"] != instance.to_string()
        {
            return link.write(&error("invalid")).await;
        }
        msg
    } else {
        request
    };
    if !v2 && request["action"] == "dual" {
        return link.write(&error("unsupported")).await;
    }
    let list = request["op"] == "list";
    let debug = request["op"] == "debug_once" && grants.is_some();
    if !list && !debug {
        return link.write(&error("unsupported")).await;
    }
    let Some(endpoints) = request_refresh(registry).await else {
        return link.write(&error("discovery_failed")).await;
    };
    let draining = draining.load(std::sync::atomic::Ordering::Acquire);
    if draining && !list {
        return link.write(&error("busy")).await;
    }
    if list {
        let inv = inventory(
            endpoints, registry, instance, draining, grants, tasks, false,
        );
        return wire::send(stream, &inv).await;
    }
    let Some(grants) = grants else { unreachable!() };
    let reply = debug::run(&mut link, request, instance, registry, grants, endpoints).await;
    link.write(&reply).await
}

pub(crate) async fn open_serial(
    stream: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin),
    request: Value,
    instance: Uuid,
    registry: &Registry,
    grants: Option<Arc<Grants>>,
    draining: &std::sync::atomic::AtomicBool,
    authorized: impl Fn() -> bool,
) -> io::Result<()> {
    let Some(endpoints) = request_refresh(registry).await else {
        return wire::send(stream, &error("discovery_failed")).await;
    };
    if draining.load(std::sync::atomic::Ordering::Acquire) {
        return wire::send(stream, &error("busy")).await;
    }
    if !authorized() {
        return wire::send(stream, &error("forbidden")).await;
    }
    serial_session(stream, request, instance, registry, grants, endpoints).await
}

async fn close_serial(
    lease: Lease,
    close: impl FnOnce(bool) -> io::Result<()> + Send + 'static,
) -> io::Result<()> {
    use serial::trace::{Direction::Tx, Stage, mark};
    // Even O_NONBLOCK TTYs can wait for the driver to drain on final close.
    // Hold the lease until the worker has restored and dropped the port.
    mark(Tx, Stage::TtyClosing, 0, None);
    let result = tokio::task::spawn_blocking(move || close(lease.withdraw_cdc())).await?;
    if result.is_err() {
        mark(Tx, Stage::TtyCloseFailed, 0, None);
    }
    mark(Tx, Stage::LeaseReleased, 0, None);
    result
}

#[tokio::test]
async fn slow_tty_close_keeps_lease_without_blocking_other_clients() {
    let registry = Registry::new(Some(&["board".into(), "other".into()]));
    let lease = registry.acquire("board", "first", "serial").unwrap();
    let (started, ready) = tokio::sync::oneshot::channel();
    let (finish, wait) = std::sync::mpsc::channel();
    let closing = tokio::spawn(close_serial(lease, move |restore| {
        assert!(restore);
        started.send(()).unwrap();
        wait.recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        Ok(())
    }));
    ready.await.unwrap();
    assert!(registry.acquire("board", "next", "serial").is_err());
    let _other = registry.acquire("other", "next", "serial").unwrap();
    finish.send(()).unwrap();
    closing.await.unwrap().unwrap();
    assert!(registry.acquire("board", "next", "serial").is_ok());
}

async fn serial_session(
    stream: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin),
    request: Value,
    instance: Uuid,
    registry: &Registry,
    grants: Option<Arc<Grants>>,
    mut endpoints: BTreeMap<String, SerialEndpoint>,
) -> io::Result<()> {
    let id = request["interface"].as_str().unwrap_or_default();
    let controller = request["controller"].as_str().unwrap_or_default();
    let settings = request
        .get("settings")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !serial::valid(&settings) || request.get("close_on_gap").is_some_and(|v| !v.is_boolean()) {
        return wire::send(stream, &error("invalid")).await;
    }
    let profile = if registry.automatic {
        serial::Profile::Automatic
    } else if registry.r2_lines.iter().any(|v| v == id)
        && endpoints
            .get(id)
            .is_none_or(|e| e.board().is_some_and(|b| !b.esp))
    {
        serial::Profile::R2
    } else {
        serial::Profile::Default
    };
    let pinned =
        request.get("expected_identity").is_some() && request.get("expected_instance_id").is_some();
    let has_lines = serial::control::has_lines(&settings);
    if has_lines && (!pinned || request.get("handoff_grant").is_some()) {
        return wire::send(stream, &error("unsupported")).await;
    }
    let mut line =
        match serial::Line::default().patch(&serial::control::framing(&settings), profile) {
            Ok(v) => v,
            Err(code) => return wire::send(stream, &error(code)).await,
        };
    if line.rtscts && has_lines {
        return wire::send(stream, &error("invalid")).await;
    }
    let lease = match registry.acquire(id, controller, "serial") {
        Err(code) => return wire::send(stream, &error(code)).await,
        Ok(l) => l,
    };
    let Some(endpoint) = endpoints.remove(id) else {
        return wire::send(stream, &error("offline")).await;
    };
    if request
        .get("expected_identity")
        .is_some_and(|v| *v != endpoint.record()["identity"])
    {
        return wire::send(stream, &error("identity")).await;
    }
    let mut monitor = if let Some(id_value) = request.get("handoff_grant") {
        let Some(endpoint) = endpoint.board() else {
            return wire::send(stream, &error("unapproved")).await;
        };
        let Some(grants) = &grants else {
            return wire::send(stream, &error("unapproved")).await;
        };
        let Some(g) = grants.get(id) else {
            return wire::send(stream, &error("unapproved")).await;
        };
        if !grants.available(g)
            || g.action
                .image()
                .is_none_or(|image| image.esp() != endpoint.esp)
            || g.serial_sha256 != endpoint.selection.serial_sha256
            || *id_value != g.grant.to_string()
            || request["expected_identity"] != endpoint.record["identity"]
            || request["expected_instance_id"] != instance.to_string()
            || request["close_on_gap"] != true
        {
            return wire::send(stream, &error("unapproved")).await;
        }
        Some(serial::Monitor {
            pause: lease.monitor(g.grant).map_err(io::Error::other)?,
            confirm: None,
        })
    } else {
        None
    };
    let key = endpoint.key().map(|(esp, digest)| (esp, digest.to_owned()));
    if let Some(grants) = &grants
        && let Some((esp, digest)) = &key
        && (grants.board_pending(*esp, digest)
            || grants.get(id).is_some_and(|g| g.serial_sha256 != *digest))
    {
        return wire::send(stream, &error("reconcile_required")).await;
    }
    let share = endpoint.board().is_some_and(|e| e.esp)
        && !has_lines
        && !line.rtscts
        && line.baud != 1200
        && monitor.is_none()
        && grants
            .as_ref()
            .and_then(|gs| gs.get(id))
            .is_some_and(|g| g.action.independent_jtag());
    let native =
        endpoint.board().is_some_and(|e| e.esp) || endpoint.record()["usb_model"] == "303a:1001";
    let result = tokio::task::spawn_blocking(move || {
        open(lease, endpoint, line, profile).map_err(|e| e.to_string())
    })
    .await?;
    let session = match result {
        Ok(s) => s,
        Err(e) => {
            eprintln!("serial open failed: {e}");
            return wire::send(stream, &error("open_failed")).await;
        }
    };
    let result = async {
        let setup = {
            let mut port = session.port.lock().unwrap();
            if has_lines
                && (session.binding.verify(&port.file).is_err()
                    || port.set_lines(&settings).is_err()
                    || session.binding.verify(&port.file).is_err())
            {
                None
            } else {
                Some((port.file.try_clone()?, port.report(line)))
            }
        };
        let Some((fd, report)) = setup else {
            return wire::send(stream, &error("line_control_failed")).await;
        };
        let port = unsafe { AsyncFd::register(fd) }.map_err(io::Error::from)?;
        if share {
            let binding = session.binding.clone();
            let keep = session.port.clone();
            session.lease.share_cdc(Arc::new(move || {
                binding.verify(&keep.lock().unwrap().file).is_ok()
            }));
        }
        wire::send(
            stream,
            &json!({"v":1,"event":"ready","interface":id,"controller":controller}),
        )
        .await?;
        wire::send(
            stream,
            &json!({"v":1,"event":"state","state":"connected","settings":report}),
        )
        .await?;
        let monitoring = monitor.is_some();
        serial::forward(
            stream,
            &port,
            &session.lease,
            monitor.as_mut(),
            || {
                session.binding.validate().is_ok()
                    && (monitoring
                        || session.lease.has_probe()
                        || !grants
                            .as_ref()
                            .zip(key.as_ref())
                            .is_some_and(|(gs, (esp, digest))| gs.board_pending(*esp, digest)))
            },
            native,
            |settings| {
                if !serial::valid(settings) {
                    return Err("invalid");
                }
                let controls = serial::control::has_lines(settings);
                if controls && !pinned {
                    return Err("identity_required");
                }
                let frame = serial::control::framing(settings);
                let next = line.patch(&frame, profile)?;
                if controls && (line.rtscts || next.rtscts) {
                    return Err("unsupported");
                }
                let mut port = session.port.lock().unwrap();
                session.binding.verify(&port.file).map_err(|_| "identity")?;
                if line != next {
                    port.configure(next).map_err(|_| "configure_failed")?;
                    line = next;
                }
                if controls {
                    port.set_lines(settings)
                        .map_err(|_| "line_control_failed")?;
                }
                session.binding.verify(&port.file).map_err(|_| "identity")?;
                Ok(port.report(line))
            },
        )
        .await
    }
    .await;
    close_serial(session.lease, move |restore| {
        let _device = session._device;
        if restore {
            let mut port = session.port.lock().unwrap();
            port.restore()
                .map_err(|e| io::Error::other(e.to_string()))?;
            if session.binding.verify(&port.file).is_err() {
                return Err(io::Error::other("terminal generation lost"));
            }
        }
        drop(session.port);
        Ok(())
    })
    .await?;
    if let Some(confirm) = monitor.and_then(|m| m.confirm) {
        let _ = confirm.send(());
    }
    result
}

pub(crate) async fn serial_inventory(
    registry: &Registry,
    instance: Uuid,
    grants: Option<Arc<Grants>>,
) -> Option<Value> {
    let endpoints = request_refresh(registry).await?;
    Some(inventory(
        endpoints,
        registry,
        instance,
        false,
        grants,
        Value::Null,
        false,
    ))
}

pub(crate) fn snapshot(
    registry: &Registry,
    instance: Uuid,
    draining: bool,
    grants: Option<Arc<Grants>>,
    tasks: Value,
) -> Result<Value> {
    let endpoints = refresh(registry, SCAN.blocking_lock())?;
    Ok(inventory(
        endpoints, registry, instance, draining, grants, tasks, true,
    ))
}
fn inventory(
    endpoints: BTreeMap<String, SerialEndpoint>,
    registry: &Registry,
    instance: Uuid,
    draining: bool,
    grants: Option<Arc<Grants>>,
    tasks: Value,
    local: bool,
) -> Value {
    let mut interfaces = vec![];
    for status in registry.list().as_array().unwrap() {
        let id = status["id"].as_str().unwrap();
        if !local && status["published"] == false {
            continue;
        }
        if let Some(grants) = &grants
            && let Some(g) = grants.get(id)
            && (grants.available(g)
                || !status["probe_operation"].is_null()
                || matches!(status["operation"].as_str(), Some("debug_once" | "jtag")))
            && let Some(endpoint) = endpoints.get(id).and_then(SerialEndpoint::board)
            && let Some(mut probe) =
                g.descriptor(id, endpoint.esp, &endpoint.selection.serial_sha256)
        {
            probe["group_id"] = json!(id);
            probe["discovery_state"] = json!("fresh");
            probe["pending"] = json!(grants.pending(g));
            if local {
                probe["published"] = json!(status["published"] != false);
            }
            for key in ["usb_device_id", "usb_path", "usb_functions"] {
                if let Some(value) = endpoint.record.get(key) {
                    probe[key] = value.clone();
                }
            }
            if !status["probe_operation"].is_null() {
                probe["operation"] = status["probe_operation"].clone();
                probe["controller"] = status["probe_controller"].clone();
            } else if status["cdc_shareable"] != true || !g.action.independent_jtag() {
                probe["operation"] = status["operation"].clone();
                probe["controller"] = status["controller"].clone();
            }
            if !grants.available(g) || !probe["operation"].is_null() {
                probe.as_object_mut().unwrap().remove("grant");
            }
            registry.labels.apply(&mut probe);
            interfaces.push(probe);
        }
        let program = grants.as_ref().and_then(|gs| {
            let g = gs.get(id)?;
            let endpoint = endpoints.get(id)?.board()?;
            let image = g.action.image()?;
            (gs.available(g)
                && endpoint.esp == image.esp()
                && g.serial_sha256 == endpoint.selection.serial_sha256)
                .then_some((
                    g.grant,
                    image.rewrite,
                    image.purpose(),
                    g.action.images().len(),
                ))
        });
        let mut record=endpoints.get(id).map(|e|e.record().clone()).unwrap_or_else(||json!({"id":id,"kind":"serial","state":"offline","discovery_state":"missing","capabilities":[]}));
        record["group_id"] = json!(id);
        if local {
            record["published"] = json!(status["published"] != false);
        }
        if let Some((esp, digest)) = endpoints.get(id).and_then(SerialEndpoint::key) {
            record["pending"] = json!(
                grants
                    .as_ref()
                    .is_some_and(|g| { g.board_pending(esp, digest) })
            );
        }
        if let Some((grant, rewrite_matching, purpose, count)) = program {
            if count > 1 {
                record["program_ranges"] = json!(count);
            }
            record["rewrite_matching"] = json!(rewrite_matching);
            record["program_grant"] = json!(grant);
            record["capabilities"] = json!(["serial", purpose]);
        }
        if let Some(c) = status.get("console") {
            record["console"] = c.clone();
        }
        for k in ["session_state", "operation", "controller", "traffic"] {
            record[k] = status[k].clone()
        }
        registry.labels.apply(&mut record);
        interfaces.push(record);
    }
    let mut features = vec![
        "serial_close_on_gap",
        "serial_control",
        "shared_console",
        "console_replay",
    ];
    if grants.is_some() {
        features.push("job_history");
    }
    if grants.as_ref().is_some_and(|g| g.programming()) {
        features.extend([
            "task_instance",
            "task_wait",
            "task_summary",
            "monitor_handoff",
            "program_check",
        ]);
        for purpose in ["managed_c6", "managed_esp", "managed_r2"] {
            if interfaces.iter().any(|r| r["capabilities"][1] == purpose) {
                features.push(purpose)
            }
        }
    }
    if grants.as_ref().is_some_and(|g| g.debug()) {
        features.extend(["debug_once", "v2_riscv_debug", "v2_s3_dual"])
    }
    let inv = json!({"v":1,"event":"inventory","instance_id":instance,"features":features,
            "mode":if registry.automatic {"auto"}else{"manual"},"interfaces":interfaces,"fixture_only":false,"draining":draining,"warnings":[],
            "discovery":{"serial":"fresh"},"max_chunk":wire::CHUNK});
    crate::service::with_tasks(inv, tasks)
}

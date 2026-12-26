use super::grants::{Grants, Operation};
use super::{binding, transport::Selection, uart::Port};
use crate::debug::arm::{self, Command};
use crate::{
    Result, hex,
    registry::{Lease, Registry},
    serial,
    service::error,
    wire,
};
use nusb::MaybeFuture;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::{collections::BTreeMap, fs, io};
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
    let devices: Vec<_> = nusb::list_devices().wait()?.collect();
    let mut found = BTreeMap::new();
    for dev in &devices {
        let (esp, cdc, name) = match (dev.vendor_id(), dev.product_id()) {
            (0x1a86, 0x7021) => (false, 1, "FoBE CMSIS-DAP CDC"),
            (0x303a, 0x1001) => (true, 0, "ESP USB Serial/JTAG CDC"),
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
            let Some(tty) = acm_index(fs::read_dir("/sys/class/tty")?.flatten().filter_map(
                |entry| {
                    let name = entry.file_name();
                    if !name.as_encoded_bytes().starts_with(b"ttyACM")
                        || entry.path().join("device").canonicalize().ok()? != intf
                    {
                        return None;
                    }
                    name.into_string().ok()
                },
            )) else {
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
            let Some(mapping) = super::apple::mapping(dev)? else {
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
        let id = format!("serial-{}", &hex(&Sha256::digest(&identity))[..20]);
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

// Serialize scan and reconciliation so an older scan cannot roll back a
// newer observation. Never hold the registry lock while probing OS metadata.
fn refresh(registry: &Registry) -> Result<BTreeMap<String, SerialEndpoint>> {
    static SCAN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = SCAN.lock().map_err(|_| "discovery interrupted")?;
    let endpoints = serial_scan()?;
    registry.reconcile(endpoints.keys().map(String::as_str).collect());
    Ok(endpoints)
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
    if !list && !debug && request["op"] != "serial" {
        return link.write(&error("unsupported")).await;
    }
    let target = registry.clone();
    let Ok(Ok(endpoints)) =
        tokio::task::spawn_blocking(move || refresh(&target).map_err(|_| ())).await
    else {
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
    if debug {
        let Some(grants) = grants else { unreachable!() };
        let reply = debug_once(&mut link, request, instance, registry, grants, endpoints).await;
        return link.write(&reply).await;
    }
    serial_session(stream, request, instance, registry, grants, endpoints).await
}

pub(crate) async fn console(
    stream: &mut tokio::io::DuplexStream,
    request: Value,
    instance: Uuid,
    registry: &Registry,
    grants: Option<Arc<Grants>>,
    draining: &std::sync::atomic::AtomicBool,
) -> io::Result<()> {
    let target = registry.clone();
    let Ok(Ok(endpoints)) =
        tokio::task::spawn_blocking(move || refresh(&target).map_err(|_| ())).await
    else {
        return wire::send(stream, &error("discovery_failed")).await;
    };
    if draining.load(std::sync::atomic::Ordering::Acquire) {
        return wire::send(stream, &error("busy")).await;
    }
    serial_session(stream, request, instance, registry, grants, endpoints).await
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
    let result = serial::forward(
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
    .await;
    drop(port);
    if session.lease.withdraw_cdc() {
        let mut port = session.port.lock().unwrap();
        port.restore()
            .map_err(|e| io::Error::other(e.to_string()))?;
        if session.binding.verify(&port.file).is_err() {
            return Err(io::Error::other("terminal generation lost"));
        }
    }
    drop(session);
    if let Some(confirm) = monitor.and_then(|m| m.confirm) {
        let _ = confirm.send(());
    }
    result
}

async fn debug_once(
    link: &mut wire::DebugLink<'_>,
    req: Value,
    instance: Uuid,
    registry: &Registry,
    grants: Arc<Grants>,
    endpoints: BTreeMap<String, SerialEndpoint>,
) -> Value {
    if req["expected_instance_id"] != instance.to_string()
        || req
            .as_object()
            .is_none_or(|obj| obj.len() != 9 + usize::from(obj.contains_key("core")))
    {
        return error("invalid");
    }
    for (board, item) in endpoints {
        let Some(endpoint) = item.into_board() else {
            continue;
        };
        let Some(grant) = grants.get(&board) else {
            continue;
        };
        let Some(probe) = grant.descriptor(&board, endpoint.esp, &endpoint.selection.serial_sha256)
        else {
            continue;
        };
        if req["interface"] != probe["id"] {
            continue;
        }
        if req["expected_identity"] != probe["identity"]
            || req.get("core") != probe.get("core")
            || req["target"] != probe["target"]
            || req["grant"] != probe["grant"]
            || req["action"] != probe["capabilities"][0]
        {
            return error("identity");
        }
        let lease = match registry.acquire(
            &board,
            req["controller"].as_str().unwrap_or_default(),
            if grant.action.independent_jtag() {
                "jtag"
            } else {
                "debug_once"
            },
        ) {
            Ok(l) => l,
            Err(code) => return error(code),
        };
        let deadline = if matches!(grant.action, Operation::RiscvDebug { .. }) {
            120
        } else {
            12
        };
        let grant = grant.clone();
        let (send, mut stops) = tokio::sync::mpsc::channel(1);
        let worker = tokio::task::spawn_blocking(move || {
            execute_once(lease, req, instance, grants, grant, endpoint, send)
        });
        while let Some((mut snapshot, answer)) = stops.recv().await {
            let decision = async {
                if let Some(Value::Array(chunks))=snapshot.as_object_mut().unwrap().remove("chunks"){
                    for (i,bytes) in chunks.into_iter().enumerate(){
                        let packet=json!({"v":1,"event":"ram_data","grant":snapshot["grant"],"instance_id":instance,
                        "stop":snapshot["stop"],"core":0,"request":snapshot["data"]["request"],"offset":i*4096,"bytes":bytes});
                        link.write(&packet).await?;
                    }
                }
                link.write(&snapshot).await?;
                link.read(deadline).await
            }
            .await;
            match decision {
                Ok(step) => {
                    let _ = answer.send(step);
                }
                Err(_) => {
                    drop(answer);
                    break;
                }
            }
        }
        return worker.await.unwrap_or_else(|_| error("outcome_unknown"));
    }
    error("not_found")
}

type Stop = (Value, std::sync::mpsc::SyncSender<Value>);

fn prompt(
    send: &tokio::sync::mpsc::Sender<Stop>,
    mut frame: Value,
    grant: Uuid,
    instance: Uuid,
) -> Option<Command> {
    stamp(&mut frame, grant, instance);
    let cmd = ask(send, &frame, 15)?;
    if frame["target"] == "nrf54l15" {
        arm::decision(&frame, &cmd)
    } else {
        crate::debug::control::decision(&frame, &cmd)
            .map(|step| if step { Command::Step } else { Command::Detach })
    }
}
fn stamp(frame: &mut Value, grant: Uuid, instance: Uuid) {
    frame["v"] = json!(1);
    frame["grant"] = json!(grant);
    frame["instance_id"] = json!(instance);
    frame["nonce"] = json!(Uuid::new_v4());
}
fn ask(send: &tokio::sync::mpsc::Sender<Stop>, frame: &Value, seconds: u64) -> Option<Value> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    send.try_send((frame.clone(), tx)).ok()?;
    rx.recv_timeout(std::time::Duration::from_secs(seconds))
        .ok()
}
fn execute_once(
    lease: Lease,
    req: Value,
    instance: Uuid,
    grants: Arc<Grants>,
    grant: super::grants::Grant,
    endpoint: Endpoint,
    send: tokio::sync::mpsc::Sender<Stop>,
) -> Value {
    if !lease.valid_cdc() {
        return error("identity");
    }
    let Ok(receipt) = grants.reserve(&grant) else {
        return error("reconcile_required");
    };
    let result = binding::session(&endpoint.selection, endpoint.esp, |binding, _, intf| {
        if !lease.valid_cdc() {
            return Err("CDC generation lost".into());
        }
        let mut stop = 0;
        let mut abandoned = false;
        let mut exchange = |snapshot: &Value| -> Result<bool> {
            stop += 1;
            let mut frame = snapshot.clone();
            if matches!(grant.action, Operation::C3Session {}) {
                frame["target"] = json!("esp32c3");
            }
            frame["event"] = json!("stopped");
            frame["stop"] = json!(stop);
            let command = prompt(&send, frame, grant.grant, instance);
            abandoned |= command.is_none();
            Ok(command == Some(Command::Step))
        };
        match grant.action {
            Operation::RiscvDebug { access } => {
                super::c6::debug::interactive(intf, access, &mut |state| {
                    let mut frame = state.clone();
                    stamp(&mut frame, grant.grant, instance);
                    let reply = ask(&send, &frame, if access.halt_only { 3 } else { 125 })?;
                    crate::riscv::decision(&frame, &reply)
                })
            }
            Operation::RiscvSession { policy } => {
                let mut record = super::c6::debug::application(intf, policy, &mut exchange)?;
                record["abandoned"] = json!(abandoned);
                Ok(record)
            }
            Operation::C3Step {} => super::c6::debug::c3_step(binding, intf, None),
            Operation::C3Session {} => {
                let mut record = super::c6::debug::c3_step(binding, intf, Some(&mut exchange))?;
                record["abandoned"] = json!(abandoned);
                Ok(record)
            }
            Operation::S3DualSnapshot {} => super::s3::dual_snapshot(intf),
            Operation::S3Dual { steps } => super::s3::dual(binding, intf, steps, |mut frame| {
                stamp(&mut frame, grant.grant, instance);
                let reply = ask(&send, &frame, 15)?;
                super::s3::decision(&frame, &reply)
            }),
            Operation::S3Session { core, steps } => super::s3::run(
                binding,
                intf,
                core,
                steps,
                Some(
                    &mut |frame| match prompt(&send, frame, grant.grant, instance) {
                        Some(Command::Step) => Some(true),
                        Some(Command::Detach) => Some(false),
                        _ => None,
                    },
                ),
            ),
            Operation::S3Snapshot { core } | Operation::S3Step { core } => super::s3::run(
                binding,
                intf,
                core,
                u8::from(matches!(grant.action, Operation::S3Step { .. })),
                None,
            ),
            Operation::EspJtagInspect { target } => super::c6::debug::inspect(intf, target.name()),
            Operation::EspRomReset { address, size, .. } => {
                let expected = grant.action.wake_target();
                super::c6::rom::session(binding, expected.is_some(), |port| {
                    super::c6::rom::inspect(port, expected, address, size)
                })
            }
            Operation::R2Digest { size } => {
                super::linux::with_probe(intf, false, |bus| super::swd::target::digest(bus, size))
            }
            Operation::R2Reset {} => {
                super::linux::with_probe(intf, false, |bus| super::swd::target::reset(bus))
            }
            Operation::R2Program { .. }
            | Operation::EspRanges { .. }
            | Operation::EspProgram { .. }
            | Operation::C6Program { .. }
            | Operation::C6Program35Sectors { .. } => Err("invalid debug action".into()),
            Operation::R2Session { .. } | Operation::R2SessionReset { .. } => {
                let policy = grant.action.session_policy().ok_or("invalid grant")?;
                super::linux::with_probe(intf, false, |bus| {
                    super::swd::target::session(bus, policy, |state| {
                        let mut frame = state.clone();
                        frame["target"] = json!("nrf54l15");
                        prompt(&send, frame, grant.grant, instance)
                    })
                })
            }
            Operation::R2Inspect {} => super::linux::inspect_r2(intf, endpoint.selection.clone()),
            Operation::C6Session { count, watch } | Operation::C6Step { count, watch } => {
                let policy = super::session::Policy {
                    count,
                    watch,
                    samples: 1,
                    step: true,
                    compare_reads: false,
                };
                let record = match grant.action {
                    Operation::C6Session { .. } => super::c6::debug::session(
                        intf,
                        "step",
                        |state| policy.check(state),
                        Some(&mut exchange),
                    )?,
                    _ => super::c6::debug::checked(intf, "step", |state| policy.check(state))?,
                };
                if record["step"]["detached"] != true {
                    policy.validate_reply("step", &record)?;
                }
                let independent =
                    super::c6::debug::checked(intf, "observe", |state| policy.check(state))?;
                Ok(json!({"operation":record,"exit":independent,"abandoned":abandoned}))
            }
        }
    });
    let data = match result {
        Ok(v) => v,
        Err(e) => {
            eprintln!("debug outcome unresolved: {e}");
            return error("outcome_unknown");
        }
    };
    let reply = json!({"v":1,"event":"debug_result","grant":grant.grant,"instance_id":instance,
                "interface":req["interface"],"action":req["action"],"released":true,"data":data});
    if receipt.finish(&reply).is_err() {
        return error("outcome_unknown");
    }
    reply
}

pub(crate) struct Program {
    board: String,
    expected: String,
    digest: String,
    action: Operation,
    images: Vec<Vec<u8>>,
    receipt: super::session_receipt::Reservation,
}

pub(crate) struct ApprovedUpload<'a> {
    grants: &'a Grants,
    grant: &'a super::grants::Grant,
    board: &'a str,
    expected: &'a str,
}

impl<'a> ApprovedUpload<'a> {
    pub fn validate(grants: &'a Grants, req: &'a Value) -> Result<Self> {
        let board = req["interface"].as_str().ok_or("no interface")?;
        let grant = grants.get(board).ok_or("no grant")?;
        let image = grant.action.image().ok_or("programming forbidden")?;
        let rewrite_matching = image.rewrite;
        let previous = req.get("previous_md5");
        let policies = grant.action.images();
        let files = req["files"].as_array().ok_or("missing files")?;
        if policies.len() > 1 && previous.is_some() {
            return Err("range-specific preconditions required".into());
        }
        if previous
            .is_some_and(|v| image.previous_md5.is_none() || v.as_str() != image.previous_md5)
        {
            return Err("wrong sector base".into());
        }
        if req["op"] != "upgrade"
            || grant.grant.to_string() != req["task_id"]
            || req.get("rewrite_matching") != rewrite_matching.then_some(&Value::Bool(true))
            || req["target"] != image.target()
            || req["purpose"] != image.purpose()
            || files.len() != policies.len()
            || files
                .iter()
                .zip(policies)
                .any(|(file, policy)| *file != policy.file())
            || req.as_object().is_none_or(|o| {
                o.len() != 11 + usize::from(rewrite_matching) + usize::from(previous.is_some())
            })
        {
            return Err("unapproved upload".into());
        }
        let expected = req["expected_identity"]
            .as_str()
            .ok_or("identity required")?;
        if format!("serial-{}", &hex(&Sha256::digest(expected))[..20]) != board {
            return Err("inconsistent identity".into());
        }
        Ok(Self {
            grants,
            grant,
            board,
            expected,
        })
    }

    pub async fn read(
        &self,
        staged: Vec<fs::File>,
        coordinated: bool,
    ) -> std::result::Result<Vec<Vec<u8>>, &'static str> {
        let grant = self.grant;
        if !self.grants.available(grant) {
            return Err("reconcile_required");
        }
        let selection = if coordinated {
            Some((
                self.board.to_owned(),
                self.expected.to_owned(),
                grant.serial_sha256.clone(),
            ))
        } else {
            None
        };
        let action = grant.action.clone();
        tokio::task::spawn_blocking(move || {
            use std::io::{Read, Seek};
            let policy = action.image().ok_or("unapproved")?;
            let policies = action.images();
            if staged.len() != policies.len() {
                return Err("invalid");
            }
            let mut images = Vec::new();
            for (mut file, policy) in staged.into_iter().zip(policies) {
                let mut image = Vec::new();
                file.rewind().map_err(|_| "io")?;
                file.take(u64::from(policy.size) + 1)
                    .read_to_end(&mut image)
                    .map_err(|_| "io")?;
                if image.len() != policy.size as usize
                    || hex(&Sha256::digest(&image)) != policy.sha256
                {
                    return Err("invalid");
                }
                crate::image::validate(policy.target(), policy.address, &image)
                    .map_err(|_| "invalid")?;
                if !action.authentic(&image) {
                    return Err("invalid");
                }
                images.push(image);
            }
            if let Some((board, identity, digest)) = selection {
                let endpoint = scan()
                    .map_err(|_| "discovery_failed")?
                    .remove(&board)
                    .ok_or("offline")?;
                if endpoint.esp != policy.esp()
                    || endpoint.selection.serial_sha256 != digest
                    || endpoint.record["identity"] != identity
                {
                    return Err("identity");
                }
            }
            Ok(images)
        })
        .await
        .map_err(|_| "io")?
    }

    pub fn reserve(
        self,
        instance: Uuid,
        fingerprint: &str,
        images: Vec<Vec<u8>>,
    ) -> Result<Program> {
        let grant = self.grant;
        Ok(Program {
            board: self.board.to_owned(),
            expected: self.expected.to_owned(),
            digest: grant.serial_sha256.clone(),
            action: grant.action.clone(),
            images,
            receipt: self.grants.reserve_program(grant, instance, fingerprint)?,
        })
    }
}

impl Program {
    pub fn run(self, instance: Uuid, mut task: Value) -> Result<Value> {
        let policy = self.action.image().ok_or("missing program policy")?;
        let image = self.images.first().ok_or("missing image")?;
        let endpoint = scan()?.remove(&self.board).ok_or("missing board")?;
        if endpoint.esp != policy.esp()
            || endpoint.selection.serial_sha256 != self.digest
            || endpoint.record["identity"] != self.expected
        {
            return Err("board changed".into());
        }
        let changed = binding::session(&endpoint.selection, endpoint.esp, |binding, _, intf| {
            if let Some(previous) = policy.previous {
                let outcome = super::linux::with_probe(intf, false, |bus| {
                    super::swd::target::program(bus, policy.address, image, previous)
                })?;
                outcome["changed"]
                    .as_bool()
                    .ok_or_else(|| "missing readback".into())
            } else {
                super::c6::rom::session(binding, self.action.wake_target().is_some(), |port| {
                    if let Operation::EspRanges { ranges, .. } = &self.action {
                        let mut progress = Vec::new();
                        let changed = super::c6::rom::provision_ranges(
                            policy.target(),
                            port,
                            ranges,
                            &self.images,
                            |index, state| {
                                let item = json!({"index":index,"address":ranges[index].address,"state":state});
                                self.receipt.progress(index, state, &item)?;
                                progress.push(item);
                                Ok(())
                            },
                        )?;
                        task["ranges"] = json!(progress);
                        return Ok(changed);
                    }
                    super::c6::rom::provision(
                        policy.target(),
                        port,
                        image,
                        policy.rewrite,
                        policy.address,
                        policy.previous_md5,
                    )
                })
            }
        })?;
        task["state"] = json!("succeeded");
        task["programmed"] = json!(changed);
        task["verification"] = json!(if endpoint.esp {
            "rom_md5"
        } else {
            "rram_readback"
        });
        task["message"] = json!(if changed {
            "programmed and verified"
        } else {
            "already present and verified"
        });
        task["finished"] = json!(crate::jobs::now());
        self.receipt
            .finish(&json!({"v":1,"event":"task","instance_id":instance,"task":task}))?;
        Ok(task)
    }
}

pub(crate) fn snapshot(
    registry: &Registry,
    instance: Uuid,
    draining: bool,
    grants: Option<Arc<Grants>>,
    tasks: Value,
) -> Result<Value> {
    let endpoints = refresh(registry)?;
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

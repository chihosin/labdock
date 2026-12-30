pub(crate) mod admin;
mod discovery;
mod operator;
pub(crate) mod shared;
mod transport;
use crate::{Result, registry::Registry, serial, state::Directory, wire};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{io, net::SocketAddr};
use tokio::sync::Semaphore;
use tokio::sync::watch;
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinSet,
};
use uuid::Uuid;

const STREAMS: usize = 16;
// Keep four connections available for short queries under full load.
const CONNECTIONS: usize = STREAMS + crate::jobs::WAITERS + 4;

pub fn error(code: &str) -> Value {
    json!({"v":1,"event":"error","code":code,"message":code})
}

pub(crate) fn with_tasks(mut inventory: Value, mut tasks: Value) -> Value {
    if !tasks.is_null() {
        inventory["tasks"] = tasks["tasks"].take();
        if tasks["history"].is_array() {
            inventory["history"] = tasks["history"].take();
        }
    }
    inventory
}

#[derive(Clone)]
struct Service {
    transport: Arc<std::sync::Mutex<transport::Transport>>,
    access: Option<crate::management::Access>,
    require_pairing: bool,
    instance: Uuid,
    physical: bool,
    grants: Option<Arc<crate::hardware::grants::Grants>>,
    jobs: Option<Arc<crate::jobs::Jobs>>,
    history: Arc<Vec<Value>>,
    endpoints: Registry,
    draining: Arc<AtomicBool>,
    gaps: watch::Sender<()>,
    streams: Arc<Semaphore>,
    locks: Arc<Vec<Directory>>,
    state: Option<std::path::PathBuf>,
}

fn fixture_inventory(service: &Service, draining: bool, start: std::time::Instant) -> Value {
    let instance = service.instance;
    let interfaces = service.endpoints.list();
    let mut features = vec![
        "fixture_rsp",
        "fixture_debug",
        "v2_echo",
        "fixture_raw",
        "serial_close_on_gap",
        "serial_control",
        "shared_console",
        "console_replay",
    ];
    if service.jobs.is_some() {
        features.extend([
            "task_summary",
            "task_instance",
            "task_wait",
            "fixture_jobs",
            "fixture_upload",
        ])
    }
    let starts = service
        .jobs
        .as_ref()
        .map(|j| j.starts.load(std::sync::atomic::Ordering::Relaxed));
    let inventory = json!({"v":1,"event":"inventory","instance_id":instance,
            "features":features,"fixture_starts":starts,"fixture_waiters":service.jobs.as_ref().map(|j| j.waiting()),"mode":"manual","interfaces":interfaces,"inventory_us":start.elapsed().as_micros(),
            "fixture_only":true,"draining":draining,"warnings":["synthetic only"],"open_attempts":service.endpoints.attempts.load(std::sync::atomic::Ordering::Relaxed),
            "denied_device_requests":service.endpoints.denied.load(std::sync::atomic::Ordering::Relaxed),
            "discovery":{"serial":"fresh"},"max_chunk":wire::CHUNK});
    inventory
}

async fn handle(
    mut stream: TcpStream,
    service: Service,
    tx: tokio::sync::mpsc::Sender<admin::Remote>,
) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let mut request =
        wire::receive(&mut stream, if service.require_pairing { 5 } else { 30 }).await?;
    let auth = if matches!(request["op"].as_str(), Some("pair" | "auth")) {
        let Some(access) = &service.access else {
            return wire::send(&mut stream, &error("pairing_unavailable")).await;
        };
        if request["op"] == "pair" && service.draining.load(Ordering::Acquire) {
            return wire::send(&mut stream, &error("busy")).await;
        }
        let Some(auth) = access.handshake(&mut stream, &request).await? else {
            return Ok(());
        };
        request = wire::receive(&mut stream, 10).await?;
        if !access.authorized(auth.id) {
            return wire::send(&mut stream, &error("forbidden")).await;
        }
        Some(auth)
    } else if service.require_pairing
        || service
            .access
            .as_ref()
            .is_some_and(crate::management::Access::enrolled)
    {
        return wire::send(&mut stream, &error("pairing_required")).await;
    } else {
        None
    };
    if request["op"] == "dashboard" {
        let Some(auth) = auth else {
            return wire::send(&mut stream, &error("forbidden")).await;
        };
        return tx
            .try_send(admin::Remote {
                stream,
                auth,
                body: request["body"].take(),
            })
            .map_err(|_| io::Error::other("dashboard busy"));
    }
    if request["op"] == "list" && request["then"] == "serial" {
        if service.draining.load(Ordering::Acquire) {
            return wire::send(&mut stream, &error("busy")).await;
        }
        let mut inv = if service.physical {
            let Some(v) = crate::hardware::live::serial_inventory(
                &service.endpoints,
                service.instance,
                service.grants.clone(),
            )
            .await
            else {
                return wire::send(&mut stream, &error("discovery_failed")).await;
            };
            v
        } else {
            fixture_inventory(&service, false, std::time::Instant::now())
        };
        inv["continue_serial"] = json!(true);
        wire::send(&mut stream, &inv).await?;
        request = wire::receive(&mut stream, 5).await?;
        if request["op"] != "serial"
            || request["expected_instance_id"] != service.instance.to_string()
            || !request["expected_identity"].is_string()
            || request["close_on_gap"] != true
            || auth.as_ref().is_some_and(|a| {
                !service
                    .access
                    .as_ref()
                    .is_some_and(|access| access.authorized(a.id))
            })
        {
            return wire::send(&mut stream, &error("invalid")).await;
        }
    }
    if request["op"] == "serial"
        && let Some(id) = request["interface"].as_str()
    {
        match service.endpoints.labels.resolve(id) {
            Ok(resolved) if resolved != id => request["interface"] = json!(resolved),
            Ok(_) => {}
            Err(code) => return wire::send(&mut stream, &error(code)).await,
        }
    }
    if request["op"] == "serial" && request.get("console").is_none() {
        let capture = serial::trace::Capture::new(&stream, &request, "server");
        return service
            .direct(&mut stream, request, capture, false, || {
                auth.as_ref().is_none_or(|a| {
                    service
                        .access
                        .as_ref()
                        .is_some_and(|access| access.authorized(a.id))
                })
            })
            .await;
    }
    if !service.storage_intact() {
        service.freeze();
    }
    let instance = service.instance;
    let draining = service.draining.load(Ordering::Acquire);
    if draining && !matches!(request["op"].as_str(), Some("job" | "job_history" | "list")) {
        return wire::send(&mut stream, &error("busy")).await;
    }
    if request
        .get("expected_instance_id")
        .is_some_and(|v| v != &instance.to_string())
    {
        return wire::send(&mut stream, &error("instance_changed")).await;
    }
    if request["op"] == "serial" && request.get("console").is_some() {
        let Ok(_permit) = service.streams.try_acquire() else {
            return wire::send(&mut stream, &error("busy")).await;
        };
        return shared::serve(stream, request, &service, auth).await;
    }
    let tasks = if request["op"] == "list" && request["include_tasks"] == true {
        service.task_lists()
    } else {
        Value::Null
    };
    #[cfg(feature = "quic")]
    if request["op"] == "list"
        && request.get("then").is_none()
        && request["serial_quic_v1"] == true
        && !draining
        && let Some(auth) = &auth
        && service.offer().is_some()
    {
        let inv = if service.physical {
            let Some(inv) = crate::hardware::live::serial_inventory(
                &service.endpoints,
                instance,
                service.grants.clone(),
            )
            .await
            else {
                return wire::send(&mut stream, &error("discovery_failed")).await;
            };
            inv
        } else {
            fixture_inventory(&service, false, std::time::Instant::now())
        };
        let mut inv = with_tasks(inv, tasks);
        if !service
            .access
            .as_ref()
            .is_some_and(|a| a.authorized(auth.id))
            || service.draining.load(Ordering::Acquire)
        {
            return wire::send(&mut stream, &error("forbidden")).await;
        }
        if let Some(offer) = service.offer() {
            inv["serial_quic_v1"] = json!(offer);
        }
        return wire::send(&mut stream, &inv).await;
    }
    if service.physical {
        let _permit = if matches!(
            request["op"].as_str(),
            Some("list" | "job" | "program_check")
        ) {
            None
        } else {
            let Ok(permit) = service.streams.try_acquire() else {
                return wire::send(&mut stream, &error("busy")).await;
            };
            Some(permit)
        };
        if request["op"] == "program_check" {
            request["op"] = json!("upgrade");
            let approved = request["expected_instance_id"] == instance.to_string()
                && request["version"] == 2
                && service.grants.as_ref().is_some_and(|gs| {
                    crate::hardware::live::ApprovedUpload::validate(gs, &request).is_ok()
                        && request["interface"]
                            .as_str()
                            .and_then(|id| gs.get(id))
                            .is_some_and(|g| gs.available(g))
                });
            return wire::send(
                &mut stream,
                &json!({"v":1,"event":"program_check","instance_id":instance,
                "task_id":request["task_id"],"approved":approved}),
            )
            .await;
        }
        if request["op"] == "job_history" {
            let Some(dir) = service
                .state
                .clone()
                .filter(|_| request["expected_instance_id"] == instance.to_string())
            else {
                return wire::send(&mut stream, &error("unsupported")).await;
            };
            let reply = tokio::task::spawn_blocking(move || {
                crate::jobs::history::lookup(&dir, &request).ok()
            })
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| error("reconcile_required"));
            return wire::send(&mut stream, &reply).await;
        }
        if let Some(jobs) = &service.jobs
            && (request["op"] == "job"
                || (request["op"] == "upgrade"
                    && request["version"] == 2
                    && crate::jobs::managed(&request)))
        {
            if request["expected_instance_id"] != instance.to_string() {
                return wire::send(&mut stream, &error("instance_changed")).await;
            }
            return jobs.handle(&mut stream, &request, &service.endpoints).await;
        }
        return crate::hardware::live::handle(
            &mut stream,
            request,
            instance,
            &service.endpoints,
            &service.draining,
            service.grants,
            tasks,
        )
        .await;
    }
    if request
        .get("expected_identity")
        .is_some_and(|v| v != &request["interface"])
    {
        return wire::send(&mut stream, &error("identity")).await;
    }
    let start = std::time::Instant::now();
    let reply = match request["op"].as_str() {
        Some("list") => {
            let inventory = fixture_inventory(&service, draining, start);
            with_tasks(inventory, tasks)
        }
        Some("upgrade" | "debug") => {
            let Ok(_permit) = service.streams.try_acquire() else {
                return wire::send(&mut stream, &error("busy")).await;
            };
            if request["op"] == "upgrade"
                && request["purpose"] == "fixture_upload"
                && request["version"] == 2
                && request["expected_instance_id"] == instance.to_string()
                && let Some(jobs) = &service.jobs
            {
                return jobs.handle(&mut stream, &request, &service.endpoints).await;
            }
            if request["op"] == "debug"
                || (request["op"] == "upgrade"
                    && request["version"] == 2
                    && request["purpose"] == "fixture_debug"
                    && request["expected_instance_id"] == instance.to_string())
            {
                return crate::debug::serve(&mut stream, &request, &service.endpoints, instance)
                    .await;
            }
            if request["expected_instance_id"] != instance.to_string() {
                error("instance_changed")
            } else if request["version"] != 2
                || !matches!(request["purpose"].as_str(), Some("raw" | "echo"))
                || request.as_object().unwrap().keys().any(|k| {
                    !matches!(
                        k.as_str(),
                        "v" | "op" | "version" | "purpose" | "expected_instance_id" | "controller"
                    )
                })
            {
                error("unsupported")
            } else {
                wire::send(&mut stream,&json!({"v":1,"event":"upgraded","version":2,"purpose":request["purpose"],"instance_id":instance})).await?;
                if request["purpose"] == "raw" {
                    return wire::raw(&mut stream).await;
                }
                return wire::echo(&mut stream).await;
            }
        }
        Some("flash" | "job") => match &service.jobs {
            Some(jobs) => return jobs.handle(&mut stream, &request, &service.endpoints).await,
            None => error("unsupported"),
        },
        _ => error("invalid"),
    };
    wire::send(&mut stream, &reply).await
}

impl Service {
    async fn direct(
        &self,
        stream: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin),
        request: Value,
        capture: serial::trace::Capture,
        quic: bool,
        authorized: impl Fn() -> bool,
    ) -> io::Result<()> {
        if !self.storage_intact() {
            self.freeze();
        }
        if self.draining.load(Ordering::Acquire) {
            return wire::send(stream, &error("busy")).await;
        }
        if request
            .get("expected_instance_id")
            .is_some_and(|v| v != &self.instance.to_string())
        {
            return wire::send(stream, &error("instance_changed")).await;
        }
        let Ok(_permit) = self.streams.try_acquire() else {
            return wire::send(stream, &error("busy")).await;
        };
        let count = if quic {
            self.transport().quic.clone()
        } else {
            self.transport().tcp.clone()
        };
        count.fetch_add(1, Ordering::Relaxed);
        let _active = transport::Active(count);
        if self.physical {
            if request["action"] == "dual" {
                return wire::send(stream, &error("unsupported")).await;
            }
            return capture
                .run(crate::hardware::live::open_serial(
                    stream,
                    request,
                    self.instance,
                    &self.endpoints,
                    self.grants.clone(),
                    &self.draining,
                    || authorized() && self.storage_intact(),
                ))
                .await;
        }
        if request
            .get("expected_identity")
            .is_some_and(|v| v != &request["interface"])
        {
            return wire::send(stream, &error("identity")).await;
        }
        let id = request["interface"].as_str().unwrap_or("");
        let owner = request["controller"].as_str().unwrap_or("");
        match self.endpoints.acquire(id, owner, "serial") {
            Ok(lease) => {
                capture
                    .run(serial::echo(stream, &request, lease, self.gaps.subscribe()))
                    .await
            }
            Err(code) => wire::send(stream, &error(code)).await,
        }
    }

    fn storage_intact(&self) -> bool {
        self.locks.iter().all(Directory::intact)
    }

    fn edit(&mut self, id: String, alias: crate::labels::LabelEdit) -> Result<()> {
        if !self.storage_intact() {
            self.freeze();
            return Err("State directory unavailable".into());
        }
        let mut inventory = self.endpoints.list();
        // Probe IDs are derived from their published serial parent. The probe
        // lease lives on that entry even while CDC is held independently.
        if let Some(suffix) = id
            .strip_prefix("probe-")
            .or_else(|| id.strip_prefix("jtag-"))
            && let Some(grants) = &self.grants
            && grants.get(&format!("serial-{suffix}")).is_some()
        {
            inventory.as_array_mut().unwrap().push(json!({"id":id}));
        }
        let updated = self.endpoints.labels.edited(
            &[(id, alias)].into(),
            &inventory,
            self.state.as_deref(),
        )?;
        self.endpoints.labels = Arc::new(updated);
        Ok(())
    }

    fn freeze(&self) {
        self.draining.store(true, Ordering::Release);
        if let Some(jobs) = &self.jobs {
            jobs.freeze()
        }
    }
}

pub struct Storage {
    pub server_name: String,
    pub resume_picker: bool,
    pub admin: bool,
    pub serial_quic: bool,
    pub state: Option<std::path::PathBuf>,
    pub scratch: Option<std::path::PathBuf>,
    pub limit: usize,
    pub wait_network: bool,
    pub tui: bool,
    pub edits: std::collections::BTreeMap<String, crate::labels::LabelEdit>,
}

pub struct Publication {
    pub automatic: bool,
    pub ids: Vec<String>,
    pub r2_lines: Vec<String>,
}
pub async fn serve(
    addr: SocketAddr,
    root: Option<std::path::PathBuf>,
    publication: Option<Publication>,
    require_pairing: bool,
    debug_grants: Option<std::path::PathBuf>,
    storage: Storage,
    labels: Option<crate::labels::Labels>,
) -> Result<()> {
    let automatic = publication.as_ref().is_some_and(|p| p.automatic);
    let (publish, r2_lines) =
        publication.map_or_else(|| (None, vec![]), |p| (Some(p.ids), p.r2_lines));
    let physical = publish.is_some();
    let state_dir = storage.state;
    let implied = debug_grants.as_deref().and_then(std::path::Path::parent);
    if let (Some(state), Some(directory)) = (&state_dir, implied)
        && state.canonicalize()? != directory.canonicalize()?
    {
        return Err("grants must be inside the state directory".into());
    }
    let state = state_dir.as_deref().or(implied);
    let require_pairing = require_pairing || !addr.ip().is_loopback();
    if require_pairing && state.is_none() {
        return Err("paired access requires --state-dir".into());
    }
    if let Some(dir) = &storage.scratch {
        let state = state
            .ok_or("--staging-dir requires durable state")?
            .canonicalize()?;
        let tmp = dir.canonicalize()?;
        if tmp.starts_with(&state) || state.starts_with(&tmp) {
            return Err("state and staging must be separate directories".into());
        }
    }
    let locks = Arc::new(
        state
            .into_iter()
            .chain(storage.scratch.as_deref())
            .map(Directory::lock)
            .collect::<Result<Vec<_>>>()?,
    );
    let access = state
        .filter(|_| physical || require_pairing || storage.admin)
        .map(|dir| crate::management::Access::load(dir, &storage.server_name))
        .transpose()?;
    if physical && let Some(dir) = storage.scratch.as_deref() {
        crate::jobs::cleanup_staging(dir)?;
    }
    let grants = match (debug_grants.as_deref(), state) {
        (Some(p), _) => Some(Arc::new(crate::hardware::grants::Grants::load(
            p,
            publish.as_deref().filter(|_| !automatic),
        )?)),
        (_, Some(p)) if physical => Some(Arc::new(crate::hardware::grants::Grants::monitor(p))),
        _ => None,
    };
    let (mut listener, mut tunnel) = if let Some(ids) = &publish {
        if !automatic {
            crate::registry::validate_publication(ids)?;
        }
        crate::network::validate_address(addr)?;

        crate::network::listen(addr, storage.wait_network).await?
    } else {
        if !addr.ip().is_loopback() {
            return Err("fixture service requires loopback".into());
        }
        (TcpListener::bind(addr).await?, None)
    };
    let instance = Uuid::new_v4();
    let jobs = root
        .map(|root| crate::jobs::Jobs::new(root, instance).map(Arc::new))
        .transpose()?;
    let jobs = if let Some(policy) = &grants
        && policy.programming()
    {
        let mut jobs = crate::jobs::Jobs::limited(
            storage
                .scratch
                .as_ref()
                .ok_or("programming requires --staging-dir")?
                .join(format!("stage-{instance}")),
            instance,
            storage.limit,
        )?;
        jobs.grants = Some(policy.clone());
        Some(Arc::new(jobs))
    } else {
        jobs
    };
    let mut endpoints = match &publish {
        Some(ids) => Registry::new(Some(ids)),
        None => Registry::fixtures(),
    };
    endpoints.automatic = automatic;
    endpoints.r2_lines = Arc::new(r2_lines);
    let mut settings = labels
        .unwrap_or_default()
        .restore(state, &endpoints.list())?;
    if !storage.edits.is_empty() {
        settings = settings.edited(&storage.edits, &endpoints.list(), state)?
    }
    endpoints.labels = Arc::new(settings);
    if physical {
        admin::restore(&endpoints, state)?;
    }
    let mut service = Service {
        transport: Arc::new(std::sync::Mutex::new(transport::Transport::new(
            listener.local_addr()?,
            instance,
            tunnel,
            state,
            storage.admin,
            storage.serial_quic,
        )?)),
        access,
        require_pairing,
        instance,
        jobs,
        history: Arc::new(
            state
                .filter(|_| physical)
                .map(crate::jobs::history::recent)
                .unwrap_or_default(),
        ),
        physical,
        grants,
        endpoints,
        draining: Arc::default(),
        gaps: watch::channel(()).0,
        streams: Arc::new(Semaphore::new(STREAMS)),
        locks,
        state: state.map(ToOwned::to_owned),
    };
    let mut drain = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined1())?;
    let mut gap = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined2())?;
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let mut clients = JoinSet::<io::Result<()>>::new();

    let mut quic_tasks = JoinSet::new();
    let mut manager = admin::Manager::new(
        storage
            .scratch
            .as_deref()
            .filter(|_| storage.admin)
            .or(state.filter(|_| require_pairing && !storage.tui)),
        listener.local_addr()?,
    )?;
    let (tx, mut calls) = tokio::sync::mpsc::channel(4);
    let address = listener.local_addr()?.to_string();
    let mut restart = false;
    let mut panel = if storage.tui {
        Some(operator::Operator::new(&address)?)
    } else {
        println!(
            "{}",
            json!({"event":"ready","server_name":storage.server_name,"instance_id":instance,"endpoint":listener.local_addr()?.to_string(),"fixture_only":!physical})
        );
        None
    };
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(50));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut network = tokio::time::interval(crate::network::NETWORK_CHECK);
    network.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut observations = discovery::observe(&service);
    let mut panel_error = None;
    loop {
        while let Some(result) = quic_tasks.try_join_next() {
            let _ = result?;
        }
        tokio::select! {
            Some(call)=calls.recv()=>{
                if manager.remote(call,&mut service,&mut clients).await {
                    restart=true;
                    break;
                }
            }
            Some(event)=observations.recv()=>manager.record(&event),
            Some(request)=manager.requests.recv()=>manager.handle(request,&mut service,&mut clients),
            _=tick.tick(),if panel.is_some()=>{
                match panel.as_mut().unwrap().tick(&mut service,&mut manager).await {
                    Ok(true)=>break,
                    Ok(false)=>{},
                    Err(e)=>{panel_error=Some(e);break}
                }
            }
            _=service.accept_quic(&mut quic_tasks)=>{},
            _=network.tick(),if (storage.wait_network && tunnel.is_some()) || service.transport().enabled()=>{

                if let Some(index) = tunnel.as_mut()
                    && let Err(e) = crate::network::refresh(&mut listener, index)
                {
                    eprintln!("LabDock: could not rebind tunnel: {e}");
                }
                service.transport().refresh(tunnel);
            }
            _=drain.recv()=>{
                service.freeze();
            }
            _=gap.recv()=>{service.gaps.send_replace(());}
            _=interrupt.recv()=>break,
            _=term.recv()=>break,
            Some(result)=clients.join_next()=>{let _ = result?;},
            connection=listener.accept(),if clients.len()<CONNECTIONS=>{
                let (s,remote)=connection?;
                if !addr.ip().is_loopback() && crate::network::validate_address(remote).is_err(){continue}
                clients.spawn(handle(s,service.clone(),tx.clone()));
            }
        }
    }
    drop(panel);
    if let Some(jobs) = &service.jobs {
        jobs.freeze();
    }
    quic_tasks.shutdown().await;
    clients.shutdown().await;
    if let Some(jobs) = &service.jobs {
        jobs.drain().await;
    }
    if restart {
        // exec preserves the supervisor's PID but replaces all threads, USB
        // contexts and process state. Rust sockets and locks are close-on-exec.
        use std::os::unix::process::CommandExt;
        let mut cmd = std::process::Command::new(std::env::current_exe()?);
        if addr.port() == 0 {
            cmd.env(
                "LABDOCK_REEXEC_PORT",
                listener.local_addr()?.port().to_string(),
            );
        }
        cmd.args(std::env::args_os().skip(1));
        if storage.resume_picker {
            for id in publish.iter().flatten() {
                cmd.arg("--publish").arg(id);
            }
        }
        return Err(cmd.exec().into());
    }
    if let Some(e) = panel_error {
        return Err(e);
    }
    Ok(())
}

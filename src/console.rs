pub mod boot;
mod reconnect;
mod shared;
mod steps;
use crate::serial::control::{Action, Wiring, has_lines};
use crate::{Result, network::connect, serial, wire};
use base64::{Engine, engine::general_purpose::STANDARD};
use clap::Args;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::IsTerminal;
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::{Instant, interval, sleep_until};

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub endpoint: Option<String>,
    pub interface: Option<String>,
    pub target: Option<String>,
    baudrate: Option<u32>,
    serial: Option<Value>,
}

impl Profile {
    pub fn load(path: &Path) -> Result<Self> {
        let meta = path.symlink_metadata()?;
        if !meta.is_file() || meta.len() > 65536 {
            return Err("invalid profile".into());
        }
        let mut profile: Self = serde_json::from_slice(&fs::read(path)?)?;
        if let Some(value) = &mut profile.serial {
            if let Some(parity) = value.get_mut("parity") {
                *parity = json!(
                    parity
                        .as_str()
                        .ok_or("invalid parity")?
                        .to_ascii_uppercase()
                )
            }
            if !serial::valid(value) {
                return Err("invalid profile serial settings".into());
            }
        }
        Ok(profile)
    }
}

#[derive(Args, Default)]
pub struct Line {
    #[arg(long)]
    baudrate: Option<u32>,
    #[arg(long)]
    bytesize: Option<u8>,
    #[arg(long)]
    parity: Option<String>,
    #[arg(long)]
    stopbits: Option<f64>,
    #[arg(long, conflicts_with = "no_dtr")]
    dtr: bool,
    #[arg(long)]
    no_dtr: bool,
    #[arg(long, conflicts_with = "no_rts")]
    rts: bool,
    #[arg(long)]
    no_rts: bool,
    #[arg(long, conflicts_with = "no_rtscts")]
    rtscts: bool,
    #[arg(long)]
    no_rtscts: bool,
}

impl Line {
    pub fn settings(&self, profile: Profile) -> Result<Value> {
        let mut settings = profile.serial.unwrap_or_else(|| json!({}));
        let baudrate = self
            .baudrate
            .map(u64::from)
            .or_else(|| settings["baudrate"].as_u64())
            .or(profile.baudrate.map(u64::from))
            .unwrap_or(115200);
        settings["baudrate"] = json!(baudrate);
        if let Some(v) = self.bytesize {
            settings["bytesize"] = json!(v)
        }
        if let Some(v) = &self.parity {
            settings["parity"] = json!(v.to_ascii_uppercase())
        }
        if let Some(v) = self.stopbits {
            settings["stopbits"] = json!(v)
        }
        for (key, yes, no) in [
            ("dtr", self.dtr, self.no_dtr),
            ("rts", self.rts, self.no_rts),
            ("rtscts", self.rtscts, self.no_rtscts),
        ] {
            if yes || no {
                settings[key] = json!(yes)
            }
        }
        if !serial::valid(&settings) {
            return Err("invalid serial settings".into());
        }
        Ok(settings)
    }
}

#[derive(Args, Default)]
pub struct Console {
    /// Join an active shared console without opening a port
    #[arg(long,conflicts_with_all=["monitor","follow","action","reset","command","dtr","no_dtr","rts","no_rts","rtscts","no_rtscts","baudrate","bytesize","parity","stopbits"])]
    watch: bool,
    #[arg(long, requires = "duration")]
    pub background: bool,
    #[arg(long, conflicts_with = "background")]
    check: bool,
    /// Show the current session’s last 16 KiB of device output before watching
    #[arg(long, requires = "watch")]
    replay: bool,
    /// Listen without claiming input, opening the port if idle
    #[arg(long,conflicts_with_all=["follow","action","reset","command","dtr","no_dtr","rts","no_rts","rtscts","no_rtscts"])]
    monitor: bool,
    #[arg(skip)]
    selection: Option<Value>,
    interface: Option<String>,
    #[command(flatten)]
    line: Line,
    /// Send text with one LF appended. Do not supply a line ending.
    #[arg(long)]
    command: Option<String>,
    /// Require an exact fresh strong ID for a bounded exchange.
    #[arg(long, requires = "interface", conflicts_with_all=["monitor","watch"])]
    strong_id: bool,
    /// Bounded sequence of shell exchanges, or - for stdin.
    #[arg(long)]
    steps: Option<PathBuf>,
    /// Match the entire reply body between exact echo and prompt.
    #[arg(long)]
    expect: Option<String>,
    /// Match a single FIELD=unsigned-decimal line and return its value.
    #[arg(long, value_name="FIELD", requires_all=["command","end"], conflicts_with_all=["steps","expect"])]
    expect_uint: Option<String>,
    #[arg(long)]
    fail: Option<String>,
    #[arg(long)]
    end: Option<String>,
    #[arg(long, conflicts_with_all=["action","follow","command"],help="Reset once before monitoring the ESP")]
    reset: bool,
    #[arg(long, conflicts_with_all=["follow","command"],help="Pulse ESP reset or enter the ROM loader, then exit (use --duration to monitor)")]
    action: Option<Action>,
    #[arg(
        long,
        value_enum,
        default_value = "auto",
        help = "ESP reset wiring for startup and Ctrl+T shortcuts"
    )]
    wiring: Wiring,
    #[arg(long, conflicts_with_all=["command","log","duration"],help="Read only. Reconnect for up to 15 seconds after a gap on the same strong device and service instance")]
    follow: bool,
    #[arg(
        long,
        requires = "follow",
        help = "Yield to this one approved same-controller flash task after validation"
    )]
    pub handoff_grant: Option<uuid::Uuid>,
    #[arg(long)]
    duration: Option<f64>,
    #[arg(long, help = "Append a private raw capture to a regular file")]
    log: Option<PathBuf>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..),
        help = "Maximum capture file bytes including existing data (default 67108864)")]
    log_limit: Option<u64>,
}

struct Capture {
    file: fs::File,
    remaining: u64,
}

impl Capture {
    fn open(path: PathBuf, limit: u64) -> Result<Self> {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        if path.exists() && !path.symlink_metadata()?.is_file() {
            return Err("invalid transcript path".into());
        }
        let file = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        file.try_lock()
            .map_err(|e| format!("capture lock failed: {e}"))?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            return Err("transcript must be a private file owned by the current user".into());
        }
        if meta.len() >= limit {
            return Err("capture file at byte limit".into());
        }
        Ok(Self {
            file,
            remaining: limit - meta.len(),
        })
    }

    fn append(&mut self, data: &[u8]) -> Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(data.len() as u64)
            .ok_or("incomplete capture: byte limit reached")?;
        self.file
            .write_all(data)
            .map_err(|e| format!("incomplete capture: {e}").into())
    }
}

pub async fn from_dashboard(addr: &str, selection: Value) -> Result<()> {
    let id = selection["interface"]
        .as_str()
        .ok_or("missing serial interface")?
        .to_owned();
    let watch = selection["session"].is_string();
    let console = Console {
        interface: Some(id),
        watch,
        monitor: !watch,
        selection: Some(selection),
        ..Default::default()
    };
    console
        .run(addr, "dashboard".into(), false, Profile::default())
        .await
}

impl Console {
    pub async fn run(
        self,
        addr: &str,
        controller: String,
        structured: bool,
        profile: Profile,
    ) -> Result<()> {
        if self.check
            || self.background
            || self.steps.is_some()
            || self.expect.is_some()
            || self.strong_id
            || self.expect_uint.is_some()
            || self.end.is_some()
            || self.fail.is_some()
            || (self.log_limit.is_some() && self.log.is_none())
        {
            return Err("use --json --summary for bounded exchanges".into());
        }
        let interface = self
            .interface
            .or_else(|| profile.interface.clone())
            .ok_or("missing interface")?;
        let settings = self.line.settings(profile)?;
        let duration = self.duration.map(Duration::try_from_secs_f64).transpose()?;
        if duration.is_some_and(|d| d.is_zero() || d.as_secs() > 86400 * 365)
            || self
                .command
                .as_ref()
                .is_some_and(|c| c.len() >= wire::CHUNK)
        {
            return Err("invalid duration or command length".into());
        }
        let mut transcript = self
            .log
            .map(|path| Capture::open(path, self.log_limit.unwrap_or(64 << 20)))
            .transpose()?;
        let mut request = json!({"v":1,"op":"serial","interface":interface,"controller":controller,
            "close_on_gap":true,"settings":settings});
        let mut interrupt =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
        let action = self.action.or(self.reset.then_some(Action::Reset));
        let lines = has_lines(&settings);
        if settings["rtscts"] == true && (lines || action.is_some()) {
            return Err("hardware flow conflicts with manual modem control".into());
        }
        if lines && (self.follow || action.is_some()) {
            return Err("explicit modem settings conflict with follow or ESP control".into());
        }
        let keyboard = !self.follow
            && self.action.is_none()
            && self.command.is_none()
            && duration.is_none()
            && std::io::stdin().is_terminal();
        let shared = self.watch || self.monitor;
        if shared && (lines || settings["rtscts"] == true || settings["baudrate"] == 1200) {
            return Err("shared consoles do not change modem lines or use 1200 baud".into());
        }
        let shortcuts;
        {
            let inventory = crate::network::request(addr, json!({"v":1,"op":"list"})).await?;
            let supports = inventory["features"]
                .as_array()
                .is_some_and(|v| v.iter().any(|f| f == "serial_control"));
            if (lines || action.is_some()) && !supports {
                return Err("server does not support serial control".into());
            }
            shortcuts = keyboard && supports && request["settings"]["rtscts"] != true;
            if self.handoff_grant.is_some()
                && !inventory["features"]
                    .as_array()
                    .is_some_and(|v| v.iter().any(|f| f == "monitor_handoff"))
            {
                return Err("unsupported monitor handoff".into());
            }
            if shared || (shortcuts && !lines && action.is_none() && settings["baudrate"] != 1200) {
                if !inventory["features"]
                    .as_array()
                    .is_some_and(|v| v.iter().any(|x| x == "shared_console"))
                {
                    return Err("server does not support shared consoles".into());
                }
                let idle = resolve(&mut request, &inventory, true)?;
                let row = inventory["interfaces"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| r["id"] == request["interface"])
                    .ok_or("not found")?;
                let session = &row["console"]["session"];
                if self.watch && !session.is_string() {
                    return Err("no_active_console".into());
                }
                if !idle
                    && (!session.is_string() || (!shared && row["console"]["writer"].is_string()))
                {
                    return Err("busy".into());
                }
                if let Some(selection) = self.selection
                    && (selection["instance"] != inventory["instance_id"]
                        || selection["identity"] != row["identity"]
                        || selection["session"] != *session)
                {
                    return Err("device or session changed".into());
                }
                request["console"] = json!(if self.watch {
                    "watch"
                } else if self.monitor {
                    "monitor"
                } else {
                    "interactive"
                });
                if self.replay {
                    if !inventory["features"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|v| v == "console_replay"))
                    {
                        return Err("server does not support replay".into());
                    }
                    request["replay"] = json!(true);
                }
                request["session"] = session.clone();
                if session.is_string() {
                    let active = &row["console"]["settings"];
                    if self.line.baudrate.is_some_and(|v| active["baudrate"] != v)
                        || self.line.parity.is_some() && active["parity"] != settings["parity"]
                        || self.line.bytesize.is_some_and(|v| active["bytesize"] != v)
                        || self
                            .line
                            .stopbits
                            .is_some_and(|v| active["stopbits"].as_f64() != Some(v))
                    {
                        return Err("active console uses different settings".into());
                    }
                    request["settings"] = json!({});
                }
                let stream = open(addr, &request, structured).await?;
                return shared::run(
                    stream,
                    keyboard,
                    structured,
                    self.wiring,
                    duration,
                    transcript,
                    reconnect::Link {
                        addr,
                        row,
                        request,
                        fixture: inventory["fixture_only"] == true,
                    },
                )
                .await;
            }
            if inventory["fixture_only"] == true && !self.follow {
                request["expected_instance_id"] = inventory["instance_id"].clone();
            } else if !pin(&mut request, &inventory)? {
                let (row, _) =
                    crate::labels::select(&inventory, &interface).map_err(|_| "not_found")?;
                if row["state"] == "offline" && inventory["mode"] == "manual" {
                    let framing = serial::control::framing(&settings);
                    if [serial::Profile::Default, serial::Profile::R2]
                        .iter()
                        .all(|p| serial::Line::default().patch(&framing, *p).is_err())
                    {
                        return Err("unsupported".into());
                    }
                }
                return Err("busy or offline".into());
            } else if self.follow
                && !inventory["interfaces"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|i| i["id"] == request["interface"] && i["strong_identity"] == true)
            {
                return Err("follow requires a strong device identity".into());
            }
        }
        if let Some(grant) = self.handoff_grant {
            if grant.is_nil() {
                return Err("invalid handoff grant".into());
            }
            request["handoff_grant"] = json!(grant);
        }
        let mut stream = open(addr, &request, structured).await?;
        let _terminal = if shortcuts {
            Some(Keyboard::enter(false, false)?)
        } else {
            None
        };
        let options = MonitorOptions {
            follow: self.follow,
            structured,
            action,
            once: self.action.is_some(),
            wiring: self.wiring,
            shortcuts,
        };
        loop {
            let gap = consume(
                stream,
                self.command.as_deref(),
                duration,
                &mut interrupt,
                &mut transcript,
                &options,
            )
            .await?;
            if !gap {
                return Ok(());
            }
            if !structured {
                eprintln!("reception gap, waiting for verified device")
            } else {
                println!("{}", json!({"event":"gap","reception_gap":true}))
            }
            tokio::select! {
                _=interrupt.recv()=>return Ok(()),
                next=tokio::time::timeout(Duration::from_secs(if self.handoff_grant.is_some(){330}else{15}),reopen(addr,&mut request,structured))=>{
                    stream=next.map_err(|_|"recovery_timeout")??;
                }
            }
        }
    }
}

pub(crate) fn pin(request: &mut Value, inventory: &Value) -> Result<bool> {
    resolve(request, inventory, false)
}
fn resolve(request: &mut Value, inventory: &Value, fixture: bool) -> Result<bool> {
    let instance: uuid::Uuid = serde_json::from_value(inventory["instance_id"].clone())?;
    if instance.is_nil()
        || inventory["event"] != "inventory"
        || !(inventory["fixture_only"] == false || fixture && inventory["fixture_only"] == true)
        || !inventory["features"]
            .as_array()
            .is_some_and(|f| f.iter().any(|v| v == "serial_close_on_gap"))
    {
        return Err("requires physical gap fencing".into());
    }
    if request
        .get("expected_instance_id")
        .is_some_and(|v| *v != instance.to_string())
    {
        return Err("instance_changed".into());
    }
    let items = inventory["interfaces"]
        .as_array()
        .ok_or("missing interfaces")?;
    let selector = request["interface"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("missing selector")?;
    let mut candidates = items.iter().filter(|i| {
        i["id"] == selector
            || (request.get("expected_identity").is_none() && i["alias"] == selector)
    });
    let Some(row) = candidates.next() else {
        return Ok(false);
    };
    let id = row["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("missing interface ID")?;
    if candidates.next().is_some()
        || (id != selector
            && (row["alias_ambiguous"] != false
                || items.iter().filter(|i| i["id"] == id).count() != 1))
    {
        return Err("ambiguous".into());
    }
    if row["state"] == "offline"
        || row["pending"] == true
        || row.get("discovery_state").is_some_and(|v| v != "fresh")
        || inventory["draining"] == true
    {
        return Ok(false);
    }
    if row["state"] != "online"
        || (row["strong_identity"] != true
            && (request.get("expected_identity").is_some()
                || row["identity_scope"] != "attachment"))
        || row["identity"].as_str().is_none_or(str::is_empty)
        || request
            .get("expected_identity")
            .is_some_and(|v| *v != row["identity"])
    {
        return Err("identity changed".into());
    }
    request["interface"] = json!(id);
    request["expected_identity"] = row["identity"].clone();
    request["expected_instance_id"] = json!(instance);
    Ok(row["operation"].is_null())
}

async fn reopen(
    addr: &str,
    request: &mut Value,
    structured: bool,
) -> Result<tokio::net::TcpStream> {
    loop {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let Ok(inv) = crate::network::request(addr, json!({"v":1,"op":"list"})).await else {
            continue;
        };
        if pin(request, &inv)? {
            if let Some(grant) = request.get("handoff_grant")
                && !inv["interfaces"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|row| row["id"] == request["interface"] && row["program_grant"] == *grant)
            {
                request.as_object_mut().unwrap().remove("handoff_grant");
            }
            return open(addr, request, structured).await;
        }
    }
}

async fn open(addr: &str, request: &Value, structured: bool) -> Result<tokio::net::TcpStream> {
    let mut stream = connect(addr).await?;
    wire::send(&mut stream, request).await?;
    let ready = wire::receive(&mut stream, 30).await?;
    connected(&mut stream, ready, structured).await?;
    Ok(stream)
}

async fn connected(
    stream: &mut tokio::net::TcpStream,
    ready: Value,
    structured: bool,
) -> Result<()> {
    if ready["event"] != "ready" {
        return Err(ready.to_string().into());
    }
    let state = wire::receive(stream, 30).await.map_err(|_| "not_sent")?;
    if state["event"] != "state" || state["state"] != "connected" {
        return Err("not_sent".into());
    }
    if structured {
        println!("{state}")
    }
    Ok(())
}

struct MonitorOptions {
    follow: bool,
    structured: bool,
    action: Option<Action>,
    once: bool,
    wiring: Wiring,
    shortcuts: bool,
}

struct Keyboard(libc::termios);
impl Keyboard {
    fn enter(shared: bool, fullscreen: bool) -> Result<Self> {
        let mut saved = std::mem::MaybeUninit::uninit();
        if unsafe { libc::tcgetattr(0, saved.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let saved = unsafe { saved.assume_init() };
        let mut raw = saved;
        raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::IEXTEN);
        raw.c_iflag &= !(libc::IXON | libc::IXOFF);
        if shared {
            raw.c_lflag &= !libc::ISIG;
            raw.c_iflag &= !libc::ICRNL;
        }
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        if unsafe { libc::tcsetattr(0, libc::TCSANOW, &raw) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        if !fullscreen {
            eprintln!(
                "Ctrl+T then R reset, P bootloader, D/d DTR on/off, S/s RTS on/off. Ctrl+] exits."
            );
        }
        Ok(Self(saved))
    }
}
impl Drop for Keyboard {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, &self.0);
            libc::tcflush(0, libc::TCIFLUSH);
        }
    }
}

fn control_message(id: u64, action: Action, wiring: Wiring) -> Value {
    json!({"v":1,"op":"control","id":id,"control":{"action":action,"wiring":wiring}})
}

fn shortcut(key: u8, id: u64, wiring: Wiring) -> Option<Value> {
    match key {
        b'R' | b'r' | 18 => Some(control_message(id, Action::Reset, wiring)),
        b'P' | b'p' | 16 => Some(control_message(id, Action::Bootloader, wiring)),
        b'D' | b'd' | b'S' | b's' => {
            let signal = if key.eq_ignore_ascii_case(&b'd') {
                "dtr"
            } else {
                "rts"
            };
            Some(
                json!({"v":1,"op":"configure","id":id,"settings":{(signal):key.is_ascii_uppercase()}}),
            )
        }
        20 => Some(json!({"v":1,"op":"write","id":id,"data":STANDARD.encode([20])})),
        _ => None,
    }
}

async fn consume(
    mut stream: tokio::net::TcpStream,
    command: Option<&str>,
    duration: Option<Duration>,
    interrupt: &mut tokio::signal::unix::Signal,
    transcript: &mut Option<Capture>,
    options: &MonitorOptions,
) -> Result<bool> {
    let MonitorOptions {
        follow,
        structured,
        action,
        once,
        wiring,
        shortcuts,
    } = *options;
    let mut prefix = false;
    let (sender, mut input) = tokio::sync::mpsc::channel(8);
    let interactive = !once && !follow && command.is_none() && duration.is_none();
    if interactive {
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin().lock();
            let mut block = [0; 1024];
            let limit = if shortcuts { 1 } else { block.len() };
            while let Ok(n) = stdin.read(&mut block[..limit]) {
                if n == 0
                    || block[..n].contains(&0x1d)
                    || sender.blocking_send(block[..n].to_vec()).is_err()
                {
                    break;
                }
            }
        });
    }
    let mut pending = None;
    let mut seq = 0u64;
    let mut end = duration.map(|d| Instant::now() + d);
    if let Some(action) = action {
        seq += 1;
        pending = Some(json!(seq));
        end = Some(Instant::now() + Duration::from_secs(15));
        wire::send(&mut stream, &control_message(seq, action, wiring))
            .await
            .map_err(|_| "delivery_unknown")?;
    }
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    if let Some(command) = command {
        pending = Some(json!("command"));
        end = Some(Instant::now() + Duration::from_secs(15));
        wire::send(
                &mut stream,
                &json!({"v":1,"op":"write","id":"command","data":STANDARD.encode(format!("{command}\n"))}),
            )
            .await
            .map_err(|_| "delivery_unknown")?;
    }
    let (mut rx, mut tx) = stream.split();
    let mut heartbeat = interval(Duration::from_secs(10));
    heartbeat.tick().await;
    let result:Result<bool>=async{
            loop{
                let receive=wire::receive(&mut rx,45);
                tokio::pin!(receive);
                let frame=loop{
                    tokio::select!{
                        value=&mut receive=>match value{
                            Err(e) if follow && matches!(e.kind(),std::io::ErrorKind::UnexpectedEof|std::io::ErrorKind::TimedOut|std::io::ErrorKind::ConnectionReset)=>return Ok(true),
                            v=>break v?
                        },
                        _=sleep_until(end.unwrap_or_else(Instant::now)),if end.is_some()=>return Ok(false),
                        _=heartbeat.tick()=>wire::send(&mut tx,&json!({"v":1,"op":"ping"})).await?,
                        _=interrupt.recv()=>return Ok(false),
                        _=terminate.recv()=>return Ok(false),
                        data=input.recv(),if interactive&&pending.is_none()=>{
                            let Some(data)=data else{return Ok(false)};
                            seq+=1;
                            let message=if prefix {
                                prefix=false;
                                let Some(msg)=shortcut(data[0],seq,wiring) else{continue};
                                msg
                            }else if shortcuts && data==[20] {
                                prefix=true;
                                continue
                            }else{
                                json!({"v":1,"op":"write","id":seq,"data":STANDARD.encode(data)})
                            };
                            pending=Some(json!(seq));
                            end=Some(Instant::now()+Duration::from_secs(15));
                            wire::send(&mut tx,&message).await?;
                        }
                    }
                };
                if structured{println!("{frame}")}
                match frame["event"].as_str(){
                    Some("ack") if pending.as_ref()==Some(&frame["id"])=>{
                        if let Some(action)=action && seq==1 && frame["control"]["action"]!=json!(action) {
                            return Err("unconfirmed action".into())
                        }
                        pending=None;
                        if !structured && let Some(report)=frame.get("control").or_else(||frame.get("settings")) { eprintln!("{report}"); }
                        if once && duration.is_none() {return Ok(false);}
                        end=if interactive{None}else{Some(Instant::now()+duration.unwrap_or(Duration::from_secs(3)))};
                    }
                    Some("data")=>{
                        let encoded=frame["data"].as_str().filter(|s|s.len()<=65536).ok_or("invalid data")?;
                        let data=STANDARD.decode(encoded)?;
                        if !structured{let mut out=std::io::stdout().lock();out.write_all(&data)?;out.flush()?}
                        if let Some(log)=transcript.as_mut(){log.append(&data)?;}
                    }
                    Some("pong")=>{},
                    Some("state") if follow && frame["reception_gap"]==true=>return Ok(true),
                    Some("error")=>{pending=None;return Err(frame.to_string().into())}
                    _=>return Err("unexpected ack or reception gap".into()),
                }
            }
        }.await;
    if pending.is_some() {
        if let Err(e) = result {
            return Err(format!("delivery_unknown: {e}").into());
        }
        return Err("delivery_unknown".into());
    }
    if matches!(result, Ok(false)) {
        // A clean command must not return while the server is still restoring
        // the port. A timer may have interrupted a partial data frame, so
        // discard remaining bytes through EOF instead of decoding a new frame.
        tokio::time::timeout(Duration::from_secs(3), async {
            tokio::io::AsyncWriteExt::shutdown(&mut tx).await?;
            tokio::io::copy(&mut rx, &mut tokio::io::sink()).await
        })
        .await
        .map_err(|_| "serial close timed out")??;
    }
    result
}

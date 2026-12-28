use super::manifest::Manifest;
use crate::{
    Result, hex,
    network::{connect, request},
    wire,
};
use clap::Args;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    net::SocketAddr,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use uuid::Uuid;

const HEADER: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub(crate) struct UnconfirmedFlash(pub Uuid, String);

impl std::fmt::Display for UnconfirmedFlash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "outcome_unknown for {} ({}). Use job with the original receipt. Do not resubmit.",
            self.0, self.1
        )
    }
}

impl std::error::Error for UnconfirmedFlash {}

async fn read_header(stream: &mut TcpStream, kind: u8) -> io::Result<usize> {
    let len = stream.read_u32().await? as usize;
    if !(12..=wire::CHUNK + 22).contains(&len)
        || stream.read_u32().await? != (kind as u32) << 24
        || stream.read_u64().await? != 1
    {
        return Err(wire::invalid());
    }
    Ok(len - 12)
}

pub(super) async fn chunk(
    stream: &mut TcpStream,
    index: usize,
    offset: u64,
) -> io::Result<Vec<u8>> {
    timeout(HEADER, async {
        let n = read_header(stream, 7).await?;
        if n <= 10
            || stream.read_u16().await? as usize != index
            || stream.read_u64().await? != offset
        {
            return Err(wire::invalid());
        }
        let mut block = vec![0; n - 10];
        stream.read_exact(&mut block).await?;
        Ok(block)
    })
    .await?
}

pub(super) async fn commit(stream: &mut TcpStream) -> io::Result<()> {
    if timeout(HEADER, read_header(stream, 8)).await?? != 0 {
        return Err(wire::invalid());
    }
    Ok(())
}

pub(super) async fn send(stream: &mut TcpStream, kind: u8, body: &[u8]) -> io::Result<()> {
    let mut bytes = Vec::with_capacity(16 + body.len());
    bytes.extend(((12 + body.len()) as u32).to_be_bytes());
    bytes.extend([kind, 0, 0, 0]);
    bytes.extend(1u64.to_be_bytes());
    bytes.extend(body);
    timeout(Duration::from_secs(15), stream.write_all(&bytes)).await??;
    Ok(())
}

#[derive(Args)]
pub struct Flash {
    interface: Option<String>,
    #[arg(long)]
    target: Option<String>,
    #[arg(
        long,
        required = true,
        help = "BIN@ADDRESS, Intel HEX or R2 ARM ELF. Repeat for multiple inputs"
    )]
    image: Vec<String>,
    #[arg(
        long,
        requires = "grant",
        conflicts_with = "rewrite_matching",
        help = "Retain unmodified ESP sector bytes from a trusted BIN@ADDRESS"
    )]
    preserve_from: Option<String>,
    #[arg(long)]
    task_id: Option<Uuid>,
    #[arg(long)]
    receipts: Option<PathBuf>,
    #[arg(long)]
    fixture_only: bool,
    #[arg(long)]
    wait: bool,
    #[arg(
        long,
        required_unless_present = "fixture_only",
        conflicts_with = "fixture_only"
    )]
    grant: Option<Uuid>,
    #[arg(
        long,
        requires = "grant",
        help = "Reprogram the approved C6 test image only when the existing checksum matches a separate rewrite grant"
    )]
    rewrite_matching: bool,
}

fn endpoint(addr: &str) -> Result<Value> {
    let socket: SocketAddr = addr.parse()?;

    Ok(json!([socket.ip().to_string(), socket.port()]))
}

pub(super) fn read_archive(path: &Path) -> Result<Value> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err("invalid archive".into());
    }
    let mut data = Vec::new();
    file.take(65537).read_to_end(&mut data)?;
    if data.len() > 65536 {
        return Err("oversized archive".into());
    }
    Ok(serde_json::from_slice(&data)?)
}

pub(crate) fn default_receipts() -> Result<PathBuf> {
    let root = crate::state::root().ok_or("set --receipts or an absolute state directory")?;
    Ok(root.join("receipts"))
}

pub struct Receipt {
    path: PathBuf,
    data: Value,
    saved: Option<Value>,
}

fn terminal(state: &str) -> bool {
    matches!(state, "succeeded" | "failed" | "interrupted")
}

#[derive(Debug)]
pub(crate) struct PendingRanges {
    pub task_id: Uuid,
    pub events: Vec<Value>,
}

impl std::fmt::Display for PendingRanges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "outcome_unknown for {}, reconcile the pending board. Do not resubmit. Observed range events: {}",
            self.task_id,
            json!(self.events)
        )
    }
}

impl std::error::Error for PendingRanges {}

// Only a prefix of the descending write order can survive an interruption.
// Missing files cannot prove that a sector was untouched.
fn journal_ranges(dir: &Path, id: Uuid, files: &[Value]) -> Result<Vec<Value>> {
    if !(2..=16).contains(&files.len()) {
        return Err("invalid range count".into());
    }
    let mut events = Vec::new();
    let mut incomplete = false;
    for (index, file) in files.iter().enumerate().rev() {
        let address = file["address"].as_u64().ok_or("missing range address")?;
        let mut seen = [false; 3];
        for (slot, state) in seen.iter_mut().zip(["started", "verified", "unchanged"]) {
            let path = dir.join(format!("{id}.range-{index}-{state}"));
            if matches!(path.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound) {
                continue;
            }
            let event = json!({"index":index,"address":address,"state":state});
            if incomplete || read_archive(&path)? != event {
                return Err("range journal mismatch".into());
            }
            *slot = true;
            events.push(event);
        }
        incomplete = match seen {
            [true, true, false] | [false, false, true] => false,
            [_, false, false] => true,
            _ => return Err("conflicting range journal".into()),
        };
    }
    Ok(events)
}

// The ROM worker walks the manifest backwards. A changed sector must
// have both events. A skip must have exactly one, even on an all-skip run.
fn verify_ranges(task: &Value, journal: Option<(&Path, Uuid)>) -> Result<()> {
    let files = task["files"].as_array().ok_or("missing files")?;
    if files.len() == 1 && task.get("ranges").is_none() {
        return Ok(());
    }
    if !(2..=16).contains(&files.len()) || task["verification"] != "rom_md5" {
        return Err("invalid range manifest".into());
    }
    let ranges = task["ranges"].as_array().ok_or("missing range progress")?;
    if let Some((dir, id)) = journal
        && &journal_ranges(dir, id, files)? != ranges
    {
        return Err("range journal mismatch".into());
    }
    let mut events = ranges.iter();
    let mut programmed = false;
    let mut ceiling = 0x400000;
    for (index, file) in files.iter().enumerate().rev() {
        let address = file["address"].as_u64().ok_or("missing range address")?;
        let size = file["size"].as_u64().ok_or("missing range size")?;
        if file["format"] != "bin"
            || size == 0
            || !size.is_multiple_of(4096)
            || !address.is_multiple_of(4096)
            || address.checked_add(size).is_none_or(|end| end > ceiling)
        {
            return Err("invalid range manifest".into());
        }
        ceiling = address;
        let event = |state: &str| json!({"index":index,"address":address,"state":state});
        let first = events.next().ok_or("missing range outcome")?;
        let skipped = first == &event("unchanged");
        if !skipped && (first != &event("started") || events.next() != Some(&event("verified"))) {
            return Err("unverified range".into());
        }
        programmed |= !skipped;
    }
    if events.next().is_some() || task["programmed"] != programmed {
        return Err("inconsistent range outcome".into());
    }
    Ok(())
}

pub(super) fn observe_full(
    task: &Value,
    fixture: Option<bool>,
    receipt: Option<&mut Receipt>,
    journal: Option<(&Path, Uuid)>,
) -> Result<()> {
    if task.get("summary").is_some_and(|v| v != false)
        || task.get("fixture_only") != fixture.map(Value::Bool).as_ref()
    {
        return Err("invalid task scope or summary".into());
    }
    if fixture == Some(false) && task["state"] == "succeeded" {
        let verification = match task["options"]["target"].as_str() {
            Some("nrf54l15") => "rram_readback",
            Some("esp32c3" | "esp32c6" | "esp32s3") => "rom_md5",
            _ => return Err("unknown physical target".into()),
        };
        if task["verification"] != verification || !task["programmed"].is_boolean() {
            return Err("unverified result".into());
        }
        verify_ranges(task, journal)?;
    }
    if let Some(receipt) = receipt {
        return receipt.observe(task);
    }
    let fingerprint = super::manifest::fingerprint(
        task["interface"].as_str().ok_or("missing interface")?,
        &task["files"],
        &task["options"],
    )?;
    if task["fingerprint"] != fingerprint {
        return Err("outcome_unknown".into());
    }
    Ok(())
}

impl Receipt {
    pub fn exists(dir: &Path, id: Uuid) -> io::Result<bool> {
        match dir.join(format!("{id}.json")).symlink_metadata() {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn new(dir: &Path, id: Uuid) -> Self {
        Self {
            path: dir.join(format!("{id}.json")),
            data: Value::Null,
            saved: None,
        }
    }

    fn lock(dir: &Path) -> Result<fs::File> {
        if !dir.exists() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?
        }
        let meta = dir.symlink_metadata()?;
        if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
            return Err("private receipt directory required".into());
        }
        let lock = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(dir.join("receipts.lock"))?;
        // Independent CLI processes share this directory. Hold the lock
        // only for local receipt I/O, never across a network request.
        lock.lock()?;
        Ok(lock)
    }

    fn save(&mut self, state: &str) -> Result<()> {
        let dir = self.path.parent().ok_or("invalid receipt path")?;
        let _lock = Self::lock(dir)?;
        self.data["state"] = json!(state);
        if let Some(previous) = &self.saved {
            let current = read_archive(&self.path)?;
            if current == self.data {
                self.saved = Some(current);
                return Ok(());
            }
            if current != *previous {
                return Err("receipt changed, reconcile with job".into());
            }
        }
        let temp = self.path.with_extension(Uuid::new_v4().to_string());
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        let installed = (|| -> Result<()> {
            file.write_all(&serde_json::to_vec(&self.data)?)?;
            file.sync_all()?;
            if self.saved.is_none() {
                fs::hard_link(&temp, &self.path)
                    .map_err(|_| "receipt exists or cannot be created, use job")?;
                fs::remove_file(&temp)?;
            } else {
                fs::rename(&temp, &self.path)?;
            }
            Ok(())
        })();
        if let Err(e) = installed {
            let _ = fs::remove_file(&temp);
            return Err(e);
        }
        fs::File::open(dir)?.sync_all()?;
        self.saved = Some(self.data.clone());
        Ok(())
    }

    pub fn load(dir: &Path, id: Uuid, addr: &str) -> Result<(Self, Uuid)> {
        if !dir.try_exists()? {
            return Err("missing receipt directory".into());
        }
        let _lock = Self::lock(dir)?;
        let mut receipt = Self::new(dir, id);
        let mut data = read_archive(&receipt.path)?;
        receipt.saved = Some(data.clone());
        let computed = super::manifest::fingerprint(
            data["interface"].as_str().ok_or("missing interface")?,
            &data["files"],
            &data["options"],
        )?;
        if data["task_id"] != id.to_string()
            || data["endpoint"] != endpoint(addr)?
            || data["version"] != 1
            || !matches!(
                data["state"].as_str(),
                Some(
                    "prepared"
                        | "uploading"
                        | "accepted"
                        | "running"
                        | "succeeded"
                        | "failed"
                        | "interrupted"
                )
            )
            || data.get("fingerprint").is_some_and(|f| f != &computed)
        {
            return Err("receipt mismatch".into());
        }
        data["fingerprint"] = json!(computed);
        let instance = data["instance_id"]
            .as_str()
            .ok_or("missing instance")?
            .parse()?;
        receipt.data = data;
        Ok((receipt, instance))
    }

    pub fn archive(&mut self, path: &Path, id: Uuid, instance: Uuid) -> Result<Value> {
        let meta = path.symlink_metadata()?;
        let value = if meta.is_dir() {
            if meta.permissions().mode() & 0o077 != 0 {
                return Err("private journal required".into());
            }
            let record = read_archive(&path.join(format!("{id}.request")))?;
            let serial = record["serial_sha256"].as_str().ok_or("journal mismatch")?;
            if record["operation"] != "program"
                || record["run"] != id.to_string()
                || record["instance_id"] != instance.to_string()
                || record["fingerprint"] != self.data["fingerprint"]
                || serial.len() != 64
                || !serial
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                return Err("journal mismatch".into());
            }
            let esp = self.data["options"]["target"] != "nrf54l15";
            let marker = crate::hardware::pending_path(path, esp, serial);
            if !matches!(marker.symlink_metadata(),Err(e) if e.kind()==io::ErrorKind::NotFound) {
                if esp
                    && let Some(files) = self.data["files"].as_array().filter(|f| f.len() > 1)
                    && read_archive(&marker).is_ok_and(|v| v == record)
                    && let Ok(events) = journal_ranges(path, id, files)
                {
                    return Err(PendingRanges {
                        task_id: id,
                        events,
                    }
                    .into());
                }
                return Err("outcome_unknown, reconcile the pending board".into());
            }
            read_archive(&path.join(format!("{id}.json")))
                .map_err(|_| "outcome_unknown, missing terminal evidence")?
        } else {
            read_archive(path)?
        };
        let task = &value["task"];
        if value["v"] != 1
            || value["event"] != "task"
            || value["instance_id"] != instance.to_string()
            || task["id"] != id.to_string()
            || !matches!(
                task["state"].as_str(),
                Some("succeeded" | "failed" | "interrupted")
            )
        {
            return Err("unverified archive".into());
        }
        observe_full(
            task,
            Some(false),
            Some(self),
            meta.is_dir().then_some((path, id)),
        )?;
        Ok(task.clone())
    }

    fn pending(&mut self, state: &str) -> Result<()> {
        let previous = self.data["state"].as_str().ok_or("invalid receipt")?;
        if terminal(previous) {
            return Err("terminal receipt conflict".into());
        }
        let advance = match state {
            "uploading" => previous == "prepared",
            "running" => previous != "running",
            _ => return Err("invalid task state".into()),
        };
        if advance {
            self.save(state)?;
        }
        Ok(())
    }

    fn observe(&mut self, task: &Value) -> Result<()> {
        if self
            .data
            .get("fixture_only")
            .is_some_and(|v| *v != task["fixture_only"])
            || ((self.data["managed_esp"] == true
                || self.data["managed_c6"] == true
                || self.data["managed_r2"] == true)
                && task["fixture_only"] != false)
        {
            return Err("task scope changed".into());
        }
        if task["fingerprint"] != self.data["fingerprint"]
            || ["interface", "options", "files"]
                .iter()
                .any(|k| task[k] != self.data[k])
        {
            return Err("outcome_unknown".into());
        }
        let state = task["state"].as_str().ok_or("missing state")?;
        if !terminal(state) {
            return self.pending(state);
        }
        let previous = self.data["state"].as_str().ok_or("invalid receipt")?;
        if terminal(previous) && previous != state {
            return Err("terminal receipt conflict".into());
        }
        let mut changed = previous != state;
        if state == "succeeded" && task["fixture_only"] == false {
            for key in ["verification", "programmed", "ranges"] {
                if task.get(key).is_none() && self.data.get(key).is_none() {
                    continue;
                }
                if self.data.get(key).is_some_and(|v| v != &task[key]) {
                    return Err("terminal receipt conflict".into());
                }
                changed |= self.data.get(key).is_none();
                self.data[key] = task[key].clone();
            }
        }
        if changed {
            self.save(state)?
        }
        Ok(())
    }
}

impl Flash {
    pub async fn run(
        self,
        addr: &str,
        controller: String,
        profile: crate::console::Profile,
    ) -> Result<()> {
        if self.image.len() > 16
            || (self.fixture_only && !addr.parse::<SocketAddr>()?.ip().is_loopback())
        {
            return Err("invalid upload scope".into());
        }
        let mut interface = self
            .interface
            .or(profile.interface)
            .ok_or("missing interface")?;
        let target = self.target.or(profile.target).ok_or("missing target")?;
        let target = if self.fixture_only {
            target.as_str()
        } else {
            crate::physical_target(&target)
        };
        let address = endpoint(addr)?;
        let inv = request(addr, json!({"v":1,"op":"list"})).await?;
        let purpose = if self.fixture_only {
            "fixture_upload"
        } else if target == "nrf54l15" {
            "managed_r2"
        } else if matches!(target, "esp32s3" | "esp32c3") {
            "managed_esp"
        } else {
            "managed_c6"
        };
        if inv["fixture_only"] != self.fixture_only
            || !inv["features"]
                .as_array()
                .is_some_and(|v| v.iter().any(|f| f == purpose))
        {
            return Err("unsupported upload".into());
        }
        let mut ranges = None;
        let identity = if let Some(grant) = self.grant {
            let (item, id) = crate::labels::select(&inv, &interface)?;
            interface = id;
            if !matches!(target, "esp32s3" | "esp32c3" | "esp32c6" | "nrf54l15")
                || !item["capabilities"]
                    .as_array()
                    .is_some_and(|v| v.iter().any(|f| f == purpose))
                || item["rewrite_matching"].as_bool().unwrap_or(false) != self.rewrite_matching
                || item["program_grant"] != grant.to_string()
                || item["strong_identity"] != true
                || self.task_id.is_some_and(|v| v != grant)
            {
                return Err("programming not granted".into());
            }
            ranges = item.get("program_ranges").cloned();
            item["identity"]
                .as_str()
                .ok_or("missing identity")?
                .to_string()
        } else {
            interface.clone()
        };
        let instance: Uuid = inv["instance_id"]
            .as_str()
            .ok_or("missing instance")?
            .parse()?;
        let id = self.grant.or(self.task_id).unwrap_or_else(Uuid::new_v4);
        let mut files = Vec::new();
        let mut inputs: Vec<Box<dyn Read>> = Vec::new();
        let mut block = vec![0; wire::CHUNK];
        let mut total = 0;
        let mut previous_md5 = None;
        if let Some(count) = ranges {
            if count != self.image.len()
                || self.image.len() < 2
                || self.preserve_from.is_some()
                || self.rewrite_matching
                || target == "nrf54l15"
            {
                return Err("expected one input per granted ESP range".into());
            }
            let mut end = 0u64;
            for spec in &self.image {
                let image = crate::image::physical(target, std::slice::from_ref(spec), None)?;
                if u64::from(image.address) < end || !image.bytes.len().is_multiple_of(4096) {
                    return Err("unordered or unaligned ESP range".into());
                }
                end = u64::from(image.address) + image.bytes.len() as u64;
                files.push(crate::image::artifact(image.address, &image.bytes));
                inputs.push(Box::new(io::Cursor::new(image.bytes)));
            }
        } else if !self.fixture_only {
            let image = crate::image::physical(target, &self.image, self.preserve_from.as_deref())?;
            files.push(crate::image::artifact(image.address, &image.bytes));
            previous_md5 = image.previous_md5;
            inputs.push(Box::new(io::Cursor::new(image.bytes)));
        }
        for image in self.image.into_iter().filter(|_| self.fixture_only) {
            let (name, addr) = image.rsplit_once('@').ok_or("expected BIN@ADDRESS")?;
            let path = Path::new(name);
            let meta = path.symlink_metadata()?;
            if !meta.is_file() || meta.len() == 0 || meta.len() > (128 << 20) - total {
                return Err("invalid file".into());
            }
            total += meta.len();
            let offset: u64 = if let Some(s) = addr.strip_prefix("0x") {
                u64::from_str_radix(s, 16)?
            } else {
                addr.parse()?
            };
            let mut file = fs::File::open(path)?;
            let mut hash = Sha256::new();
            let mut left = meta.len();
            while left > 0 {
                let n = block.len().min(left as usize);
                file.read_exact(&mut block[..n])?;
                hash.update(&block[..n]);
                left -= n as u64;
            }
            use std::io::Seek;
            file.rewind()?;
            inputs.push(Box::new(file));
            files.push(json!({"format":"bin","address":offset,"size":meta.len(),"sha256":hex(&hash.finalize())}));
        }
        let mut msg = json!({"v":1,"op":"upgrade","version":2,"purpose":purpose,"task_id":id,
            "interface":interface,"target":target,"controller":controller,"files":files,
            "expected_instance_id":instance,"expected_identity":identity});
        if self.rewrite_matching {
            msg["rewrite_matching"] = json!(true)
        }
        if let Some(previous) = previous_md5 {
            msg["previous_md5"] = json!(previous);
        }
        let manifest = Manifest::parse(&msg)?;
        let dir = self.receipts.map_or_else(default_receipts, Ok)?;
        let mut receipt = Receipt::new(&dir, id);
        receipt.data = json!({"version":1,"fixture_only":self.fixture_only,"endpoint":address,"task_id":id,"instance_id":instance,
            "interface":interface,"identity":identity,"strong_identity":true,"controller":controller,
            "target":target,"options":manifest.options,"files":files,"fingerprint":manifest.fingerprint});
        if self.grant.is_some() {
            receipt.data[purpose] = json!(true)
        }
        receipt.save("prepared")?;
        let mut stream = connect(addr).await?;
        wire::send(&mut stream, &msg).await?;
        let ready = wire::receive(&mut stream, 30).await?;
        if ready["event"] == "task" {
            // A matching task may already exist on the server. Never stream its bytes again.
            let task = &ready["task"];
            if ready["instance_id"] != instance.to_string() || task["id"] != id.to_string() {
                return Err(UnconfirmedFlash(id, "unexpected retained task".into()).into());
            }
            observe_full(task, Some(self.fixture_only), Some(&mut receipt), None)
                .map_err(|e| UnconfirmedFlash(id, e.to_string()))?;
            let state = task["state"].as_str().ok_or("missing state")?;
            if terminal(state) {
                return print_task(task);
            }
            if !self.wait {
                println!(
                    "{}",
                    json!({"task_id":id,"instance_id":instance,"state":state,"receipt":receipt.path})
                );
                return Ok(());
            }
            return wait_task(addr, id, instance, &mut receipt).await;
        }
        if ready["event"] != "upgraded"
            || ready["version"] != 2
            || ready["purpose"] != purpose
            || ready["task_id"] != id.to_string()
            || ready["instance_id"] != instance.to_string()
        {
            return Err("upload not admitted, use job".into());
        }
        receipt.save("uploading")?;
        let mut payload = vec![0; wire::CHUNK + 10];
        for (index, mut file) in inputs.into_iter().enumerate() {
            let mut offset = 0u64;
            let size = manifest.files[index].size;
            payload[..2].copy_from_slice(&(index as u16).to_be_bytes());
            while offset < size {
                let n = (size - offset).min(wire::CHUNK as u64) as usize;
                payload[2..10].copy_from_slice(&offset.to_be_bytes());
                file.read_exact(&mut payload[10..10 + n])?;
                send(&mut stream, 7, &payload[..10 + n]).await?;
                offset += n as u64;
            }
        }
        let mut reply = timeout(HEADER, async {
            send(&mut stream, 8, &[]).await?;
            let n = read_header(&mut stream, 9).await?;
            let mut bytes = vec![0; n];
            stream.read_exact(&mut bytes).await?;
            serde_json::from_slice::<Value>(&bytes).map_err(io::Error::from)
        })
        .await
        .map_err(|e| UnconfirmedFlash(id, e.to_string()))?
        .map_err(|e| UnconfirmedFlash(id, e.to_string()))?;
        if reply["v"] != 1
            || reply["event"] != "accepted"
            || reply["instance_id"] != instance.to_string()
            || reply["task_id"] != id.to_string()
        {
            return Err(UnconfirmedFlash(id, "invalid acceptance".into()).into());
        }
        receipt
            .save("accepted")
            .map_err(|e| UnconfirmedFlash(id, e.to_string()))?;
        if self.wait {
            return wait_task(addr, id, instance, &mut receipt).await;
        }
        reply["receipt"] = json!(receipt.path);
        println!("{reply}");
        Ok(())
    }
}

pub(crate) fn print_task(task: &Value) -> Result<()> {
    println!("{task}");
    if matches!(task["state"].as_str(), Some("failed" | "interrupted")) {
        return Err("programming did not succeed, do not replay".into());
    }
    Ok(())
}

async fn wait_task(addr: &str, id: Uuid, instance: Uuid, receipt: &mut Receipt) -> Result<()> {
    let task = query(addr, id, instance, Some(receipt), true)
        .await
        .map_err(|e| UnconfirmedFlash(id, e.to_string()))?;
    print_task(&task)
}

pub(crate) async fn query(
    endpoint: &str,
    task_id: Uuid,
    expected_instance_id: Uuid,
    mut receipt: Option<&mut Receipt>,
    wait: bool,
) -> Result<Value> {
    let inv = request(endpoint, json!({"v":1,"op":"list"})).await?;
    let feature = |name: &str| {
        inv["features"]
            .as_array()
            .is_some_and(|f| f.iter().any(|x| x == name))
    };
    let fixture = inv
        .get("fixture_only")
        .map(|v| v.as_bool().ok_or("invalid service scope"))
        .transpose()?;
    if inv["instance_id"] != expected_instance_id.to_string() {
        let Some(receipt) = receipt.filter(|r| {
            r.data["fixture_only"] == false && fixture == Some(false) && feature("job_history")
        }) else {
            return Err("instance_changed".into());
        };
        let current: Uuid = serde_json::from_value(inv["instance_id"].clone())?;
        let reply = request(
            endpoint,
            json!({"v":1,"op":"job_history","task_id":task_id,
            "expected_instance_id":current,"prior_instance_id":expected_instance_id,
            "fingerprint":receipt.data["fingerprint"]}),
        )
        .await?;
        let task = &reply["task"];
        if reply["event"] != "job_history"
            || reply["instance_id"] != inv["instance_id"]
            || reply["prior_instance_id"] != expected_instance_id.to_string()
            || task["id"] != task_id.to_string()
            || task["state"] != "succeeded"
        {
            return Err("outcome_unknown".into());
        }
        observe_full(task, fixture, Some(receipt), None)?;
        return Ok(task.clone());
    }
    let long = feature("task_wait");
    let mut summary = wait && feature("task_summary");
    let mut fingerprint = receipt.as_ref().map(|r| r.data["fingerprint"].clone());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(330);
    loop {
        let mut query =
            json!({"v":1,"op":"job","task_id":task_id,"expected_instance_id":expected_instance_id});
        if summary {
            query["summary_until_terminal"] = json!(true);
        }
        if long && wait {
            query["wait_ms"] = json!(5000)
        }
        let result = tokio::time::timeout_at(deadline, request(endpoint, query)).await??;
        let task = &result["task"];
        if result["event"] != "task"
            || result["instance_id"] != inv["instance_id"]
            || task["id"] != task_id.to_string()
        {
            return Err("outcome_unknown".into());
        }
        if fingerprint
            .as_ref()
            .is_some_and(|v| v != &task["fingerprint"])
        {
            return Err("outcome_unknown".into());
        }
        if task["summary"] == true {
            if !summary
                || !matches!(task["state"].as_str(), Some("uploading" | "running"))
                || !task["fingerprint"]
                    .as_str()
                    .is_some_and(|v| v.len() == 64 && v.bytes().all(|c| c.is_ascii_hexdigit()))
            {
                return Err("invalid task summary".into());
            }
            if let Some(r) = receipt.as_deref_mut() {
                r.pending(task["state"].as_str().ok_or("missing state")?)?;
            }
        } else {
            summary = false;
            observe_full(task, fixture, receipt.as_deref_mut(), None)?;
        }
        match task["state"].as_str() {
            Some("uploading" | "running") if wait => {
                fingerprint.get_or_insert_with(|| task["fingerprint"].clone());
                if !long {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
            Some("succeeded" | "failed" | "interrupted" | "uploading" | "running") => {
                return Ok(task.clone());
            }
            _ => return Err("outcome_unknown".into()),
        }
    }
}

pub mod recovery;
pub(crate) fn managed(msg: &serde_json::Value) -> bool {
    matches!(
        msg["purpose"].as_str(),
        Some("managed_esp" | "managed_c6" | "managed_r2")
    )
}
pub(crate) mod history;
mod manifest;
pub mod transfer;

use crate::{
    hex,
    registry::{Lease, Registry},
    service::error,
    wire,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use manifest::Manifest;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    ffi::CString,
    fs, io,
    os::unix::{ffi::OsStrExt, fs::DirBuilderExt},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    time::timeout,
};
use uuid::Uuid;

const DISK: usize = 256 << 20;
const ACTIVE: u32 = 8;
const RETAIN: usize = 256;
// Each admitted flash --wait needs a long poll until the task completes.
pub(crate) const WAITERS: usize = ACTIVE as usize;

struct Entry {
    state: watch::Sender<Value>,
    created: Instant,
}

pub struct Jobs {
    root: PathBuf,
    instance: Uuid,
    records: Mutex<HashMap<Uuid, Entry>>,
    budget: Arc<Semaphore>,
    limit: usize,
    slots: Arc<Semaphore>,
    draining: AtomicBool,
    waiters: Semaphore,
    pub starts: AtomicU64,
    pub grants: Option<Arc<crate::hardware::grants::Grants>>,
}

pub(crate) fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn free(path: &Path) -> io::Result<u64> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let stats = unsafe { stats.assume_init() };
    Ok((stats.f_bavail as u128 * stats.f_frsize as u128).min(u64::MAX as u128) as u64)
}

fn pending(record: &Value) -> bool {
    matches!(record["state"].as_str(), Some("uploading" | "running"))
}

struct Upload {
    directory: PathBuf,
    record: watch::Sender<Value>,
    _lease: Lease,
    _bytes: OwnedSemaphorePermit,
    _slot: OwnedSemaphorePermit,
}

impl Upload {
    fn finish(&self, state: &str, message: &str) {
        self.record.send_modify(|r| {
            r["state"] = json!(state);
            r["message"] = json!(message);
            r["finished"] = json!(now());
        });
    }

    async fn stage(
        &self,
        stream: &mut TcpStream,
        manifest: &Manifest,
        binary: bool,
        physical: bool,
    ) -> Result<Vec<std::fs::File>, &'static str> {
        let mut staged = Vec::new();
        for (index, item) in manifest.files.iter().enumerate() {
            let path = self.directory.join(index.to_string());
            let mut file = File::options()
                .create_new(true)
                .read(physical)
                .write(true)
                .open(&path)
                .await
                .map_err(|_| "io")?;
            // A killed host must not leave firmware bytes behind. Keep the same
            // descriptor from first write through validation and identity checks.
            if physical {
                tokio::fs::remove_file(&path).await.map_err(|_| "io")?;
            }
            let mut hash = Sha256::new();
            let mut left = item.size;
            while left > 0 {
                let bytes = if binary {
                    transfer::chunk(stream, index, item.size - left)
                        .await
                        .map_err(|_| "protocol")?
                } else {
                    let frame = wire::receive(stream, 30).await.map_err(|_| "protocol")?;
                    if frame["op"] != "chunk" || frame["index"] != index {
                        return Err("protocol");
                    }
                    let data = frame["data"]
                        .as_str()
                        .filter(|d| d.len() <= 65536)
                        .ok_or("invalid")?;
                    STANDARD.decode(data).map_err(|_| "invalid")?
                };
                if bytes.is_empty() || bytes.len() as u64 > left {
                    return Err("invalid");
                }
                left -= bytes.len() as u64;
                hash.update(&bytes);
                file.write_all(&bytes).await.map_err(|_| "io")?;
            }
            file.flush().await.map_err(|_| "io")?;
            if hex(&hash.finalize()) != item.sha256 {
                return Err("invalid");
            }
            if physical {
                staged.push(file.into_std().await);
            }
        }
        if binary {
            transfer::commit(stream).await.map_err(|_| "protocol")?;
            return Ok(staged);
        }
        let commit = wire::receive(stream, 30).await.map_err(|_| "protocol")?;
        if commit["op"] != "commit" {
            return Err("protocol");
        }
        Ok(staged)
    }

    async fn verify(&self, manifest: Manifest) -> io::Result<()> {
        let mut block = vec![0; wire::CHUNK];
        for (i, item) in manifest.files.into_iter().enumerate() {
            let mut file = File::open(self.directory.join(i.to_string())).await?;
            let mut hash = Sha256::new();
            let mut count = 0;
            loop {
                let n = file.read(&mut block).await?;
                if n == 0 {
                    break;
                }
                count += n as u64;
                hash.update(&block[..n]);
            }
            if count != item.size || hex(&hash.finalize()) != item.sha256 {
                return Err(wire::invalid());
            }
        }
        Ok(())
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        let state = self.record.borrow()["state"]
            .as_str()
            .unwrap_or("")
            .to_string();
        match state.as_str() {
            "uploading" => self.finish("failed", "upload cancelled before commit"),
            "running" => self.finish("interrupted", "outcome unknown"),
            _ => {}
        }
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

enum Admission {
    Existing(Value),
    New(Upload),
}

impl Jobs {
    pub fn new(root: PathBuf, instance: Uuid) -> io::Result<Self> {
        Self::limited(root, instance, DISK)
    }
    pub fn limited(root: PathBuf, instance: Uuid, limit: usize) -> io::Result<Self> {
        std::fs::DirBuilder::new().mode(0o700).create(&root)?;
        Ok(Self {
            root,
            instance,
            records: Mutex::default(),
            budget: Arc::new(Semaphore::new(limit)),
            limit,
            slots: Arc::new(Semaphore::new(ACTIVE as usize)),
            draining: AtomicBool::new(false),
            waiters: Semaphore::new(WAITERS),
            starts: AtomicU64::new(0),
            grants: None,
        })
    }

    fn task(&self, record: Value) -> Value {
        json!({"v":1,"event":"task","instance_id":self.instance,"task":record})
    }

    fn prune(records: &mut HashMap<Uuid, Entry>) {
        records.retain(|_, e| {
            pending(&e.state.borrow()) || e.created.elapsed() < Duration::from_secs(7 * 86400)
        });
    }

    fn reserve(
        &self,
        id: Uuid,
        msg: &Value,
        manifest: &Manifest,
        registry: &Registry,
    ) -> Result<Admission, &'static str> {
        let mut records = self.records.lock().unwrap();
        Self::prune(&mut records);
        if let Some(entry) = records.get(&id) {
            let record = entry.state.borrow();
            if record["fingerprint"] != manifest.fingerprint {
                return Err("conflict");
            }
            return Ok(Admission::Existing(self.task(record.clone())));
        }
        if self.draining.load(Ordering::Acquire) {
            return Err("busy");
        }
        let name = msg["interface"].as_str().ok_or("invalid")?;
        if !managed(msg) && msg.get("expected_identity").is_some_and(|v| v != name) {
            return Err("identity");
        }
        if let Some(grants) = &self.grants {
            let grant = grants.get(name).ok_or("unapproved")?;
            if !grants.available(grant) {
                return Err("reconcile_required");
            }
        }
        let owner = msg["controller"].as_str().ok_or("invalid")?;
        let lease = registry.upload(name, owner, managed(msg).then_some(id))?;
        let slot = self.slots.clone().try_acquire_owned().map_err(|_| "busy")?;
        let bytes = self
            .budget
            .clone()
            .try_acquire_many_owned(manifest.total as u32)
            .map_err(|_| "busy")?;
        if free(&self.root).map_err(|_| "io")?
            < (self.limit - self.budget.available_permits()) as u64 + (64 << 20)
        {
            return Err("busy");
        }
        let evict = if records.len() >= RETAIN {
            let key = records
                .iter()
                .filter(|(_, e)| !pending(&e.state.borrow()))
                .min_by_key(|(_, e)| e.created)
                .map(|(id, _)| *id)
                .ok_or("busy")?;
            Some(key)
        } else {
            None
        };
        let directory = self.root.join(id.to_string());
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .map_err(|_| "io")?;
        if let Some(key) = evict {
            records.remove(&key);
        }
        let (record, _) = watch::channel(
            json!({"id":id,"state":"uploading","controller":owner,"fixture_only":!managed(msg),
            "created":now(),"files":manifest.files,"interface":name,"options":manifest.options,"fingerprint":manifest.fingerprint}),
        );
        records.insert(
            id,
            Entry {
                state: record.clone(),
                created: Instant::now(),
            },
        );
        Ok(Admission::New(Upload {
            directory,
            record,
            _lease: lease,
            _slot: slot,
            _bytes: bytes,
        }))
    }

    pub fn recent(&self) -> Vec<Value> {
        let mut records = self.records.lock().unwrap();
        Self::prune(&mut records);
        let mut tasks: Vec<_> = records.values().collect();
        tasks.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.created));
        tasks
            .into_iter()
            .take(100)
            .map(|entry| {
                let record = entry.state.borrow();
                summary(&record)
            })
            .collect()
    }

    pub fn waiting(&self) -> usize {
        WAITERS - self.waiters.available_permits()
    }

    async fn query(&self, id: Uuid, msg: &Value) -> Value {
        if msg
            .get("summary_until_terminal")
            .is_some_and(|v| !v.is_boolean())
        {
            return error("invalid");
        }
        let mut rx = {
            let mut records = self.records.lock().unwrap();
            Self::prune(&mut records);
            let Some(e) = records.get(&id) else {
                return error("not_found");
            };
            e.state.subscribe()
        };
        if let Some(wait) = msg.get("wait_ms") {
            let Some(ms) = wait.as_u64().filter(|ms| *ms <= 5000) else {
                return error("invalid");
            };
            if ms > 0 && pending(&rx.borrow()) {
                let Ok(_permit) = self.waiters.try_acquire() else {
                    return error("busy");
                };
                let _ = timeout(Duration::from_millis(ms), rx.wait_for(|r| !pending(r))).await;
            }
        }
        let task = rx.borrow();
        if msg["summary_until_terminal"] == true && pending(&task) {
            return self.task(json!({"id":id,"state":task["state"],"fingerprint":task["fingerprint"],"summary":true}));
        }
        self.task(task.clone())
    }

    pub async fn handle(
        &self,
        stream: &mut TcpStream,
        msg: &Value,
        registry: &Registry,
    ) -> io::Result<()> {
        if msg
            .get("expected_instance_id")
            .is_some_and(|v| v != &self.instance.to_string())
        {
            return wire::send(stream, &error("instance_changed")).await;
        }
        let Some(id) = msg["task_id"]
            .as_str()
            .and_then(|v| Uuid::parse_str(v).ok())
        else {
            return wire::send(stream, &error("invalid")).await;
        };
        if msg["op"] == "job" {
            return wire::send(stream, &self.query(id, msg).await).await;
        }
        let approved = match (&self.grants, managed(msg)) {
            (Some(grants), true) => {
                let Ok(approval) = crate::hardware::live::ApprovedUpload::validate(grants, msg)
                else {
                    return wire::send(stream, &error("unapproved")).await;
                };
                Some(approval)
            }
            (None, false) => None,
            _ => return wire::send(stream, &error("unsupported")).await,
        };
        let manifest = match Manifest::parse(msg) {
            Ok(m) => m,
            Err(code) => return wire::send(stream, &error(code)).await,
        };
        let upload = match self.reserve(id, msg, &manifest, registry) {
            Ok(Admission::New(upload)) => upload,
            Ok(Admission::Existing(task)) => return wire::send(stream, &task).await,
            Err(code) => return wire::send(stream, &error(code)).await,
        };
        let binary = msg["op"] == "upgrade";
        let ready = if binary {
            json!({"v":1,"event":"upgraded","version":2,"purpose":msg["purpose"],"task_id":id,"instance_id":self.instance})
        } else {
            json!({"v":1,"event":"upload","task_id":id,"instance_id":self.instance})
        };
        wire::send(stream, &ready).await?;
        let staged = match upload
            .stage(stream, &manifest, binary, approved.is_some())
            .await
        {
            Ok(files) if !self.draining.load(Ordering::Acquire) => files,
            result => {
                drop(upload);
                let reply = error(result.err().unwrap_or("busy"));
                if binary {
                    return transfer::send(stream, 9, &serde_json::to_vec(&reply)?).await;
                }
                return wire::send(stream, &reply).await;
            }
        };
        let program = if let Some(approved) = approved {
            let image = match approved.read(staged, upload._lease.coordinated).await {
                Ok(v) if !self.draining.load(Ordering::Acquire) => v,
                result => {
                    let code = result.err().unwrap_or("busy");
                    drop(upload);
                    return transfer::send(stream, 9, &serde_json::to_vec(&error(code))?).await;
                }
            };
            if let Err(code) = upload._lease.handoff().await {
                drop(upload);
                return transfer::send(stream, 9, &serde_json::to_vec(&error(code))?).await;
            }
            if self.draining.load(Ordering::Acquire) {
                return transfer::send(stream, 9, &serde_json::to_vec(&error("busy"))?).await;
            }
            match approved
                .reserve(self.instance, &manifest.fingerprint, image)
                .map_err(|_| ())
            {
                Ok(program) => Some(program),
                Err(_) => {
                    return transfer::send(
                        stream,
                        9,
                        &serde_json::to_vec(&error("reconcile_required"))?,
                    )
                    .await;
                }
            }
        } else {
            None
        };
        upload.record.send_modify(|r| {
            r["state"] = json!("running");
            r["started"] = json!(now())
        });
        self.starts.fetch_add(1, Ordering::Relaxed);
        let instance = self.instance;
        tokio::spawn(async move {
            if let Some(program) = program {
                tokio::task::spawn_blocking(move || {
                    let task = upload.record.borrow().clone();
                    match program.run(instance, task) {
                        Ok(terminal) => {
                            upload.record.send_replace(terminal);
                        }
                        Err(e) => {
                            eprintln!("programming outcome unresolved: {e}");
                            upload.finish("interrupted", "outcome_unknown, do not resubmit")
                        }
                    }
                })
                .await
                .ok();
                return;
            }
            if upload.verify(manifest).await.is_ok() {
                upload.finish(
                    "succeeded",
                    "synthetic file readback only, no hardware programming",
                );
            } else {
                upload.finish("failed", "synthetic verification failed");
            }
        });
        let reply = json!({"v":1,"event":"accepted","task_id":id,"instance_id":self.instance});
        if binary {
            return transfer::send(stream, 9, &serde_json::to_vec(&reply)?).await;
        }
        wire::send(stream, &reply).await
    }

    pub fn freeze(&self) {
        self.draining.store(true, Ordering::Release);
    }
    pub async fn drain(&self) {
        let _owner = self.slots.acquire_many(ACTIVE).await;
    }
}

#[test]
fn failed_staging_never_evicts_a_retained_result() {
    let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let jobs = Jobs::new(root.clone(), Uuid::new_v4()).unwrap();
    let id = Uuid::new_v4();
    std::fs::create_dir(root.join(id.to_string())).unwrap();
    for _ in 0..RETAIN {
        let (state, _) = watch::channel(json!({"state":"succeeded"}));
        jobs.records.lock().unwrap().insert(
            Uuid::new_v4(),
            Entry {
                state,
                created: Instant::now(),
            },
        );
    }
    let msg = json!({"interface":"probe-fixture","controller":"owner"});
    let manifest = Manifest {
        files: vec![],
        total: 1,
        options: json!({}),
        fingerprint: "f".repeat(64),
    };
    let result = jobs.reserve(id, &msg, &manifest, &Registry::fixtures());
    std::fs::remove_dir_all(root).unwrap();
    assert!(matches!(result, Err("io")));
    assert_eq!(jobs.records.lock().unwrap().len(), RETAIN);
}

fn summary(record: &Value) -> Value {
    json!({"id":record["id"],"state":record["state"],"interface":record["interface"],
                "created":record["created"],"finished":record["finished"],"target":record["options"]["target"],
                "bytes":record["files"].as_array().into_iter().flatten().filter_map(|f|f["size"].as_u64()).fold(0u64,u64::saturating_add),
                "verification":record["verification"],"programmed":record["programmed"],
                "message":record["message"],"fixture_only":record["fixture_only"]})
}

// Called only after locking the private staging root. Never follow links,
// delete payloads, or infer a job outcome from missing scratch data.
pub(crate) fn cleanup_staging(root: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    fn owned(dir: &fs::DirEntry, prefix: &str) -> io::Result<bool> {
        let name = dir.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_prefix(prefix)) else {
            return Ok(false);
        };
        let meta = dir.metadata()?;
        Ok(meta.is_dir()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.mode() & 0o077 == 0
            && Uuid::parse_str(id).is_ok_and(|u| u.get_version_num() == 4 && u.to_string() == id))
    }
    fn empty(path: &Path) -> io::Result<()> {
        if fs::read_dir(path)?.next().is_none() {
            fs::remove_dir(path)?;
        }
        Ok(())
    }
    for stage in fs::read_dir(root)? {
        let stage = stage?;
        if !owned(&stage, "stage-")? {
            continue;
        }
        for task in fs::read_dir(stage.path())? {
            let task = task?;
            if owned(&task, "")? {
                empty(&task.path())?;
            }
        }
        empty(&stage.path())?;
    }
    Ok(())
}

#[test]
fn cleanup_preserves_payloads_and_symlinks() {
    use std::os::unix::fs::{DirBuilderExt, symlink};
    let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let stage = root.join(format!("stage-{}", Uuid::new_v4()));
    let kept = stage.join(Uuid::new_v4().to_string());
    let stale = stage.join(Uuid::new_v4().to_string());
    let link = root.join(format!("stage-{}", Uuid::new_v4()));
    for path in [&root, &stage, &kept, &stale] {
        fs::DirBuilder::new().mode(0o700).create(path).unwrap();
    }
    fs::write(kept.join("0"), "data").unwrap();
    symlink(&stage, &link).unwrap();
    cleanup_staging(&root).unwrap();
    assert!(link.is_symlink() && kept.join("0").exists() && !stale.exists());
    fs::remove_dir_all(root).unwrap();
}

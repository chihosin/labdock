pub mod capture;
use crate::{Result, VERSION, labels, state};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    time::{Instant, SystemTime},
};
use uuid::Uuid;

pub fn digest(data: &[u8]) -> String {
    crate::hex(&Sha256::digest(data))
}

fn directory(id: Uuid, create: bool) -> Result<PathBuf> {
    let root = state::root().ok_or("missing state")?.join("runs-v1");
    if create {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)?;
    }
    let dir = root.join(id.to_string());
    for path in [&root, &dir] {
        if path == &dir && create {
            fs::DirBuilder::new().mode(0o700).create(path)?;
        }
        let meta = path.symlink_metadata()?;
        if !meta.is_dir() || meta.mode() & 0o077 != 0 || meta.uid() != unsafe { libc::geteuid() } {
            return Err("private directory required".into());
        }
    }
    Ok(dir)
}

pub fn read_json(path: &Path, limit: u64) -> Result<Value> {
    let m = path.symlink_metadata()?;
    if !m.is_file() || m.len() > limit {
        return Err("invalid input".into());
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn record(id: Uuid) -> Result<Value> {
    let dir = directory(id, false)?;
    let record = read_json(&dir.join("record.json"), 16 << 20)?;
    let data = &record["data"];
    if data["summary"]["run"] != id.to_string()
        || data["summary"]["version"] != 1
        || record["sha256"] != digest(&serde_json::to_vec(data)?)
    {
        return Err("incomplete_evidence".into());
    }
    Ok(data.clone())
}

fn seal(path: &Path) -> Result<Value> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let m = f.metadata()?;
    if !m.is_file() || m.mode() & 0o077 != 0 || m.uid() != unsafe { libc::geteuid() } {
        return Err("incomplete_evidence".into());
    }
    let mut hash = Sha256::new();
    let mut n = 0;
    let mut block = vec![0; 65536];
    loop {
        let count = std::io::Read::read(&mut f, &mut block)?;
        if count == 0 {
            break;
        }
        hash.update(&block[..count]);
        n += count as u64;
    }
    if n != m.len() {
        return Err("incomplete_evidence".into());
    }
    Ok(json!({"bytes":n,"sha256":crate::hex(&hash.finalize())}))
}

pub fn load(id: Uuid) -> Result<Value> {
    let data = record(id)?;
    let dir = directory(id, false)?;
    for file in ["rx.bin", "boot.bin"] {
        if let Some(expected) = data["detail"]["raw"].get(file)
            && seal(&dir.join(file))? != *expected
        {
            return Err("incomplete_evidence".into());
        }
    }
    Ok(data)
}

#[derive(Clone, Copy, serde::Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    NotSent,
    Unknown,
    Acknowledged,
    Accepted,
}

pub struct Run {
    pub dir: PathBuf,
    pub serial: Option<tokio::net::TcpStream>,
    pub summary: Value,
    pub detail: Value,
    pub delivery: Delivery,
    pub selection: Option<Uuid>,
    start: Instant,
}
impl Run {
    pub fn new(operation: &str, selection: Option<Uuid>, id: Uuid) -> Result<Self> {
        let dir = directory(id, true)?;
        let summary = json!({"version":1,"run":id,"operation":operation,"stage":"prepare","target":null,
            "status":"incomplete","error":null,"replay":false,"next":"inspect","evidence":id});
        let detail = json!({"tool":VERSION,"started":SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_secs()});
        let run = Self {
            serial: None,
            dir,
            summary,
            detail,
            delivery: Delivery::NotSent,
            selection,
            start: Instant::now(),
        };
        run.save()?;
        Ok(run)
    }
    pub fn save(&self) -> Result<()> {
        let mut data = json!({"summary":self.summary,"detail":self.detail});
        data["summary"]["delivery"] = json!(self.delivery);
        let bytes = serde_json::to_vec(&data)?;
        if bytes.len() > 15 << 20 {
            return Err("incomplete_evidence".into());
        }
        state::write_private(
            &self.dir,
            "record.json",
            &serde_json::to_vec(&json!({"sha256":digest(&bytes),"data":data}))?,
        )
    }
    pub fn bind(&mut self, inv: &Value, row: &Value, endpoint: &str) -> Result<()> {
        let instance: Uuid = serde_json::from_value(inv["instance_id"].clone())?;
        if inv["event"] != "inventory" || instance.is_nil() || inv["draining"] == true {
            return Err("unavailable".into());
        }
        if row["state"] != "online" {
            return Err("offline".into());
        }
        if inv["fixture_only"] != true && row["discovery_state"] != "fresh" {
            return Err("stale".into());
        }
        if row["identity"].as_str().is_none_or(str::is_empty)
            || (row["strong_identity"] != true && row["identity_scope"] != "attachment")
        {
            return Err("identity_changed".into());
        }
        let binding = json!({"instance":instance,"id":row["id"],"identity":row["identity"],"group":row["group_id"],
            "session":row["console"]["session"],"endpoint":digest(endpoint.as_bytes()),"strong":row["strong_identity"]});
        self.summary["target"] = short_id(&row["id"]);
        if let Some(id) = self.selection {
            let previous = load(id)?;
            if previous["summary"]["status"] != "succeeded"
                || previous["detail"]["binding"] != binding
                || (previous["summary"]["check"] == "ready"
                    && previous["summary"]["operation"] != self.summary["operation"])
            {
                return Err("identity_changed".into());
            }
        }
        self.detail["binding"] = binding;
        Ok(())
    }
    pub fn inventory(
        &mut self,
        inv: Value,
        selector: Option<String>,
        capability: Option<String>,
        addr: &str,
    ) -> Result<()> {
        self.summary["stage"] = json!("inventory");
        if inv["event"] != "inventory"
            || inv["instance_id"]
                .as_str()
                .and_then(|v| Uuid::parse_str(v).ok())
                .is_none_or(|v| v.is_nil())
            || inv["draining"] != false
        {
            return Err("unavailable".into());
        }
        let mut rows = inv["interfaces"]
            .as_array()
            .ok_or("invalid inventory")?
            .iter()
            .collect::<Vec<_>>();
        if let Some(name) = selector {
            rows = vec![labels::select(&inv, &name)?.0];
        }
        if let Some(c) = capability {
            rows.retain(|r| has(r, &c));
            if rows.len() != 1 {
                return Err("ambiguous_or_unsupported".into());
            }
        }
        if rows.is_empty() {
            return Err("not_found".into());
        }
        self.summary["devices"]=Value::Array(rows.iter().take(6).map(|r| {
            let caps=r["capabilities"].as_array().into_iter().flatten().filter_map(Value::as_str)
                .filter(|s|s.len()<=32 && s.bytes().all(|b|b.is_ascii_alphanumeric()||b"_-".contains(&b)))
                .take(8).collect::<Vec<_>>();
            json!({"id":short_id(&r["id"]),"strong_identity":r["strong_identity"].as_bool(),
                "fresh":r["discovery_state"]=="fresh","online":r["state"]=="online",
                "capabilities":caps,"busy":!r["operation"].is_null(),"pending":r["pending"].as_bool()})
        }).collect());
        if rows.len() > 6 {
            self.summary["total"] = json!(rows.len());
        }
        if rows.len() == 1 {
            self.bind(&inv, rows[0], addr)?;
        }
        self.detail["inventory"] = inv;
        Ok(())
    }
    pub async fn finish(mut self, mut result: Result<()>) -> bool {
        if let Some(mut socket) = self.serial.take() {
            use tokio::io::AsyncWriteExt;
            let closed = tokio::time::timeout(std::time::Duration::from_secs(3), async {
                socket.shutdown().await?;
                tokio::io::copy(&mut socket, &mut tokio::io::sink()).await
            })
            .await
            .is_ok_and(|v| v.is_ok());
            self.summary["cleanup"] = json!(if closed { "closed" } else { "unknown" });
            if !closed && result.is_ok() {
                result = Err("incomplete".into());
            }
        }
        if self.summary["steps"].as_u64().is_some_and(|n| n > 0) && result.is_err() {
            let next = self.summary["completed"].as_u64().unwrap_or(0) + 1;
            let first = if self.delivery == Delivery::NotSent {
                next
            } else {
                next + 1
            };
            if first <= self.summary["steps"].as_u64().unwrap_or(0) {
                self.summary["not_run"] = json!([first, self.summary["steps"]]);
            }
        }
        let mut complete = true;
        for file in ["rx.bin", "boot.bin"] {
            if self.detail["raw"].get(file).is_some() {
                match seal(&self.dir.join(file)) {
                    Ok(meta) => self.detail["raw"][file] = meta,
                    Err(_) => complete = false,
                }
            }
        }
        let s = &mut self.summary;
        s["elapsed_ms"] = json!(self.start.elapsed().as_millis());
        s["delivery"] = json!(self.delivery);
        match result {
            Ok(()) => {
                s["status"] = json!("succeeded");
                s["next"] = Value::Null;
            }
            Err(e) => {
                s.as_object_mut().unwrap().remove("value");
                let raw = e.to_string();
                let code = error_code(&raw);
                if let Some(pending) = e.downcast_ref::<crate::jobs::transfer::PendingRanges>() {
                    self.detail["observed_ranges"] = json!(pending.events);
                    s["observed_ranges"] = json!(pending.events.len());
                }
                self.detail["error"] = serde_json::from_str(&raw).unwrap_or(json!(raw));
                s["status"] = json!(match (self.delivery, code.as_str()) {
                    (_, "blocked" | "application_failure" | "task_failed") => "failed",
                    (Delivery::Accepted, _) if s["task_state"] == "succeeded" => "incomplete",
                    (Delivery::Unknown | Delivery::Accepted, _)
                    | (
                        _,
                        "identity_changed" | "unknown" | "gap" | "delivery_unknown"
                        | "unattributed",
                    ) => "unknown",
                    (
                        _,
                        "application_timeout"
                        | "incomplete_evidence"
                        | "timeout"
                        | "cancelled"
                        | "incomplete",
                    ) => "incomplete",
                    _ => "failed",
                });
                s["error"] = json!(code);
                s["next"] = json!(if s["task_id"].is_string() {
                    "job"
                } else if self.delivery == Delivery::NotSent {
                    "check"
                } else {
                    "inspect"
                });
            }
        }
        if !complete || self.save().is_err() {
            self.summary.as_object_mut().unwrap().remove("value");
            self.summary["evidence_complete"] = json!(false);
            self.summary["outcome"] = self.summary["status"].take();
            self.summary["status"] = json!("incomplete");
            self.summary["error"] = json!("incomplete_evidence");
            self.summary["next"] = json!("inspect");
            let _ = self.save();
        }
        println!("{}", self.summary);
        self.summary["status"] == "succeeded"
    }
}

fn short_id(v: &Value) -> Value {
    match v.as_str() {
        Some(s)
            if s.len() <= 96 && !s.chars().any(|c| c.is_control() || matches!(c, '"' | '\\')) =>
        {
            json!(s)
        }
        Some(s) => json!(format!("sha256:{}", digest(s.as_bytes()))),
        None => Value::Null,
    }
}
pub fn has(row: &Value, cap: &str) -> bool {
    row["capabilities"]
        .as_array()
        .is_some_and(|a| a.iter().any(|v| v == cap))
}

pub fn error_code(raw: &str) -> String {
    let parsed = serde_json::from_str::<Value>(raw).unwrap_or_default();
    let s = parsed["code"].as_str().unwrap_or(raw);
    match s {
        "busy"
        | "offline"
        | "stale"
        | "timeout"
        | "cancelled"
        | "application_timeout"
        | "application_failure"
        | "identity_changed"
        | "instance_changed"
        | "unknown"
        | "gap"
        | "delivery_unknown"
        | "unattributed"
        | "incomplete_evidence"
        | "incomplete"
        | "blocked"
        | "task_failed"
        | "unsupported"
        | "unavailable"
        | "not_found"
        | "ambiguous_or_unsupported"
        | "invalid_steps"
        | "needs_base"
        | "needs_layout"
        | "invalid_plan"
        | "not_sent"
        | "quota" => s,
        "ambiguous interface" | "ambiguous" => "ambiguous",
        "unknown interface" => "not_found",
        _ if s.starts_with("outcome_unknown") => "unknown",
        _ if s.starts_with("unsupported") => "unsupported",
        _ => "invalid_or_failed",
    }
    .to_owned()
}

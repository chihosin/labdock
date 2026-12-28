use super::{Run, directory, record};
use crate::{Result, state};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    time::Duration,
};
use tokio::time::Instant;
use uuid::Uuid;

#[derive(clap::Args)]
pub struct Query {
    id: Uuid,
    #[arg(long)]
    cursor: Option<String>,
    /// Explicitly retrieve up to this many raw bytes as base64.
    #[arg(long,value_parser=clap::value_parser!(u32).range(1..=49152))]
    limit: Option<u32>,
    #[arg(long,value_parser=clap::value_parser!(u64).range(0..=86400000),default_value_t=0)]
    wait_ms: u64,
    #[arg(long)]
    stop: bool,
    #[arg(long)]
    until: Option<String>,
}

pub async fn start() -> Result<Value> {
    let id = Uuid::new_v4();
    let mut child = Command::new(std::env::current_exe()?)
        .args(std::env::args_os().skip(1))
        .env("LABDOCK_COLLECTOR", id.to_string())
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(35);
    loop {
        if let Ok(v) = record(id)
            && v["detail"]["collector"] == true
            && v["summary"]["stage"] == "observe"
            && (v["summary"]["elapsed_ms"].is_null() || v["summary"]["status"] == "succeeded")
        {
            return Ok(
                json!({"version":1,"operation":"capture_start","run":id,"status":"registered","evidence":id}),
            );
        }
        if child.try_wait()?.is_some() {
            return Err("collector exited".into());
        }
        if Instant::now() >= deadline {
            if let Ok(path) = directory(id, false) {
                state::write_private(&path, "stop", b"")?;
            }
            return Err("registration timeout".into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

impl Query {
    pub async fn read(self) -> Result<Value> {
        let dir = directory(self.id, false)?;
        let tag = format!("{}:1:", self.id);
        let limit = self.limit.or(self.cursor.as_ref().map(|_| 4096));
        let offset = match self.cursor {
            Some(s) => s
                .strip_prefix(&tag)
                .ok_or("invalid cursor")?
                .parse::<u64>()?,
            None => 0,
        };
        let needle = self.until.as_deref().map(str::as_bytes);
        if needle.is_some_and(|n| n.is_empty() || n.len() > 1024) {
            return Err("invalid match".into());
        }
        let deadline = Instant::now() + Duration::from_millis(self.wait_ms);
        let mut scan = offset;
        let mut found = false;
        let mut first = true;
        loop {
            let data = record(self.id)?;
            if data["detail"]["collector"] != true {
                return Err("not a capture".into());
            }
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
            let mut file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(dir.join("rx.bin"))?;
            let m = file.metadata()?;
            if !m.is_file()
                || data["detail"]["stream"] != json!([m.dev(), m.ino()])
                || data["detail"]["raw"]["rx.bin"]["bytes"]
                    .as_u64()
                    .is_some_and(|v| v != m.len())
            {
                return Err("rotated".into());
            }
            let size = m.len();
            if offset > size || scan > size {
                return Err("expired cursor".into());
            }
            if self.stop && first {
                state::write_private(&dir, "stop", b"")?;
            }
            first = false;
            let owner = fs::File::open(dir.join("owner"))?;
            let active = match owner.try_lock() {
                Ok(()) => false,
                Err(fs::TryLockError::WouldBlock) => true,
                Err(fs::TryLockError::Error(e)) => return Err(e.into()),
            };
            if !active && data["summary"]["status"] == "succeeded" {
                super::load(self.id)?;
            }
            let state = if active {
                "running"
            } else if data["summary"]["status"] != "succeeded" {
                "gap"
            } else if data["summary"]["stopped"] == true {
                "stopped"
            } else {
                "finished"
            };
            if let Some(n) = needle {
                while scan < size {
                    file.seek(SeekFrom::Start(scan))?;
                    let mut part = vec![0; (size - scan).min(65536) as usize];
                    file.read_exact(&mut part)?;
                    if part.windows(n.len()).any(|w| w == n) {
                        found = true;
                        break;
                    }
                    if part.len() < n.len() {
                        break;
                    }
                    scan += (part.len() + 1 - n.len()) as u64;
                }
            }
            if !active
                || Instant::now() >= deadline
                || (!self.stop && (found || (needle.is_none() && size > offset)))
            {
                let len = (size - offset).min(u64::from(limit.unwrap_or(0)));
                let mut result = json!({"version":1,"run":self.id,"state":state,"bytes":size,
                    "gap":state=="gap","cursor":format!("{tag}{}",offset+len)});
                if limit.is_some() {
                    let mut bytes = vec![0; len as usize];
                    file.seek(SeekFrom::Start(offset))?;
                    file.read_exact(&mut bytes)?;
                    result["data"] = json!(STANDARD.encode(bytes));
                }
                if needle.is_some() {
                    result["matched"] = json!(found);
                }
                if self.stop && active {
                    result["pending"] = json!(true);
                }
                return Ok(result);
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }
}

pub fn lock(run: &mut Run) -> Result<fs::File> {
    let owner = fs::File::create_new(run.dir.join("owner"))?;
    owner.try_lock()?;
    run.detail["collector"] = json!(true);
    Ok(owner)
}

//! Event-driven discovery complements on-demand lists and handles delayed TTY creation.
use super::{Service, Uuid};
use futures_core::Stream;
use std::{
    collections::BTreeMap, fs, future::poll_fn, io, os::unix::fs::MetadataExt, path::Path,
    time::Duration,
};
use tokio::sync::mpsc;

pub(super) fn observe(service: &Service) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel(40);
    if !service.physical {
        return rx;
    }
    let service = service.clone();
    tokio::spawn(async move {
        let mut watcher = nusb::watch_devices().ok().map(Box::pin);
        let mut previous = None;
        let mut timer = tokio::time::interval(Duration::from_secs(5));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _=tx.closed()=>break,
                _=timer.tick()=>{},
                event=poll_fn(|cx|watcher.as_mut().map_or(std::task::Poll::Pending,|w|w.as_mut().poll_next(cx)))=>{
                    if event.is_none(){watcher=None;}
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
            let current = service.clone();
            let Ok(Some(snapshot)) = tokio::task::spawn_blocking(move || current.snapshot()).await
            else {
                continue;
            };
            let mut states = BTreeMap::new();
            for (field, label, key) in [
                ("interfaces", "接口", "operation"),
                ("tasks", "任务", "state"),
            ] {
                for item in snapshot[field].as_array().into_iter().flatten() {
                    if let Some(id) = item["id"].as_str() {
                        let state = item[key]
                            .as_str()
                            .or(item["state"].as_str())
                            .unwrap_or("idle");
                        states.insert(format!("{label} {id}"), state.to_owned());
                    }
                }
            }
            if let Some(old) = previous.replace(states.clone()) {
                for (id, state) in &states {
                    if old.get(id) != Some(state) {
                        let _ = tx.try_send(format!("{id} · {state}"));
                    }
                }
                for id in old
                    .keys()
                    .filter(|k| k.starts_with("接口") && !states.contains_key(*k))
                {
                    let _ = tx.try_send(format!("{id} · 已移除"));
                }
            }
        }
    });
    rx
}

// Called only after locking the private staging root. Never follow links,
// delete payloads, or infer a job outcome from missing scratch data.
pub(super) fn cleanup(root: &Path) -> io::Result<()> {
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
    cleanup(&root).unwrap();
    assert!(link.is_symlink() && kept.join("0").exists() && !stale.exists());
    fs::remove_dir_all(root).unwrap();
}

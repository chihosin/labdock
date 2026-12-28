//! Event-driven discovery complements on-demand lists and handles delayed TTY creation.
use super::Service;
use futures_core::Stream;
use std::{collections::BTreeMap, future::poll_fn, time::Duration};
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

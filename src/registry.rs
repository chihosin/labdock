use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Instant,
};
use uuid::Uuid;

#[derive(Clone)]
pub struct Registry {
    pub consoles: crate::service::shared::Consoles,
    entries: Arc<Mutex<BTreeMap<String, Entry>>>,
    pub automatic: bool,
    paused: Arc<Mutex<BTreeSet<String>>>,
    pub r2_lines: Arc<Vec<String>>,
    pub labels: Arc<crate::labels::Labels>,
    pub attempts: Arc<AtomicU64>,
    pub denied: Arc<AtomicU64>,
}

pub type Release = tokio::sync::oneshot::Sender<()>;
struct Owner {
    monitor: Option<(Uuid, tokio::sync::oneshot::Sender<Release>)>,
    token: Uuid,
    controller: String,
    operation: &'static str,
}

// Keep the validated TTY open through a concurrent probe, even on client loss.
type Cdc = Arc<dyn Fn() -> bool + Send + Sync>;
struct Entry {
    cdc: Option<Cdc>,
    probe: Option<Owner>,
    paused: bool,
    board: Option<&'static str>,
    owner: Option<Owner>,
    transfer: Option<Owner>,
    previous: (Instant, u64, u64),
    rates: (f64, f64),
    rx: u64,
    tx: u64,
}

pub struct Lease {
    hold: Option<Cdc>,
    registry: Registry,
    pub coordinated: bool,
    id: String,
    token: Uuid,
}

impl Entry {
    fn busy(&self) -> bool {
        self.owner.is_some() || self.transfer.is_some() || self.probe.is_some()
    }
    fn new(board: Option<&'static str>, paused: bool) -> Self {
        Self {
            paused,
            board,
            owner: None,
            cdc: None,
            probe: None,
            transfer: None,
            previous: (Instant::now(), 0, 0),
            rates: (0.0, 0.0),
            rx: 0,
            tx: 0,
        }
    }
}
impl Registry {
    // Never replace an active lease during discovery, even when the device
    // disappears. The open file's generation check handles disconnects.
    pub fn reconcile(&self, ids: BTreeSet<&str>) {
        if !self.automatic {
            return;
        }
        let mut entries = self.entries.lock().unwrap();
        let paused = self.paused.lock().unwrap();
        entries.retain(|id, e| ids.contains(id.as_str()) || e.busy());
        for id in ids {
            entries
                .entry(id.to_owned())
                .or_insert_with(|| Entry::new(None, paused.contains(id)));
        }
    }

    pub fn fixtures() -> Self {
        Self::new(None)
    }
    pub fn new(ids: Option<&[String]>) -> Self {
        let entries = (0..ids.map_or(32, <[String]>::len))
            .map(|i| {
                (
                    if let Some(ids) = ids {
                        ids[i].clone()
                    } else if i == 31 {
                        "probe-fixture".into()
                    } else {
                        format!("serial-{i:02}")
                    },
                    Entry::new(
                        (ids.is_none() && i >= 30).then_some("fixture-composite"),
                        false,
                    ),
                )
            })
            .collect();
        Self {
            entries: Arc::new(Mutex::new(entries)),
            consoles: Default::default(),
            automatic: false,
            paused: Arc::default(),
            r2_lines: Arc::default(),
            labels: Arc::default(),
            attempts: Arc::default(),
            denied: Arc::default(),
        }
    }

    pub fn list(&self) -> Value {
        let mut entries = self.entries.lock().unwrap();
        let now = Instant::now();
        let interfaces:Vec<_>=entries.iter_mut().map(|(id,e)|{
            let (previous, rx, tx) = e.previous;
            let seconds = now.duration_since(previous).as_secs_f64();
            if seconds>=1.0 {
                e.rates = ((e.rx-rx) as f64 / seconds, (e.tx-tx) as f64 / seconds);
                e.previous = (now,e.rx,e.tx);
            }
            let owner=e.transfer.as_ref().or(e.owner.as_ref()).or(e.probe.as_ref());
            let operation=owner.map(|o|o.operation);
            let probe=id=="probe-fixture";
            let mut record=json!({"id":id,"kind":if probe{"probe"}else{"serial"},"identity":id,"strong_identity":true,
                "path":format!("fixture:{id}"),"name":"Synthetic echo","alias":"","board":e.board.unwrap_or(""),
                "state":"online","session_state":if operation==Some("serial"){Some("connected")}else{None},
                "operation":operation,"controller":owner.map(|o|&o.controller),"alias_ambiguous":false,
                "capabilities":if probe{["debug"]}else{["serial"]},"discovery_state":"fresh",
                "traffic":{"rx_bytes":e.rx,"tx_bytes":e.tx,"rx_bps":e.rates.0,"tx_bps":e.rates.1}});
            if operation == Some("serial") && let Some(info)=self.consoles.status(id){
                record["controller"]=info["writer"].clone();
                record["console"]=info;
            }
            if e.cdc.is_some(){ record["cdc_shareable"]=json!(true); }
            if let Some(debug) = &e.probe {
                record["probe_controller"]=json!(debug.controller);
                record["probe_operation"]=json!(debug.operation);
            }
            if e.paused {record["published"]=json!(false);}
            if let Some(board)=e.board{record["group_id"]=json!(board);}
            self.labels.apply(&mut record);
            record
        }).collect();
        Value::Array(interfaces)
    }

    pub fn set_paused(&self, ids: &std::collections::BTreeSet<String>) -> Result<(), &'static str> {
        let mut entries = self.entries.lock().unwrap();
        if entries.values().any(|e| e.busy()) {
            return Err("busy");
        }
        self.paused.lock().unwrap().clone_from(ids);
        for (id, e) in entries.iter_mut() {
            e.paused = ids.contains(id)
        }
        Ok(())
    }

    // Only the targeted USB group needs to be idle. Keep discovery and
    // admission outside the durable update, including on a failed write.
    pub fn set_published(
        &self,
        id: &str,
        enabled: bool,
        mut disk: BTreeSet<String>,
        persist: impl FnOnce(&BTreeSet<String>) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        let mut entries = self.entries.lock().unwrap();
        let entry = entries.get_mut(id).ok_or("conflict")?;
        if entry.busy() {
            return Err("busy");
        }
        let mut paused = self.paused.lock().unwrap();
        if disk != *paused {
            return Err("conflict");
        }
        if enabled {
            disk.remove(id);
        } else {
            disk.insert(id.to_owned());
        }
        persist(&disk)?;
        *paused = disk;
        entry.paused = !enabled;
        Ok(())
    }

    pub fn upload(
        &self,
        id: &str,
        controller: &str,
        grant: Option<Uuid>,
    ) -> Result<Lease, &'static str> {
        if let Some(grant) = grant {
            let mut entries = self.entries.lock().unwrap();
            let e = entries.get_mut(id).ok_or("not_found")?;
            if e.probe.is_some() {
                return Err("busy");
            }
            if let Some(owner) = &e.owner {
                if owner.controller != controller
                    || e.transfer.is_some()
                    || !owner
                        .monitor
                        .as_ref()
                        .is_some_and(|(permitted, _)| *permitted == grant)
                {
                    return Err("busy");
                }
                let token = Uuid::new_v4();
                e.transfer = Some(Owner {
                    token,
                    controller: controller.into(),
                    operation: "upload",
                    monitor: None,
                });
                return Ok(Lease {
                    registry: self.clone(),
                    id: id.into(),
                    token,
                    coordinated: true,
                    hold: None,
                });
            }
        }
        self.acquire(id, controller, "upload")
    }

    pub fn acquire(
        &self,
        id: &str,
        controller: &str,
        operation: &'static str,
    ) -> Result<Lease, &'static str> {
        if !(1..=80).contains(&controller.len())
            || !controller
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err("invalid");
        }
        if (operation == "serial" && id == "probe-fixture")
            || (operation == "debug" && id != "probe-fixture")
        {
            return Err("unsupported");
        }
        let mut entries = self.entries.lock().unwrap();
        let Some(entry) = entries.get(id) else {
            self.denied.fetch_add(1, Ordering::Relaxed);
            return Err("not_found");
        };
        if entry.paused {
            return Err("not_found");
        }
        let hold = if operation == "jtag" && entry.probe.is_none() && entry.transfer.is_none() {
            entry.cdc.clone()
        } else {
            None
        };
        if (entry.busy() && hold.is_none())
            || (entry.board.is_some()
                && entries
                    .values()
                    .any(|e| e.board == entry.board && (e.busy())))
        {
            return Err("busy");
        }
        self.attempts.fetch_add(1, Ordering::Relaxed);
        let token = Uuid::new_v4();
        let entry = entries.get_mut(id).unwrap();
        let slot = if hold.is_some() {
            &mut entry.probe
        } else {
            &mut entry.owner
        };
        *slot = Some(Owner {
            monitor: None,
            token,
            controller: controller.into(),
            operation,
        });
        Ok(Lease {
            registry: self.clone(),
            coordinated: false,
            hold,
            id: id.into(),
            token,
        })
    }
}

impl Lease {
    pub fn share_cdc(&self, check: Cdc) {
        let mut entries = self.registry.entries.lock().unwrap();
        let e = entries.get_mut(&self.id).unwrap();
        if e.owner.as_ref().is_some_and(|o| {
            o.token == self.token && o.operation == "serial" && o.monitor.is_none()
        }) {
            e.cdc = Some(check);
        }
    }
    pub fn valid_cdc(&self) -> bool {
        self.hold.as_ref().is_none_or(|check| check())
    }
    pub fn has_probe(&self) -> bool {
        self.registry.entries.lock().unwrap()[&self.id]
            .probe
            .is_some()
    }
    // Fence line changes before they can race a JTAG reservation.
    pub fn withdraw_cdc(&self) -> bool {
        let mut entries = self.registry.entries.lock().unwrap();
        let e = entries.get_mut(&self.id).unwrap();
        if e.probe.is_some() || e.owner.as_ref().is_none_or(|o| o.token != self.token) {
            return false;
        }
        e.cdc = None;
        true
    }

    pub fn monitor(
        &self,
        grant: Uuid,
    ) -> Result<tokio::sync::oneshot::Receiver<Release>, &'static str> {
        let mut entries = self.registry.entries.lock().unwrap();
        let owner = entries
            .get_mut(&self.id)
            .and_then(|e| e.owner.as_mut())
            .ok_or("no lease")?;
        if owner.token != self.token
            || owner.operation != "serial"
            || owner.monitor.is_some()
            || grant.is_nil()
        {
            return Err("invalid monitor");
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        owner.monitor = Some((grant, tx));
        Ok(rx)
    }

    pub async fn handoff(&self) -> Result<(), &'static str> {
        if !self.coordinated {
            return Ok(());
        }
        let release = {
            let mut entries = self.registry.entries.lock().unwrap();
            let e = entries.get_mut(&self.id).ok_or("not_found")?;
            if e.transfer
                .as_ref()
                .is_none_or(|owner| owner.token != self.token)
            {
                return Err("busy");
            }
            let (_, tx) = e
                .owner
                .as_mut()
                .and_then(|o| o.monitor.take())
                .ok_or("monitor_lost")?;
            let (done, release) = tokio::sync::oneshot::channel();
            tx.send(done).map_err(|_| "monitor_lost")?;
            release
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), release)
            .await
            .map_err(|_| "handoff_timeout")?
            .map_err(|_| "unconfirmed_close")?;
        let entries = self.registry.entries.lock().unwrap();
        let e = entries.get(&self.id).ok_or("not_found")?;
        if e.owner.is_some()
            || e.transfer
                .as_ref()
                .is_none_or(|owner| owner.token != self.token)
        {
            return Err("busy");
        }
        Ok(())
    }

    pub fn record(&self, rx: u64, tx: u64) {
        let mut entries = self.registry.entries.lock().unwrap();
        let e = entries.get_mut(&self.id).unwrap();
        if e.owner.as_ref().is_some_and(|o| o.token == self.token) {
            e.rx += rx;
            e.tx += tx;
        }
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let shared = self.hold.is_some();
        drop(self.hold.take());
        let mut entries = self.registry.entries.lock().unwrap();
        if let Some(e) = entries.get_mut(&self.id) {
            if e.owner.as_ref().is_some_and(|o| o.token == self.token) {
                e.cdc = None;
            }
            let slot = if shared {
                &mut e.probe
            } else if self.coordinated {
                &mut e.transfer
            } else {
                &mut e.owner
            };
            if slot.as_ref().is_some_and(|o| o.token == self.token) {
                *slot = None;
            }
        }
    }
}

#[cfg(test)]
mod transfer_tests {
    use super::*;

    #[tokio::test]
    async fn explicit_handoff_fences_both_owners_and_waits_for_close() {
        let r = Registry::new(Some(&["serial-test".into()]));
        let id = Uuid::new_v4();
        let monitor = r.acquire("serial-test", "operator", "serial").unwrap();
        let mut release = monitor.monitor(id).unwrap();
        assert!(r.upload("serial-test", "other", Some(id)).is_err());
        assert!(r.upload("serial-test", "operator", None).is_err());
        assert!(
            r.upload("serial-test", "operator", Some(Uuid::new_v4()))
                .is_err()
        );
        let invalid = r.upload("serial-test", "operator", Some(id)).unwrap();
        drop(invalid);
        assert!(matches!(
            release.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        let task = r.upload("serial-test", "operator", Some(id)).unwrap();
        assert!(r.upload("serial-test", "operator", Some(id)).is_err());
        let worker = tokio::spawn(async move {
            task.handoff().await.unwrap();
            task
        });
        let confirmation = release.await.unwrap();
        drop(monitor);
        assert!(!worker.is_finished());
        assert!(r.acquire("serial-test", "operator", "serial").is_err());
        confirmation.send(()).unwrap();
        let task = worker.await.unwrap();
        assert!(r.acquire("serial-test", "other", "serial").is_err());
        drop(task);
        assert!(r.acquire("serial-test", "other", "serial").is_ok());
    }

    #[tokio::test]
    async fn missing_monitor_or_unconfirmed_restore_cancels_the_writer() {
        for disconnect in [true, false] {
            let r = Registry::new(Some(&["serial-test".into()]));
            let id = Uuid::new_v4();
            let monitor = r.acquire("serial-test", "lab", "serial").unwrap();
            let release = monitor.monitor(id).unwrap();
            let task = r.upload("serial-test", "lab", Some(id)).unwrap();
            if disconnect {
                drop(monitor);
                assert!(task.handoff().await.is_err());
            } else {
                let (result, ()) = tokio::join!(task.handoff(), async {
                    drop(release.await.unwrap());
                    drop(monitor)
                });
                assert!(result.is_err());
            }
            drop(task);
            assert!(r.acquire("serial-test", "lab", "serial").is_ok());
        }
    }
}

#[test]
fn stale_serial_cleanup_cannot_release_the_next_owner() {
    let registry = Registry::new(Some(&["serial-00".into()]));
    let first = registry.acquire("serial-00", "same", "serial").unwrap();
    let stale = Lease {
        hold: None,
        registry: registry.clone(),
        coordinated: false,
        id: first.id.clone(),
        token: first.token,
    };
    drop(first);
    let current = registry.acquire("serial-00", "same", "serial").unwrap();
    stale.record(1, 1);
    drop(stale);
    assert!(registry.acquire("serial-00", "other", "serial").is_err());
    assert_eq!(registry.list()[0]["traffic"]["rx_bytes"], 0);
    drop(current);
    assert!(registry.acquire("serial-00", "other", "serial").is_ok());
}

#[test]
fn auto_reconciles_hotplug_without_replacing_owners_or_pauses() {
    let mut r = Registry::new(Some(&[]));
    r.automatic = true;
    r.set_paused(&["b".to_string()].into()).unwrap();
    r.reconcile(["a", "b"].into());
    assert!(r.acquire("b", "x", "serial").is_err());
    let lease = r.acquire("a", "x", "serial").unwrap();
    r.reconcile(["c"].into());
    lease.record(2, 3);
    assert!(r.acquire("a", "y", "serial").is_err());
    drop(lease);
    r.reconcile(["b", "c"].into());
    assert!(r.acquire("b", "y", "serial").is_err());
    assert!(r.acquire("a", "y", "serial").is_err());
    assert!(r.acquire("c", "y", "serial").is_ok());
    let manual = Registry::new(Some(&["a".into()]));
    manual.reconcile(["c"].into());
    assert!(manual.acquire("c", "y", "serial").is_err());
}

#[test]
fn shared_probe_preserves_active_tty_and_fences_every_line_transition() {
    let mut r = Registry::new(Some(&["board".into()]));
    r.automatic = true;
    let open = |op| r.acquire("board", "a", op);
    let tty = open("serial").unwrap();
    assert!(open("jtag").is_err());
    let check: Cdc = Arc::new(|| true);
    let weak = Arc::downgrade(&check);
    tty.share_cdc(check);
    assert!(open("debug_once").is_err());
    let jtag = r.acquire("board", "b", "jtag").unwrap();
    assert!(jtag.valid_cdc());
    assert!(!tty.withdraw_cdc());
    assert_eq!(r.list()[0]["probe_controller"], "b");
    drop(tty);
    r.reconcile([].into());
    assert!(weak.upgrade().is_some());
    for op in ["serial", "upload", "jtag", "debug_once"] {
        assert!(open(op).is_err());
    }
    assert!(r.set_paused(&Default::default()).is_err());
    drop(jtag);
    assert!(weak.upgrade().is_none());
    let tty = open("serial").unwrap();
    tty.share_cdc(Arc::new(|| true));
    assert!(tty.withdraw_cdc());
    assert!(open("jtag").is_err());
}

#[test]
fn targeted_pause_preserves_other_leases_and_rolls_back_on_write_error() {
    let r = Registry::new(Some(&["a".into(), "b".into()]));
    let _lease = r.acquire("a", "operator", "serial").unwrap();
    assert_eq!(
        r.set_published("a", false, BTreeSet::new(), |_| panic!()),
        Err("busy")
    );
    assert_eq!(
        r.set_published("b", false, BTreeSet::new(), |_| Err("storage")),
        Err("storage")
    );
    assert!(r.acquire("b", "operator", "serial").is_ok());
    r.set_published("b", false, BTreeSet::new(), |_| Ok(()))
        .unwrap();
    assert_eq!(
        r.set_published("b", true, BTreeSet::new(), |_| panic!()),
        Err("conflict")
    );
    for operation in ["serial", "jtag", "upload"] {
        assert_eq!(
            r.acquire("b", "operator", operation).err(),
            Some("not_found")
        );
    }
}

pub fn serial_id(key: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("serial-{}", crate::hex(&Sha256::digest(key)[..10]))
}

pub fn valid_serial_id(id: &str) -> bool {
    id.strip_prefix("serial-").is_some_and(|s| {
        s.len() == 20
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

pub fn validate_publication(ids: &[String]) -> crate::Result<()> {
    if ids.is_empty()
        || ids.len() > 32
        || ids
            .iter()
            .enumerate()
            .any(|(i, id)| ids[..i].contains(id) || !valid_serial_id(id))
    {
        return Err("publish unique serial IDs from discover".into());
    }
    Ok(())
}

#[test]
fn publication_requires_unique_serial_ids() {
    let id = "serial-0123456789abcdef0123".to_string();
    assert!(validate_publication(std::slice::from_ref(&id)).is_ok());
    assert!(validate_publication(&[id.clone(), id]).is_err());
    assert!(validate_publication(&[]).is_err());
    assert!(validate_publication(&["serial-0123456789abcdef012A".into()]).is_err());
    let ids: Vec<_> = (0..33).map(|i| format!("serial-{i:020x}")).collect();
    assert!(validate_publication(&ids[..32]).is_ok());
    assert!(validate_publication(&ids).is_err());
}

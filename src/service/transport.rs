use super::*;
#[cfg(feature = "quic")]
use crate::quic::{Listener, Offer};
#[cfg(feature = "quic")]
use std::time::Duration;
use std::{path::Path, sync::atomic::AtomicUsize};

const SETTING: &str = "serial-quic.json";

pub(super) struct Transport {
    address: SocketAddr,
    instance: Uuid,
    tunnel: Option<u32>,
    managed: bool,
    enabled: bool,
    failure: Option<&'static str>,
    pub tcp: Arc<AtomicUsize>,
    pub quic: Arc<AtomicUsize>,
    #[cfg(feature = "quic")]
    listener: Option<Listener>,
    #[cfg(feature = "quic")]
    handshakes: Arc<Semaphore>,
}

pub(super) struct Active(pub Arc<AtomicUsize>);
impl Drop for Active {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Transport {
    pub fn new(
        address: SocketAddr,
        instance: Uuid,
        tunnel: Option<u32>,
        state: Option<&Path>,
        admin: bool,
        explicit: bool,
    ) -> Result<Self> {
        let configured = state.map(|dir| dir.join(SETTING));
        if explicit && (admin || configured.as_ref().is_some_and(|p| p.exists())) {
            return Err("conflicting serial transport settings".into());
        }
        if explicit && !cfg!(feature = "quic") {
            return Err("QUIC unavailable in this build".into());
        }
        let mut this = Self {
            address,
            instance,
            tunnel,
            managed: admin,
            enabled: explicit,
            failure: None,
            tcp: Arc::default(),
            quic: Arc::default(),
            #[cfg(feature = "quic")]
            listener: None,
            #[cfg(feature = "quic")]
            handshakes: Arc::new(Semaphore::new(8)),
        };
        if admin && let Some(path) = configured {
            match crate::management::read::<bool>(&path) {
                Ok(enabled) => this.enabled = enabled,
                Err(_) => this.failure = Some("storage"),
            }
        }
        this.refresh(tunnel);
        Ok(this)
    }

    pub fn enabled(&self) -> bool {
        cfg!(feature = "quic") && self.enabled
    }
    pub fn status(&self) -> Value {
        json!({"available":cfg!(feature="quic") && self.managed,"enabled":self.enabled,
            "listening":self.live(),"port":self.address.port(),"error":self.failure,
            "tcp":self.tcp.load(Ordering::Relaxed),"quic":self.quic.load(Ordering::Relaxed)})
    }

    fn live(&self) -> bool {
        #[cfg(feature = "quic")]
        {
            self.listener.is_some()
        }
        #[cfg(not(feature = "quic"))]
        {
            false
        }
    }

    pub fn change(&mut self, dir: &Path, enabled: bool) -> std::result::Result<(), &'static str> {
        if !self.managed || !cfg!(feature = "quic") {
            return Err("unavailable");
        }
        #[cfg(feature = "quic")]
        let candidate = if enabled && !self.live() {
            Some(
                Listener::new(self.address, self.tunnel, self.instance)
                    .map_err(|_| "udp_unavailable")?,
            )
        } else {
            None
        };
        crate::state::write_private(dir, SETTING, if enabled { b"true" } else { b"false" })
            .map_err(|_| "storage")?;
        #[cfg(feature = "quic")]
        if !enabled || candidate.is_some() {
            self.listener = candidate;
        }
        self.enabled = enabled;
        self.failure = None;
        Ok(())
    }

    pub fn refresh(&mut self, tunnel: Option<u32>) {
        #[cfg(feature = "quic")]
        {
            if tunnel != self.tunnel {
                self.listener = None;
                self.tunnel = tunnel;
            }
            if !self.enabled {
                return;
            }
            if !self.address.ip().is_loopback()
                && (tunnel.is_none()
                    || crate::network::interface(self.address).ok() != Some(tunnel))
            {
                self.listener = None;
                self.failure = Some("tunnel_unavailable");
                return;
            }
            let result = match &mut self.listener {
                Some(current) => current.rotate(time::OffsetDateTime::now_utc()),
                None => Listener::new(self.address, tunnel, self.instance)
                    .map(|listener| self.listener = Some(listener)),
            };
            self.failure = result.err().map(|_| "udp_unavailable");
            if self.failure.is_some() {
                self.listener = None;
            }
        }
        #[cfg(not(feature = "quic"))]
        {
            let _ = (self.instance, self.tunnel, tunnel);
        }
    }
}

impl Service {
    pub(super) fn transport(&self) -> std::sync::MutexGuard<'_, Transport> {
        self.transport.lock().unwrap()
    }
    pub(super) async fn accept_quic(&self, tasks: &mut JoinSet<io::Result<()>>) {
        #[cfg(feature = "quic")]
        {
            let current = self
                .transport()
                .listener
                .as_ref()
                .map(|l| (l.endpoint.clone(), l.offer.clone()));
            if let Some((endpoint, offer)) = current {
                let Some(incoming) = endpoint.accept().await else {
                    return;
                };
                let remote = incoming.remote_address();
                let state = self.transport();
                let Ok(permit) = state.handshakes.clone().try_acquire_owned() else {
                    incoming.refuse();
                    return;
                };
                if remote.ip().is_loopback() != state.address.ip().is_loopback()
                    || crate::network::validate_address(remote).is_err()
                    || self.draining.load(Ordering::Acquire)
                    || tasks.len() >= STREAMS + 8
                {
                    incoming.refuse();
                    return;
                }
                let service = self.clone();
                tasks.spawn(async move { service.quic_session(incoming, offer, permit).await });
                return;
            }
        }
        let _ = tasks;
        std::future::pending().await
    }

    #[cfg(feature = "quic")]
    pub(super) fn offer(&self) -> Option<Offer> {
        self.transport().listener.as_ref().map(|l| l.offer.clone())
    }

    #[cfg(feature = "quic")]
    async fn quic_session(
        &self,
        incoming: quinn::Incoming,
        offer: Offer,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) -> io::Result<()> {
        let access = self.access.as_ref().ok_or_else(wire::invalid)?;
        let address = self.transport().address;
        let (connection, mut stream, id, request) =
            tokio::time::timeout(Duration::from_secs(10), async {
                let connection = Arc::new(incoming.await.map_err(io::Error::other)?);
                let (tx, rx) = connection.accept_bi().await.map_err(io::Error::other)?;
                connection.set_max_concurrent_bi_streams(0u8.into());
                let mut stream = tokio::io::join(rx, tx);
                let hello = wire::receive(&mut stream, 5).await?;
                if hello["op"] != "auth"
                    || hello["instance_id"] != self.instance.to_string()
                    || hello["generation"] != offer.generation.to_string()
                {
                    return Err(wire::invalid());
                }
                let id =
                    serde_json::from_value(hello["id"].clone()).map_err(|_| wire::invalid())?;
                let nonce = Uuid::new_v4();
                wire::send(&mut stream, &json!({"v":1,"challenge":nonce})).await?;
                let reply = wire::receive(&mut stream, 5).await?;
                let signature: Vec<u8> = serde_json::from_value(reply["signature"].clone())
                    .map_err(|_| wire::invalid())?;
                let message = offer.message(&connection, address, id, nonce)?;
                access.approve_quic(id, &connection, &message, &signature)?;
                wire::send(&mut stream, &json!({"v":1,"event":"authenticated"})).await?;
                let request = wire::receive(&mut stream, 5).await?;
                Ok((connection, stream, id, request))
            })
            .await??;
        drop(permit);
        if !direct_request(&request)
            || request["close_on_gap"] != true
            || request["expected_instance_id"] != self.instance.to_string()
            || !request["expected_identity"].is_string()
            || !access.authorized(id)
            || self
                .offer()
                .is_none_or(|current| current.generation != offer.generation)
            || connection.close_reason().is_some()
        {
            wire::send(&mut stream, &error("invalid")).await?;
        } else {
            let capture = serial::trace::Capture::quic(&connection, &request, "server");
            self.direct(&mut stream, request, capture, true, || {
                access.authorized(id) && connection.close_reason().is_none()
            })
            .await?;
        }
        let tx = stream.writer_mut();
        let _ = tx.finish();
        let _ = tokio::time::timeout(Duration::from_secs(1), tx.stopped()).await;
        connection.close(0u8.into(), b"done");
        Ok(())
    }
}

#[cfg(feature = "quic")]
fn direct_request(request: &Value) -> bool {
    request["op"] == "serial"
        && request.as_object().is_some_and(|fields| {
            fields.keys().all(|key| {
                matches!(
                    key.as_str(),
                    "v" | "op"
                        | "interface"
                        | "controller"
                        | "settings"
                        | "close_on_gap"
                        | "expected_instance_id"
                        | "expected_identity"
                        | "trace_id"
                )
            })
        })
}

#[cfg(all(feature = "quic", test))]
#[test]
fn only_direct_serial() {
    let request = json!({"v":1,"op":"serial","settings":{},"close_on_gap":true});
    assert!(direct_request(&request));
    for field in [
        "console",
        "session",
        "action",
        "handoff_grant",
        "then",
        "replay",
        "purpose",
    ] {
        let mut other = request.clone();
        other[field] = json!(true);
        assert!(!direct_request(&other));
    }
    for op in ["job", "debug", "dashboard", "list", "pair", "upload"] {
        assert!(!direct_request(&json!({"v":1,"op":op})));
    }
}

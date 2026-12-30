use super::*;
use crate::management;
use quinn::{
    AsyncUdpSocket, Runtime, TokioRuntime,
    crypto::rustls::QuicClientConfig,
    udp::{RecvMeta, Transmit},
};
use rustls::{
    RootCertStore,
    client::{WebPkiServerVerifier, danger::ServerCertVerifier},
    pki_types::{CertificateDer, UnixTime},
};
use std::{
    io::IoSliceMut,
    pin::Pin,
    sync::atomic::{AtomicBool, Ordering},
    task::{Context, Poll},
};
use tokio::time::timeout;

const PROBE_TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Debug)]
struct Probe {
    socket: Arc<dyn AsyncUdpSocket>,
    responded: AtomicBool,
}

impl AsyncUdpSocket for Probe {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn quinn::UdpPoller>> {
        self.socket.clone().create_io_poller()
    }
    fn try_send(&self, transmit: &Transmit) -> io::Result<()> {
        self.socket.try_send(transmit)
    }
    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
    fn poll_recv(
        &self,
        cx: &mut Context,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let result = self.socket.poll_recv(cx, bufs, meta);
        if matches!(result,Poll::Ready(Ok(n)) if n>0) {
            self.responded.store(true, Ordering::Release);
        }
        result
    }
    fn max_receive_segments(&self) -> usize {
        self.socket.max_receive_segments()
    }
}

fn client_config(cert: &CertificateDer<'static>) -> Result<quinn::ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.add(cert.clone())?;
    let verifier =
        WebPkiServerVerifier::builder_with_provider(Arc::new(roots.clone()), provider()).build()?;
    verifier.verify_server_cert(cert, &[], &NAME.try_into()?, &[], UnixTime::now())?;
    let mut tls = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.enable_early_data = false;
    let mut config = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    config.transport_config(limits(false));
    Ok(config)
}

pub(crate) struct Session {
    pub endpoint: Endpoint,
    pub connection: Connection,
    pub stream: Stream,
}

impl Session {
    pub(crate) async fn close(mut self, clean: bool) -> bool {
        // CONNECTION_CLOSE alone is unreliable. Keep the stream alive for
        // loss recovery until the peer acknowledges all bytes and the FIN.
        // Never append a frame after an interrupted send.
        let finish = async {
            if clean {
                wire::send(&mut self.stream, &serde_json::json!({"v":1,"op":"close"}))
                    .await
                    .ok()?;
            }
            let tx = self.stream.writer_mut();
            tx.finish().ok()?;
            match tx.stopped().await {
                Ok(None) => Some(()),
                _ => None,
            }
        };
        let confirmed = matches!(timeout(Duration::from_secs(1), finish).await, Ok(Some(())));
        self.connection.close(0u8.into(), b"done");
        let _ = timeout(Duration::from_millis(100), self.endpoint.wait_idle()).await;
        confirmed
    }
}

pub(crate) async fn connect(
    peer: SocketAddr,
    local: std::net::IpAddr,
    instance: Uuid,
    offer: Offer,
) -> Result<Option<Session>> {
    crate::network::validate_address(peer)?;
    if offer.version != 1
        || offer.instance_id != instance
        || instance.is_nil()
        || offer.generation.is_nil()
        || offer.certificate.len() > 8192
    {
        return Err("invalid QUIC offer".into());
    }
    let cert = CertificateDer::from(STANDARD.decode(&offer.certificate)?);
    let config = client_config(&cert)?;
    let bind = SocketAddr::new(local, 0);
    let socket = crate::network::udp(bind, crate::network::interface(bind)?)?;
    let probe = Arc::new(Probe {
        socket: TokioRuntime.wrap_udp_socket(socket)?,
        responded: AtomicBool::new(false),
    });
    let endpoint = Endpoint::new_with_abstract_socket(
        Default::default(),
        None,
        probe.clone(),
        Arc::new(TokioRuntime),
    )?;
    let connecting = endpoint.connect_with(config, peer, NAME)?;
    let connection = match timeout(PROBE_TIMEOUT, connecting).await {
        Ok(result) => result?,
        Err(_) if !probe.responded.load(Ordering::Acquire) => {
            endpoint.close(0u8.into(), b"timeout");
            return Ok(None);
        }
        Err(_) => return Err("QUIC handshake incomplete".into()),
    };
    let chain = connection
        .peer_identity()
        .and_then(|c| c.downcast::<Vec<CertificateDer<'static>>>().ok())
        .ok_or("missing QUIC certificate")?;
    if chain.as_slice() != [cert] {
        return Err("QUIC certificate mismatch".into());
    }
    let (tx, rx) = timeout(Duration::from_secs(5), connection.open_bi()).await??;
    let mut stream = tokio::io::join(rx, tx);
    management::authenticate_quic(&mut stream, &connection, &offer, peer).await?;
    Ok(Some(Session {
        endpoint,
        connection,
        stream,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::management::Access;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    fn config(offer: &Offer) -> Result<quinn::ClientConfig> {
        client_config(&CertificateDer::from(STANDARD.decode(&offer.certificate)?))
    }

    #[test]
    fn reject_invalid_dates_and_redirects() {
        let instance = Uuid::new_v4();
        let now = time::OffsetDateTime::now_utc();
        for days in [-2, 1] {
            let (_, offer) = identity(instance, now + time::Duration::days(days)).unwrap();
            assert!(config(&offer).is_err());
        }
        let (_, offer) = identity(instance, now).unwrap();
        let mut value = json!(offer);
        value["address"] = json!("127.0.0.1:1");
        assert!(serde_json::from_value::<Offer>(value).is_err());
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Fault {
        LoseFirst,
        Delay,
        Blackhole,
    }

    #[tokio::test]
    async fn close_survives_lost_datagram() {
        close_with(Fault::LoseFirst).await;
    }

    #[tokio::test]
    async fn close_survives_delayed_datagram() {
        close_with(Fault::Delay).await;
    }

    #[tokio::test]
    async fn close_blackhole_reports_unconfirmed_and_retains_ownership() {
        close_with(Fault::Blackhole).await;
    }

    async fn close_with(fault: Fault) {
        use crate::{registry::Registry, serial};
        let local = "127.0.0.1:0".parse().unwrap();
        let server = Listener::new(local, None, Uuid::new_v4()).unwrap();
        let endpoint = Endpoint::client(local).unwrap();
        let relay = tokio::net::UdpSocket::bind(local).await.unwrap();
        let src = endpoint.local_addr().unwrap();
        let dst = server.endpoint.local_addr().unwrap();
        let closing = AtomicBool::new(false);
        let impaired = AtomicBool::new(false);
        let forward = async {
            let mut buf = [0; 65536];
            loop {
                let (n, from) = relay.recv_from(&mut buf).await.unwrap();
                if from == src && closing.load(Ordering::Relaxed) {
                    let first = !impaired.swap(true, Ordering::Relaxed);
                    match fault {
                        Fault::LoseFirst if first => continue,
                        Fault::Blackhole => continue,
                        Fault::Delay if first => {
                            tokio::time::sleep(Duration::from_millis(80)).await
                        }
                        _ => (),
                    }
                }
                let to = if from == src { dst } else { src };
                relay.send_to(&buf[..n], to).await.unwrap();
            }
        };
        let exchange = async {
            let attempt = endpoint
                .connect_with(
                    config(&server.offer).unwrap(),
                    relay.local_addr().unwrap(),
                    NAME,
                )
                .unwrap();
            let (client, host) = tokio::join!(attempt, async {
                server.endpoint.accept().await.unwrap().await
            });
            let connection = client.unwrap();
            let host = host.unwrap();
            let (tx, rx) = connection.open_bi().await.unwrap();
            let mut stream = tokio::io::join(rx, tx);
            wire::send(&mut stream, &json!({"v":1,"op":"serial"}))
                .await
                .unwrap();
            let (tx, rx) = host.accept_bi().await.unwrap();
            let mut peer = tokio::io::join(rx, tx);
            let request = wire::receive(&mut peer, 2).await.unwrap();
            let registry = Registry::new(Some(&["serial-00".into()]));
            let lease = registry.acquire("serial-00", "first", "serial").unwrap();
            let (_gap, watch) = tokio::sync::watch::channel(());
            let serve = async {
                serial::echo(&mut peer, &request, lease, watch)
                    .await
                    .unwrap();
                peer.writer_mut().finish().unwrap();
            };
            tokio::pin!(serve);
            let stop = async {
                assert_eq!(
                    wire::receive(&mut stream, 2).await.unwrap()["event"],
                    "ready"
                );
                assert_eq!(
                    wire::receive(&mut stream, 2).await.unwrap()["state"],
                    "connected"
                );
                wire::send(
                    &mut stream,
                    &json!({"v":1,"op":"write","data":"YQ==","id":1}),
                )
                .await
                .unwrap();
                assert_eq!(wire::receive(&mut stream, 2).await.unwrap()["event"], "ack");
                assert_eq!(wire::receive(&mut stream, 2).await.unwrap()["data"], "YQ==");
                // Let delayed ACKs drain before dropping the first client datagram at close.
                tokio::time::sleep(Duration::from_millis(120)).await;
                closing.store(true, Ordering::Relaxed);
                let session = Session {
                    endpoint,
                    connection,
                    stream,
                };
                let success = timeout(Duration::from_secs(2), session.close(true))
                    .await
                    .unwrap();
                assert_eq!(success, fault != Fault::Blackhole);
                assert!(impaired.load(Ordering::Relaxed));
            };
            if fault == Fault::Blackhole {
                tokio::select! {
                    () = &mut serve => panic!("unreachable peer released before idle timeout"),
                    () = stop => assert_eq!(registry.list()[0]["session_state"], "connected"),
                }
            } else {
                timeout(Duration::from_secs(2), async { tokio::join!(stop, serve) })
                    .await
                    .expect("lost or delayed close left the lease active");
                assert!(registry.acquire("serial-00", "next", "serial").is_ok());
            }
        };
        tokio::select! {
            result = timeout(Duration::from_secs(6), exchange) => result.unwrap(),
            () = forward => unreachable!(),
        }
    }

    #[tokio::test]
    async fn handshake_recovers_first_datagram_loss_in_either_direction() {
        let local = "127.0.0.1:0".parse().unwrap();
        for drop_reply in [false, true] {
            let server = Listener::new(local, None, Uuid::new_v4()).unwrap();
            let client = Endpoint::client(local).unwrap();
            let relay = tokio::net::UdpSocket::bind(local).await.unwrap();
            let src = client.local_addr().unwrap();
            let dst = server.endpoint.local_addr().unwrap();
            let mut drop_from = Some(if drop_reply { dst } else { src });
            let attempt = client
                .connect_with(
                    config(&server.offer).unwrap(),
                    relay.local_addr().unwrap(),
                    NAME,
                )
                .unwrap();
            let handshake = async {
                tokio::try_join!(attempt, async {
                    server.endpoint.accept().await.unwrap().await
                })
            };
            let mut buf = [0; 2048];
            let mut handshake = std::pin::pin!(timeout(PROBE_TIMEOUT, handshake));
            loop {
                tokio::select! {
                    result = &mut handshake => {
                        result.unwrap().unwrap();
                        assert!(drop_from.is_none());
                        break;
                    }
                    packet = relay.recv_from(&mut buf) => {
                        let (n, from) = packet.unwrap();
                        if drop_from == Some(from) {
                            drop_from = None;
                            continue;
                        }
                        let to = if from == src { dst } else { src };
                        relay.send_to(&buf[..n], to).await.unwrap();
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn silent_and_responding_paths_differ() {
        let server = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        let id = Uuid::new_v4();
        let (_, offer) = identity(id, time::OffsetDateTime::now_utc()).unwrap();
        assert!(
            connect(addr, addr.ip(), id, offer.clone())
                .await
                .unwrap()
                .is_none()
        );
        let sender = async {
            let mut data = [0; 2048];
            loop {
                let (_, peer) = server.recv_from(&mut data).await.unwrap();
                server.send_to(b"invalid", peer).await.unwrap();
            }
        };
        tokio::select! {
            result=connect(addr,addr.ip(),id,offer)=>assert!(result.is_err()),
            _=sender=>unreachable!(),
        }
    }

    #[tokio::test]
    async fn listener_rotation_and_bound_proofs() {
        let instance = Uuid::new_v4();
        let local: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let mut listener = Listener::new(local, None, instance).unwrap();
        let addr = listener.endpoint.local_addr().unwrap();
        let client = Endpoint::client(local).unwrap();
        let old = listener.offer.clone();
        listener.rotate(listener.renew).unwrap();
        assert_ne!(old.generation, listener.offer.generation);
        let (_, current) = identity(instance, time::OffsetDateTime::now_utc()).unwrap();
        // Rotate back to the test clock before checking the stale pin.
        listener.rotate(time::OffsetDateTime::now_utc()).unwrap();
        for pin in [old, current] {
            let attempt = client
                .connect_with(config(&pin).unwrap(), addr, NAME)
                .unwrap();
            let (result, _) = tokio::join!(attempt, async {
                listener.endpoint.accept().await.unwrap().await
            });
            assert!(result.is_err());
        }
        let pair = || async {
            let attempt = client
                .connect_with(config(&listener.offer).unwrap(), addr, NAME)
                .unwrap();
            let attempt = match attempt.into_0rtt() {
                Err(c) => c,
                Ok(_) => panic!("early data enabled"),
            };
            let (a, b) = tokio::join!(attempt, async {
                listener.endpoint.accept().await.unwrap().await
            });
            (a.unwrap(), Arc::new(b.unwrap()))
        };
        let (a, b) = pair().await;
        let (_other, second) = pair().await;
        let client_id = Uuid::new_v4();
        let challenge = Uuid::new_v4();
        let message = |c: &Connection| {
            listener
                .offer
                .message(c, addr, client_id, challenge)
                .unwrap()
        };
        let key = SigningKey::from_bytes(&[17; 32]);
        let sig = key.sign(message(&a).as_bytes()).to_bytes();
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        for ip in ["127.0.0.2", "127.0.0.1"] {
            let clients = json!([{"id":client_id,"ip":ip,"name":"test","public":key.verifying_key().to_bytes()}]);
            crate::state::write_private(&dir, "clients.json", clients.to_string().as_bytes())
                .unwrap();
            let access = Access::load(&dir, "test").unwrap();
            assert!(
                access
                    .approve_quic(client_id, &second, &message(&second), &sig)
                    .is_err()
            );
            assert_eq!(
                access
                    .approve_quic(client_id, &b, &message(&b), &sig)
                    .is_ok(),
                ip == "127.0.0.1"
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
        assert!(a.max_datagram_size().is_none());
        let (mut tx, _rx) = a.open_bi().await.unwrap();
        tx.write_all(b"hello").await.unwrap();
        let (mut reply, mut input) = b.accept_bi().await.unwrap();
        b.set_max_concurrent_bi_streams(0u8.into());
        tx.finish().unwrap();
        assert_eq!(input.read_to_end(16).await.unwrap(), b"hello");
        reply.finish().unwrap();
        assert!(
            timeout(Duration::from_millis(60), a.open_bi())
                .await
                .is_err()
        );
        assert!(
            timeout(Duration::from_millis(60), a.open_uni())
                .await
                .is_err()
        );
    }
}

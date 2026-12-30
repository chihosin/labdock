// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{Result, wire};
use base64::{Engine, engine::general_purpose::STANDARD};
use quinn::{Connection, Endpoint, TransportConfig, crypto::rustls::QuicServerConfig};
use rustls::pki_types::PrivatePkcs8KeyDer;
use serde::{Deserialize, Serialize};
use std::{io, net::SocketAddr, sync::Arc, time::Duration};
use uuid::Uuid;

mod client;
pub(crate) use client::{Session, connect};
const NAME: &str = "serial.labdock.invalid";
const ALPN: &[u8] = b"labdock-serial-v1";
pub(crate) type Stream = tokio::io::Join<quinn::RecvStream, quinn::SendStream>;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Offer {
    version: u8,
    pub instance_id: Uuid,
    pub generation: Uuid,
    certificate: String,
}

#[expect(
    deprecated,
    reason = "Quinn's rustls-ring backend uses this provider on static musl builds"
)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn limits(server: bool) -> Arc<TransportConfig> {
    let mut config = TransportConfig::default();
    config
        .initial_rtt(Duration::from_millis(40))
        .max_concurrent_bidi_streams(u8::from(server).into())
        .max_concurrent_uni_streams(0u8.into())
        .datagram_receive_buffer_size(None)
        .datagram_send_buffer_size(0)
        .stream_receive_window((wire::MAX as u32).into())
        .receive_window((wire::MAX as u32).into())
        .send_window(wire::MAX as u64)
        .max_idle_timeout(Some(Duration::from_secs(45).try_into().unwrap()));
    Arc::new(config)
}

impl Offer {
    fn proof(&self, address: SocketAddr, id: Uuid, nonce: Uuid, binding: &[u8; 32]) -> String {
        format!(
            "labdock/v1/serial-quic/{address}/{}/{}/{id}/{nonce}/{}",
            self.instance_id,
            self.generation,
            STANDARD.encode(binding)
        )
    }

    pub fn message(
        &self,
        connection: &Connection,
        address: SocketAddr,
        id: Uuid,
        nonce: Uuid,
    ) -> io::Result<String> {
        let mut binding = [0; 32];
        connection
            .export_keying_material(&mut binding, b"EXPORTER-Channel-Binding", &[])
            .map_err(|_| wire::invalid())?;
        Ok(self.proof(address, id, nonce, &binding))
    }
}

pub(crate) struct Listener {
    pub endpoint: Endpoint,
    pub offer: Offer,
    renew: time::OffsetDateTime,
}

fn identity(instance_id: Uuid, now: time::OffsetDateTime) -> Result<(quinn::ServerConfig, Offer)> {
    let mut params = rcgen::CertificateParams::new(vec![NAME.to_string()])?;
    params.not_before = now - time::Duration::minutes(5);
    params.not_after = now + time::Duration::days(1);
    let key = rcgen::KeyPair::generate()?;
    let cert = params.self_signed(&key)?;
    let offer = Offer {
        version: 1,
        instance_id,
        generation: Uuid::new_v4(),
        certificate: STANDARD.encode(cert.der()),
    };
    let mut tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.max_early_data_size = 0;
    tls.send_tls13_tickets = 0;
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
    config
        .migration(false)
        .max_incoming(8)
        .incoming_buffer_size(16384)
        .incoming_buffer_size_total(131072)
        .transport_config(limits(true));
    Ok((config, offer))
}

impl Listener {
    pub fn new(address: SocketAddr, tunnel: Option<u32>, instance: Uuid) -> Result<Self> {
        let socket = crate::network::udp(address, tunnel)?;
        let now = time::OffsetDateTime::now_utc();
        let (config, offer) = identity(instance, now)?;
        let endpoint = Endpoint::new(
            Default::default(),
            Some(config),
            socket,
            Arc::new(quinn::TokioRuntime),
        )?;
        Ok(Self {
            endpoint,
            offer,
            renew: now + time::Duration::hours(23),
        })
    }

    pub fn rotate(&mut self, now: time::OffsetDateTime) -> Result<()> {
        if now >= self.renew
            || now < self.renew - time::Duration::hours(23) - time::Duration::minutes(5)
        {
            let (config, offer) = identity(self.offer.instance_id, now)?;
            self.endpoint.set_server_config(Some(config));
            self.offer = offer;
            self.renew = now + time::Duration::hours(23);
        }
        Ok(())
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.endpoint.close(0u8.into(), b"offline");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inventory_frame_limit_includes_the_offer() {
        let instance = Uuid::new_v4();
        let (_, offer) = identity(instance, time::OffsetDateTime::now_utc()).unwrap();
        let mut inventory = serde_json::json!({
            "v":1,"event":"inventory","instance_id":instance,
            "serial_quic_v1":offer,"interfaces":[{"id":"serial-00","alias":""}]
        });
        let padding = wire::MAX + 4 - wire::encode(&inventory).unwrap().len();
        inventory["interfaces"][0]["alias"] = serde_json::json!("a".repeat(padding));
        assert_eq!(wire::encode(&inventory).unwrap().len(), wire::MAX + 4);
        inventory["interfaces"][0]["alias"] = serde_json::json!("a".repeat(padding + 1));
        assert!(wire::encode(&inventory).is_err());
    }

    #[test]
    fn canonical_proof() {
        let v: serde_json::Value =
            serde_json::from_str(include_str!("../tests/vectors/v1/serial-quic.json")).unwrap();
        let uuid = |name: &str| Uuid::parse_str(v[name].as_str().unwrap()).unwrap();
        let offer = Offer {
            version: 1,
            instance_id: uuid("instance_id"),
            generation: uuid("generation"),
            certificate: String::new(),
        };
        let bytes = STANDARD
            .decode(v["exporter"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(
            offer.proof(
                v["endpoint"].as_str().unwrap().parse().unwrap(),
                uuid("id"),
                uuid("challenge"),
                &bytes
            ),
            v["proof"]
        );
    }
}

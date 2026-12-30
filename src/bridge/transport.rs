use super::*;
use crate::{management, network};
use serde_json::Value;
use std::net::SocketAddr;

#[derive(Clone, Copy, Default, ValueEnum, PartialEq)]
pub(super) enum Policy {
    #[default]
    Auto,
    Tcp,
    Quic,
}

impl Policy {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Quic => "quic",
            Self::Auto => "auto",
        }
    }
}

pub(super) trait Channel: AsyncRead + AsyncWrite + Unpin {}
impl<T: AsyncRead + AsyncWrite + Unpin> Channel for T {}

pub(super) struct Discovery {
    pub inventory: Value,
    pub elapsed_us: u64,
    peer: SocketAddr,
    #[cfg(feature = "quic")]
    local: std::net::IpAddr,
    paired: bool,
    policy: Policy,
}

pub(super) enum Selected {
    Tcp(TcpStream, Option<&'static str>),
    #[cfg(feature = "quic")]
    Quic(Box<crate::quic::Session>, bool),
}

impl Discovery {
    pub async fn list(address: &str, policy: Policy) -> Result<Self> {
        let start = std::time::Instant::now();
        let mut discovery = network::dial(address).await?;
        let paired = crate::management::authenticate(&mut discovery).await?;
        let peer = discovery.peer_addr()?;
        #[cfg(feature = "quic")]
        let local = discovery.local_addr()?.ip();
        let negotiate = paired && policy != Policy::Tcp && cfg!(feature = "quic");
        let mut query = json!({"op":"list","v":1});
        if negotiate {
            query["serial_quic_v1"] = json!(true);
        }
        wire::send(&mut discovery, &query).await?;
        let inventory = wire::receive(&mut discovery, 30).await?;
        drop(discovery);
        if inventory["event"] == "error" {
            return Err(inventory.to_string().into());
        }

        if inventory["event"] != "inventory" || !inventory["fixture_only"].is_boolean() {
            return Err("invalid inventory".into());
        }
        Ok(Self {
            inventory,
            elapsed_us: start.elapsed().as_micros() as u64,
            peer,
            #[cfg(feature = "quic")]
            local,
            paired,
            policy,
        })
    }

    pub async fn select(self) -> Result<Selected> {
        let start = std::time::Instant::now();
        let fallback = match self.policy {
            Policy::Tcp => None,
            #[cfg(feature = "quic")]
            _ if self.inventory.get("serial_quic_v1").is_some() => {
                if !self.paired {
                    return Err("unexpected QUIC offer".into());
                }
                let instance = serde_json::from_value(self.inventory["instance_id"].clone())?;
                let offer = serde_json::from_value(self.inventory["serial_quic_v1"].clone())?;
                match crate::quic::connect(self.peer, self.local, instance, offer).await? {
                    Some(session) => {
                        return Ok(Selected::Quic(
                            Box::new(session),
                            self.inventory["fixture_only"] == true,
                        ));
                    }
                    None if self.policy == Policy::Quic => return Err("QUIC probe timeout".into()),
                    None => Some("udp_silent"),
                }
            }
            Policy::Quic => return Err("QUIC not offered".into()),
            Policy::Auto if !cfg!(feature = "quic") => Some("unavailable"),
            Policy::Auto => Some("no_offer"),
        };
        let remaining = Duration::from_secs(10).saturating_sub(start.elapsed());
        let mut tcp = timeout(remaining, network::dial(&self.peer.to_string())).await??;
        if !management::authenticate(&mut tcp).await? && self.paired {
            return Err("pairing changed".into());
        }
        Ok(Selected::Tcp(tcp, fallback))
    }
}

impl Selected {
    pub fn capture(
        &self,
        msg: &mut Value,
        side: &'static str,
    ) -> (trace::Capture, Option<&'static str>) {
        match self {
            Self::Tcp(tcp, reason) => (trace::Capture::new(tcp, msg, side), *reason),
            #[cfg(feature = "quic")]
            Self::Quic(session, fixture) => {
                if *fixture {
                    msg["expected_identity"] = msg["interface"].clone();
                }
                (trace::Capture::quic(&session.connection, msg, side), None)
            }
        }
    }

    pub fn stream(&mut self) -> &mut dyn Channel {
        match self {
            Self::Tcp(tcp, _) => tcp,
            #[cfg(feature = "quic")]
            Self::Quic(session, _) => &mut session.stream,
        }
    }

    pub async fn close(self, clean: bool) -> Result<()> {
        #[cfg(feature = "quic")]
        if let Self::Quic(session, _) = self {
            let confirmed = session.close(clean).await;
            let stage = if confirmed {
                trace::Stage::CloseAcknowledged
            } else {
                trace::Stage::CloseUnconfirmed
            };
            trace::mark(Tx, stage, 0, None);
            if !confirmed {
                return Err("close_unconfirmed: check serial ownership before reopening".into());
            }
        }
        #[cfg(not(feature = "quic"))]
        let _ = clean;
        Ok(())
    }
}

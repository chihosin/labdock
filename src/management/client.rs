use super::{proof, read, valid_name};
use crate::{Result, state::write_private, wire};
use ed25519_dalek::{Signer, SigningKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs, io,
    net::{IpAddr, SocketAddr},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::PathBuf,
};
use tokio::net::TcpStream;
use uuid::Uuid;

#[derive(Serialize, Deserialize, PartialEq)]
struct Host {
    endpoint: SocketAddr,
    id: Uuid,
    secret: [u8; 32],
    #[serde(default)]
    server_name: Option<String>,
    #[serde(default)]
    client_name: Option<String>,
}
#[derive(Default, Serialize, Deserialize)]
struct Hosts {
    default: Option<String>,
    hosts: BTreeMap<String, Host>,
}
fn load() -> io::Result<Hosts> {
    match crate::state::root() {
        Some(dir) => read(&dir.join("hosts.json")),
        None => Ok(Hosts::default()),
    }
}
fn locked_state() -> Result<(PathBuf, fs::File, Hosts)> {
    let dir = crate::state::root().ok_or("set XDG_STATE_HOME or HOME")?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let m = dir.symlink_metadata()?;
    if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o022 != 0 {
        return Err("unsafe pairing directory".into());
    }
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(0o600)
        .open(dir.join("hosts.lock"))?;
    lock.try_lock()?;
    Ok((dir, lock, load()?))
}
fn update(change: impl FnOnce(&mut Hosts) -> Result<()>) -> Result<()> {
    let (dir, _lock, mut state) = locked_state()?;
    change(&mut state)?;
    let bytes = serde_json::to_vec(&state)?;
    if bytes.len() > 131072 {
        return Err("too many hosts".into());
    }
    write_private(&dir, "hosts.json", &bytes)
}
pub fn endpoint(profile: Option<&str>) -> Result<Option<String>> {
    let s = load()?;
    let Some(name) = profile.or(s.default.as_deref()) else {
        return Ok(None);
    };
    Ok(Some(
        s.hosts
            .get(name)
            .ok_or("unknown paired host")?
            .endpoint
            .to_string(),
    ))
}
pub fn select(name: String) -> Result<()> {
    update(|s| {
        if !s.hosts.contains_key(&name) {
            return Err("unknown paired host".into());
        }
        s.default = Some(name);
        Ok(())
    })
}
pub fn forget(name: String) -> Result<()> {
    update(|s| {
        s.hosts.remove(&name).ok_or("unknown paired host")?;
        if s.default.as_ref() == Some(&name) {
            s.default = None;
        }
        Ok(())
    })?;
    println!(
        "Removed local credential. Use clients revoke from another paired computer to remove server access."
    );
    Ok(())
}
pub fn hosts() -> Result<()> {
    let s = load()?;
    let rows:Vec<_>=s.hosts.iter().map(|(name,h)|json!({"name":name,"endpoint":h.endpoint,"id":h.id,"server_name":h.server_name,"client_name":h.client_name,"default":s.default.as_ref()==Some(name)})).collect();
    println!("{}", serde_json::to_string_pretty(&rows)?);
    Ok(())
}
fn checked(reply: Value) -> io::Result<Value> {
    if reply["event"] == "error" {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            reply["code"].as_str().unwrap_or("access denied").to_owned(),
        ));
    }
    Ok(reply)
}
async fn prove(stream: &mut TcpStream, key: &SigningKey, hello: Value) -> io::Result<Value> {
    wire::send(stream, &hello).await?;
    let challenge = wire::receive(stream, 5).await?;
    if challenge["event"] == "error" {
        return Ok(challenge);
    }
    let nonce =
        serde_json::from_value(challenge["challenge"].clone()).map_err(|_| wire::invalid())?;
    let message = proof(hello["op"].as_str().unwrap(), stream.peer_addr()?, nonce);
    let signature = key.sign(message.as_bytes());
    wire::send(
        stream,
        &json!({"v":1,"signature":signature.to_bytes().as_slice()}),
    )
    .await?;
    wire::receive(stream, 5).await
}
async fn verify_host(stream: &mut TcpStream, host: &Host) -> io::Result<Option<Value>> {
    let reply = prove(
        stream,
        &SigningKey::from_bytes(&host.secret),
        json!({"v":1,"op":"auth","id":host.id}),
    )
    .await?;
    if reply["event"] == "error" && reply["code"] == "unpaired" {
        return Ok(None);
    }
    let reply = checked(reply)?;
    if reply["event"] != "authenticated" {
        return Err(wire::invalid());
    }
    Ok(Some(reply))
}

#[cfg(feature = "quic")]
pub(crate) async fn authenticate_quic(
    stream: &mut crate::quic::Stream,
    connection: &quinn::Connection,
    offer: &crate::quic::Offer,
    peer: SocketAddr,
) -> io::Result<()> {
    let hosts = load()?;
    let host = hosts
        .hosts
        .values()
        .find(|h| h.endpoint == peer)
        .ok_or_else(wire::invalid)?;
    wire::send(stream,&json!({"v":1,"op":"auth","id":host.id,"instance_id":offer.instance_id,"generation":offer.generation})).await?;
    let challenge = checked(wire::receive(stream, 5).await?)?;
    let nonce =
        serde_json::from_value(challenge["challenge"].clone()).map_err(|_| wire::invalid())?;
    let message = offer.message(connection, peer, host.id, nonce)?;
    let signature = SigningKey::from_bytes(&host.secret).sign(message.as_bytes());
    wire::send(
        stream,
        &json!({"v":1,"signature":signature.to_bytes().as_slice()}),
    )
    .await?;
    if checked(wire::receive(stream, 5).await?)?["event"] != "authenticated" {
        return Err(wire::invalid());
    }
    Ok(())
}

pub async fn authenticate(stream: &mut TcpStream) -> io::Result<bool> {
    let addr = stream.peer_addr()?;
    let hosts = load()?;
    let Some(host) = hosts.hosts.values().find(|h| h.endpoint == addr) else {
        return Ok(false);
    };
    if verify_host(stream, host).await?.is_none() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "unpaired"));
    }
    Ok(true)
}

#[derive(clap::Args)]
pub struct Pair {
    /// Numeric Tailscale or loopback address, default port 48200.
    host: String,
    /// Local profile name (default: existing profile or server hostname).
    #[arg(long, visible_alias = "profile")]
    name: Option<String>,
    /// Name shown on the server (default: this computer’s hostname).
    #[arg(long, visible_alias = "device")]
    client_name: Option<String>,
}
impl Pair {
    pub async fn run(self, structured: bool) -> Result<()> {
        let endpoint = self.host.parse::<SocketAddr>().or_else(|_| {
            self.host
                .parse::<IpAddr>()
                .map(|ip| SocketAddr::new(ip, 48200))
        })?;
        crate::network::validate_address(endpoint)?;
        if self
            .name
            .as_deref()
            .is_some_and(|n| !super::valid_profile(n))
            || self.client_name.as_deref().is_some_and(|n| !valid_name(n))
        {
            return Err("invalid client or profile name".into());
        }
        let (_, _, hosts) = locked_state()?;
        let existing = |s: &Hosts| {
            s.hosts
                .iter()
                .find(|(_, h)| h.endpoint == endpoint)
                .map(|(n, _)| n.clone())
        };
        let old_name = existing(&hosts);
        let previous = old_name.as_ref().and_then(|n| hosts.hosts.get(n));
        let check = |s: &Hosts, name: &str| -> Result<()> {
            if s.hosts.get(name).is_some_and(|h| h.endpoint != endpoint) {
                return Err("profile name belongs to another host; use --name to choose a different profile".into());
            }
            if existing(s) != old_name || old_name.as_ref().and_then(|n| s.hosts.get(n)) != previous
            {
                return Err("profile changed while pairing; see labdock hosts".into());
            }
            Ok(())
        };
        let save = |name: &str, host: Host| -> Result<()> {
            if old_name.as_deref() == Some(name) && previous == Some(&host) {
                return Ok(());
            }
            update(|s| {
                check(s, name)?;
                if let Some(old) = &old_name {
                    s.hosts.remove(old);
                }
                if s.default.is_none() || s.default == old_name {
                    s.default = Some(name.into());
                }
                s.hosts.insert(name.into(), host);
                Ok(())
            })
        };
        let profile = self.name.or_else(|| old_name.clone());
        if let Some(name) = &profile {
            check(&hosts, name)?;
        }
        let address = endpoint.to_string();
        if let Some(host) = previous {
            let mut stream = crate::network::dial(&address).await?;
            if let Some(reply) = verify_host(&mut stream, host).await? {
                let name = profile.as_deref().ok_or("missing profile")?;
                let server_name = reply["server_name"]
                    .as_str()
                    .filter(|n| super::valid_profile(n))
                    .map(String::from);
                let mut client_name = reply["client_name"]
                    .as_str()
                    .filter(|n| valid_name(n))
                    .map(String::from);
                if let Some(requested) = &self.client_name
                    && client_name.as_ref() != Some(requested)
                {
                    let manager = Clients {
                        socket: None,
                        action: None,
                    };
                    let list = manager.call(Some(&address), "clients", json!({})).await?;
                    manager
                        .call(
                            Some(&address),
                            "client",
                            json!({"action":"rename","id":host.id,"name":requested,
                        "instance":list["instance"],"revision":list["revision"]}),
                        )
                        .await?;
                    client_name = Some(requested.clone());
                }
                save(
                    name,
                    Host {
                        endpoint,
                        id: host.id,
                        secret: host.secret,
                        server_name: server_name.clone(),
                        client_name: client_name.clone(),
                    },
                )?;
                if structured {
                    println!(
                        "{}",
                        json!({"v":1,"event":"paired","id":host.id,"profile":name,"server_name":server_name,"client_name":client_name})
                    );
                } else {
                    println!("Already paired with {name}");
                }
                return Ok(());
            }
        }
        let device = self
            .client_name
            .or_else(|| previous.and_then(|h| h.client_name.clone()))
            .unwrap_or_else(super::hostname);
        let mut secret = [0; 32];
        getrandom::fill(&mut secret).map_err(|_| "random key generation failed")?;
        let key = SigningKey::from_bytes(&secret);
        let mut stream = crate::network::dial(&endpoint.to_string()).await?;
        let mut pending = checked(
            prove(
                &mut stream,
                &key,
                json!({"v":1,"op":"pair","name":device,"public":key.verifying_key().to_bytes()}),
            )
            .await?,
        )?;
        if pending["event"] != "pairing" {
            return Err("invalid pairing response".into());
        }
        let server_name = pending["server_name"]
            .as_str()
            .filter(|s| super::valid_profile(s))
            .map(String::from);
        let name = profile.or_else(|| server_name.clone()).unwrap_or(address);
        check(&hosts, &name)?;
        let id: Uuid = serde_json::from_value(pending["id"].clone())?;
        let code = pending["code"]
            .as_str()
            .filter(|c| c.len() == 7 && c.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
            .ok_or("invalid code")?;
        if structured {
            pending["profile"] = json!(name);
            pending["client_name"] = json!(device);
            println!("{pending}")
        } else {
            println!(
                "Pairing {device} with {name} ({endpoint})\nCode {code}   Request {id}\nWaiting for approval (120s)…"
            )
        }
        use std::io::Write;
        io::stdout().flush()?;
        let ready = checked(wire::receive(&mut stream, 125).await?)?;
        if ready["event"] != "paired" || ready["id"] != pending["id"] {
            return Err("invalid approval".into());
        }
        save(
            &name,
            Host {
                endpoint,
                id,
                secret,
                server_name: server_name.clone(),
                client_name: Some(device.clone()),
            },
        )?;
        if structured {
            println!(
                "{}",
                json!({"v":1,"event":"paired","id":id,"profile":name,"server_name":server_name,"client_name":device})
            )
        } else {
            println!("Paired {name}")
        }
        Ok(())
    }
}

#[derive(clap::Args)]
pub struct Clients {
    /// Administer the host locally through its private Unix socket.
    #[arg(long)]
    socket: Option<PathBuf>,
    #[command(subcommand)]
    action: Option<Change>,
}
#[derive(clap::Subcommand)]
enum Change {
    Approve {
        id: Uuid,
        #[arg(long)]
        code: String,
    },
    Reject {
        id: Uuid,
    },
    Revoke {
        id: Uuid,
    },
}
impl Clients {
    async fn call(&self, addr: Option<&str>, method: &str, input: Value) -> Result<Value> {
        let reply = if let Some(path) = &self.socket {
            crate::service::admin::Adapter::clients(path.clone(), method, input)?
        } else {
            let addr = addr.ok_or("specify --endpoint, a paired host, or clients --socket")?;
            let instance = input["instance"].clone();
            crate::network::request(addr,json!({"v":1,"op":"dashboard","body":{"method":method,"input":input,"instance_id":instance}})).await?
        };
        if reply["ok"] != true {
            return Err(reply["error"].to_string().into());
        }
        Ok(reply)
    }
    pub async fn run(&self, addr: Option<&str>) -> Result<()> {
        let mut list = self.call(addr, "clients", json!({})).await?;
        if let Some(change) = &self.action {
            let mut input = match change {
                Change::Approve { id, code } => {
                    json!({"action":"approve","id":id,"code":code})
                }
                Change::Reject { id } => json!({"action":"reject","id":id}),
                Change::Revoke { id } => json!({"action":"revoke","id":id}),
            };
            input["revision"] = list["revision"].take();
            input["instance"] = list["instance"].take();
            list = self.call(addr, "client", input).await?;
        }
        println!("{}", serde_json::to_string_pretty(&list)?);
        Ok(())
    }
}

//! Per-client credentials. Transport privacy and server identity come from
//! the selected Tailscale node (or the trusted local loopback).
mod client;
use crate::{Result, state::write_private, wire};
#[cfg(feature = "quic")]
pub(crate) use client::authenticate_quic;
pub use client::{Clients, Pair, authenticate, endpoint, forget, hosts, select};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    io::{self, Read},
    net::IpAddr,
    os::fd::{AsFd, AsRawFd, OwnedFd},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::{net::TcpStream, sync::oneshot};
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(120);
const FILE: &str = "clients.json";
pub(crate) fn read<T: serde::de::DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        result => result?,
    };
    let m = file.metadata()?;
    if !m.is_file()
        || m.mode() & 0o077 != 0
        || m.uid() != unsafe { libc::geteuid() }
        || m.len() > 131072
    {
        return Err(io::Error::other("invalid private pairing file"));
    }
    Ok(serde_json::from_reader(file.take(131073))?)
}
#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct Client {
    id: Uuid,
    name: String,
    ip: IpAddr,
    public: [u8; 32],
}
struct Pending {
    client: Client,
    code: String,
    expires: Instant,
    reply: oneshot::Sender<bool>,
}
#[derive(Default)]
struct Book {
    enrolled: bool,
    clients: Vec<Client>,
    pending: Vec<Pending>,
    #[cfg(feature = "quic")]
    quic: Vec<(Uuid, Weak<quinn::Connection>)>,
    connections: Vec<(Uuid, Weak<OwnedFd>)>,
}
impl Book {
    fn prune(&mut self) {
        let now = Instant::now();
        self.pending
            .retain(|p| p.expires > now && !p.reply.is_closed());
        #[cfg(feature = "quic")]
        self.quic.retain(|(_, c)| c.strong_count() > 0);
        self.connections.retain(|(_, fd)| fd.strong_count() > 0);
    }
    fn disconnect(&self, id: Uuid) {
        #[cfg(feature = "quic")]
        for (who, weak) in &self.quic {
            if *who == id
                && let Some(c) = weak.upgrade()
            {
                c.close(1u8.into(), b"revoked");
            }
        }
        for (who, weak) in &self.connections {
            if *who == id
                && let Some(fd) = weak.upgrade()
            {
                // Follow the normal socket-loss path, including job reconciliation.
                unsafe {
                    libc::shutdown(fd.as_raw_fd(), libc::SHUT_RDWR);
                }
            }
        }
    }
}
#[derive(Clone)]
pub struct Access {
    server_name: String,
    book: Arc<Mutex<Book>>,
    dir: PathBuf,
}
pub struct Auth {
    pub id: Uuid,
    _socket: Arc<OwnedFd>,
}
fn proof(purpose: &str, addr: std::net::SocketAddr, nonce: Uuid) -> String {
    format!("labdock/v1/{purpose}/{addr}/{nonce}")
}
fn valid_name(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 64 && !s.chars().any(char::is_control)
}
pub(crate) fn hostname() -> String {
    let mut buf = [0u8; 256];
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0
        && let Some(name) = buf
            .split(|c| *c == 0)
            .next()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
        && valid_profile(name)
    {
        return name.into();
    }
    std::env::consts::OS.into()
}

pub(crate) fn valid_profile(name: &str) -> bool {
    valid_name(name) && !name.contains('/') && !matches!(name, "." | "..") && !name.starts_with('-')
}

impl Access {
    pub fn load(dir: &Path, server_name: &str) -> Result<Self> {
        let clients: Vec<Client> = read(&dir.join(FILE))?;
        if clients.len() > 128
            || clients.iter().enumerate().any(|(i, c)| {
                !valid_name(&c.name)
                    || VerifyingKey::from_bytes(&c.public).is_err()
                    || clients[..i]
                        .iter()
                        .any(|prior| prior.id == c.id || prior.public == c.public)
            })
        {
            return Err("invalid client registry".into());
        }
        Ok(Self {
            server_name: server_name.into(),
            book: Arc::new(Mutex::new(Book {
                clients,
                enrolled: dir.join(FILE).try_exists()?,
                ..Book::default()
            })),
            dir: dir.into(),
        })
    }
    pub fn enrolled(&self) -> bool {
        self.book.lock().unwrap().enrolled
    }
    pub fn client_name(&self, id: Uuid) -> Option<String> {
        self.book
            .lock()
            .unwrap()
            .clients
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.name.clone())
    }
    pub fn authorized(&self, id: Uuid) -> bool {
        self.book.lock().unwrap().clients.iter().any(|c| c.id == id)
    }
    pub fn view(&self) -> Value {
        let mut book = self.book.lock().unwrap();
        book.prune();
        let mut rows = Vec::new();
        for p in &book.pending {
            rows.push(json!({"id":p.client.id,"name":p.client.name,"ip":p.client.ip,"code":p.code,"seconds":p.expires.saturating_duration_since(Instant::now()).as_secs()+1}));
        }
        for c in &book.clients {
            rows.push(json!({"id":c.id,"name":c.name,"ip":c.ip}));
        }
        Value::Array(rows)
    }
    pub fn change(&self, input: &Value) -> std::result::Result<(), &'static str> {
        let id: Uuid = serde_json::from_value(input["id"].clone()).map_err(|_| "invalid")?;
        let mut b = self.book.lock().unwrap();
        b.prune();
        let mut next = b.clients.clone();
        let mut approved = None;
        let existing = next.iter().position(|c| c.id == id);
        match input["action"].as_str() {
            Some("approve" | "reject") => {
                let i = b
                    .pending
                    .iter()
                    .position(|p| p.client.id == id)
                    .ok_or("expired")?;
                if input["action"] == "reject" {
                    let _ = b.pending.remove(i).reply.send(false);
                    return Ok(());
                }
                if input["code"] != b.pending[i].code {
                    return Err("wrong_code");
                }
                if next.len() >= 128 {
                    return Err("limit");
                }
                approved = Some(i);
                next.push(b.pending[i].client.clone());
            }
            Some("rename") => {
                let name = input["name"]
                    .as_str()
                    .filter(|s| valid_name(s))
                    .ok_or("invalid")?;
                next[existing.ok_or("not_found")?].name = name.into();
            }
            Some("revoke") => {
                next.remove(existing.ok_or("not_found")?);
            }
            _ => return Err("invalid"),
        }
        if read::<Vec<Client>>(&self.dir.join(FILE)).map_err(|_| "storage")? != b.clients {
            return Err("conflict");
        }
        write_private(
            &self.dir,
            FILE,
            &serde_json::to_vec(&next).map_err(|_| "storage")?,
        )
        .map_err(|_| "storage")?;
        b.clients = next;
        b.enrolled = true;
        if let Some(i) = approved {
            let _ = b.pending.remove(i).reply.send(true);
        } else if input["action"] == "revoke" {
            b.disconnect(id)
        }
        Ok(())
    }

    #[cfg(feature = "quic")]
    pub(crate) fn approve_quic(
        &self,
        id: Uuid,
        connection: &Arc<quinn::Connection>,
        message: &str,
        signature: &[u8],
    ) -> io::Result<()> {
        let mut book = self.book.lock().unwrap();
        book.prune();
        let client = book
            .clients
            .iter()
            .find(|c| c.id == id && c.ip == connection.remote_address().ip())
            .ok_or_else(wire::invalid)?;
        VerifyingKey::from_bytes(&client.public)
            .and_then(|key| {
                key.verify_strict(message.as_bytes(), &Signature::from_slice(signature)?)
            })
            .map_err(|_| wire::invalid())?;
        book.quic.push((id, Arc::downgrade(connection)));
        Ok(())
    }

    pub async fn handshake(
        &self,
        stream: &mut TcpStream,
        hello: &Value,
    ) -> io::Result<Option<Auth>> {
        let ip = stream.peer_addr()?.ip();
        let pairing = hello["op"] == "pair";
        let (public, id) = if pairing {
            (
                serde_json::from_value(hello["public"].clone()).map_err(|_| wire::invalid())?,
                Uuid::new_v4(),
            )
        } else {
            let id = serde_json::from_value(hello["id"].clone()).map_err(|_| wire::invalid())?;
            let key = self
                .book
                .lock()
                .unwrap()
                .clients
                .iter()
                .find(|c| c.id == id && c.ip == ip)
                .map(|c| c.public);
            let Some(key) = key else {
                return denied(stream, "unpaired").await;
            };
            (key, id)
        };
        let nonce = Uuid::new_v4();
        wire::send(stream, &json!({"v":1,"challenge":nonce})).await?;
        let reply = wire::receive(stream, 5).await?;
        let sig: Vec<u8> =
            serde_json::from_value(reply["signature"].clone()).map_err(|_| wire::invalid())?;
        let message = proof(
            if pairing { "pair" } else { "auth" },
            stream.local_addr()?,
            nonce,
        );
        let valid = VerifyingKey::from_bytes(&public)
            .and_then(|vk| vk.verify_strict(message.as_bytes(), &Signature::from_slice(&sig)?))
            .is_ok();
        if !valid {
            return denied(stream, "unauthorized").await;
        }
        if pairing {
            let name = hello["name"]
                .as_str()
                .filter(|s| valid_name(s))
                .ok_or_else(wire::invalid)?;
            let client = Client {
                id,
                name: name.into(),
                ip,
                public,
            };
            let Some((code, rx)) = self.enqueue(client) else {
                return denied(stream, "pairing_busy").await;
            };
            wire::send(
                stream,
                &json!({"v":1,"event":"pairing","server_name":self.server_name,"id":id,"code":code,"seconds":TTL.as_secs()}),
            )
            .await?;
            tokio::select! {
                result=tokio::time::timeout(TTL,rx)=>{
                    match result{
                        Ok(Ok(true))=>wire::send(stream,&json!({"v":1,"event":"paired","id":id})).await?,
                        Ok(Ok(false))=>return denied(stream,"rejected").await,
                        _=>return denied(stream,"expired").await
                    }
                }
                _=tokio::io::AsyncReadExt::read_u8(stream)=>{}
            }
            return Ok(None);
        }
        let socket = Arc::new(stream.as_fd().try_clone_to_owned()?);
        let client_name = {
            let mut b = self.book.lock().unwrap();
            b.prune();
            let name = b
                .clients
                .iter()
                .find(|c| c.id == id && c.ip == ip && c.public == public)
                .ok_or_else(wire::invalid)?
                .name
                .clone();
            b.connections.push((id, Arc::downgrade(&socket)));
            name
        };
        wire::send(stream, &json!({"v":1,"event":"authenticated","server_name":self.server_name,"client_name":client_name})).await?;
        Ok(Some(Auth {
            id,
            _socket: socket,
        }))
    }
    fn enqueue(&self, client: Client) -> Option<(String, oneshot::Receiver<bool>)> {
        let mut b = self.book.lock().unwrap();
        b.prune();
        if b.pending.len() >= 8
            || b.pending
                .iter()
                .filter(|p| p.client.ip == client.ip)
                .count()
                >= 3
            || b.pending.iter().any(|p| p.client.public == client.public)
            || b.clients.iter().any(|c| c.public == client.public)
        {
            return None;
        }
        let code = loop {
            let n = Uuid::new_v4().as_u128() % 1000000;
            let code = format!("{:03}-{:03}", n / 1000, n % 1000);
            if !b.pending.iter().any(|p| p.code == code) {
                break code;
            }
        };
        let (reply, rx) = oneshot::channel();
        b.pending.push(Pending {
            client,
            code: code.clone(),
            expires: Instant::now() + TTL,
            reply,
        });
        Some((code, rx))
    }
}
async fn denied(stream: &mut TcpStream, code: &str) -> io::Result<Option<Auth>> {
    wire::send(stream, &crate::service::error(code)).await?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncReadExt, net::TcpListener};

    #[test]
    fn signature_domain_is_labdock_v1() {
        let addr = "127.0.0.1:48200".parse().unwrap();
        let nonce = Uuid::nil();
        assert_eq!(
            proof("pair", addr, nonce),
            "labdock/v1/pair/127.0.0.1:48200/00000000-0000-0000-0000-000000000000"
        );
        assert_eq!(
            proof("auth", addr, nonce),
            "labdock/v1/auth/127.0.0.1:48200/00000000-0000-0000-0000-000000000000"
        );
    }

    #[tokio::test]
    async fn expire_pending_and_disconnect_only_revoked_socket() {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let access = Access::load(&dir, "lab").unwrap();
        let id = Uuid::new_v4();
        let client = Client {
            id,
            name: "test".into(),
            ip: "127.0.0.1".parse().unwrap(),
            public: ed25519_dalek::SigningKey::from_bytes(&[2; 32])
                .verifying_key()
                .to_bytes(),
        };
        let (code, _rx) = access.enqueue(client.clone()).unwrap();
        access.book.lock().unwrap().pending[0].expires = Instant::now();
        assert_eq!(
            access.change(&json!({"action":"approve","code":code,"id":id})),
            Err("expired")
        );
        let (code, rx) = access.enqueue(client).unwrap();
        access
            .change(&json!({"action":"approve","code":code,"id":id}))
            .unwrap();
        assert!(rx.await.unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut a = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (sa, _) = listener.accept().await.unwrap();
        let b = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (sb, _) = listener.accept().await.unwrap();
        let fa = Arc::new(sa.as_fd().try_clone_to_owned().unwrap());
        let fb = Arc::new(sb.as_fd().try_clone_to_owned().unwrap());
        access.book.lock().unwrap().connections = vec![
            (id, Arc::downgrade(&fa)),
            (Uuid::new_v4(), Arc::downgrade(&fb)),
        ];
        access.change(&json!({"action":"revoke","id":id})).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(1), a.read_u8())
                .await
                .unwrap()
                .is_err()
        );
        assert_eq!(
            b.try_read(&mut [0]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        let loaded = Access::load(&dir, "lab").unwrap();
        assert!(loaded.enrolled());
        assert_eq!(loaded.view(), json!([]));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

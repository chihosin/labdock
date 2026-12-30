mod pty;
mod rfc2217;
mod transport;
use crate::{
    Result,
    serial::trace::{
        self,
        Direction::{Rx, Tx},
    },
    wire,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use clap::{Args, ValueEnum};
use serde_json::json;
use std::{collections::BTreeMap, io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    signal::unix::{SignalKind, signal},
    time::{interval, timeout},
};
use transport::{Discovery, Policy};
use uuid::Uuid;

#[derive(Clone, ValueEnum)]
pub enum Mode {
    Serial,
    Debug,
}

#[derive(Args)]
pub struct Bridge {
    /// Remote serial channel. Pairing and inventory always use TCP.
    #[arg(long, value_enum)]
    transport: Option<Policy>,
    mode: Mode,
    interface: Option<String>,
    #[arg(long, default_value_t = 0)]
    port: u16,
    #[arg(long)]
    pty: bool,
    #[arg(
        long,
        conflicts_with = "pty",
        help = "Expose one loopback RFC 2217 serial client with remote DTR/RTS control"
    )]
    rfc2217: bool,
    #[command(flatten)]
    line: crate::console::Line,
    #[arg(long)]
    target: Option<String>,
    #[arg(long,requires="grant",value_parser=clap::value_parser!(u8).range(0..=1))]
    core: Option<u8>,
    #[arg(long, help = "Open one approved physical debug session")]
    grant: Option<Uuid>,
    #[command(flatten)]
    policy: crate::debug::arm::Policy,
}

impl Bridge {
    pub async fn run(
        self,
        address: &str,
        controller: String,
        profile: crate::console::Profile,
    ) -> Result<()> {
        let interface = self
            .interface
            .or_else(|| profile.interface.clone())
            .ok_or("missing interface")?;
        let serial = matches!(self.mode, Mode::Serial);
        if !serial && self.transport.is_some() {
            return Err("--transport requires bridge serial".into());
        }
        let policy = self.transport.unwrap_or_default();
        if policy == Policy::Quic && !cfg!(feature = "quic") {
            return Err("QUIC unavailable in this build".into());
        }
        if self.rfc2217 && !serial {
            return Err("RFC 2217 requires serial".into());
        }
        if self.pty && (!serial || self.port != 0) {
            return Err("invalid PTY mode".into());
        }
        let listener = if self.pty {
            None
        } else {
            Some(TcpListener::bind(("127.0.0.1", self.port)).await?)
        };
        if let Some(grant) = self.grant {
            if serial {
                return Err("debug grant requires bridge debug".into());
            }
            return crate::debug::control::run(
                address,
                controller,
                interface,
                (
                    &self.target.or(profile.target).ok_or("missing target")?,
                    self.core,
                ),
                grant,
                self.policy,
                listener,
            )
            .await;
        }
        let discovery = Discovery::list(address, if serial { policy } else { Policy::Tcp }).await?;
        let inventory = &discovery.inventory;
        let mut msg = if serial {
            if !inventory["features"]
                .as_array()
                .is_some_and(|f| f.iter().any(|v| v == "serial_close_on_gap"))
            {
                return Err("unsupported: serial_close_on_gap".into());
            }
            let mut msg = json!({"op":"serial","v":1,"interface":interface,"controller":controller,"close_on_gap":true,"settings":self.line.settings(profile)?});
            if inventory["fixture_only"] == false && !crate::console::pin(&mut msg, inventory)? {
                return Err("busy or offline".into());
            }
            msg
        } else {
            let target = self
                .target
                .or(profile.target)
                .ok_or("explicit --target required")?;
            if inventory["fixture_only"] != true
                || !inventory["features"]
                    .as_array()
                    .is_some_and(|f| f.iter().any(|v| v == "fixture_rsp"))
            {
                return Err("unsupported: physical attach disabled".into());
            }
            json!({"op":"debug","v":1,"interface":interface,"controller":controller,"target":target})
        };
        if inventory["fixture_only"] == true {
            let instance: Uuid = serde_json::from_value(inventory["instance_id"].clone())?;
            if instance.is_nil() {
                return Err("invalid instance".into());
            }
            msg["expected_instance_id"] = json!(instance);
        }
        if serial
            && (self.rfc2217 || crate::serial::control::has_lines(&msg["settings"]))
            && !inventory["features"]
                .as_array()
                .is_some_and(|v| v.iter().any(|s| s == "serial_control"))
        {
            return Err("server does not support serial control".into());
        }
        let telnet = if self.rfc2217 {
            let listener = listener.as_ref().unwrap();
            let port = listener.local_addr()?.port();
            println!(
                "{}",
                json!({"host":"127.0.0.1","port":port,"url":format!("rfc2217://127.0.0.1:{port}"),"controller":controller})
            );
            let (client, _) = timeout(Duration::from_secs(60), listener.accept()).await??;
            client.set_nodelay(true)?;
            Some(client)
        } else {
            None
        };
        if serial {
            trace::identify(&mut msg);
        }
        let side = if self.rfc2217 {
            "rfc2217"
        } else if self.pty {
            "pty"
        } else {
            "tcp"
        };
        let start = std::time::Instant::now();
        let inventory_us = discovery.elapsed_us;
        let mut selected = discovery.select().await?;
        let (mut capture, fallback) = selected.capture(&mut msg, side);
        let mut remote = selected.stream();
        let handshake_us = start.elapsed().as_micros() as u64;
        let start = std::time::Instant::now();
        wire::send(&mut remote, &msg).await?;
        let ready = wire::receive(&mut remote, 30).await?;
        if ready["event"] != "ready" {
            return Err(ready.to_string().into());
        }
        if serial {
            let state = wire::receive(&mut remote, 45).await?;
            if state["event"] != "state" || state["state"] != "connected" {
                return Err("offline".into());
            }
        }
        capture.setup(
            policy.name(),
            fallback,
            trace::Setup {
                inventory_us,
                handshake_us,
                ready_us: start.elapsed().as_micros() as u64,
            },
        );
        capture
            .run(async {
                let result =
                    serve_local(telnet, listener, selected.stream(), serial, &controller).await;
                let close = selected.close(result.is_ok()).await;
                result.and(close)
            })
            .await
    }
}

async fn serve_local(
    telnet: Option<TcpStream>,
    listener: Option<TcpListener>,
    remote: &mut dyn transport::Channel,
    serial: bool,
    controller: &str,
) -> Result<()> {
    if let Some(client) = telnet {
        return rfc2217::serve(client, remote).await;
    }
    let stop = stop_signal()?;
    if let Some(listener) = listener {
        println!(
            "{}",
            json!({"port":listener.local_addr()?.port(),"host":"127.0.0.1","controller":controller})
        );
        let accept = async move {
            let (local, _) = timeout(Duration::from_secs(25), listener.accept()).await??;
            local.set_nodelay(true)?;
            Ok(local)
        };
        pipe(accept, remote, serial, stop).await
    } else {
        let (master, path) = pty::Pty::open()?;
        println!("{}", json!({"path":path,"controller":controller}));
        pipe(std::future::ready(Ok(master)), remote, true, stop).await
    }
}

fn stop_signal() -> io::Result<impl Future<Output = ()>> {
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    Ok(async move {
        tokio::select! {
            _ = term.recv() => (),
            _ = interrupt.recv() => (),
        }
    })
}

async fn deliver(
    local: &mut (impl AsyncWrite + Unpin),
    data: &[u8],
    stop: impl Future<Output = ()>,
) -> Result<()> {
    // Keep the same write_all future (and its offset) through every short
    // write. Only a terminal interruption can abandon the remaining suffix.
    let reason = tokio::select! {
        result = trace::local(local, data, 15) => match result {
            Ok(()) => return Ok(()),
            Err(error) => error,
        },
        _ = stop => io::Error::new(io::ErrorKind::Interrupted, "bridge stopped"),
    };
    trace::mark(Rx, trace::Stage::LocalDeliveryIncomplete, data.len(), None);
    Err(format!("local_delivery_incomplete: {reason}").into())
}

async fn pipe<L: AsyncRead + AsyncWrite + Unpin>(
    open: impl Future<Output = Result<L>>,
    remote: impl AsyncRead + AsyncWrite + Unpin,
    serial: bool,
    stop: impl Future<Output = ()>,
) -> Result<()> {
    tokio::pin!(open);
    tokio::pin!(stop);
    let mut local: Option<L> = None;
    let mut buffered = Vec::new();
    let (mut rx, mut tx) = tokio::io::split(remote);
    let mut tick = interval(Duration::from_secs(10));
    tick.tick().await;
    let mut pending = BTreeMap::new();
    let mut seq = 0u64;
    let mut block = [0u8; 8192];
    let result:Result<()>=async {
        loop{
            let incoming=trace::receive(&mut rx,45);
            tokio::pin!(incoming);
            let msg=loop{
                tokio::select!{
                    result=&mut incoming=>break result?,
                    _=&mut stop=>{
                        if buffered.is_empty(){return Ok(())}
                        trace::mark(Rx,trace::Stage::LocalDeliveryIncomplete,buffered.len(),None);
                        return Err("local_delivery_incomplete".into())
                    },
                    _=tick.tick()=>{
                        trace::send(&mut tx,&json!({"v":1,"op":"ping"})).await?;
                    },
                    opened=&mut open, if local.is_none()=>{
                        let mut socket=opened?;
                        if !buffered.is_empty(){deliver(&mut socket,&buffered,&mut stop).await?;}
                        buffered.clear();
                        local=Some(socket);
                    }
                    n=async {local.as_mut().unwrap().read(&mut block).await},if local.is_some() && pending.len()<8=>{
                        let n=n?;
                        if n==0{return Ok(())}
                        seq+=1;
                        if serial{
                            pending.insert(seq,tokio::time::Instant::now());
                            trace::mark(Tx,trace::Stage::LocalRead,n,None);
                            trace::mark(Tx,trace::Stage::WriteBuilt,n,Some(seq));
                            trace::queue(pending.len(),0,0);
                        }
                        trace::send(&mut tx,&json!({"v":1,"op":"write","id":seq,"data":STANDARD.encode(&block[..n])})).await?;
                    }
                }
            };
            match msg["event"].as_str(){
                Some("pong")=>{},
                Some("detached") if !serial=>return Ok(()),
                Some("ack") if serial=>{
                    let id=msg["id"].as_u64().ok_or("invalid ack")?;
                    let sent=pending.remove(&id).ok_or("unexpected ack")?;
                    trace::ack(id,sent);
                }
                Some("data")=>{
                    let field=msg["data"].as_str().filter(|s|s.len()<=65536).ok_or("invalid data")?;
                    let data=STANDARD.decode(field)?;
                    trace::mark(Rx,trace::Stage::DataReady,data.len(),None);
                    if let Some(socket)=local.as_mut(){
                        deliver(socket,&data,&mut stop).await?;
                    } else if buffered.len()+data.len()<=65536 {
                        buffered.extend_from_slice(&data);
                        trace::queue(0,buffered.len(),0);
                    } else {
                        return Err("bridge input overflow before local connection".into());
                    }
                }
                _=>return Err("stream closed or reception gap".into())
            }
            if pending.values().next().is_some_and(|t|t.elapsed()>Duration::from_secs(45)){
                return Err("ack timeout".into())
            }
        }
    }.await;
    if !pending.is_empty() {
        trace::mark(Tx, trace::Stage::DeliveryUnknown, 0, None);
        return Err("delivery_unknown".into());
    }
    if result.is_ok() {
        trace::mark(Tx, trace::Stage::Closed, 0, None);
    }
    result
}

pub fn controller(value: Option<String>) -> String {
    value.unwrap_or_else(|| Uuid::new_v4().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::duplex, sync::oneshot};

    #[tokio::test]
    async fn stop_while_flushing_preconnect_data() {
        let (remote, mut peer) = duplex(1);
        let (local, mut reader) = duplex(3);
        let (connected, ready) = oneshot::channel();
        let (stop, stopped) = oneshot::channel();
        let open = async {
            ready.await?;
            Ok(local)
        };
        let bridge = pipe(open, remote, true, async { stopped.await.unwrap() });
        let exchange = async {
            let payload = b"abcdefghijkl";
            wire::send(
                &mut peer,
                &json!({"v":1,"event":"data","data":STANDARD.encode(payload)}),
            )
            .await
            .unwrap();
            // With a one-byte network buffer the second frame cannot pass
            // until the bridge has buffered the first one.
            wire::send(&mut peer, &json!({"v":1,"event":"pong"}))
                .await
                .unwrap();
            connected.send(()).unwrap();
            let mut prefix = [0; 3];
            reader.read_exact(&mut prefix).await.unwrap();
            assert_eq!(&prefix, b"abc");
            stop.send(()).unwrap();
            let mut rest = Vec::new();
            reader.read_to_end(&mut rest).await.unwrap();
            assert!(payload[3..].starts_with(&rest));
            assert!(rest.len() <= 3);
        };
        let (result, ()) = timeout(Duration::from_secs(2), async {
            tokio::join!(bridge, exchange)
        })
        .await
        .unwrap();
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("local_delivery_incomplete")
        );
    }
}

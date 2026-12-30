pub mod control;
pub(crate) mod trace;
use crate::{registry::Lease, service::error, wire};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::io;
use tokio::io::{AsyncRead, AsyncWrite};
#[cfg(test)]
use tokio::net::TcpStream;
use trace::Direction::{Rx, Tx};

pub fn valid(settings: &Value) -> bool {
    settings.as_object().is_some_and(|obj| {
        obj.iter().all(|(k, v)| match k.as_str() {
            "baudrate" => matches!(v.as_u64(), Some(50..=4_000_000)),
            "bytesize" => matches!(v.as_u64(), Some(5..=8)),
            "parity" => matches!(v.as_str(), Some("N" | "E" | "O" | "M" | "S")),
            "stopbits" => matches!(v.as_f64(), Some(1.0 | 1.5 | 2.0)),
            "rts" | "dtr" | "rtscts" => v.is_boolean(),
            _ => false,
        })
    })
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Line {
    pub baud: u32,
    pub even: bool,
    pub rtscts: bool,
}

impl Default for Line {
    fn default() -> Self {
        Self {
            baud: 115200,
            even: false,
            rtscts: false,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Profile {
    Default,
    R2,
    Automatic,
}

impl Line {
    pub fn allowed(self, profile: Profile) -> bool {
        (self.baud == 115200 && !self.even)
            || profile == Profile::Automatic
                && matches!(
                    self.baud,
                    1200 | 2400
                        | 4800
                        | 9600
                        | 19200
                        | 38400
                        | 57600
                        | 115200
                        | 230400
                        | 460800
                        | 921600
                        | 2000000
                )
            || profile == Profile::R2
                && matches!(
                    (self.baud, self.even),
                    (2400, true) | (460800 | 921600 | 2000000, false)
                )
    }
    pub fn settings(self) -> Value {
        json!({"baudrate":self.baud,"bytesize":8,"stopbits":1,"parity":if self.even {"E"}else{"N"},"rtscts":self.rtscts})
    }
    pub fn patch(self, settings: &Value, profile: Profile) -> Result<Self, &'static str> {
        if !valid(settings) {
            return Err("invalid");
        }
        let mut next = self;
        for (k, v) in settings.as_object().unwrap() {
            match k.as_str() {
                "baudrate" => next.baud = v.as_u64().unwrap() as u32,
                "parity" if v == "E" || v == "N" => next.even = v == "E",
                "stopbits" if v.as_f64() == Some(1.0) => (),
                "rtscts" => next.rtscts = v.as_bool().ok_or("invalid")?,
                "bytesize" if v == 8 => (),
                _ => return Err("unsupported"),
            }
        }
        if next.allowed(profile) {
            Ok(next)
        } else {
            Err("unsupported")
        }
    }
}

fn payload(msg: &Value) -> Option<Vec<u8>> {
    msg["data"]
        .as_str()
        .filter(|s| s.len() <= 65536)
        .and_then(|s| STANDARD.decode(s).ok())
        .filter(|b| b.len() <= wire::CHUNK)
}

pub async fn echo(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    request: &Value,
    lease: Lease,
    mut gap: tokio::sync::watch::Receiver<()>,
) -> io::Result<()> {
    let mut settings = request
        .get("settings")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !valid(&settings) || request.get("close_on_gap").is_some_and(|v| !v.is_boolean()) {
        return trace::send(stream, &error("invalid")).await;
    }
    trace::send(stream,&json!({"v":1,"event":"ready","controller":request["controller"],"interface":request["interface"]})).await?;
    trace::send(
        stream,
        &json!({"v":1,"event":"state","state":"connected","settings":settings}),
    )
    .await?;
    loop {
        let msg = tokio::select! {
            biased;
            _=gap.changed()=>{
                return trace::send(stream,&json!({"v":1,"event":"state","state":"waiting",
                    "reason":"fixture disconnected","reception_gap":true})).await
            },
            msg=trace::receive(stream,45)=>msg?,
        };
        let ack = json!({"v":1,"event":"ack","id":msg["id"]});
        match msg["op"].as_str() {
            Some("write") => {
                let Some(bytes) = payload(&msg) else {
                    return trace::send(stream, &error("protocol")).await;
                };
                let len = bytes.len() as u64;
                trace::mark(
                    Tx,
                    trace::Stage::WriteReady,
                    bytes.len(),
                    msg["id"].as_u64(),
                );
                lease.record(len, 0);
                trace::send(stream, &ack).await?;
                if len > 0 {
                    trace::mark(Rx, trace::Stage::FixtureEcho, bytes.len(), None);
                    trace::send(stream, &json!({"v":1,"event":"data","data":msg["data"]})).await?;
                    lease.record(0, len);
                }
            }
            Some("purge") if matches!(msg["buffers"].as_u64(), Some(1..=3)) => {
                trace::send(stream, &ack).await?
            }
            Some("control") if msg["id"].is_string() || msg["id"].is_u64() => {
                let report = control::run(&msg["control"], false, |patch| {
                    settings["dtr"] = patch["dtr"].clone();
                    settings["rts"] = patch["rts"].clone();
                    Ok(settings.clone())
                })
                .await;
                match report {
                    Ok(mut report) => {
                        report["simulated"] = json!(true);
                        trace::send(
                            stream,
                            &json!({"v":1,"event":"ack","id":msg["id"],"control":report}),
                        )
                        .await?;
                    }
                    Err(code) => return trace::send(stream, &error(code)).await,
                }
            }
            Some("configure") => {
                if !valid(&msg["settings"]) {
                    return trace::send(stream, &error("invalid")).await;
                }
                for (k, v) in msg["settings"].as_object().unwrap() {
                    settings[k] = v.clone()
                }
                let mut reply = ack;
                if control::has_lines(&msg["settings"]) {
                    reply["settings"] = settings.clone();
                }
                trace::send(stream, &reply).await?;
            }
            Some("ping") => trace::send(stream, &json!({"v":1,"event":"pong"})).await?,
            Some("close") => return Ok(()),
            _ => return trace::send(stream, &error("protocol")).await,
        }
    }
}

pub struct Monitor {
    pub pause: tokio::sync::oneshot::Receiver<crate::registry::Release>,
    pub confirm: Option<crate::registry::Release>,
}

pub async fn forward(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    port: &tokio::io::unix::AsyncFd<std::fs::File>,
    lease: &Lease,
    mut monitor: Option<&mut Monitor>,
    valid: impl Fn() -> bool,
    native: bool,
    mut configure: impl FnMut(&Value) -> Result<Value, &'static str>,
) -> io::Result<()> {
    use std::io::{Read, Write};
    use std::time::Duration;
    use tokio::io::Interest;
    let (mut rx, mut tx) = tokio::io::split(stream);
    let mut bytes = [0; 8192];
    let overflow = crate::hardware::overruns(port.get_ref());
    let mut check = tokio::time::interval(Duration::from_secs(1));
    let gap = json!({"v":1,"event":"state","state":"waiting","reception_gap":true,"reason":"device lost"});
    loop {
        let incoming = trace::receive(&mut rx, 45);
        tokio::pin!(incoming);
        let msg = loop {
            tokio::select! {
                paused=async{
                    match monitor.as_mut(){
                        Some(m)=>(&mut m.pause).await,
                        None=>std::future::pending().await,
                    }
                }=>{
                    let confirm=paused.map_err(|_|wire::invalid())?;
                    if !valid(){return trace::send(&mut tx,&gap).await;}
                    trace::send(&mut tx,&json!({"v":1,"event":"state","state":"paused","reason":"programming","reception_gap":true})).await?;
                    monitor.as_mut().unwrap().confirm=Some(confirm);
                    return Ok(());
                }
                result=&mut incoming=>break result?,
                _=check.tick()=>{
                    if !valid(){return trace::send(&mut tx,&gap).await}
                    if let Some(initial)=overflow && crate::hardware::overruns(port.get_ref())!=Some(initial) {
                        return trace::send(&mut tx,&json!({"v":1,"event":"state","state":"waiting","reception_gap":true,"reason":"overrun or counter lost"})).await;
                    }
                },
                result=port.async_io(Interest::READABLE, |mut f| {
                    trace::mark(Rx, trace::Stage::SerialReady, 0, None);
                    f.read(&mut bytes)
                })=>{
                    let Ok(n @ 1..)=result else{return trace::send(&mut tx,&gap).await};
                    trace::mark(Rx, trace::Stage::SerialRead, n, None);
                    lease.record(0,n as u64);
                    trace::send(&mut tx,&json!({"v":1,"event":"data","data":STANDARD.encode(&bytes[..n])})).await?;
                }
            }
        };
        if monitor.is_some() && !matches!(msg["op"].as_str(), Some("close" | "ping")) {
            return trace::send(&mut tx, &error("read_only")).await;
        }
        if matches!(msg["op"].as_str(), Some("configure" | "purge" | "control")) {
            if !lease.withdraw_cdc() {
                let mut busy = error("busy");
                busy["id"] = msg["id"].clone();
                trace::send(&mut tx, &busy).await?;
                continue;
            }
            if !valid() {
                return trace::send(&mut tx, &gap).await;
            }
        }
        match msg["op"].as_str() {
            Some("close") => return Ok(()),
            Some("ping") => trace::send(&mut tx, &json!({"v":1,"event":"pong"})).await?,
            Some("write")
                if msg.get("id").is_none() || msg["id"].is_string() || msg["id"].is_u64() =>
            {
                let Some(data) = payload(&msg) else {
                    return trace::send(&mut tx, &error("protocol")).await;
                };
                let id = msg["id"].as_u64();
                trace::mark(Tx, trace::Stage::WriteReady, data.len(), id);
                if !valid() {
                    return trace::send(&mut tx, &gap).await;
                }
                trace::mark(Tx, trace::Stage::SerialWrite, data.len(), id);
                let submit = async {
                    let mut pending = data.as_slice();
                    while !pending.is_empty() {
                        let n = port
                            .async_io(Interest::WRITABLE, |mut f| f.write(pending))
                            .await?;
                        if n == 0 {
                            return Err(io::ErrorKind::WriteZero.into());
                        }
                        trace::progress(Tx, trace::Stage::SerialPartial, n, pending.len(), id);
                        pending = &pending[n..];
                        lease.record(n as u64, 0);
                    }
                    Ok::<_, io::Error>(())
                };
                if !matches!(
                    tokio::time::timeout(Duration::from_secs(15), submit).await,
                    Ok(Ok(()))
                ) {
                    trace::mark(Tx, trace::Stage::WriteError, data.len(), id);
                    return trace::send(&mut tx, &error("delivery_unknown")).await;
                }
                trace::mark(Tx, trace::Stage::SerialWritten, data.len(), id);
                trace::send(&mut tx, &json!({"v":1,"event":"ack","id":msg["id"]})).await?;
            }
            Some("purge") if msg["id"].is_u64() => {
                use std::os::fd::AsRawFd;
                let queue = match msg["buffers"].as_u64() {
                    Some(1) => libc::TCIFLUSH,
                    Some(2) => libc::TCOFLUSH,
                    Some(3) => libc::TCIOFLUSH,
                    _ => return trace::send(&mut tx, &error("invalid")).await,
                };
                if !valid() || unsafe { libc::tcflush(port.get_ref().as_raw_fd(), queue) } != 0 {
                    return trace::send(&mut tx, &error("purge_failed")).await;
                }
                trace::send(&mut tx, &json!({"v":1,"event":"ack","id":msg["id"]})).await?;
            }
            Some("control") if msg["id"].is_string() || msg["id"].is_u64() => {
                let report = control::run(&msg["control"], native, &mut configure).await;
                let Ok(report) = report else {
                    return trace::send(&mut tx, &error(report.unwrap_err())).await;
                };
                if !valid() {
                    return trace::send(&mut tx, &gap).await;
                }
                trace::send(
                    &mut tx,
                    &json!({"v":1,"event":"ack","id":msg["id"],"control":report}),
                )
                .await?;
            }
            Some("configure") if msg["id"].is_string() || msg["id"].is_u64() => {
                if !valid() {
                    return trace::send(&mut tx, &gap).await;
                }
                let settings = match configure(&msg["settings"]) {
                    Ok(settings) => settings,
                    Err(code) => return trace::send(&mut tx, &error(code)).await,
                };
                if !valid() {
                    return trace::send(&mut tx, &gap).await;
                }
                let mut reply = json!({"v":1,"event":"ack","id":msg["id"]});
                if control::has_lines(&msg["settings"]) {
                    reply["settings"] = settings;
                }
                trace::send(&mut tx, &reply).await?;
            }
            _ => return trace::send(&mut tx, &error("protocol")).await,
        }
    }
}

#[cfg(test)]
mod physical_tests {
    use super::*;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn monitor_only_pauses_for_the_reserved_task_and_cannot_write() {
        for write in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut client = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (mut server, _) = listener.accept().await.unwrap();
            let (port, mut peer) = UnixStream::pair().unwrap();
            port.set_nonblocking(true).unwrap();
            let file = std::fs::File::from(OwnedFd::from(port));
            let registry = crate::registry::Registry::new(Some(&["serial-usb".into()]));
            let id = uuid::Uuid::new_v4();
            let lease = registry.acquire("serial-usb", "client", "serial").unwrap();
            let mut monitor = Monitor {
                pause: lease.monitor(id).unwrap(),
                confirm: None,
            };
            let service = tokio::spawn(async move {
                let fd = unsafe { tokio::io::unix::AsyncFd::register(file) }.unwrap();
                forward(
                    &mut server,
                    &fd,
                    &lease,
                    Some(&mut monitor),
                    || true,
                    false,
                    |_| panic!(),
                )
                .await
                .unwrap();
                drop(fd);
                drop(lease);
                if let Some(confirm) = monitor.confirm {
                    confirm.send(()).unwrap();
                }
            });
            if write {
                wire::send(
                    &mut client,
                    &json!({"v":1,"op":"write","id":7,"data":"AAH/"}),
                )
                .await
                .unwrap();
                assert_eq!(
                    wire::receive(&mut client, 2).await.unwrap()["code"],
                    "read_only"
                );
            } else {
                let job = registry.upload("serial-usb", "client", Some(id)).unwrap();
                wire::send(&mut client, &json!({"v":1,"op":"ping"}))
                    .await
                    .unwrap();
                assert_eq!(
                    wire::receive(&mut client, 2).await.unwrap()["event"],
                    "pong"
                );
                job.handoff().await.unwrap();
                let msg = wire::receive(&mut client, 2).await.unwrap();
                assert_eq!(msg["state"], "paused");
                assert_eq!(msg["reception_gap"], true);
            }
            service.await.unwrap();
            assert_eq!(std::io::Read::read(&mut peer, &mut [0u8; 1]).unwrap(), 0);
        }
    }

    #[tokio::test]
    async fn configure_never_acknowledges_an_unconfirmed_transition() {
        for lost in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut client = TcpStream::connect(listener.local_addr().unwrap())
                .await
                .unwrap();
            let (mut server, _) = listener.accept().await.unwrap();
            let (port, _other) = UnixStream::pair().unwrap();
            port.set_nonblocking(true).unwrap();
            let file = std::fs::File::from(OwnedFd::from(port));
            let registry = crate::registry::Registry::fixtures();
            let lease = registry.acquire("serial-00", "test", "serial").unwrap();
            let session = tokio::spawn(async move {
                let fd = unsafe { tokio::io::unix::AsyncFd::register(file) }.unwrap();
                use std::sync::atomic::{AtomicBool, Ordering};
                let active = AtomicBool::new(true);
                forward(
                    &mut server,
                    &fd,
                    &lease,
                    None,
                    || active.load(Ordering::Relaxed),
                    false,
                    |_| {
                        if lost {
                            active.store(false, Ordering::Relaxed);
                            Ok(Value::Null)
                        } else {
                            Err("configure_failed")
                        }
                    },
                )
                .await
            });
            wire::send(
                &mut client,
                &json!({"v":1,"op":"configure","id":"update","settings":{"baudrate":460800}}),
            )
            .await
            .unwrap();
            let response = wire::receive(&mut client, 2).await.unwrap();
            if lost {
                assert_eq!(response["reception_gap"], true)
            } else {
                assert_eq!(response["code"], "configure_failed")
            }
            assert_ne!(response["event"], "ack");
            session.await.unwrap().unwrap();
            assert!(registry.acquire("serial-00", "other", "serial").is_ok());
        }
    }

    #[tokio::test]
    async fn duplex_with_fragmented_request_and_gap() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut server, _) = listener.accept().await.unwrap();
        let (port, other) = UnixStream::pair().unwrap();
        port.set_nonblocking(true).unwrap();
        other.set_nonblocking(true).unwrap();
        let mut device = tokio::net::UnixStream::from_std(other).unwrap();
        let file = std::fs::File::from(OwnedFd::from(port));
        let registry = crate::registry::Registry::fixtures();
        let lease = registry.acquire("serial-00", "test", "serial").unwrap();
        let session = tokio::spawn(async move {
            let fd = unsafe { tokio::io::unix::AsyncFd::register(file) }.unwrap();
            forward(
                &mut server,
                &fd,
                &lease,
                None,
                || true,
                false,
                |s| {
                    assert_eq!(s["baudrate"], 460800);
                    Ok(s.clone())
                },
            )
            .await
        });
        let mut frame = Vec::new();
        wire::send(
            &mut frame,
            &json!({"v":1,"op":"write","id":7,"data":"AAH/"}),
        )
        .await
        .unwrap();
        client.write_all(&frame[..3]).await.unwrap();
        device.write_all(b"abc").await.unwrap();
        assert_eq!(wire::receive(&mut client, 2).await.unwrap()["data"], "YWJj");
        client.write_all(&frame[3..]).await.unwrap();
        let mut bytes = [0; 3];
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            device.read_exact(&mut bytes),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(bytes, [0, 1, 255]);
        assert_eq!(
            wire::receive(&mut client, 2).await.unwrap(),
            json!({"v":1,"event":"ack","id":7})
        );
        wire::send(
            &mut client,
            &json!({"v":1,"op":"configure","id":8,"settings":{"baudrate":460800}}),
        )
        .await
        .unwrap();
        assert_eq!(
            wire::receive(&mut client, 2).await.unwrap(),
            json!({"v":1,"event":"ack","id":8})
        );
        wire::send(&mut client, &json!({"v":1,"op":"write","data":"YWJj"}))
            .await
            .unwrap();
        assert_eq!(
            wire::receive(&mut client, 2).await.unwrap(),
            json!({"v":1,"event":"ack","id":null})
        );
        device.read_exact(&mut bytes).await.unwrap();
        assert_eq!(&bytes, b"abc");
        drop(device);
        assert_eq!(
            wire::receive(&mut client, 2).await.unwrap()["reception_gap"],
            true
        );
        session.await.unwrap().unwrap();
        assert!(registry.acquire("serial-00", "next", "serial").is_ok());
    }
}

#[cfg(test)]
#[test]
fn r2_line_authority_is_explicit_and_does_not_enable_modem_controls() {
    let original = Line::default();
    for profile in [Profile::Default, Profile::Automatic, Profile::R2] {
        let enabled = original.patch(&json!({"rtscts":true}), profile).unwrap();
        assert_eq!(enabled.settings()["rtscts"], true);
        assert!(enabled.patch(&json!({"rtscts":false}), profile).unwrap() == original);
    }
    for (rate, parity) in [
        (115200, "N"),
        (460800, "N"),
        (921600, "N"),
        (2000000, "N"),
        (2400, "E"),
    ] {
        let msg =
            json!({"baudrate":rate,"parity":parity,"bytesize":8,"stopbits":1.0,"rtscts":false});
        assert_eq!(
            original.patch(&msg, Profile::Default).is_ok(),
            rate == 115200
        );
        let line = original.patch(&msg, Profile::R2).unwrap();
        assert_eq!(line.settings()["baudrate"], rate);
        assert_eq!(line.settings()["parity"], parity);
        assert_eq!(
            line.patch(&json!({}), Profile::R2).unwrap().settings(),
            line.settings()
        );
    }
    for invalid in [
        json!({"baudrate":1200}),
        json!({"baudrate":2400}),
        json!({"rts":true}),
        json!({"dtr":false}),
        json!({"stopbits":2}),
        json!({"bytesize":7}),
        json!({"parity":"O"}),
        json!({"unknown":true}),
    ] {
        assert!(original.patch(&invalid, Profile::R2).is_err());
    }
}

#[test]
fn automatic_serial_supports_standard_baud_rates() {
    for baud in [
        1200, 2400, 4800, 9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600, 2000000,
    ] {
        let settings = json!({"baudrate":baud});
        assert_eq!(
            Line::default()
                .patch(&settings, Profile::Automatic)
                .unwrap()
                .baud,
            baud
        );
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::{registry::Registry, serial::forward, wire};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use std::os::{fd::AsRawFd, unix::net::UnixStream};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, unix::AsyncFd};
use tokio::time::{sleep, timeout};

#[tokio::test]
async fn distinguish_input_network_and_device_waits() {
    let (port, peer) = UnixStream::pair().unwrap();
    port.set_nonblocking(true).unwrap();
    peer.set_nonblocking(true).unwrap();
    let size: libc::c_int = 4096;
    let rc = unsafe {
        libc::setsockopt(
            port.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            std::ptr::addr_of!(size).cast(),
            size_of_val(&size) as libc::socklen_t,
        )
    };
    assert_eq!(rc, 0);
    let port = unsafe { AsyncFd::register(std::fs::File::from(OwnedFd::from(port))) }.unwrap();
    let mut device = tokio::net::UnixStream::from_std(peer).unwrap();
    let registry = Registry::fixtures();
    let lease = registry.acquire("serial-00", "test", "serial").unwrap();
    let (mut stream, client) = tokio::io::duplex(256);
    let mut client = BufReader::with_capacity(1, client);
    let capture = Capture(Some(Box::new(Session {
        report: Report {
            side: "server",
            ..Report::default()
        },
        socket: None,
        #[cfg(feature = "quic")]
        quic: None,
        output: None,
        start: Instant::now(),
    })));
    let server = capture.run(async {
        forward(
            &mut stream,
            &port,
            &lease,
            None,
            || true,
            false,
            |s| Ok(s.clone()),
        )
        .await
        .unwrap();
        update(|s| std::mem::take(&mut s.report)).unwrap()
    });
    let exchange = async {
        device.write_all(b"a").await.unwrap();
        assert_eq!(
            wire::receive(&mut client, 2).await.unwrap()["data"],
            STANDARD.encode(b"a")
        );
        sleep(Duration::from_millis(270)).await;
        let burst: Vec<u8> = (0..=255).collect();
        device.write_all(&burst).await.unwrap();
        assert!(!client.fill_buf().await.unwrap().is_empty());
        sleep(Duration::from_millis(60)).await;
        assert_eq!(
            wire::receive(&mut client, 2).await.unwrap()["data"],
            STANDARD.encode(&burst)
        );

        let data = burst.repeat(wire::CHUNK / burst.len());
        wire::send(
            &mut client,
            &json!({"v":1,"op":"write","id":7,"data":STANDARD.encode(&data)}),
        )
        .await
        .unwrap();
        let mut bytes = vec![0; data.len()];
        device.read_exact(&mut bytes[..1]).await.unwrap();
        wire::send(&mut client, &json!({"v":1,"op":"ping"}))
            .await
            .unwrap();
        wire::send(
            &mut client,
            &json!({"v":1,"op":"configure","id":8,"settings":{"baudrate":115200}}),
        )
        .await
        .unwrap();
        wire::send(&mut client, &json!({"v":1,"op":"close"}))
            .await
            .unwrap();
        sleep(Duration::from_millis(60)).await;
        device.read_exact(&mut bytes[1..]).await.unwrap();
        assert_eq!(bytes, data);
        assert_eq!(
            wire::receive(&mut client, 2).await.unwrap(),
            json!({"v":1,"event":"ack","id":7})
        );
        assert_eq!(
            wire::receive(&mut client, 2).await.unwrap()["event"],
            "pong"
        );
        assert_eq!(
            wire::receive(&mut client, 2).await.unwrap(),
            json!({"v":1,"event":"ack","id":8})
        );
    };
    let (report, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(server, exchange)
    })
    .await
    .unwrap();
    assert_eq!(report.outcome, "closed");
    assert_eq!(report.rx.bytes, 257);
    assert_eq!(report.recent.len(), 128);
    assert!(
        report
            .windows
            .iter()
            .flat_map(|w| &w.events)
            .any(|p| p.stage == SerialRead && p.wait_us >= 250_000)
    );
    assert!(report.rx.max_gap_us >= 250_000);
    assert!(report.rx.max_network_write_us >= 50_000);
    assert!(report.rx.network_partial_writes > 0);
    assert_eq!(report.tx.accepted_bytes, wire::CHUNK as u64);
    assert!(report.tx.max_write_us >= 50_000);
    assert!(report.tx.partial_writes > 0);
    assert!(
        report
            .recent
            .iter()
            .any(|p| p.stage == SerialWritten && p.id == Some(7) && p.accepted == p.offset)
    );
}

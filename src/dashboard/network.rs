use serde_json::Value;
use std::{
    net::{IpAddr, SocketAddr},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, sync::watch};

fn candidate(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => matches!(v.octets(), [100, 64..=127, ..]),
        IpAddr::V6(v) => v.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

fn path(ip: IpAddr, status: &Value) -> Option<String> {
    let peer = status["Peer"].as_object()?.values().find(|peer| {
        peer["TailscaleIPs"]
            .as_array()
            .is_some_and(|ips| ips.iter().any(|a| a == &ip.to_string()))
    })?;
    let transport = if peer["Active"] != true || peer["Online"] != true {
        "path unknown".to_owned()
    } else if let Some(addr) = peer["CurAddr"]
        .as_str()
        .and_then(|s| s.parse::<SocketAddr>().ok())
    {
        if addr.is_ipv6() {
            "direct v6"
        } else {
            "direct v4"
        }
        .to_owned()
    } else if peer["PeerRelay"].as_str().is_some_and(|s| !s.is_empty()) {
        "peer relay".into()
    } else if let Some(region) = peer["Relay"].as_str().filter(|s| {
        !s.is_empty() && s.len() <= 12 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) {
        format!("DERP {region}")
    } else {
        "path unknown".into()
    };
    Some(format!(
        "Tailscale v{} · {transport}",
        if ip.is_ipv4() { 4 } else { 6 }
    ))
}

async fn status() -> Option<Value> {
    let mut cmd = Command::new("tailscale");
    #[cfg(target_os = "macos")]
    if let Some(bin) = [
        "/opt/homebrew/bin/tailscale",
        "/usr/local/bin/tailscale",
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    ]
    .iter()
    .find(|p| std::path::Path::new(p).is_file())
    {
        cmd = Command::new(bin);
    }
    let mut child = cmd
        .args(["status", "--json"])
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut buf = Vec::new();
    child
        .stdout
        .take()?
        .take(4 * 1024 * 1024)
        .read_to_end(&mut buf)
        .await
        .ok()?;
    if !child.wait().await.ok()?.success() {
        return None;
    }
    serde_json::from_slice(&buf).ok()
}

pub fn observe(mut peer: watch::Receiver<Option<IpAddr>>) -> watch::Receiver<String> {
    let (tx, rx) = watch::channel(String::new());
    tokio::spawn(async move {
        loop {
            let ip = *peer.borrow_and_update();
            let info = if let Some(ip) = ip.filter(|i| candidate(*i)) {
                let status = tokio::time::timeout(Duration::from_secs(2), status())
                    .await
                    .ok()
                    .flatten();
                status.and_then(|v| path(ip, &v)).unwrap_or_default()
            } else {
                String::new()
            };
            if tx.send(info).is_err() {
                break;
            }
            tokio::select! {
                result=peer.changed()=>if result.is_err(){break},
                _=tokio::time::sleep(Duration::from_secs(6))=>{}
            }
        }
    });
    rx
}

#[test]
fn overlay_and_transport_are_independent() {
    let ip = "100.64.0.1".parse().unwrap();
    let mut status = serde_json::json!({"Peer":{"x":{"TailscaleIPs":["100.64.0.1","fd7a:115c:a1e0::1"],"Active":true,"Online":true,"CurAddr":"[2001:db8::1]:5432","Relay":"fra"}}});
    assert_eq!(path(ip, &status).unwrap(), "Tailscale v4 · direct v6");
    status["Peer"]["x"]["CurAddr"] = "192.0.2.3:22".into();
    assert_eq!(
        path("fd7a:115c:a1e0::1".parse().unwrap(), &status).unwrap(),
        "Tailscale v6 · direct v4"
    );
    status["Peer"]["x"]["CurAddr"] = "".into();
    assert_eq!(path(ip, &status).unwrap(), "Tailscale v4 · DERP fra");
    status["Peer"]["x"]["PeerRelay"] = "node".into();
    assert_eq!(path(ip, &status).unwrap(), "Tailscale v4 · peer relay");
    status["Peer"]["x"]["Active"] = false.into();
    assert_eq!(path(ip, &status).unwrap(), "Tailscale v4 · path unknown");
    assert!(path("100.64.0.2".parse().unwrap(), &status).is_none());
}

use serde_json::Value;
fn mode<'a>(msg: &'a Value, ticket: &str) -> Option<&'a str> {
    if msg.as_object()?.len() != 5
        || msg["v"] != 1
        || msg["op"] != "upgrade"
        || msg["version"] != 2
        || msg["ticket"] != ticket
    {
        return None;
    }
    match msg["purpose"].as_str()? {
        name @ ("raw" | "echo") => Some(name),
        _ => None,
    }
}

pub(super) async fn run(
    bind: std::net::SocketAddrV4,
    peer: std::net::Ipv4Addr,
    ticket: String,
) -> crate::Result<Value> {
    use crate::wire;
    use serde_json::json;
    use std::time::Duration;
    use tokio::time::{Instant, timeout_at};
    let tailnet =
        |ip: &std::net::Ipv4Addr| ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1]);
    if !tailnet(bind.ip())
        || !tailnet(&peer)
        || bind.ip() == &peer
        || bind.port() < 49152
        || ticket.len() != 64
        || !ticket.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("invalid peer policy".into());
    }
    let (listener, _) = crate::physical::listen(bind.into(), false).await?;
    println!("{}", json!({"event":"ready","echo_only":true}));
    let end = Instant::now() + Duration::from_secs(120);
    let mut sessions = 0;
    while sessions < 12 {
        let (mut stream, addr) = timeout_at(end, listener.accept()).await??;
        if addr.ip() != peer {
            continue;
        }
        stream.set_nodelay(true)?;
        let req = timeout_at(end, wire::receive(&mut stream, 3)).await??;
        let purpose = mode(&req, &ticket).ok_or("denied")?;
        wire::send(
            &mut stream,
            &json!({"event":"upgraded","v":1,"purpose":purpose,"version":2}),
        )
        .await?;
        sessions += 1;
        if purpose == "raw" {
            timeout_at(end, wire::raw(&mut stream)).await??;
        } else {
            timeout_at(end, wire::echo(&mut stream)).await??;
        }
    }
    Ok(json!({"sessions":sessions}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn admission() {
        let id = "0".repeat(64);
        let mut request =
            serde_json::json!({"v":1,"op":"upgrade","purpose":"echo","version":2,"ticket":id});
        assert_eq!(mode(&request, &id), Some("echo"));
        for field in ["serial", "fixture_upload", "fixture_debug"] {
            request["purpose"] = serde_json::json!(field);
            assert!(mode(&request, &id).is_none());
        }
        request["purpose"] = serde_json::json!("raw");
        assert!(mode(&request, "bad").is_none());
        request["target"] = serde_json::json!("fixture-arm");
        assert!(mode(&request, &id).is_none());
    }
}

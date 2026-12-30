// SPDX-License-Identifier: GPL-3.0-or-later
use super::{
    ACTIVE,
    Direction::{self, Rx},
    Stage::{self, *},
    mark, progress, update,
};
use crate::wire;
use serde_json::Value;
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf},
    time::timeout,
};

struct Observed<'a, T> {
    io: &'a mut T,
    direction: Direction,
    partial: Stage,
}

impl<T: AsyncRead + Unpin> AsyncRead for Observed<'_, T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let result = Pin::new(&mut *self.io).poll_read(cx, buf);
        let n = buf.filled().len() - before;
        if n > 0 {
            mark(self.direction, NetworkRead, n, None);
        }
        result
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Observed<'_, T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut *self.io).poll_write(cx, data);
        if let Poll::Ready(Ok(n)) = result
            && n > 0
        {
            progress(self.direction, self.partial, n, data.len(), None);
        }
        result
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.io).poll_shutdown(cx)
    }
}

pub(crate) async fn receive<T: AsyncRead + Unpin>(io: &mut T, seconds: u64) -> io::Result<Value> {
    let Some(direction) = update(|s| s.network_direction(false)) else {
        return wire::receive(io, seconds).await;
    };
    let mut reader = Observed {
        io,
        direction,
        partial: NetworkPartial,
    };
    let msg = wire::receive(&mut reader, seconds).await?;
    message(direction, &msg);
    Ok(msg)
}

fn message(direction: Direction, msg: &Value) {
    let stage = if msg["reception_gap"] == true {
        ReceptionGap
    } else if msg["code"] == "delivery_unknown" {
        DeliveryUnknown
    } else {
        match msg["op"].as_str().or_else(|| msg["event"].as_str()) {
            Some("close") => Closed,
            Some("ping") => Ping,
            Some("pong") => Pong,
            Some("configure") => Configure,
            Some("control") => Control,
            Some("purge") => Purge,
            Some("ack") => AckFrame,
            Some("data") => DataFrame,
            Some("write") => WriteFrame,
            _ => Frame,
        }
    };
    mark(direction, stage, 0, msg["id"].as_u64());
}

pub(crate) async fn send<T: AsyncWrite + Unpin>(io: &mut T, msg: &Value) -> io::Result<()> {
    let Some(direction) = update(|s| s.network_direction(true)) else {
        return wire::send(io, msg).await;
    };
    message(direction, msg);
    let data = wire::encode(msg)?;
    let id = msg["id"].as_u64();
    let mut writer = Observed {
        io,
        direction,
        partial: NetworkPartial,
    };
    mark(direction, NetworkWrite, data.len(), id);
    let result = wire::send_frame(&mut writer, &data).await;
    let stage = if result.is_ok() {
        NetworkWritten
    } else {
        NetworkError
    };
    mark(direction, stage, data.len(), id);
    result
}

pub(crate) async fn local<T: AsyncWrite + Unpin>(
    io: &mut T,
    data: &[u8],
    seconds: u64,
) -> io::Result<()> {
    let limit = Duration::from_secs(seconds);
    if ACTIVE.try_with(|_| ()).is_err() {
        return timeout(limit, io.write_all(data)).await?;
    }
    let mut writer = Observed {
        io,
        direction: Rx,
        partial: LocalPartial,
    };
    mark(Rx, LocalWrite, data.len(), None);
    let result = timeout(limit, writer.write_all(data))
        .await
        .unwrap_or_else(|e| Err(e.into()));
    let stage = if result.is_ok() {
        LocalWritten
    } else {
        WriteError
    };
    mark(Rx, stage, data.len(), None);
    result
}

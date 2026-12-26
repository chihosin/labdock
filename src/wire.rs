use serde_json::Value;
use std::{
    io::{self, ErrorKind},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

pub const MAX: usize = 256 * 1024;
pub const CHUNK: usize = 48 * 1024;

pub fn invalid() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "invalid frame")
}

pub async fn receive(r: &mut (impl AsyncRead + Unpin), seconds: u64) -> io::Result<Value> {
    Ok(receive_frame(r, seconds).await?.0)
}

pub async fn receive_frame(
    r: &mut (impl AsyncRead + Unpin),
    seconds: u64,
) -> io::Result<(Value, Vec<u8>)> {
    timeout(Duration::from_secs(seconds), async {
        let n = r.read_u32().await? as usize;
        if !(1..=MAX).contains(&n) {
            return Err(invalid());
        }
        let mut data = vec![0; 4 + n];
        data[..4].copy_from_slice(&(n as u32).to_be_bytes());
        r.read_exact(&mut data[4..]).await?;
        let msg: Value = serde_json::from_slice(&data[4..])?;
        if msg["v"].as_u64() != Some(1) {
            return Err(invalid());
        }
        Ok((msg, data))
    })
    .await?
}

pub async fn send(w: &mut (impl AsyncWrite + Unpin), message: &Value) -> io::Result<()> {
    send_frame(w, &encode(message)?).await
}

pub fn encode(message: &Value) -> io::Result<Vec<u8>> {
    let mut data = vec![0; 4];
    serde_json::to_writer(&mut data, message)?;
    let n = data.len() - 4;
    if n > MAX {
        return Err(invalid());
    }
    data[..4].copy_from_slice(&(n as u32).to_be_bytes());
    Ok(data)
}

pub async fn send_frame(w: &mut (impl AsyncWrite + Unpin), data: &[u8]) -> io::Result<()> {
    timeout(Duration::from_secs(15), w.write_all(data)).await?
}

pub async fn echo(stream: &mut tokio::net::TcpStream) -> io::Result<()> {
    let mut last = 0u64;
    let mut frame = vec![0u8; 16 + CHUNK];
    let mut start = 0;
    let mut end = 0;
    loop {
        let n = timeout(Duration::from_secs(45), async {
            if end - start < 16 {
                frame.copy_within(start..end, 0);
                end -= start;
                start = 0;
                while end < 4 {
                    let n = stream.read(&mut frame[end..]).await?;
                    if n == 0 {
                        return Err(invalid());
                    }
                    end += n;
                }
            }
            let frame = &mut frame[start..];
            let size = u32::from_be_bytes(frame[..4].try_into().unwrap()) as usize;
            if !(12..=12 + CHUNK).contains(&size) {
                return Err(invalid());
            }
            if end - start < 16 {
                stream.read_exact(&mut frame[end - start..16]).await?;
                end = start + 16;
            }
            let id = u64::from_be_bytes(frame[8..16].try_into().unwrap());
            if id <= last
                || frame[5..8] != [0; 3]
                || !matches!((frame[4], size), (1, 13..) | (2, 12) | (3, 12))
            {
                return Err(invalid());
            }

            if end - start < 4 + size {
                if size + 4 > frame.len() {
                    return Ok(0);
                }
                stream.read_exact(&mut frame[end - start..4 + size]).await?;
                end = start + size + 4;
            }
            last = id;
            Ok(4 + size)
        })
        .await??;
        if n == 0 {
            frame.copy_within(start..end, 0);
            end -= start;
            start = 0;
            continue;
        }
        timeout(
            Duration::from_secs(15),
            stream.write_all(&frame[start..start + n]),
        )
        .await??;
        start += n;
        if frame[start - n + 4] == 3 {
            return Ok(());
        }
    }
}

pub async fn raw(stream: &mut tokio::net::TcpStream) -> io::Result<()> {
    let mut data = vec![0; CHUNK];
    loop {
        let n = timeout(Duration::from_secs(45), stream.read(&mut data)).await??;
        if n == 0 {
            return Ok(());
        }
        timeout(Duration::from_secs(15), stream.write_all(&data[..n])).await??;
    }
}

// Turn-based physical debug. Correlation starts at one for attach and
// increases for every operation. The inner stop, nonce and grant still apply.
pub(crate) struct DebugLink<'a> {
    pub stream: &'a mut tokio::net::TcpStream,
    id: Option<u64>,
    client: bool,
}

impl<'a> DebugLink<'a> {
    pub fn new(stream: &'a mut tokio::net::TcpStream, client: bool, v2: bool) -> Self {
        Self {
            stream,
            client,
            id: v2.then_some(1),
        }
    }
    pub async fn write(&mut self, frame: &Value) -> io::Result<()> {
        let Some(id) = self.id else {
            return send(self.stream, frame).await;
        };
        let mut data = vec![0; 16];
        serde_json::to_writer(&mut data, frame)?;
        if data.len() > CHUNK + 16 || id == 0 {
            return Err(invalid());
        }
        let length = (data.len() - 4) as u32;
        data[..4].copy_from_slice(&length.to_be_bytes());
        data[4] = if self.client { 4 } else { 5 };
        data[8..16].copy_from_slice(&id.to_be_bytes());
        timeout(Duration::from_secs(15), self.stream.write_all(&data)).await??;
        if !self.client {
            self.id = Some(id.checked_add(1).ok_or_else(invalid)?);
        }
        Ok(())
    }
    pub async fn read(&mut self, seconds: u64) -> io::Result<Value> {
        let Some(id) = self.id else {
            return receive(self.stream, seconds).await;
        };
        let kind = if self.client { 5 } else { 4 };
        let msg = timeout(Duration::from_secs(seconds), async {
            let length = self.stream.read_u32().await? as usize;
            if !(13..=CHUNK + 12).contains(&length)
                || self.stream.read_u32().await? != kind << 24
                || self.stream.read_u64().await? != id
            {
                return Err(invalid());
            }
            let mut data = vec![0; length - 12];
            self.stream.read_exact(&mut data).await?;
            let frame: Value = serde_json::from_slice(&data)?;
            if frame["v"] != 1 {
                return Err(invalid());
            }
            Ok(frame)
        })
        .await??;
        if self.client {
            self.id = Some(id.checked_add(1).ok_or_else(invalid)?);
        }
        Ok(msg)
    }
}

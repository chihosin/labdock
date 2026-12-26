use super::Session;
use crate::{hex, wire};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use std::io;
use tokio::net::TcpStream;

fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b))
}

fn register(session: &Session, id: usize) -> u32 {
    match id {
        0 => session.steps[0],
        13 => 0x20010000,
        15 => session.pc(0),
        25 => 1 << 24,
        _ => 0,
    }
}

fn memory(session: &Session, range: &str) -> Option<String> {
    let (addr, n) = range.split_once(',')?;
    let start = u64::from_str_radix(addr, 16).ok()?;
    let len = u64::from_str_radix(n, 16).ok()?;
    if session.running || len > 4096 {
        return None;
    }
    let end = start.checked_add(len)?;
    if start >= 8 && end <= 4104 {
        return Some(hex(&(start..end)
            .map(|i| if i % 2 == 0 { 1 } else { 0x30 })
            .collect::<Vec<u8>>()));
    }
    Session::ram(start, len).map(|data| hex(&data))
}

fn execute(session: &mut Session, packet: &[u8]) -> Option<String> {
    let Ok(s) = std::str::from_utf8(packet) else {
        return Some("E01".into());
    };
    if session.running {
        return Some("E16".into());
    }
    let answer = match s {
        "?" => "T05thread:1;",
        "QStartNoAckMode" | "Hg0" | "Hg1" | "Hc0" | "Hc1" | "Hc-1" | "T1" | "D" | "D;1" => "OK",
        "qC" => "QC1",
        "qfThreadInfo" => "m1",
        "qsThreadInfo" => "l",
        "qAttached" => "1",
        "vCont?" => "vCont;c;s",
        "g" => {
            let mut bytes = Vec::new();
            for i in 0..16 {
                bytes.extend(register(session, i).to_le_bytes())
            }
            bytes.extend([0; 100]);
            bytes.extend(register(session, 25).to_le_bytes());
            return Some(hex(&bytes));
        }
        "s" | "vCont;s" | "vCont;s:1" | "vCont;s:1;c" => {
            session.advance(0);
            "T05thread:1;"
        }
        "c" | "vCont;c" | "vCont;c:1" => {
            session.stop += 1;
            if let Some(addr) = session.breakpoint {
                for _ in 0..2048 {
                    session.advance(0);
                    if session.pc(0) == addr {
                        break;
                    }
                }
                "T05thread:1;"
            } else {
                session.running = true;
                return None;
            }
        }
        _ if s.starts_with("qSupported") => "PacketSize=4000;QStartNoAckMode+",
        _ if s.starts_with('m') => {
            return Some(memory(session, &s[1..]).unwrap_or_else(|| "E01".into()));
        }
        _ if s.starts_with('p') => {
            let Ok(id) = usize::from_str_radix(&s[1..], 16) else {
                return Some("E01".into());
            };
            if id < 16 || id == 25 {
                return Some(hex(&register(session, id).to_le_bytes()));
            }
            "E01"
        }
        _ if s.starts_with("Z1,") || s.starts_with("z1,") => {
            let Some((addr, "2")) = s[3..].split_once(',') else {
                return Some("E01".into());
            };
            let Ok(addr) = u32::from_str_radix(addr, 16) else {
                return Some("E01".into());
            };
            if !(8..4104).contains(&addr) || addr % 2 != 0 {
                return Some("E01".into());
            }
            if !session.set_breakpoint(addr, s.starts_with('Z')) {
                return Some("E01".into());
            }
            "OK"
        }
        _ if s.starts_with(['M', 'X', 'G', 'P', 'Z', 'z'])
            || s.starts_with("qRcmd")
            || s.starts_with("vFlash") =>
        {
            "E01"
        }
        _ => "",
    };
    Some(answer.to_string())
}

#[derive(Default)]
pub(super) struct Parser {
    bytes: Vec<u8>,
    no_ack: bool,
    previous: Vec<u8>,
}

impl Parser {
    fn feed(&mut self, byte: u8, session: &mut Session, out: &mut Vec<u8>) -> io::Result<bool> {
        self.parse(byte, out, |packet| {
            if packet == [3] {
                session.running = false;
                session.stop += 1;
                Some("T02thread:1;".to_owned())
            } else {
                execute(session, packet)
            }
        })
    }

    pub(super) fn parse(
        &mut self,
        byte: u8,
        out: &mut Vec<u8>,
        run: impl FnOnce(&[u8]) -> Option<String>,
    ) -> io::Result<bool> {
        if self.bytes.is_empty() {
            match byte {
                b'+' => return Ok(false),
                b'-' if !self.no_ack => {
                    out.extend(&self.previous);
                    return Ok(false);
                }
                3 => {
                    if let Some(response) = run(&[3]) {
                        self.reply(&response, out)
                    }
                    return Ok(false);
                }
                b'$' => {}
                _ => return Err(wire::invalid()),
            }
        }
        if self.bytes.len() >= 16388 {
            return Err(wire::invalid());
        }
        self.bytes.push(byte);
        let len = self.bytes.len();
        if len < 4 || self.bytes[len - 3] != b'#' {
            return Ok(false);
        }
        let body = &self.bytes[1..len - 3];
        let expected = std::str::from_utf8(&self.bytes[len - 2..])
            .ok()
            .filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|s| u8::from_str_radix(s, 16).ok());
        if Some(checksum(body)) != expected {
            self.bytes.clear();
            if self.no_ack {
                return Err(wire::invalid());
            }
            out.push(b'-');
            return Ok(false);
        }
        let mut packet = Vec::with_capacity(body.len());
        let mut iter = body.iter().copied();
        while let Some(b) = iter.next() {
            packet.push(if b == b'}' {
                iter.next().ok_or_else(wire::invalid)? ^ 0x20
            } else {
                b
            });
        }
        self.bytes.clear();
        if !self.no_ack {
            out.push(b'+')
        }
        if let Some(response) = run(&packet) {
            self.reply(&response, out);
            if packet == b"QStartNoAckMode" && response == "OK" {
                self.no_ack = true
            }
            return Ok(matches!(packet.as_slice(), b"D" | b"D;1") && response == "OK");
        }
        Ok(false)
    }

    pub(super) fn reply(&mut self, body: &str, out: &mut Vec<u8>) {
        self.previous = format!("${body}#{:02x}", checksum(body.as_bytes())).into_bytes();
        out.extend(&self.previous);
    }
}

pub(super) async fn serve(stream: &mut TcpStream, session: &mut Session) -> io::Result<()> {
    let mut parser = Parser::default();
    loop {
        let msg = wire::receive(stream, 45).await?;
        match msg["op"].as_str() {
            Some("ping") => wire::send(stream, &json!({"v":1,"event":"pong"})).await?,
            Some("write") => {
                let data = msg["data"]
                    .as_str()
                    .filter(|s| s.len() <= 65536)
                    .ok_or_else(wire::invalid)?;
                let mut out = Vec::new();
                let mut detach = false;
                for b in STANDARD.decode(data).map_err(|_| wire::invalid())? {
                    detach = parser.feed(b, session, &mut out)?;
                    if out.len() >= 16384 || detach {
                        send(stream, &out).await?;
                        out.clear();
                    }
                    if detach {
                        break;
                    }
                }
                if !out.is_empty() {
                    send(stream, &out).await?
                }
                if detach {
                    return wire::send(stream, &json!({"v":1,"event":"detached"})).await;
                }
            }
            Some("close") => return Ok(()),
            _ => return Err(wire::invalid()),
        }
    }
}
async fn send(stream: &mut TcpStream, bytes: &[u8]) -> io::Result<()> {
    wire::send(
        stream,
        &json!({"v":1,"event":"data","data":STANDARD.encode(bytes)}),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn breakpoint_overflow_keeps_the_first_stop() {
        let mut session = Session::new("fixture-arm").unwrap();
        for (packet, expected) in [
            ("Z1,c,2", "OK"),
            ("Z1,c,2", "OK"),
            ("Z1,e,2", "E01"),
            ("c", "T05thread:1;"),
            ("pf", "0c000000"),
            ("z1,c,2", "OK"),
            ("Z1,e,2", "OK"),
        ] {
            assert_eq!(
                execute(&mut session, packet.as_bytes()).as_deref(),
                Some(expected)
            );
        }
    }

    #[test]
    fn denied_and_corrupt_packets_do_not_advance() {
        let mut session = Session::new("fixture-arm").unwrap();
        let mut parser = Parser::default();
        let mut out = Vec::new();
        for b in b"$s#00" {
            parser.feed(*b, &mut session, &mut out).unwrap();
        }
        assert_eq!(out, b"-");
        // The additive checksum is 1. A sign is not a hex digit.
        out.clear();
        for b in b"$\x01#+1" {
            parser.feed(*b, &mut session, &mut out).unwrap();
        }
        assert_eq!(out, b"-");
        for body in [
            "M20000000,1:01",
            "X20000000,1:}A",
            "P0=01000000",
            "G00",
            "qRcmd,30",
            "Z0,8,2",
            "vFlashErase:0,4",
            "m40000000,4",
        ] {
            out.clear();
            for b in format!("${body}#{:02x}", checksum(body.as_bytes())).bytes() {
                parser.feed(b, &mut session, &mut out).unwrap();
            }
            assert!(out.starts_with(b"+$E01#"));
            assert_eq!(session.stop, 1);
        }
    }
}

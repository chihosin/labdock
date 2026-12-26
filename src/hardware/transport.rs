use crate::Result;
use serde::Deserialize;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    pub port: String,
    pub bus: u8,
    pub address: u8,
    pub serial_sha256: String,
    #[cfg_attr(target_os = "macos", allow(dead_code))] // Darwin binds the callout path.
    pub tty: u32,
}

impl Selection {
    pub fn matches(&self, observed: &[(&str, u8, u8, String)]) -> Result<usize> {
        if self.serial_sha256.len() != 64 || observed.iter().any(|item| item.3.len() != 64) {
            return Err("weak or missing USB identity".into());
        }
        let mut candidates = observed
            .iter()
            .enumerate()
            .filter(|(_, o)| o.3 == self.serial_sha256);
        let Some((index, (port, bus, address, _))) = candidates.next() else {
            return Err("missing hardware".into());
        };
        if candidates.next().is_some()
            || self.port != *port
            || self.bus != *bus
            || self.address != *address
            || observed
                .iter()
                .enumerate()
                .any(|(i, o)| i != index && (o.0 == *port || (o.1, o.2) == (*bus, *address)))
        {
            return Err("changed or ambiguous hardware".into());
        }
        Ok(index)
    }
}

pub(super) fn serial_matches(data: &[u8], serial: &str) -> bool {
    data.len() >= 4
        && data.len() == usize::from(data[0])
        && data[1] == 3
        && data[2..]
            .iter()
            .copied()
            .eq(serial.encode_utf16().flat_map(u16::to_le_bytes))
}

pub(super) fn vendor_layout(
    config: &nusb::descriptors::ConfigurationDescriptor<'_>,
    interface: u8,
    ep_out: u8,
    ep_in: u8,
) -> Result<Option<std::num::NonZeroU8>> {
    let mut candidates = config
        .interface_alt_settings()
        .filter(|i| i.interface_number() == interface);
    let iface = candidates.next().ok_or("no vendor interface")?;
    let hid = interface == 0 && iface.class() == 3;
    if candidates.next().is_some()
        || iface.alternate_setting() != 0
        || iface.num_endpoints() != 2
        || (!hid && iface.class() != 0xff)
        || (iface.subclass(), iface.protocol()) != if interface == 0 { (0, 0) } else { (255, 1) }
    {
        return Err("ambiguous or unexpected vendor interface".into());
    }
    let mut endpoints = iface.endpoints();
    let (Some(a), Some(b), None) = (endpoints.next(), endpoints.next(), endpoints.next()) else {
        return Err("unexpected endpoint count".into());
    };
    let mut pair = [a.address(), b.address()];
    pair.sort_unstable();
    let transfer = if hid {
        nusb::descriptors::TransferType::Interrupt
    } else {
        nusb::descriptors::TransferType::Bulk
    };
    if pair != [ep_out, ep_in]
        || [a, b]
            .iter()
            .any(|e| e.transfer_type() != transfer || e.max_packet_size() != 64)
    {
        return Err("unexpected probe endpoint layout".into());
    }
    if hid {
        return Ok(Some(iface.string_index().ok_or("unnamed HID interface")?));
    }
    Ok(None)
}

pub(super) fn info(id: u8, data: &[u8]) -> Result<u16> {
    match (id, data) {
        (0xf0, [0, 1, b, ..]) | (0xfe, [0, 1, b @ 1..=255, ..]) => Ok(*b as u16),
        (0xf0 | 0xff, [0, 2, lo, hi, ..]) => Ok(u16::from_le_bytes([*lo, *hi])),
        _ => Err("unexpected DAP_Info response".into()),
    }
}

pub(super) fn speed(data: &[u8]) -> Result<[u32; 3]> {
    let [1, n, ..] = data else {
        return Err("unsupported JTAG descriptor".into());
    };
    let mut tail = data
        .get(2..*n as usize)
        .ok_or("invalid descriptor length")?;
    let mut found = None;
    while !tail.is_empty() {
        let size = *tail.get(1).ok_or("short capability")? as usize;
        if size < 2 || size > tail.len() {
            return Err("invalid capability size".into());
        }
        let (cap, rest) = tail.split_at(size);
        tail = rest;
        if cap[0] == 1 {
            if found.is_some() || cap.len() != 8 {
                return Err("invalid JTAG speed".into());
            }
            let word = |i: usize| u16::from_le_bytes([cap[i], cap[i + 1]]) as u32;
            let (base, min, max) = (word(2) * 5, word(4), word(6));
            if base == 0 || min == 0 || max < min {
                return Err("invalid divider".into());
            }
            found = Some([base, min, max]);
        }
    }
    found.ok_or("missing JTAG clock capability".into())
}
use base64::{Engine, engine::general_purpose::STANDARD};
fn crc(data: &[u8]) -> u16 {
    let mut c = 0u16;
    for &b in data {
        c ^= (b as u16) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 {
                (c << 1) ^ 0x1021
            } else {
                c << 1
            };
        }
    }
    c
}

pub(super) fn echo_request(seq: u8, text: &[u8; 16]) -> Vec<u8> {
    let mut body = vec![0, 30, 8, 0, 0, 20, 0, 0, seq, 0, 0xa1, 0x61, b'd', 0x70];
    body.extend(text);
    body.extend(crc(&body[2..]).to_be_bytes());
    format!("\x06\t{}\n", STANDARD.encode(body)).into_bytes()
}

pub(super) fn echo_matches(line: &[u8], seq: u8, text: &[u8; 16]) -> bool {
    let Some(start) = line.windows(2).position(|w| w == b"\x06\t") else {
        return false;
    };
    let Ok(b) = STANDARD.decode(&line[start + 2..]) else {
        return false;
    };
    matches!(b.len(), 32 | 33)
        && b[..2] == [0, b.len() as u8 - 2]
        && b[2..10] == [9, 0, 0, b.len() as u8 - 12, 0, 0, seq, 0]
        && crc(&b[2..]) == 0
        && (b.len() == 32 && b[10] == 0xa1 || b.len() == 33 && b[10] == 0xbf && b[30] == 0xff)
        && b[11..14] == [0x61, b'r', 0x70]
        && &b[14..30] == text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_dap_info_with_exact_lengths() {
        assert_eq!(info(0xff, &[0, 2, 64, 0]).unwrap(), 64);
        assert_eq!(info(0xf0, &[0, 1, 1]).unwrap(), 1);
        assert!(info(0xfe, &[0, 1, 0]).is_err());
        assert!(info(0xff, &[0, 2, 64]).is_err());
        assert!(info(0xff, &[1, 2, 64, 0]).is_err());
        assert!(info(0x01, &[0, 1, 1]).is_err());
    }

    #[test]
    fn jtag_descriptor_is_bounded() {
        assert_eq!(
            speed(&[1, 10, 1, 8, 0x40, 0x1f, 1, 0, 255, 0]).unwrap(),
            [40000, 1, 255]
        );
        for invalid in [
            &[1, 3, 1][..],
            &[1, 4, 1, 0],
            &[1, 5, 1, 8, 0],
            &[0, 2],
            &[1, 10, 1, 8, 1, 0, 2, 0, 1, 0],
        ] {
            assert!(speed(invalid).is_err());
        }
    }

    #[test]
    fn stale_or_duplicate_usb_never_opens() {
        let sel = Selection {
            port: "1-1.1".into(),
            bus: 1,
            address: 3,
            serial_sha256: "a".repeat(64),
            tty: 257,
        };
        assert!(sel.matches(&[("1-1.1", 1, 3, "a".repeat(64))]).is_ok());
        let unique = [
            ("1-1.2", 1, 2, "b".repeat(64)),
            ("1-1.1", 1, 3, "a".repeat(64)),
        ];
        assert_eq!(sel.matches(&unique).unwrap(), 1);
        for other in [
            ("1-1.2", 1, 3, "a".repeat(64)),
            ("1-1.1", 1, 4, "a".repeat(64)),
            ("1-1.1", 1, 3, String::new()),
        ] {
            assert!(sel.matches(std::slice::from_ref(&other)).is_err());
            assert!(
                sel.matches(&[("1-1.1", 1, 3, "a".repeat(64)), other])
                    .is_err()
            );
        }
    }
}

#[test]
fn smp_echo_matches_sdk() {
    let text = b"abcdefghijklmnop";
    assert_eq!(
        echo_request(17, text),
        b"\x06\tAB4IAAAUAAARAKFhZHBhYmNkZWZnaGlqa2xtbm9wQdc=\n"
    );
    let reply = b"\x06\tAB8JAAAVAAARAL9hcnBhYmNkZWZnaGlqa2xtbm9w/4QC";
    assert!(echo_matches(reply, 17, text));
    assert!(!echo_matches(reply, 18, text));
    assert!(!echo_matches(reply, 17, b"abcdefghijklmnox"));
    assert!(!echo_matches(&reply[..40], 17, text));
    let mut bad = *reply;
    bad[44] = b'A';
    assert!(!echo_matches(&bad, 17, text));
}

pub(super) fn startup(line: &[u8]) -> bool {
    [
        b"*** Booting MCUboot ".as_slice(),
        b"*** Booting Zephyr OS ",
    ]
    .iter()
    .any(|prefix| {
        line.windows(prefix.len())
            .position(|s| s == *prefix)
            .is_some_and(|i| {
                let rest = &line[i + prefix.len()..];
                rest.len() > 4 && rest[1..].windows(4).any(|s| s == b" ***")
            })
    })
}

#[test]
fn only_complete_startup_markers_count() {
    assert!(startup(b"*** Booting MCUboot v2.0.0 ***"));
    assert!(startup(b"*** Booting Zephyr OS build v4 ***"));
    assert!(!startup(b"Booting"));
    assert!(!startup(b"*** Booting MCUboot "));
    assert!(!startup(b"MCUboot status OK"));
}

#[test]
fn read_would_block_after_ready_preserves_the_echo() {
    use std::{
        io::{self, Read, Write},
        os::{
            fd::{AsRawFd, RawFd},
            unix::net::UnixStream,
        },
    };
    struct Input(UnixStream, usize);
    impl AsRawFd for Input {
        fn as_raw_fd(&self) -> RawFd {
            self.0.as_raw_fd()
        }
    }
    impl Read for Input {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.1 += 1;
            match self.1 {
                1 => self.0.read(&mut buf[..8]),
                2 => Err(io::ErrorKind::WouldBlock.into()),
                _ => self.0.read(buf),
            }
        }
    }
    let (mut out, stream) = UnixStream::pair().unwrap();
    let mut f = Input(stream, 0);
    let bytes = b"\x06\tAB8JAAAVAAARAL9hcnBhYmNkZWZnaGlqa2xtbm9w/4QC\n";
    out.write_all(bytes).unwrap();
    assert_eq!(
        receive(&mut f, Some((17, *b"abcdefghijklmnop")), false)
            .unwrap()
            .0,
        bytes.len()
    );
}

pub(super) fn receive(
    f: &mut (impl std::io::Read + std::os::fd::AsRawFd),
    echo: Option<(u8, [u8; 16])>,
    boot: bool,
) -> Result<(usize, bool)> {
    use std::{
        io,
        time::{Duration, Instant},
    };
    let end = Instant::now()
        + Duration::from_secs(if echo.is_some() {
            2
        } else if boot {
            6
        } else {
            3
        });
    let mut line = Vec::with_capacity(256);
    let mut marker = false;
    let mut count = 0;
    let mut buffer = [0; 512];
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        let mut fd = libc::pollfd {
            fd: f.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let status = unsafe { libc::poll(&mut fd, 1, left.as_millis() as i32) };
        if status == 0 {
            break;
        }
        if status < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("tty poll: {error}").into());
        }
        if fd.revents != libc::POLLIN {
            return Err("tty gap".into());
        }
        let len = match f.read(&mut buffer) {
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(format!("tty read: {e}").into()),
        };
        if len == 0 {
            return Err("tty EOF".into());
        }
        count += len;
        if echo.is_some() || boot {
            for &b in &buffer[..len] {
                if b == b'\n' {
                    if echo.is_some_and(|(seq, text)| echo_matches(&line, seq, &text)) {
                        return Ok((count, false));
                    }
                    marker |= boot && startup(&line);
                    line.clear();
                } else {
                    if line.len() == 4096 {
                        line.clear()
                    }
                    line.push(b)
                }
            }
        }
    }
    if echo.is_some() {
        return Err("no validated OS echo, no replay".into());
    }
    Ok((count, marker))
}

#[test]
fn exact_vendor_endpoints_for_each_probe() {
    for (interface, sub, proto, out, input) in [(0, 0, 0, 1, 0x81), (2, 255, 1, 2, 0x83)] {
        let mut data = vec![
            9, 2, 0, 0, 1, 1, 0, 0x80, 50, 9, 4, interface, 0, 2, 255, sub, proto, 0, 7, 5, input,
            2, 64, 0, 0, 7, 5, out, 2, 64, 0, 0,
        ];
        let check = |mut bytes: Vec<u8>| {
            bytes[2] = bytes.len() as u8;
            let config = nusb::descriptors::ConfigurationDescriptor::new(&bytes).unwrap();
            vendor_layout(&config, interface, out, input).is_ok()
        };
        assert!(check(data.clone()));
        let mut hid = data.clone();
        hid[14] = 3;
        hid[17] = 4;
        hid[21] = 3;
        hid[28] = 3;
        assert_eq!(check(hid.clone()), interface == 0);
        hid[17] = 0;
        assert!(!check(hid));
        for i in [11, 12, 13, 14, 15, 16, 20, 21, 22, 27, 28, 29] {
            data[i] ^= 1;
            assert!(!check(data.clone()), "accepted changed USB field at {i}");
            data[i] ^= 1;
        }
        let mut duplicate = data.clone();
        duplicate.extend_from_slice(&data[9..]);
        assert!(!check(duplicate.clone()));
        duplicate[data.len() + 3] = 1;
        assert!(!check(duplicate));
        data.extend([7, 5, 0x84, 3, 16, 0, 1]);
        assert!(!check(data));
    }
}

pub(super) fn submit_echo(
    f: &impl std::os::fd::AsRawFd,
    size: usize,
    until: std::time::Instant,
    mut write: impl FnMut() -> std::io::Result<usize>,
) -> Result<u32> {
    use std::{
        io,
        time::{Duration, Instant},
    };
    let mut waits = 0;
    let mut ready = libc::pollfd {
        fd: f.as_raw_fd(),
        events: libc::POLLOUT,
        revents: 0,
    };
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        let ms = left.as_millis().min(i32::MAX as u128) as i32;
        if ms == 0
            || unsafe { libc::poll(&mut ready, 1, ms) } != 1
            || ready.revents != libc::POLLOUT
            || Instant::now() >= until
        {
            break;
        }
        match write() {
            Ok(n) if n == size => return Ok(waits),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                waits += 1;
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(_) => return Err("short submission, no replay".into()),
            Err(e) => return Err(format!("echo submission failed, no replay: {e}").into()),
        }
    }
    Err("tty write deadline or gap".into())
}

#[test]
fn writable_race_does_not_duplicate_submitted_frames() {
    use std::{
        io,
        os::unix::net::UnixStream,
        time::{Duration, Instant},
    };
    let (stream, _peer) = UnixStream::pair().unwrap();
    let mut calls = 0;
    let until = Instant::now() + Duration::from_secs(1);
    let waits = submit_echo(&stream, 4, until, || {
        calls += 1;
        if calls == 1 {
            Err(io::ErrorKind::WouldBlock.into())
        } else {
            Ok(4)
        }
    })
    .unwrap();
    assert_eq!((calls, waits), (2, 1));
    for accepted in [
        Ok(0),
        Ok(2),
        Err(io::Error::from(io::ErrorKind::BrokenPipe)),
    ] {
        let mut result = Some(accepted);
        assert!(submit_echo(&stream, 4, until, || result.take().unwrap()).is_err());
        assert!(result.is_none());
    }
    assert!(submit_echo(&stream, 4, Instant::now(), || panic!("late write")).is_err());
}

#[test]
fn opened_usb_serial_requires_exact_descriptor() {
    let serial = "ab:cd:01:23:45:67";
    let mut data = vec![36, 3];
    data.extend(serial.encode_utf16().flat_map(u16::to_le_bytes));
    assert!(serial_matches(&data, serial));
    assert!(!serial_matches(&data, "ab:cd:01:23:45:68"));
    assert!(!serial_matches(&data[..35], serial));
    data.push(0);
    assert!(!serial_matches(&data, serial));
    data.pop();
    data[1] = 2;
    assert!(!serial_matches(&data, serial));
}

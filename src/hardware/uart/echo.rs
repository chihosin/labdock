use crate::Result;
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

fn echo_matches(line: &[u8], seq: u8, text: &[u8; 16]) -> bool {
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

fn startup(line: &[u8]) -> bool {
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

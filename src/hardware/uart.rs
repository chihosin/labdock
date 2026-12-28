mod echo;
use crate::{Result, serial::Profile};
use echo::{echo_request, receive, submit_echo};
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::Path,
    time::Instant,
};

fn lines(f: &File) -> io::Result<i32> {
    let mut flags = 0;
    if unsafe { libc::ioctl(f.as_raw_fd(), libc::TIOCMGET, &mut flags) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(flags & (libc::TIOCM_DTR | libc::TIOCM_RTS))
}

use super::terminal::{apply, identical, settings};

pub(super) fn inspect(path: &Path, verify: impl Fn(&File) -> Result<()>) -> Result<Value> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| format!("tty open: {e}"))?;
    f.try_lock().map_err(|e| format!("tty lock: {e}"))?;
    verify(&f)?;
    let value = settings(&f)?;
    let flags = lines(&f)?;
    let same = identical(&value, &settings(&f)?) && flags == lines(&f)?;
    if !same || flags != (libc::TIOCM_DTR | libc::TIOCM_RTS) {
        return Err("unexpected line state".into());
    }
    Ok(
        json!({"operation":"r2-inspect","dtr_rts_during_open":flags,"baud_code":unsafe{libc::cfgetospeed(&value)},
        "canonical":value.c_lflag&libc::ICANON!=0,"echo":value.c_lflag&libc::ECHO!=0,"stable":same}),
    )
}

pub(super) fn run(
    path: &Path,
    baud: Option<u32>,
    verify: impl Fn(&File) -> Result<()>,
) -> Result<Value> {
    session(path, baud, verify, |f| {
        if let Some(rate) = baud {
            let mut samples = vec![];
            let mut blocked = 0;
            for seq in 1..=20 {
                let nonce = uuid::Uuid::new_v4().simple().to_string();
                let text = nonce.as_bytes()[..16].try_into().unwrap();
                let request = echo_request(seq, text);
                let now = Instant::now();
                blocked += submit_echo(
                    &*f,
                    request.len(),
                    now + std::time::Duration::from_secs(2),
                    || (&*f).write(&request),
                )
                .map_err(|e| format!("tty submission {seq}: {e}"))?;
                receive(f, Some((seq, *text)), false)
                    .map_err(|e| format!("tty frame {seq}: {e}"))?;
                samples.push(now.elapsed().as_nanos());
            }
            Ok(json!({"operation":"r2-echo","baud":rate,"ns":samples,"would_block":blocked}))
        } else {
            let (bytes, _) = receive(f, None, false)?;
            Ok(json!({"operation":"c6-listen","bytes":bytes}))
        }
    })
}

pub(super) fn observe_boot(
    path: &Path,
    verify: impl Fn(&File) -> Result<()>,
    reset: impl FnOnce() -> Result<Value>,
) -> Result<Value> {
    session(path, Some(115200), verify, |f| {
        if unsafe { libc::tcflush(f.as_raw_fd(), libc::TCIFLUSH) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        let mut report = reset()?;
        let (bytes, marker) = receive(f, None, true)?;
        report["startup_marker"] = json!(marker);
        report["bytes_observed"] = json!(bytes);
        Ok(report)
    })
}

fn session(
    path: &Path,
    baud: Option<u32>,
    verify: impl Fn(&File) -> Result<()>,
    action: impl FnOnce(&mut File) -> Result<Value>,
) -> Result<Value> {
    let mut port = Port::open(path, baud, false, false, Profile::R2, &verify)?;
    let report = action(&mut port.file);
    port.restore()?;
    verify(&port.file)?;
    let mut report = report?;
    report["initial_baud_code"] = json!(unsafe { libc::cfgetospeed(&port.original) });
    report["termios_restored"] = json!(true);
    report["dtr_rts_during_open"] = json!(port.expected);
    Ok(report)
}

pub(super) struct Port {
    pub file: File,
    original: libc::termios,
    expected: Option<i32>,
    controlled: bool,
    flow: bool,
    restored: bool,
}

impl Port {
    pub fn open(
        path: &Path,
        baud: Option<u32>,
        even: bool,
        rtscts: bool,
        profile: Profile,
        verify: impl Fn(&File) -> Result<()>,
    ) -> Result<Self> {
        if baud.is_some_and(|baud| !(crate::serial::Line { baud, even, rtscts }).allowed(profile)) {
            return Err("unsupported R2 UART profile".into());
        }
        let f = OpenOptions::new()
            .read(true)
            .write(baud.is_some())
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_NOFOLLOW)
            .open(path)
            .map_err(|e| format!("tty open: {e}"))?;
        f.try_lock().map_err(|e| format!("tty lock: {e}"))?;
        verify(&f)?;
        // Many USB serial drivers and PTYs have no modem status ioctl.
        let initial = match lines(&f) {
            Ok(bits) => Some(bits),
            Err(e)
                if profile == Profile::Automatic
                    && matches!(
                        e.raw_os_error(),
                        Some(libc::ENOTTY | libc::EINVAL | libc::EOPNOTSUPP)
                    ) =>
            {
                None
            }
            Err(e) => return Err(e.into()),
        };
        let original = settings(&f)?;
        let mut raw = original;
        if profile != Profile::Automatic
            && (unsafe { libc::cfgetospeed(&original) } == libc::B0
                || original.c_cflag & libc::CRTSCTS != 0
                || initial != Some(libc::TIOCM_DTR | libc::TIOCM_RTS))
        {
            return Err("unexpected line state".into());
        }
        super::terminal::configure(&mut raw, baud, even)?;
        if rtscts {
            raw.c_cflag |= libc::CRTSCTS;
        }
        if unsafe { libc::ioctl(f.as_raw_fd(), libc::TIOCEXCL as _) } < 0 {
            return Err(io::Error::last_os_error().into());
        }
        let port = Self {
            file: f,
            original,
            expected: initial,
            controlled: false,
            flow: rtscts,
            restored: false,
        };
        apply(&port.file, &raw)?;
        let actual = settings(&port.file)?;
        if !identical(&raw, &actual) || !port.lines_unchanged()? {
            return Err("line change not confirmed".into());
        }
        verify(&port.file)?;
        Ok(port)
    }

    fn lines_unchanged(&self) -> io::Result<bool> {
        match self.expected {
            Some(flags) => {
                let mask = if self.flow {
                    libc::TIOCM_DTR
                } else {
                    libc::TIOCM_DTR | libc::TIOCM_RTS
                };
                Ok((lines(&self.file)? ^ flags) & mask == 0)
            }
            None => Ok(true),
        }
    }

    pub fn report(&self, line: crate::serial::Line) -> Value {
        let mut value = line.settings();
        if let Some(bits) = self.expected {
            value["dtr"] = json!(bits & libc::TIOCM_DTR != 0);
            if !self.flow {
                value["rts"] = json!(bits & libc::TIOCM_RTS != 0);
            }
        }
        value
    }

    pub fn set_lines(&mut self, settings: &Value) -> Result<()> {
        if self.flow {
            return Err("hardware flow owns RTS".into());
        }
        let mut bits = self.expected.ok_or("modem lines unavailable")?;
        for (name, bit) in [("dtr", libc::TIOCM_DTR), ("rts", libc::TIOCM_RTS)] {
            if let Some(on) = settings.get(name).and_then(Value::as_bool) {
                if on {
                    bits |= bit;
                } else {
                    bits &= !bit;
                }
            }
        }
        self.controlled = true;
        if unsafe { libc::ioctl(self.file.as_raw_fd(), libc::TIOCMSET, &bits) } < 0 {
            return Err(io::Error::last_os_error().into());
        }
        self.expected = Some(bits);
        if !self.lines_unchanged()? {
            return Err("modem line readback differs".into());
        }
        Ok(())
    }

    pub fn configure(&mut self, line: crate::serial::Line) -> Result<()> {
        let mut queued = 0i32;
        if unsafe { libc::ioctl(self.file.as_raw_fd(), libc::TIOCOUTQ, &mut queued) } != 0
            || queued != 0
            || !self.lines_unchanged()?
        {
            return Err("unsafe line transition".into());
        }
        let mut raw = self.original;
        super::terminal::configure(&mut raw, Some(line.baud), line.even)?;
        if line.rtscts {
            if self.controlled {
                return Err("manual modem control active".into());
            }
            raw.c_cflag |= libc::CRTSCTS;
        }
        apply(&self.file, &raw)?;
        let previous = self.flow;
        self.flow = line.rtscts;
        if previous
            && !self.flow
            && let Some(flags) = self.expected
        {
            self.expected =
                Some((flags & !libc::TIOCM_RTS) | (lines(&self.file)? & libc::TIOCM_RTS));
        }
        if !identical(&raw, &settings(&self.file)?) || !self.lines_unchanged()? {
            return Err("line change not confirmed".into());
        }
        Ok(())
    }

    pub fn restore(&mut self) -> Result<()> {
        // Never leave an interrupted reset holding EN or BOOT low.
        if self.controlled && !matches!(lines(&self.file), Ok(0)) {
            self.set_lines(&json!({"dtr":false,"rts":false}))?;
        }
        if self.controlled {
            self.expected = Some(0);
        }
        apply(&self.file, &self.original)?;
        let restored = settings(&self.file)?;
        if !identical(&self.original, &restored) || !self.lines_unchanged()? {
            return Err("terminal restoration unconfirmed".into());
        }
        self.restored = true;
        Ok(())
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        if !self.restored && self.restore().is_err() {
            eprintln!("terminal restoration unconfirmed")
        }
        // A PTY master or another existing descriptor can keep the tty alive.
        unsafe { libc::ioctl(self.file.as_raw_fd(), libc::TIOCNXCL as _) };
    }
}

#[test]
fn automatic_pty_is_exclusive_and_reusable_after_disconnect() {
    use std::os::fd::FromRawFd;
    let (mut master, mut slave) = (0, 0);
    let mut name = [0 as libc::c_char; 1024];
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                name.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        },
        0
    );
    let _master = unsafe { File::from_raw_fd(master) };
    let path = Path::new(
        unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) }
            .to_str()
            .unwrap(),
    );
    let slave = unsafe { File::from_raw_fd(slave) };
    let saved = settings(&slave).unwrap();
    drop(slave);
    for baud in [115200, 9600] {
        let mut port = Port::open(path, Some(baud), false, false, Profile::Automatic, |_| {
            Ok(())
        })
        .unwrap();
        assert!(
            Port::open(path, Some(baud), false, false, Profile::Automatic, |_| Ok(
                ()
            ))
            .is_err()
        );
        port.configure(crate::serial::Line {
            baud: 19200,
            even: false,
            rtscts: false,
        })
        .unwrap();
        drop(port);
        assert!(identical(
            &saved,
            &settings(&File::open(path).unwrap()).unwrap()
        ));
    }
}

// Only report overruns when the driver provides a counter. Losing a previously
// readable counter also invalidates the stream's continuity.
pub(crate) fn overruns(file: &std::fs::File) -> Option<(i32, i32)> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        // linux/serial.h serial_icounter_struct, including reserved[9].
        let mut counters = [0_i32; 20];
        if unsafe { libc::ioctl(file.as_raw_fd(), libc::TIOCGICOUNT, counters.as_mut_ptr()) } == 0 {
            return Some((counters[7], counters[10]));
        }
    }
    let _ = file;
    None
}

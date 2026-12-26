use super::{binding::Binding, terminal};
use crate::Result;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    time::{Duration, Instant},
};

pub struct Port<'a> {
    file: File,
    binding: &'a Binding,
    input: std::collections::VecDeque<u8>,
}

impl Drop for Port<'_> {
    fn drop(&mut self) {
        // Another open descriptor can keep TIOCEXCL in effect after close.
        unsafe { libc::ioctl(self.file.as_raw_fd(), libc::TIOCNXCL as _) };
    }
}

pub fn run<T>(binding: &Binding, action: impl FnOnce(&mut Port) -> Result<T>) -> Result<T> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(&binding.tty)?;
    file.try_lock()?;
    binding.verify(&file)?;
    if unsafe { libc::ioctl(file.as_raw_fd(), libc::TIOCEXCL as _) } < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut port = Port {
        file,
        binding,
        input: Default::default(),
    };
    let original = terminal::settings(&port.file)?;
    let initial = port.modem()?;
    if initial != libc::TIOCM_DTR | libc::TIOCM_RTS
        || original.c_cflag & libc::CRTSCTS != 0
        || unsafe { libc::cfgetospeed(&original) } == libc::B0
    {
        return Err("unexpected tty".into());
    }
    let mut raw = original;
    terminal::configure(&mut raw, None, false)?;
    terminal::apply(&port.file, &raw)?;
    let result = (|| {
        port.verify()?;
        if !terminal::identical(&terminal::settings(&port.file)?, &raw) || port.modem()? != initial
        {
            return Err("raw mode".into());
        }
        action(&mut port)
    })();
    let lines = port.modem().and_then(|current| {
        if current != initial {
            port.lines(initial)?;
        }
        Ok(())
    });
    terminal::apply(&port.file, &original)?;
    lines?;
    if !terminal::identical(&terminal::settings(&port.file)?, &original) || port.modem()? != initial
    {
        return Err("restore unconfirmed".into());
    }
    port.verify()?;
    eprintln!("tty restored");
    result
}

impl Port<'_> {
    pub fn verify(&self) -> Result<()> {
        self.binding.verify(&self.file)
    }
    fn modem(&self) -> Result<i32> {
        let mut flags = 0;
        if unsafe { libc::ioctl(self.file.as_raw_fd(), libc::TIOCMGET, &mut flags) } < 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(flags & (libc::TIOCM_DTR | libc::TIOCM_RTS))
    }
    pub fn lines(&self, flags: i32) -> Result<()> {
        self.verify()?;
        if unsafe { libc::ioctl(self.file.as_raw_fd(), libc::TIOCMSET, &flags) } < 0
            || self.modem()? != flags
        {
            return Err("line change unconfirmed".into());
        }
        Ok(())
    }
    pub fn clear_input(&self) -> Result<()> {
        if unsafe { libc::tcflush(self.file.as_raw_fd(), libc::TCIFLUSH) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }
    pub fn boot_bytes(&mut self) -> Result<Vec<u8>> {
        self.verify()?;
        let mut buf = [0; 4096];
        let mut used = 0;
        while used < buf.len() {
            match self.file.read(&mut buf[used..]) {
                Ok(0) => return Err("CDC closed during boot".into()),
                Ok(n) => used += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(buf[..used].to_vec())
    }
    pub fn send(&mut self, data: &[u8]) -> Result<()> {
        self.verify()?;
        if self.file.write(data)? != data.len() {
            return Err("partial submission".into());
        }
        Ok(())
    }
    pub(crate) fn byte(&mut self, end: Instant) -> Result<u8> {
        if let Some(b) = self.input.pop_front() {
            return Ok(b);
        }
        let mut poll = libc::pollfd {
            fd: self.file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let remaining = end.saturating_duration_since(Instant::now()).as_millis() as i32;
        if remaining <= 0 {
            return Err("serial timeout".into());
        }
        match unsafe { libc::poll(&mut poll, 1, remaining) } {
            -1 => return Err(io::Error::last_os_error().into()),
            0 => return Err("serial timeout".into()),
            1 if poll.revents == libc::POLLIN => (),
            _ => return Err(format!("serial gap, poll flags {:#x}", poll.revents).into()),
        }
        let mut data = [0; 512];
        let n = self.file.read(&mut data)?;
        if n == 0 {
            return Err("serial EOF".into());
        }
        self.input.extend(&data[1..n]);
        Ok(data[0])
    }
    pub fn reply(&mut self) -> Result<Vec<u8>> {
        let end = Instant::now() + Duration::from_secs(6);
        super::rom::read_reply(|| self.byte(end))
    }
}

pub fn heartbeat(port: &mut Port) -> Result<[u32; 4]> {
    port.send(b"Q")?;
    let end = Instant::now() + Duration::from_millis(750);
    let mut raw = [0; 16];
    for b in &mut raw {
        *b = port.byte(end)?;
    }
    Ok(std::array::from_fn(|i| {
        u32::from_le_bytes(raw[i * 4..][..4].try_into().unwrap())
    }))
}

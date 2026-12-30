// SPDX-License-Identifier: GPL-3.0-or-later
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_serial::{SerialPort, SerialStream};

pub(super) struct Pty {
    master: SerialStream,
    // Keep the raw slave alive before the tool opens it. Its first input
    // proves attachment. After that only the tool should hold the slave open.
    bootstrap: Option<SerialStream>,
}

impl Pty {
    pub fn open() -> crate::Result<(Self, String)> {
        let (master, slave) = SerialStream::pair()?;
        let path = slave.name().ok_or("PTY has no slave name")?;
        Ok((
            Self {
                master,
                bootstrap: Some(slave),
            },
            path,
        ))
    }

    #[cfg(target_os = "linux")]
    fn hung_up(&self) -> bool {
        use std::os::fd::AsRawFd;
        let mut fd = libc::pollfd {
            fd: self.master.as_raw_fd(),
            events: 0,
            revents: 0,
        };
        // Linux can still accept writes on a master after the last slave
        // closes. A zero-time poll checks HUP without consuming input.
        unsafe { libc::poll(&mut fd, 1, 0) > 0 && fd.revents & libc::POLLHUP != 0 }
    }
}

impl AsyncRead for Pty {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let result = Pin::new(&mut self.master).poll_read(cx, buf);
        if buf.filled().len() > before {
            self.bootstrap.take();
        }
        #[cfg(target_os = "linux")]
        if let Poll::Ready(Err(error)) = &result
            && error.raw_os_error() == Some(libc::EIO)
            && self.hung_up()
        {
            return Poll::Ready(Ok(()));
        }
        result
    }
}

impl AsyncWrite for Pty {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        #[cfg(target_os = "linux")]
        if self.bootstrap.is_none() && self.hung_up() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        Pin::new(&mut self.master).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.master).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.master).poll_shutdown(cx)
    }
}

"""Prepare a disposable source copy for the two-PTY experiment. Never ship it."""

import sys
from pathlib import Path

root = Path(sys.argv[1]).resolve()
if root == Path(__file__).resolve().parents[3] or not (root / ".lab-copy").is_file():
    raise SystemExit("expected a disposable .lab-copy source tree")
service = root / "src/service.rs"
s = service.read_text().replace(
    ".filter(|_| physical)\n        .map(|dir| crate::management",
    ".filter(|_| physical || require_pairing)\n        .map(|dir| crate::management",
)
a = s.index(
    '        if !addr.ip().is_loopback() {\n            return Err("fixture service'
)
b = s.index("    };", a)
service.write_text(
    s[:a]
    + "        crate::network::listen(addr, storage.wait_network).await?\n"
    + s[b:]
)
host = root / "src/host.rs"
host.write_text(
    host.read_text().replace(
        '    #[arg(long, conflicts_with = "fixture_only")]\n    /// Require',
        "    #[arg(long)]\n    /// Require",
    )
)
serial = root / "src/serial.rs"
s = serial.read_text()
i = s.index("    trace::send(stream,", s.index("pub async fn echo("))
s = (
    s[:i]
    + """
    if std::env::var_os("TEST_DROP_READY").is_some() {
        return Ok(());
    }
"""
    + s[i:]
)
i = s.index("    loop {", s.index("pub async fn echo("))
serial.write_text(
    s[:i]
    + """
    if let Ok(path) = std::env::var("TEST_PTY") {
        use std::os::unix::fs::OpenOptionsExt;
        let fd = std::fs::OpenOptions::new().read(true).write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY).open(path)?;
        let port = unsafe { tokio::io::unix::AsyncFd::register(fd)? };
        return forward(stream, &port, &lease, None, || true, false, |s| Ok(s.clone())).await;
    }
"""
    + s[i:]
)

use crate::{Result, management, wire};
use serde_json::Value;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::{io, time::Duration};
use tokio::net::{TcpListener, TcpStream};

pub(crate) async fn connect(addr: &str) -> io::Result<TcpStream> {
    let mut socket = dial(addr).await?;
    management::authenticate(&mut socket).await?;
    Ok(socket)
}
pub(crate) async fn dial(addr: &str) -> io::Result<TcpStream> {
    let socket = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(addr)).await??;
    socket.set_nodelay(true)?;
    Ok(socket)
}

pub(crate) async fn request(addr: &str, msg: Value) -> Result<Value> {
    let mut stream = connect(addr).await?;
    wire::send(&mut stream, &msg).await?;
    let response = wire::receive(&mut stream, 30).await?;
    if response["event"] == "error" {
        return Err(response.to_string().into());
    }
    Ok(response)
}

pub(crate) fn tailnet_v4(ip: Ipv4Addr) -> bool {
    let [first, second, ..] = ip.octets();
    first == 100 && (64..128).contains(&second)
}

pub fn validate_address(bind: SocketAddr) -> Result<()> {
    match bind.ip() {
        ip if ip.is_loopback() => Ok(()),
        IpAddr::V4(ip) if tailnet_v4(ip) => Ok(()),
        _ => Err("use loopback or a local Tailscale address".into()),
    }
}

pub const NETWORK_CHECK: std::time::Duration = std::time::Duration::from_secs(2);

pub async fn listen(bind: SocketAddr, wait: bool) -> Result<(TcpListener, Option<u32>)> {
    if bind.ip().is_loopback() {
        let listener = if bind.is_ipv4() {
            listen_v4(tokio::net::TcpSocket::new_v4()?, bind)?
        } else {
            TcpListener::bind(bind).await?
        };
        return Ok((listener, None));
    }
    loop {
        if let Some(index) = interface(bind)? {
            return Ok((tunnel_listener(bind, index)?, Some(index)));
        }
        if !wait {
            #[cfg(target_os = "linux")]
            return Err("address missing from tailscale0".into());
            #[cfg(target_os = "macos")]
            return Err("address missing from tunnel".into());
        }
        tokio::time::sleep(NETWORK_CHECK).await;
    }
}

// A replacement tunnel can have the same name and address but a new index.
// Keep the old listener until the new socket is bound and verified.
pub fn refresh(listener: &mut TcpListener, index: &mut u32) -> Result<()> {
    #[cfg(target_os = "linux")]
    if unsafe { libc::if_nametoindex(c"tailscale0".as_ptr()) } == *index {
        return Ok(());
    }
    let bind = listener.local_addr()?;
    if let Some(next) = interface(bind)?
        && next != *index
    {
        *listener = tunnel_listener(bind, next)?;
        *index = next;
    }
    Ok(())
}

fn tunnel_listener(bind: SocketAddr, index: u32) -> Result<TcpListener> {
    let socket = tokio::net::TcpSocket::new_v4()?;
    bind_tunnel(&socket, index)?;
    let listener = listen_v4(socket, bind)?;
    if interface(bind)? != Some(index) {
        return Err("tunnel changed".into());
    }
    Ok(listener)
}

fn bind_tunnel(socket: &impl std::os::fd::AsRawFd, _index: u32) -> Result<()> {
    #[cfg(target_os = "linux")]
    let rc = unsafe {
        let dev = c"tailscale0";
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_BINDTODEVICE,
            dev.as_ptr().cast(),
            dev.to_bytes_with_nul().len() as _,
        )
    };
    #[cfg(target_os = "macos")]
    let rc = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::IPPROTO_IP,
            libc::IP_BOUND_IF,
            (&_index as *const u32).cast(),
            4,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(feature = "quic")]
pub(crate) fn udp(bind: SocketAddr, index: Option<u32>) -> Result<std::net::UdpSocket> {
    validate_address(bind)?;
    let socket = socket2::Socket::new(
        socket2::Domain::for_address(bind),
        socket2::Type::DGRAM,
        None,
    )?;
    if !bind.ip().is_loopback() {
        bind_tunnel(&socket, index.ok_or("missing tunnel")?)?;
    }
    socket.set_nonblocking(true)?;
    socket.bind(&bind.into())?;
    if interface(bind)? != index {
        return Err("tunnel changed".into());
    }
    Ok(socket.into())
}

pub(crate) fn interface(bind: SocketAddr) -> Result<Option<u32>> {
    let mut list = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut node = list;
    let mut found = None;
    while !node.is_null() {
        let item = unsafe { &*node };
        if !item.ifa_addr.is_null() && unsafe { (*item.ifa_addr).sa_family as i32 == libc::AF_INET }
        {
            let addr = unsafe { &*item.ifa_addr.cast::<libc::sockaddr_in>() };
            if bind.ip() == Ipv4Addr::from(addr.sin_addr.s_addr.to_ne_bytes()) {
                let name = unsafe { std::ffi::CStr::from_ptr(item.ifa_name) };
                #[cfg(target_os = "linux")]
                let allowed = name == c"tailscale0";
                #[cfg(target_os = "macos")]
                let allowed = name
                    .to_bytes()
                    .strip_prefix(b"utun")
                    .is_some_and(|n| !n.is_empty() && n.iter().all(u8::is_ascii_digit));
                let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
                if !allowed || found.is_some() || index == 0 {
                    found = None;
                    break;
                }
                found = Some(index)
            }
        }
        node = item.ifa_next;
    }
    unsafe { libc::freeifaddrs(list) };
    Ok(found)
}
fn listen_v4(socket: tokio::net::TcpSocket, bind: SocketAddr) -> Result<TcpListener> {
    // The server actively closes short inventory requests. Permit restart
    // while those connections linger, never a second listener (SO_REUSEPORT).
    socket.set_reuseaddr(true)?;
    socket.bind(bind)?;
    Ok(socket.listen(24)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn restart_after_active_close_still_refuses_live_owner() {
        use tokio::io::AsyncReadExt;
        let (first, interface) = listen("127.0.0.1:0".parse().unwrap(), false).await.unwrap();
        assert_eq!(interface, None);
        let address = first.local_addr().unwrap();
        assert!(listen(address, false).await.is_err());
        let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
        drop(first.accept().await.unwrap());
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
        drop(client);
        drop(first);
        let (restored, _) = listen(address, false).await.unwrap();
        assert_eq!(restored.local_addr().unwrap(), address);
    }

    #[test]
    fn only_loopback_and_tailnet_addresses() {
        assert!(validate_address("100.64.1.1:0".parse().unwrap()).is_ok());
        assert!(validate_address("127.0.0.1:0".parse().unwrap()).is_ok());
        assert!(validate_address("100.128.0.1:0".parse().unwrap()).is_err());
        assert!(validate_address("0.0.0.0:48200".parse().unwrap()).is_err());
        assert!(validate_address("192.168.0.1:48200".parse().unwrap()).is_err());
    }
}

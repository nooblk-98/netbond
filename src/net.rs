//! Finding network adapters and pinning a UDP socket to one of them.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};

use netdev::interface::state::OperState;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;

const BUFFER: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Adapter {
    /// What a person calls it ("Wi-Fi", "Ethernet", "eth0").
    pub name: String,
    pub system_name: String,
    pub index: u32,
    pub ip: Ipv4Addr,
    pub up: bool,
    /// Has its own way to the internet.
    pub gateway: Option<Ipv4Addr>,
}

impl Adapter {
    pub fn matches(&self, wanted: &str) -> bool {
        self.name.eq_ignore_ascii_case(wanted) || self.system_name == wanted
    }
}

/// Every adapter with a usable IPv4 address, except loopback and our own tunnel.
pub fn adapters() -> Vec<Adapter> {
    netdev::get_interfaces()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| {
            let ip = i
                .ipv4
                .iter()
                .map(|net| net.addr())
                .find(|ip| !ip.is_link_local() && !ip.is_unspecified())?;
            let name = i.friendly_name.clone().unwrap_or_else(|| i.name.clone());
            if name == crate::device::NAME {
                return None;
            }
            Some(Adapter {
                name,
                system_name: i.name.clone(),
                index: i.index,
                ip,
                up: i.oper_state == OperState::Up,
                gateway: i.gateway.as_ref().and_then(|g| g.ipv4.first().copied()),
            })
        })
        .collect()
}

/// A socket whose traffic leaves through `adapter`, whatever the routing table
/// says is the best way.
pub fn socket_on(adapter: &Adapter, server: SocketAddr) -> io::Result<UdpSocket> {
    let socket = new_socket()?;
    pin(&socket, adapter)?;
    socket.bind(&SocketAddr::from((adapter.ip, 0)).into())?;
    socket.connect(&server.into())?;
    UdpSocket::from_std(socket.into())
}

pub fn listening_socket(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = new_socket()?;
    socket.bind(&address.into())?;
    UdpSocket::from_std(socket.into())
}

fn new_socket() -> io::Result<Socket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_nonblocking(true)?;
    // Best effort: the OS may cap these.
    let _ = socket.set_send_buffer_size(BUFFER);
    let _ = socket.set_recv_buffer_size(BUFFER);
    Ok(socket)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn pin(socket: &Socket, adapter: &Adapter) -> io::Result<()> {
    socket.bind_device(Some(adapter.system_name.as_bytes()))
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn pin(socket: &Socket, adapter: &Adapter) -> io::Result<()> {
    socket.bind_device_by_index_v4(std::num::NonZeroU32::new(adapter.index))
}

#[cfg(windows)]
fn pin(socket: &Socket, adapter: &Adapter) -> io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        setsockopt, IPPROTO_IP, IP_UNICAST_IF, SOCKET_ERROR,
    };

    // Windows wants the interface index in network byte order here.
    let index = adapter.index.to_be();
    // SAFETY: the socket is open and the value is a 4-byte integer as required.
    let result = unsafe {
        setsockopt(
            socket.as_raw_socket() as _,
            IPPROTO_IP,
            IP_UNICAST_IF,
            (&raw const index).cast(),
            size_of_val(&index) as i32,
        )
    };
    if result == SOCKET_ERROR {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

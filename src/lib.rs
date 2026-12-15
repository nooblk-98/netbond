//! netbond: bonds several internet links into one tunnel to your own server.
//!
//! `crypto`, `path`, `reorder` and `session` contain no I/O and work on any OS.
//! `net` and `device` hold the OS-specific parts.

pub mod client;
pub mod crypto;
pub mod device;
pub mod net;
pub mod path;
pub mod reorder;
pub mod server;
pub mod session;

/// Inner tunnel MTU. Low enough to fit PPPoE and mobile links after overhead.
pub const TUNNEL_MTU: u16 = 1300;
pub const SERVER_IP: std::net::Ipv4Addr = std::net::Ipv4Addr::new(10, 77, 0, 1);
pub const CLIENT_IP: std::net::Ipv4Addr = std::net::Ipv4Addr::new(10, 77, 0, 2);

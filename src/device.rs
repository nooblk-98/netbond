//! The virtual network adapter (Wintun on Windows, TUN elsewhere) and its routes.

use std::net::Ipv4Addr;
use std::process::{Command, Stdio};
use std::sync::Arc;

use anyhow::{ensure, Context, Result};
use tokio::sync::mpsc;
use tun_rs::{AsyncDevice, DeviceBuilder};

pub const NAME: &str = "netbond";

pub fn create(address: Ipv4Addr) -> Result<Arc<AsyncDevice>> {
    #[allow(unused_mut)]
    let mut builder = DeviceBuilder::new()
        .name(NAME)
        .ipv4(address, 24, None)
        .mtu(crate::TUNNEL_MTU);

    #[cfg(windows)]
    {
        // Load the DLL only from our own folder: this program runs as
        // administrator, so it must not pick one up from anywhere else.
        let dll = std::env::current_exe()?.with_file_name("wintun.dll");
        ensure!(
            dll.is_file(),
            "wintun.dll is missing from the netbond folder. Reinstall netbond, or put the 64-bit wintun.dll from https://www.wintun.net next to the program"
        );
        builder = builder.wintun_file(dll.to_string_lossy().into_owned());
    }

    let device = builder.build_async().context(
        "could not create the tunnel adapter (run as Administrator on Windows, root on Linux)",
    )?;
    Ok(Arc::new(device))
}

/// Reads packets in the background. When the channel is full the reader waits,
/// which makes the OS slow the sending programs down.
pub fn packets(device: Arc<AsyncDevice>) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel(64);
    tokio::spawn(async move {
        let mut buf = vec![0u8; 65536];
        loop {
            match device.recv(&mut buf).await {
                // IPv4 only for now.
                Ok(n) if n >= 20 && buf[0] >> 4 == 4 => {
                    if tx.send(buf[..n].to_vec()).await.is_err() {
                        return;
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    eprintln!("reading the tunnel adapter failed: {e}");
                    return;
                }
            }
        }
    });
    rx
}

const HALVES: [&str; 2] = ["0.0.0.0/1", "128.0.0.0/1"];

/// Removes the routes again when dropped, so closing the app or pressing
/// Disconnect gives you your normal internet back.
pub struct RouteGuard;

impl Drop for RouteGuard {
    fn drop(&mut self) {
        delete_routes();
    }
}

/// Sends all IPv4 traffic into the tunnel. Two half-size routes beat the normal
/// default route without replacing it.
pub fn route_all(dns: Ipv4Addr) -> Result<RouteGuard> {
    // A crash can leave routes behind; start clean.
    delete_routes();
    let guard = RouteGuard;
    let gateway = crate::SERVER_IP.to_string();
    for half in HALVES {
        if cfg!(windows) {
            run(
                "netsh",
                &[
                    "interface",
                    "ipv4",
                    "add",
                    "route",
                    &format!("prefix={half}"),
                    &format!("interface={NAME}"),
                    &format!("nexthop={gateway}"),
                    "metric=1",
                    "store=active",
                ],
            )?;
        } else if cfg!(target_os = "linux") {
            run("ip", &["route", "replace", half, "dev", NAME])?;
        } else {
            run("route", &["-n", "add", "-net", half, &gateway])?;
        }
    }
    if cfg!(windows) {
        let name = format!("name={NAME}");
        run(
            "netsh",
            &[
                "interface",
                "ipv4",
                "set",
                "dnsservers",
                &name,
                "static",
                &dns.to_string(),
                "validate=no",
            ],
        )?;
        run(
            "netsh",
            &[
                "interface",
                "ipv4",
                "set",
                "interface",
                &format!("interface={NAME}"),
                "metric=1",
            ],
        )?;
    }
    Ok(guard)
}

fn delete_routes() {
    for half in HALVES {
        let _ = if cfg!(windows) {
            run(
                "netsh",
                &[
                    "interface",
                    "ipv4",
                    "delete",
                    "route",
                    &format!("prefix={half}"),
                    &format!("interface={NAME}"),
                ],
            )
        } else if cfg!(target_os = "linux") {
            run("ip", &["route", "del", half, "dev", NAME])
        } else {
            run("route", &["-n", "delete", "-net", half])
        };
    }
}

fn run(program: &str, args: &[&str]) -> Result<()> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        // No console window flashing up when started from the app.
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let status = command
        .status()
        .with_context(|| format!("could not start {program}"))?;
    ensure!(status.success(), "{program} {} failed", args.join(" "));
    Ok(())
}

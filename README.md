# netbond

Joins several internet connections (WiFi, cable, phone tethering ...) into one
fast connection. It needs a small server of your own (a VPS) that puts the pieces
back together.

```
                 ┌── WiFi ───────┐
 Your PC ── split┤               ├── your VPS (joins them) ── Internet
                 └── Phone 4G ───┘
```

**What speed to expect:** at most the *sum* of your connections, a little less in
practice. 10 Mbps + 15 Mbps upload gives up to about 25 Mbps. WiFi and cable that
go into the same router are one internet line and add nothing. The VPS needs more
bandwidth than the total you want.

Tested so far: see "Test results" below. Not yet tested on a real VPS or with the
real Windows adapter, see "Not tested yet".

## 1. Set up the server (Linux VPS, once)

Any x86-64 Linux with systemd and `/dev/net/tun` (most VPS plans; some OpenVZ
ones lack it). Log in to the VPS and run one of these:

```
curl -fsSL https://raw.githubusercontent.com/nooblk-98/netbond/main/install.sh | sudo bash
wget -qO- https://raw.githubusercontent.com/nooblk-98/netbond/main/install.sh | sudo bash
```

It downloads the latest release, checks it, installs it as a service, turns on
forwarding and internet sharing, and prints the secret key. Change the port with
`sudo NETBOND_PORT=443 bash` instead of `sudo bash`. Remove it again with
`... | sudo bash -s -- uninstall`.

**Open UDP port 5151** in your VPS provider's firewall. Put the key into a file
`netbond.key` on your PC. Keep it private: anyone with it can use your server.

While this repository is private, those addresses do not work without a token
(GitHub answers "404"). Either make the repository public once you are happy with
it, or create a token that can read this repository's contents and use it, with
curl and python3 installed:

```
curl -fsSL -H "Authorization: Bearer $GH_TOKEN" https://raw.githubusercontent.com/nooblk-98/netbond/main/install.sh | sudo GH_TOKEN=$GH_TOKEN bash
```

## 2. Windows app

1. Download `netbond-setup.exe` from the
   [Releases page](https://github.com/nooblk-98/netbond/releases/latest) and run it.
   Everything is included, also the virtual network adapter driver (wintun, made by
   the WireGuard authors).
2. Connect all the connections you want to bond. For a phone, use USB tethering.
3. Open **netbond** from the Start menu and choose Yes when Windows asks for
   administrator rights (it needs them to create the tunnel adapter).
4. Under Settings type your server address and paste the key from step 1, then
   press **Connect**.

The window shows the speed of every connection and the total. Disconnect, or close
the window, and everything goes back to normal at once. Your settings are kept in
`%APPDATA%\netbond\settings.json` (the key is stored there in plain text, so only
use this on your own account).

By default every connection that has internet is used. Under Settings you can
choose them yourself. WiFi and cable into the same router count as one internet
line and add little.

Turn off other VPNs (WireGuard, Tailscale, Outline ...) while testing; they fight
over the routes. If the server goes down while "Send all my internet traffic" is on,
you have no internet until it comes back (it reconnects by itself) or you press
Disconnect.

### Command line (also in the installer folder)

```
netbond.exe links
netbond.exe client --server YOUR_VPS_IP:5151 --key-file netbond.key --route-all
```

Run it as Administrator. `--link "Wi-Fi" --link "Ethernet 2"` picks adapters, Ctrl+C
stops it. Without `--route-all` only the tunnel address (10.77.0.1) is reachable,
which is useful for testing. A zip without installer (`netbond-windows-x86_64.zip`)
is on the Releases page too.

## What it does

- Every packet is encrypted and checked (Noise protocol, ChaCha20-Poly1305, with your
  shared key) and sent over whichever link will deliver it soonest.
- Each link has its own speed limit that adapts to its capacity and delay, so
  fast links carry more.
- The server puts packets back in order, so one big download can use all links.
- Lost packets are sent again inside the tunnel, so loss on a link does not slow
  your downloads down.
- If a link fails, traffic continues on the others within a couple of seconds.
  It rejoins when the adapter comes back.

## Test results

All on one Linux machine, with two simulated links (10 Mbps / 20 ms ping and
15 Mbps / 60 ms ping), real TCP through the tunnel. See `tests/netns.sh`.

Upload / download in Mbps through the tunnel (one TCP connection):

| Test | Link A alone | Link B alone | Both bonded |
|---|---|---|---|
| Clean links | 8.9 / 8.8 | 13.3 / 13.3 | **22.2 / 22.2** |
| 1% packet loss | 8.9 / 8.9 | 13.0 / 13.3 | **22.3 / 22.4** |
| 3% packet loss | 8.9 / 8.9 | 12.0 / 7.5 | **21.8 / 19.2** |
| Link B with 200 ms ping | 8.9 / 8.8 | 5.2-5.9 / 5.5-6.9 | **15.6-16.3 / 13.4-14.3** |

The links are limited to 10 and 15 Mbps, so about 9 and 13.3 is what one link
carries after packet overhead; the sum is 22.2. Unplugging link B during a
download dropped the speed to link A's within a second, with no stall, and it
came back to full speed about 4 seconds after the link returned. Through the
server's internet sharing the tunnel carried 540 Mbps on unthrottled links, so
the program itself is not a limit at home speeds.

The 200 ms case is the weak spot: that link's queue in the test is small, and
bonded speed is only about the sum of the two links alone.

Run them yourself with:

```
sudo tests/netns.sh target/release/netbond      # bonding, loss, unplugging a link
sudo tests/nat.sh target/release/netbond        # internet access through the server
cargo test                                      # unit tests
```

## Not tested yet

- A real VPS over the real internet, and real WiFi or mobile links.
- The Windows adapter and "send all traffic" (needs Administrator). The window,
  adapter detection, pinning traffic to an adapter and the handshake were checked
  on Windows against a Linux server; the installer is checked in CI on a clean
  Windows machine.
- macOS and mobile: the code is portable but has not been built there.

## Limits (version 0.1)

- IPv4 only. IPv6 traffic bypasses the tunnel.
- One client per server, command line only, no auto-start.
- The server must be reachable on one UDP port.
- All traffic counts against the VPS bandwidth plan and the phone's data plan.

## Releases

Pushing a tag such as `v0.2.0` builds the Windows installer (`netbond-setup.exe`),
the portable Windows `.zip` and the Linux server `.tar.gz` on GitHub and publishes
them with a `SHA256SUMS` file
(`.github/workflows/release.yml`). The tag must match the version in
`Cargo.toml`. Running that workflow by hand only builds, it publishes nothing.
CI (`.github/workflows/ci.yml`) checks formatting, lints, unit tests, a real
tunnel on Linux and the server installer on every push.

## Build it yourself

```
cargo build --release                                        # your own system
cargo build --release --features gui                         # also the Windows window
python installer/make_icon.py                                # redraw the icon
cargo build --release --target x86_64-pc-windows-gnu          # Windows, from Linux
cargo build --release --target x86_64-unknown-linux-musl      # static Linux server
```

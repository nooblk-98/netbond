#!/usr/bin/env bash
# Sets up the netbond server on a Linux VPS with systemd.
#   sudo ./setup.sh ./netbond [port]
# Keep netbond.nft next to this script. Safe to run again (the key is kept).
set -euo pipefail

[ "$(id -u)" = 0 ] || { echo "run this with sudo"; exit 1; }
BIN=${1:?usage: sudo ./setup.sh path/to/netbond [port]}
PORT=${2:-5151}
HERE=$(dirname "$(realpath "$0")")

command -v nft >/dev/null || { apt-get update && apt-get install -y nftables; }
[ -c /dev/net/tun ] || { echo "this VPS has no /dev/net/tun; ask the provider to enable TUN"; exit 1; }

install -m 755 "$BIN" /usr/local/bin/netbond
install -m 644 "$HERE/netbond.nft" /etc/netbond.nft
if [ ! -f /etc/netbond.key ]; then
    (umask 077; /usr/local/bin/netbond genkey >/etc/netbond.key)
fi

echo "net.ipv4.ip_forward=1" >/etc/sysctl.d/99-netbond.conf
sysctl -qp /etc/sysctl.d/99-netbond.conf

cat >/etc/systemd/system/netbond.service <<EOF
[Unit]
Description=netbond server
After=network-online.target
Wants=network-online.target

[Service]
ExecStartPre=-$(command -v nft) delete table ip netbond
ExecStartPre=$(command -v nft) -f /etc/netbond.nft
# Docker and some firewalls drop forwarded traffic by default.
ExecStartPre=-/bin/sh -c 'iptables -C FORWARD -i netbond -j ACCEPT 2>/dev/null || iptables -I FORWARD -i netbond -j ACCEPT'
ExecStartPre=-/bin/sh -c 'iptables -C FORWARD -o netbond -j ACCEPT 2>/dev/null || iptables -I FORWARD -o netbond -j ACCEPT'
ExecStart=/usr/local/bin/netbond server --listen 0.0.0.0:$PORT --key-file /etc/netbond.key
ExecStopPost=-$(command -v nft) delete table ip netbond
Restart=always
RestartSec=3

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable netbond >/dev/null
systemctl restart netbond
sleep 1
systemctl --no-pager --lines=5 status netbond || true

echo
echo "Open UDP port $PORT in your provider's firewall (and ufw, if you use it)."
echo "Copy this key to your PC, into a file called netbond.key:"
cat /etc/netbond.key

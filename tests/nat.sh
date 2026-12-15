#!/usr/bin/env bash
# Checks that the client reaches a third machine ("the internet") through the
# server with server/netbond.nft.  sudo tests/nat.sh path/to/netbond
set -euo pipefail

BIN=$(realpath "$1")
HERE=$(dirname "$(realpath "$0")")
C=nbnat-client S=nbnat-server W=nbnat-web

cleanup() {
    for ns in $C $S $W; do
        ip netns pids $ns 2>/dev/null | xargs -r kill 2>/dev/null || true
        ip netns del $ns 2>/dev/null || true
    done
}
trap cleanup EXIT
cleanup

for ns in $C $S $W; do ip netns add $ns; ip -n $ns link set lo up; done
join() { # nsA ifA addrA nsB ifB addrB
    ip link add $2 netns $1 type veth peer name $5 netns $4
    ip -n $1 addr add $3 dev $2; ip -n $1 link set $2 up
    ip -n $4 addr add $6 dev $5; ip -n $4 link set $5 up
}
join $C eth0 10.1.0.2/24 $S eth0 10.1.0.1/24
join $S wan 203.0.113.1/24 $W eth0 203.0.113.2/24
ip -n $C route add default via 10.1.0.1
ip netns exec $S sysctl -qw net.ipv4.ip_forward=1
ip netns exec $S nft -f "$HERE/../server/netbond.nft"

KEY=$("$BIN" genkey)
ip netns exec $S env NETBOND_KEY=$KEY "$BIN" server --listen 10.1.0.1:5151 >/dev/null 2>&1 &
ip netns exec $W python3 "$HERE/speed.py" serve >/dev/null 2>&1 &
sleep 1
ip netns exec $C env NETBOND_KEY=$KEY "$BIN" client --server 10.1.0.1:5151 --route-all >/dev/null 2>&1 &
sleep 3

# The web machine has no route to 10.77.0.0/24, so this only works through NAT.
speed=$(ip netns exec $C timeout 30 python3 "$HERE/speed.py" down 203.0.113.2 8)
echo "download from the far machine through the tunnel: $speed Mbps"
echo "route used: $(ip netns exec $C ip route get 203.0.113.2 | head -1)"
awk -v s="$speed" 'BEGIN { exit !(s > 20) }' || { echo "FAILED: too slow or no traffic"; exit 1; }
echo "ok"

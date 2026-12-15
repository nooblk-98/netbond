#!/usr/bin/env bash
# End-to-end test on Linux (root). Builds a client and a server in separate
# network namespaces joined by two slow links, then pushes real TCP through.
#   sudo tests/netns.sh path/to/netbond
# RATE_A / RATE_B / DELAY_A / DELAY_B / LOSS change the links.
set -euo pipefail

BIN=$(realpath "$1")
HERE=$(dirname "$(realpath "$0")")
RATE_A=${RATE_A:-10} RATE_B=${RATE_B:-15}
DELAY_A=${DELAY_A:-10} DELAY_B=${DELAY_B:-30}
LOSS=${LOSS:-0}
SECONDS_PER_TEST=${SECONDS_PER_TEST:-16}
C=nbtest-client S=nbtest-server
LOG=$(mktemp -d)

cleanup() {
    for ns in $C $S; do
        ip netns pids $ns 2>/dev/null | xargs -r kill 2>/dev/null || true
        ip netns del $ns 2>/dev/null || true
    done
    rm -rf "$LOG"
}
trap cleanup EXIT
cleanup
LOG=$(mktemp -d)

c() { ip netns exec $C "$@"; }
s() { ip netns exec $S "$@"; }

ip netns add $C
ip netns add $S
for ns in $C $S; do
    ip -n $ns link set lo up
    ip netns exec $ns sysctl -qw net.ipv4.conf.all.rp_filter=0 net.ipv4.conf.default.rp_filter=0
done
# The server has one address, reachable over both links (like a VPS).
ip -n $S addr add 10.9.9.9/32 dev lo

link() { # name subnet rate delay metric
    ip link add $1 netns $C type veth peer name $1s netns $S
    ip -n $C addr add 10.$2.0.2/24 dev $1
    ip -n $S addr add 10.$2.0.1/24 dev $1s
    ip -n $C link set $1 up
    ip -n $S link set $1s up
    ip -n $C route add default via 10.$2.0.1 dev $1 metric $5
    ip netns exec $C tc qdisc add dev $1 root netem rate $3mbit delay $4ms loss $LOSS% limit 150
    ip netns exec $S tc qdisc add dev $1s root netem rate $3mbit delay $4ms loss $LOSS% limit 150
}
link linka 1 $RATE_A $DELAY_A 100
link linkb 2 $RATE_B $DELAY_B 200

KEY=$("$BIN" genkey)
s env NETBOND_KEY=$KEY "$BIN" server --listen 10.9.9.9:5151 >"$LOG/server.log" 2>&1 &
s python3 "$HERE/speed.py" serve >"$LOG/speed.log" 2>&1 &
sleep 1

CLIENT=
start_client() { # --link arguments
    # Not through c(): $! must be the client itself so that stop_client reaches it.
    ip netns exec $C env NETBOND_KEY=$KEY "$BIN" client --server 10.9.9.9:5151 --route-all "$@" >"$LOG/client.log" 2>&1 &
    CLIENT=$!
    for _ in $(seq 50); do
        grep -q "goes through the tunnel" "$LOG/client.log" && sleep 1 && return
        sleep 0.2
    done
    echo "client did not connect:"; cat "$LOG/client.log" "$LOG/server.log"; exit 1
}
stop_client() { kill -INT $CLIENT; wait $CLIENT || true; }
measure() { c timeout 60 python3 "$HERE/speed.py" "$1" 10.77.0.1 $SECONDS_PER_TEST; }

echo "Links: A = $RATE_A Mbps / $((DELAY_A * 2)) ms, B = $RATE_B Mbps / $((DELAY_B * 2)) ms, loss $LOSS%"
for links in "--link linka" "--link linkb" ""; do
    start_client $links
    name=${links:-both links (auto-detected)}
    echo "$name: upload $(measure up) Mbps, download $(measure down) Mbps"
    [ -z "$links" ] && { echo "  client says: $(tail -1 "$LOG/client.log")"; echo "  route to 1.1.1.1: $(c ip route get 1.1.1.1 | head -1)"; }
    stop_client
done

echo "Unplugging link B at 6 s and plugging it back at 14 s during a download:"
start_client
(sleep 6; ip -n $C link set linkb down; echo "    -- link B unplugged"
 sleep 8; ip -n $C link set linkb up
 ip -n $C route add default via 10.2.0.1 dev linkb metric 200; echo "    -- link B back") &
c timeout 80 python3 "$HERE/speed.py" down 10.77.0.1 24 --show
stop_client
echo "--- client log ---"; grep -v "total down" "$LOG/client.log" || true

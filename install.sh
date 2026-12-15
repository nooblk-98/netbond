#!/usr/bin/env bash
# Installs the netbond server on a Linux VPS (x86-64 with systemd).
#
#   curl -fsSL https://raw.githubusercontent.com/nooblk-98/netbond/main/install.sh | sudo bash
#   wget -qO- https://raw.githubusercontent.com/nooblk-98/netbond/main/install.sh | sudo bash
#
# Settings go in front of bash:   ... | sudo NETBOND_PORT=443 bash
#   NETBOND_PORT=5151         UDP port to listen on
#   NETBOND_VERSION=v0.1.0    release to install (default: latest)
#   NETBOND_DOWNLOAD_ONLY=1   download and check, but do not install
#   NETBOND_REPO=owner/name   where to download from
#   NETBOND_BASE_URL=...      folder holding the release files (mirrors, tests)
#   GH_TOKEN=...              for a private repository (needs curl and python3)
# Remove it again:            ... | sudo bash -s -- uninstall
set -euo pipefail

REPO=${NETBOND_REPO:-nooblk-98/netbond}
PORT=${NETBOND_PORT:-5151}
VERSION=${NETBOND_VERSION:-latest}
TOKEN=${GH_TOKEN:-${GITHUB_TOKEN:-}}
ASSET=netbond-linux-x86_64.tar.gz

say() { printf '\n==> %s\n' "$*"; }
die() { printf 'Error: %s\n' "$*" >&2; exit 1; }

# fetch URL FILE [ACCEPT-HEADER]
fetch() {
    local url=$1 out=$2 accept=${3:-}
    if command -v curl >/dev/null; then
        local args=(-fsSL --retry 3 -o "$out")
        [ -n "$TOKEN" ] && args+=(-H "Authorization: Bearer $TOKEN")
        [ -n "$accept" ] && args+=(-H "Accept: $accept")
        curl "${args[@]}" "$url"
    elif command -v wget >/dev/null; then
        # wget would send the token on to other hosts after a redirect.
        [ -z "$TOKEN" ] || die "a private repository needs curl"
        wget -q --tries=3 -O "$out" "$url"
    else
        die "neither curl nor wget is installed"
    fi
}

# Prints the API address of release file $2 listed in JSON file $1.
asset_url() {
    python3 -c 'import json, sys
for a in json.load(open(sys.argv[1]))["assets"]:
    if a["name"] == sys.argv[2]:
        print(a["url"]); break
else:
    sys.exit("release has no file " + sys.argv[2])' "$1" "$2"
}

download() { # DIRECTORY
    local dir=$1
    if [ -n "$TOKEN" ]; then
        command -v python3 >/dev/null || die "a private repository needs python3"
        local api=https://api.github.com/repos/$REPO/releases
        [ "$VERSION" = latest ] && api=$api/latest || api=$api/tags/$VERSION
        fetch "$api" "$dir/release.json" application/vnd.github+json
        fetch "$(asset_url "$dir/release.json" "$ASSET")" "$dir/$ASSET" application/octet-stream
        fetch "$(asset_url "$dir/release.json" SHA256SUMS)" "$dir/SHA256SUMS" application/octet-stream
    else
        local base=${NETBOND_BASE_URL:-}
        if [ -z "$base" ]; then
            if [ "$VERSION" = latest ]; then
                base=https://github.com/$REPO/releases/latest/download
            else
                base=https://github.com/$REPO/releases/download/$VERSION
            fi
        fi
        fetch "$base/$ASSET" "$dir/$ASSET"
        fetch "$base/SHA256SUMS" "$dir/SHA256SUMS"
    fi
    (cd "$dir" && grep " $ASSET\$" SHA256SUMS | sha256sum -c --quiet -) \
        || die "the download does not match its checksum"
}

uninstall() {
    say "Removing netbond (the key in /etc/netbond.key is kept)"
    systemctl disable --now netbond 2>/dev/null || true
    command -v nft >/dev/null && nft delete table ip netbond 2>/dev/null || true
    rm -f /etc/systemd/system/netbond.service /usr/local/bin/netbond \
          /etc/netbond.nft /etc/sysctl.d/99-netbond.conf
    systemctl daemon-reload
    echo "Done. IP forwarding stays on until the next reboot."
}

main() {
    [ "$(id -u)" = 0 ] || die "run as root, for example: curl -fsSL <address> | sudo bash"
    [ "$(uname -s)" = Linux ] || die "this installer is for Linux"
    if [ "${1:-}" = uninstall ]; then uninstall; return; fi
    [ "$(uname -m)" = x86_64 ] || die "only x86-64 servers are supported for now (this one is $(uname -m))"
    [ -d /run/systemd/system ] || die "systemd is required"
    [[ $PORT =~ ^[0-9]+$ ]] || die "NETBOND_PORT must be a number"

    local dir
    dir=$(mktemp -d)
    if [ -z "${NETBOND_DOWNLOAD_ONLY:-}" ]; then trap 'rm -rf "$dir"' EXIT; fi

    say "Downloading netbond ($VERSION)"
    download "$dir"
    tar -xzf "$dir/$ASSET" -C "$dir"

    if [ -n "${NETBOND_DOWNLOAD_ONLY:-}" ]; then
        echo "Downloaded and checked. Files are in $dir/netbond-linux-x86_64"
        return
    fi

    say "Installing"
    bash "$dir/netbond-linux-x86_64/setup.sh" "$dir/netbond-linux-x86_64/netbond" "$PORT"
}

main "$@"

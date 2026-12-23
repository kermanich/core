#!/bin/bash
# Usage: others.sh <folder>
# Gets the two programs of others that a release brings along, unmodified, and the source of OpenBao, which its
# licence (MPL-2.0) wants us to offer. What the programs of kermanich would not install is refused here.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); . "$HERE/toolchain"; mkdir -p "$1"; to=$(cd "$1" && pwd)
bao="$HERE/../crates/setup/src/lib.rs"; bgp="$HERE/../../node/crates/node/src/bgp.rs"
get() { # address, name, file of ours that names its checksum
    [ -f "$to/$2" ] || { curl -fsSL --proto =https --retry 3 --connect-timeout 20 --max-time 900 -o "$to/$2.part" "$1"; mv "$to/$2.part" "$to/$2"; }
    local sum; if command -v sha256sum >/dev/null; then sum=$(sha256sum < "$to/$2"); else sum=$(shasum -a 256 < "$to/$2"); fi
    grep -q "${sum%% *}" "$3" || { rm "$to/$2"; echo "$2 does not have the checksum that stands in $3" >&2; exit 1; }
    echo "$2: good"
}
grep -q "BAO_VERSION: &str = \"$OPENBAO\"" "$bao" || { echo "setup installs another OpenBao than $OPENBAO" >&2; exit 1; }
grep -q "VERSION: &str = \"$GOBGP\"" "$bgp" || { echo "the agent installs another GoBGP than $GOBGP" >&2; exit 1; }
for cpu in amd64 arm64; do
    get "https://github.com/openbao/openbao/releases/download/v$OPENBAO/openbao_${OPENBAO}_linux_$cpu.tar.gz" "openbao_${OPENBAO}_linux_$cpu.tar.gz" "$bao"
    get "https://github.com/osrg/gobgp/releases/download/v$GOBGP/gobgp_${GOBGP}_linux_$cpu.tar.gz" "gobgp_${GOBGP}_linux_$cpu.tar.gz" "$bgp"
done
# GitHub makes this archive anew when somebody asks, so its bytes may change one day: then put the new sum here after
# comparing what is inside.
get "https://github.com/openbao/openbao/archive/refs/tags/v$OPENBAO.tar.gz" "openbao-$OPENBAO-source.tar.gz" "$HERE/toolchain"

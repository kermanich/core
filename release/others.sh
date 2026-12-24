#!/bin/bash
# Usage: others.sh <folder>
# Gets the four programs of others that a release brings along, unmodified, and the source of OpenBao, which its
# licence (MPL-2.0) wants us to offer. What the programs of kermanich would not install is refused here.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); . "$HERE/toolchain"; mkdir -p "$1"; to=$(cd "$1" && pwd)
bao="$HERE/../crates/setup/src/lib.rs"; bgp="$HERE/../../node/crates/node/src/bgp.rs"; rest="$HERE/../crates/setup/src/upgrade.rs"; s3="$HERE/../crates/setup/src/keeper/server.rs"
get() { # address, name, file of ours that names its checksum
    [ -f "$to/$2" ] || { curl -q -fsSL --proto =https --retry 3 --connect-timeout 20 --max-time 900 -o "$to/$2.part" "$1"; mv "$to/$2.part" "$to/$2"; }
    local sum; if command -v sha256sum >/dev/null; then sum=$(sha256sum < "$to/$2"); else sum=$(shasum -a 256 < "$to/$2"); fi
    [ -n "$sum" ] && grep -q "${sum%% *}" "$3" || { rm "$to/$2"; echo "$2 does not have the checksum that stands in $3" >&2; exit 1; }
    echo "$2: good"
}
grep -q "BAO_VERSION: &str = \"$OPENBAO\"" "$bao" || { echo "setup installs another OpenBao than $OPENBAO" >&2; exit 1; }
grep -q "VERSION: &str = \"$GOBGP\"" "$bgp" || { echo "the agent installs another GoBGP than $GOBGP" >&2; exit 1; }
grep -q "RESTIC: &str = \"$RESTIC\"" "$rest" || { echo "setup installs another restic than $RESTIC" >&2; exit 1; }
grep -q "VERSION: &str = \"$VERSITYGW\"" "$s3" || { echo "backup-server installs another versitygw than $VERSITYGW" >&2; exit 1; }
for cpu in amd64 arm64; do
    get "https://github.com/openbao/openbao/releases/download/v$OPENBAO/openbao_${OPENBAO}_linux_$cpu.tar.gz" "openbao_${OPENBAO}_linux_$cpu.tar.gz" "$bao"
    get "https://github.com/osrg/gobgp/releases/download/v$GOBGP/gobgp_${GOBGP}_linux_$cpu.tar.gz" "gobgp_${GOBGP}_linux_$cpu.tar.gz" "$bgp"
    r=restic_${RESTIC}_linux_$cpu
    get "https://github.com/restic/restic/releases/download/v$RESTIC/$r.bz2" "$r.bz2" "$HERE/toolchain"
    python3 -Ic 'import bz2, sys; open(sys.argv[2], "wb").write(bz2.decompress(open(sys.argv[1], "rb").read()))' "$to/$r.bz2" "$to/$r"
    get "" "$r" "$rest"
done
for cpu in x86_64 arm64; do
    get "https://github.com/versity/versitygw/releases/download/v$VERSITYGW/versitygw_v${VERSITYGW}_Linux_$cpu.tar.gz" "versitygw_v${VERSITYGW}_Linux_$cpu.tar.gz" "$s3"
done
# GitHub makes this archive anew when somebody asks, so its bytes may change one day: then put the new sum here after
# comparing what is inside.
get "https://github.com/openbao/openbao/archive/refs/tags/v$OPENBAO.tar.gz" "openbao-$OPENBAO-source.tar.gz" "$HERE/toolchain"

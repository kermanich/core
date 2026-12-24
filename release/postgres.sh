#!/bin/bash
# Usage: postgres.sh <new or older folder>
# (planned) Gets what our image for `class: production` of a Postgres has besides our own program: three packages of
# Debian and of PostgreSQL, unmodified, and the description of the image that it stands on. The layers of that image are
# not needed here, and we do not give them out: each machine gets them from Docker Hub. What is in the folder already is
# not fetched.
# The checksums stand in postgres/src/image.rs, and kermanich-postgres-image compares them once more.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); . "$HERE/toolchain"; mkdir -p "$1/packages-amd64"; to=$(cd "$1" && pwd)
names="$HERE/../../postgres/src/image.rs"
fetch() { curl -q -fsSL --proto =https --retry 3 --connect-timeout 20 --max-time 900 "$@"; }
sum() { if command -v sha256sum > /dev/null; then sha256sum < "$1"; else shasum -a 256 < "$1"; fi | cut -d' ' -f1; }
good() { # file: is it one of those that we name? If not, it does not stay
    local s; s=$(sum "$1"); [ -n "$s" ] && grep -q "$s" "$names" || { rm "$1"; echo "$(basename "$1") does not have a checksum that stands in postgres/src/image.rs" >&2; exit 1; }
    echo "$(basename "$1"): good"
}
# Both places keep old versions for ever. The usual servers of Debian and PostgreSQL remove them.
package() { # name of the file, address
    [ -f "$to/packages-amd64/$1" ] || { fetch -o "$to/$1.part" "$2"; mv "$to/$1.part" "$to/packages-amd64/$1"; }
    good "$to/packages-amd64/$1"
}
debian=https://snapshot.debian.org/archive/debian/$POSTGRES_DAY/pool/main
package "$POSTGRES_CA" "$debian/c/ca-certificates/$POSTGRES_CA"
package "$POSTGRES_SSH2" "$debian/libs/libssh2/$POSTGRES_SSH2"
package "$POSTGRES_BACKREST" "https://apt-archive.postgresql.org/pub/repos/apt/pool/main/p/pgbackrest/$POSTGRES_BACKREST"
# From Docker Hub, which gives everybody a ticket.
hub=https://registry-1.docker.io/v2/library/postgres ticket=
part() { # name of the file, manifests or blobs, digest
    if [ ! -f "$to/$1" ]; then
        [ -n "$ticket" ] || ticket=$(fetch "https://auth.docker.io/token?service=registry.docker.io&scope=repository:library/postgres:pull" | python3 -Ic 'import json, sys; print(json.load(sys.stdin)["token"])')
        fetch -H "Authorization: Bearer $ticket" -H "Accept: application/vnd.oci.image.manifest.v1+json" --max-filesize 1048576 -o "$to/$1.part" "$hub/$2/$3"; mv "$to/$1.part" "$to/$1"
    fi
    good "$to/$1"
}
digest() { grep -A1 "^pub const $1: " "$names" | grep -o 'sha256:[0-9a-f]\{64\}'; }
part manifest-amd64.json manifests "$(digest BASE_MANIFEST_X86_64)"
part config-amd64.json blobs "$(digest BASE_CONFIG_X86_64)"

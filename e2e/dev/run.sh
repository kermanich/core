#!/bin/bash
# `kermanich dev` as a person uses it, on a Linux computer with KVM, as an ordinary user who may use /dev/kvm:
#   run.sh <folder with the Linux programs>
# On a Mac the program of the Mac is a second word, because the VM needs those for Linux:
#   run.sh <folder with the Linux programs for arm64> <kermanich for macOS>
# There it leaves the keychain alone, and also tests that the VM sleeps and wakes up.
# ONLY=sleep tests nothing else there: the first start, sleep, waking up, and the end.
# Needs qemu-system-x86, xz-utils, curl and about 15 GiB of disk below WORK. The VM takes 4 GiB of memory and 4
# processors. Everything is made in WORK and removed at the end, also after a mistake. KEEP=1 leaves it there.
# DEBIAN=<folder> has the image of Debian, so that it is not downloaded each time. The first time it is put there.
# IMAGES=docker or IMAGES=podman also tests an image from this computer: it pulls the image of the starter there, builds
# a small one from it, and removes what was not there before. Without the word it touches neither of them.
set -uo pipefail
OUT=$(cd "${1:?folder with the programs}" && pwd)
MAC=''; [ "$(uname)" != Darwin ] || MAC=1
K=${2:-$OUT/kermanich}; K=$(cd "$(dirname "$K")" && pwd)/$(basename "$K")
WORK=${WORK:-$HOME/kerm-dev-test}; mkdir -p "$WORK"; WORK=$(cd "$WORK" && pwd)
# Never an installation that this computer may have itself.
export KERMANICH_DEV_FOLDER=$WORK/vm KERMANICH_REMOTE=$WORK/no-key KERMANICH_DEV=1
# Nobody waits for half an hour here.
[ -z "$MAC" ] || export KERMANICH_DEV_REST=60
FAILED=0 T0=$SECONDS
k() { "$K" "$@"; }
# sed -i of Linux and of a Mac differ.
change() { sed -E "$1" "$2" > "$WORK/changed" && cat "$WORK/changed" > "$2"; rm -f "$WORK/changed"; }
ms() { python3 -I -c 'import time; print(int(time.time() * 1000))'; }
vm() { k dev status --json | python3 -I -c "import json,sys; j=json.load(sys.stdin); print($1)"; }
say() { printf '%5d s  %s\n' $((SECONDS - T0)) "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
end() {
    [ $FAILED = 0 ] || { say "the last lines of the VM:"; tail -n 40 "$KERMANICH_DEV_FOLDER/console.log" "$KERMANICH_DEV_FOLDER/machine.log" 2>/dev/null; }
    [ -n "${KEEP:-}" ] && { say "left in $WORK"; return; }
    [ -n "$MAC" ] || k dev trust --remove >/dev/null 2>&1; k dev remove --yes >/dev/null 2>&1; rm -rf "$WORK/shop" "$WORK/web" "$WORK/at" "$WORK/early" "$WORK/bin"; rmdir "$WORK" 2>/dev/null
}
trap end EXIT
until_ok() { local t=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $t ] || return 1; sleep 0.5; done; }
port() { k dev status --json | python3 -I -c "import json,sys; print(next(a for a,b in json.load(sys.stdin)['here']['ports'] if b == $1))"; }
web() { curl -q -sS --fail --max-time 5 --cacert "$KERMANICH_DEV_FOLDER/ca.pem" "https://shop.localhost:$(port 443)$1"; }
ready() { web / >/dev/null; }
# Not with a pipe: grep leaves at the first match, and with pipefail the program before it would count as failed.
says() { local want=$1 t; shift; t=$("$@" 2>&1); grep -q -- "$want" <<<"$t"; }
fails_with() { local want=$1 t; shift; if t=$("$@" 2>&1); then return 1; fi; grep -q -- "$want" <<<"$t"; }

k init "$WORK/shop" --starter service --installation laptop --name shop --host shop.localhost >/dev/null || { say "FAIL  init"; exit 1; }
T=$WORK/shop/targets/laptop

check "a mistake in a file is said before anything is made" bash -c "
    cp '$T/shop.yaml' '$WORK/shop.good'; echo 'bad: 1' >> '$T/shop.yaml'
    ! '$K' dev up '$T' --from '$OUT' --unsigned >/dev/null 2>&1; r=\$?; mv '$WORK/shop.good' '$T/shop.yaml'
    [ \$r = 0 ] && [ ! -e '$KERMANICH_DEV_FOLDER/system.raw' ]"

images() { ls "$1"/debian-13-*.tar.xz 2>/dev/null; }
if [ -n "${DEBIAN:-}" ] && [ -n "$(images "$DEBIAN")" ]; then
    mkdir -p -m 700 "$KERMANICH_DEV_FOLDER" && cp "$DEBIAN"/debian-13-*.tar.xz "$KERMANICH_DEV_FOLDER/"
fi
if [ -z "$MAC" ] && [ "$(uname -m)" = x86_64 ]; then
    # Without a graphics card the kernel of the image dies at once. That was a real fault, and it was silent.
    mkdir -p "$WORK/bin"
    printf '#!/bin/bash\na=(); for x; do if [ "$x" = VGA ]; then unset "a[-1]"; else a+=("$x"); fi; done\nexec %s "${a[@]}"\n' \
        "$(command -v qemu-system-x86_64)" > "$WORK/bin/qemu-system-x86_64"; chmod +x "$WORK/bin/qemu-system-x86_64"
    PATH=$WORK/bin:$PATH k dev up "$T" --from "$OUT" --unsigned --memory 4Gi > "$WORK/early" 2>&1; r=$?
    t=$(grep -c 'Starting the VM' "$WORK/early")
    check "a VM that dies early is said, with its last lines" bash -c "[ $r != 0 ] && [ $t = 1 ] && grep -q 'did not start' '$WORK/early' && grep -q 'Booting' '$WORK/early'"
    [ $FAILED = 0 ] || cat "$WORK/early"
fi
t=$SECONDS
check "the first start, with the target applied" k dev up "$T" --from "$OUT" --unsigned --memory 4Gi
say "      it took $((SECONDS - t)) s"
[ -z "${DEBIAN:-}" ] || [ -n "$(images "$DEBIAN")" ] || cp "$KERMANICH_DEV_FOLDER"/debian-13-*.tar.xz "$DEBIAN/"
[ $FAILED = 0 ] || exit 1
check "status says where it asked" says '^Asked: the VM of' k status
# Until OpenBao is open, a few seconds after a start, it counts as production.
check "and that data may be tried out here" until_ok 60 says 'Test installation' k status
if [ -n "$MAC" ]; then
    # `dev trust` would write into the keychain of a person.
    check "the certificate can be had" bash -c "printf 'authority\\n' | nc -U '$KERMANICH_DEV_FOLDER/run/door.sock' | sed 1d > '$KERMANICH_DEV_FOLDER/ca.pem'; grep -q BEGIN '$KERMANICH_DEV_FOLDER/ca.pem'"
else
    check "the certificate can be had" bash -c "'$K' dev trust > /dev/null && cp '$KERMANICH_DEV_FOLDER/authority.pem' '$KERMANICH_DEV_FOLDER/ca.pem'"
fi
check "the service answers with a certificate of the VM" until_ok 180 ready
if [ "${ONLY:-}" != sleep ]; then
hop() { curl -q -sS --fail -L --max-time 5 --cacert "$KERMANICH_DEV_FOLDER/ca.pem" "http://shop.localhost:$(port 80)/"; }
check "http leads to https at the port of this computer" until_ok 30 hop
check "a second time changes nothing" says 'No changes' k dev up "$T"
check "another user of this computer cannot use the door" bash -c "ls -ld '$KERMANICH_DEV_FOLDER' | grep -q '^drwx------'"

# Follow: a change is there within seconds, and a mistake changes nothing.
# Without `k`: the shell around a function in the background would get the signal, and it ignores that.
"$K" dev up "$T" --follow > "$WORK/web" 2>&1 & follow=$!
until_ok 30 grep -q Following "$WORK/web"
grep -q '^  copies:' "$T/shop.yaml" || change 's/^spec:$/spec:\
  copies: 1/' "$T/shop.yaml"
change 's/^  copies: .*/  copies: 3/' "$T/shop.yaml"; grep -q 'copies: 3' "$T/shop.yaml" || say "FAIL  the starter has no copies to change"
t=$(ms)
check "a saved file is applied" until_ok 20 bash -c "'$K' get Service/shop -n /shop -o yaml | grep -q 'copies: 3'"
say "      it took $(($(ms) - t)) ms"
echo 'bad: 1' >> "$T/shop.yaml"
check "a mistake is shown with its line" until_ok 10 grep -q "shop.yaml:[0-9]*: .*bad" "$WORK/web"
check "and the service still answers" web /
change '$d' "$T/shop.yaml"; kill -INT $follow; wait $follow
check "the end of following leaves the service alone" web /

# From this computer to a port that no Route offers, and the history says so.
"$K" connect Service/shop -n /shop --for 5m > "$WORK/at" 2>/dev/null & tunnel=$!
until_ok 20 grep -q 127.0.0.1: "$WORK/at"
check "connect leads to the service" curl -q -sS --max-time 5 -o /dev/null "http://$(head -1 "$WORK/at")/"
check "the history says who connected" says 'connected from outside' k history Service/shop -n /shop
kill -INT $tunnel; wait $tunnel
check "and after the end nothing listens" bash -c "! curl -q -sS --max-time 2 -o /dev/null 'http://$(head -1 "$WORK/at")/' 2>/dev/null"
check "logs of all copies" k logs Service/shop -n /shop

# An image that only this computer has.
tool=${IMAGES:-}
if [ -z "$tool" ]; then say "NOT TESTED  images from this computer: IMAGES=docker or IMAGES=podman does that"
elif ! "$tool" info >/dev/null 2>&1; then say "FAIL  $tool does not answer"; FAILED=$((FAILED + 1))
else
    image=$(grep -o 'image: *[^ ]*' "$T/shop.yaml" | head -1 | awk '{print $2}'); repository=${image%@*}
    built=kermanich-dev-test:$$
    if [ -f "$OUT/images.tar" ]; then
        # The image of our starter comes with the programs, and from no registry.
        whole=$("$tool" load -q -i "$OUT/images.tar" | sed -n 's/^Loaded image[^:]*: *//p' | tail -1)
    else
        # The whole name, because Podman does not guess the registry.
        case $image in *.*/*) whole=$image ;; *) whole=docker.io/$image ;; esac
    fi
    "$tool" image inspect "$whole" >/dev/null 2>&1 && had=1 || had=''
    [ -n "$had" ] || "$tool" pull -q "$whole" >/dev/null
    # The same program under another ID.
    if [ -n "$whole" ] && printf 'FROM %s\nLABEL built=here\n' "$whole" | "$tool" build -q -t "$built" - >/dev/null; then
        check "an image from here runs without a registry" k dev up "$T" --image "$repository=$built"
        check "it runs in the VM" until_ok 60 bash -c "'$K' get Service/shop -n /shop -o yaml | grep -q 127.0.0.1:5000/"
        check "and the service answers" until_ok 60 web /
    else say "FAIL  $tool cannot pull or build here"; FAILED=$((FAILED + 1)); fi
    "$tool" rmi "$built" >/dev/null 2>&1
    [ -n "$had" ] && [ ! -f "$OUT/images.tar" ] || "$tool" rmi "$whole" >/dev/null 2>&1
fi

fi

# It gives its memory back, and nobody has to think of it.
asleep() { says '^VM: asleep' k dev status; }
if [ -n "$MAC" ]; then
    check "status says when it goes to sleep" says 'it gives all of it back in' k dev status
    if until_ok 150 asleep; then say "PASS  it goes to sleep, although somebody asks for its status all the time"
    else
        say "FAIL  it goes to sleep. The rest of this part is not tested"; FAILED=$((FAILED + 1))
        k dev status; cat "$KERMANICH_DEV_FOLDER/machine.log"
    fi
fi
if [ -n "$MAC" ] && asleep; then
    check "and then no program holds its disk" [ -z "$(lsof -t "$KERMANICH_DEV_FOLDER/system.raw" 2>/dev/null)" ]
    say "      the state takes $(du -h "$KERMANICH_DEV_FOLDER/asleep.state" | cut -f1)"
    t=$(ms)
    check "the next request wakes it up" until_ok 60 web /
    say "      it took $(($(ms) - t)) ms"
    check "the state is gone, so it is never used twice" [ ! -e "$KERMANICH_DEV_FOLDER/asleep.state" ]
    check "its clock is right" bash -c "[ \$(( $(vm "j['inside']['time']") - $(ms) )) -gt -5000 ]"
    check "it is the same VM, and did not start anew" grep -q 'woke up$' "$KERMANICH_DEV_FOLDER/machine.log"
    check "it sleeps a second time" until_ok 150 asleep
    check "and wakes up again" until_ok 60 web /
    check "also then it is the same VM" [ "$(grep -c 'woke up$' "$KERMANICH_DEV_FOLDER/machine.log")" = 2 ]
    cat "$KERMANICH_DEV_FOLDER/machine.log"
fi
if [ "${ONLY:-}" = sleep ]; then
    check "remove" k dev remove --yes
    say "$FAILED failed"; [ $FAILED = 0 ]; exit
fi

check "down" k dev down
check "status when it is off" says 'it is off' k dev status
check "a command says that nothing runs, and where to begin" fails_with 'kermanich dev up' k status
t=$SECONDS
check "up again" k dev up
say "      it took $((SECONDS - t)) s"
check "the service is there again" until_ok 120 web /

# Power goes away.
holds() { if [ -n "$MAC" ]; then vm "j['here']['process']"; else pgrep -f "qemu-system.*$KERMANICH_DEV_FOLDER/system.raw"; fi; }
pid=$(holds)
kill -9 "$pid"; until_ok 10 bash -c "! kill -0 $pid"
check "after a loss of power it comes back" k dev up
check "with everything in it" until_ok 180 web /
check "also the way from http" until_ok 30 hop

# On a Mac the memory belongs to a process of macOS, which cannot be told from that of another VM.
[ -n "$MAC" ] || say "      memory of the VM on this computer: $(($(awk '/VmRSS/{print $2}' "/proc/$(holds)/status") / 1024)) MiB"

t=$SECONDS
check "reset" k dev reset --yes
say "      it took $((SECONDS - t)) s"
check "nothing is applied after it" bash -c "! '$K' get Service/shop -n /shop >/dev/null 2>&1"
check "the target can be applied again, with images from before" k dev up "$T"
check "and answers, with the certificates from before" until_ok 60 web /
check "upgrade to the same programs" k dev upgrade --from "$OUT" --unsigned
check "the service answers after it" until_ok 120 web /

say "      disk on this computer: $(du -sh "$KERMANICH_DEV_FOLDER" | cut -f1)"
if [ -z "$MAC" ]; then
    check "remove asks to take the trust back first" fails_with 'trust --remove' k dev remove --yes
    k dev trust --remove >/dev/null
fi
check "remove" k dev remove --yes
check "nothing is left" bash -c "[ ! -e '$KERMANICH_DEV_FOLDER' ] && ! pgrep -f '[q]emu-system.*$KERMANICH_DEV_FOLDER|$KERMANICH_DEV_FOLDER/[k]ermanich-vm' >/dev/null"
say "$FAILED failed"
exit $((FAILED > 0))

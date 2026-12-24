#!/bin/bash
# The backup server on a machine of its own: what the logins may do, what goes and what stays, and power cuts.
# Usage: run.sh <folder with kermanich for Linux> <folder with the archive of the S3 program>
#   CUTS=20   the power is cut so often while a client writes. What was confirmed has to be there.
#   CONTROL=8 the same without --fsync. A loss has to be found, or the cuts above prove nothing.
#   MANY=200000 only this: so many small files, and how long each command takes, with how much memory.
#   OLD=<archive of an earlier version, x86_64> only this: the update from that one while a client writes, and back.
#   KEEP=1    leaves the VM. SEED=1 repeats the same moments.
# One VM is cloned from the stopped `kerm-base` (Debian 13). Nothing is downloaded. Only kerm-pgcut-keeper is touched.
# A cut drops what the guest had not handed to its disk. A disk that lies about flushing is not in this test.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) OUT=${1:?the folder with kermanich} FROM=${2:?the folder with the archive}
VM=kerm-pgcut-keeper CUTS=${CUTS:-20} CONTROL=${CONTROL:-8} passed=0 failed=0; RANDOM=${SEED:-1}
check() { local what=$1; shift; if "$@" > /tmp/keeper.out 2>&1; then passed=$((passed + 1)); echo "  PASS  $what"; else failed=$((failed + 1)); echo "  FAIL  $what"; tail -15 /tmp/keeper.out | cut -c1-300 | sed 's/^/        /'; fi; }
on() { timeout ${LONG:-300} limactl shell --workdir / $VM -- sudo bash -c "$*" < /dev/null 2>&1; }
start() { timeout 300 ${KERM_VM_START:-limactl --tty=false start} $VM > /dev/null 2>&1; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@"; do [ $SECONDS -lt $end ] || return 1; sleep 1; done; }
has() { local w=$1 o; shift; o=$("$@"); echo "$o"; grep -qF -- "$w" <<< "$o"; }
no() { local w=$1 o; shift; o=$("$@") && { echo "it was accepted: $o"; return 1; }; echo "$o"; grep -qF -- "$w" <<< "$o"; }
put() { limactl shell --workdir / $VM -- sudo bash -c "cat > $2 && chmod 755 $2" < "$1"; }
cleanup() { [ -n "${KEEP:-}" ] || limactl delete -f $VM > /dev/null 2>&1; }
trap cleanup EXIT
limactl delete -f $VM > /dev/null 2>&1
limactl --tty=false clone kerm-base $VM --memory 2 --cpus 2 > /dev/null && start || { echo "$VM does not start"; exit 2; }
A=$(find "$FROM" -name 'versitygw_v1.12.0_Linux_x86_64.tar.gz' | head -1)
put "$OUT/kermanich" /root/kermanich && put "$HERE/client.py" /root/client.py && on mkdir -p /root/from /srv/backups && put "$A" "/root/from/$(basename "$A")" || exit 2
S='/root/kermanich backup-server'

dead() { on "systemctl disable --now kermanich-backup-server kermanich-backup-watch kermanich-backup-clean.timer; rm -rf /etc/systemd/system/kermanich-backup* /usr/local/lib/kermanich-backup-server /etc/kermanich-backup-server; userdel kermanich-backup; useradd --system filler$1; systemctl daemon-reload; true" > /dev/null; }

if [ -z "${MANY:-}" ]; then
    echo "== setup --disk"
    D="$S setup --name keeper.test --from /root/from"
    on "for n in 1 2 3; do truncate -s 20G /var/disk\$n; losetup /dev/loop7\$n /var/disk\$n; done; mkfs.ext4 -q -L photos /dev/loop73; cp /etc/fstab /root/fstab; rmdir /srv/backups" || exit 2
    empty() { on "! blkid -p /dev/loop7$1"; }
    check "a disk with something on it is refused" no "already holds" on "$D --disk /dev/loop73"
    check "and is as it was" has "photos" on "blkid -p /dev/loop73"
    check "no disk at all is refused" no "is not a disk" on "$D --disk /var/disk1"
    check "a folder with files in it is refused" no "is not empty" on "mkdir -p /srv/full/x; $D --at /srv/full --disk /dev/loop71"
    check "and the disk is still empty" empty 1
    check "an empty disk gets a file system and is mounted" has "was empty and got a file system" on "$D --disk /dev/loop71"
    check "with room for backups" on "/root/kermanich backup-server add orders --limit 1Gi && findmnt /srv/backups"
    lie() { on "find /srv/backups ! -name users.json.backup -printf '%p %U:%G %m %s\n' | sort; cat /etc/fstab"; }; lie > /tmp/keeper.lies
    check "again changes nothing" on "$D --disk /dev/loop71"
    same() { diff /tmp/keeper.lies <(lie); }
    check "really nothing" same
    check "another disk while the first is mounted is refused" no "another disk is mounted" on "$D --disk /dev/loop72"
    check "another folder is refused" no "the backups lie in" on "$D --at /srv/second --disk /dev/loop72"
    on "systemctl stop kermanich-backup-watch kermanich-backup-server; umount /srv/backups"
    check "another disk instead of a missing one is refused" no "--new-disk" on "$D --disk /dev/loop72"
    check "and it is still empty after all three" empty 2
    check "the first one is only mounted again" has "nothing on it was changed" on "$D --disk /dev/loop71"
    check "with its folder" has "orders" on "$S status"
    on "systemctl stop kermanich-backup-watch kermanich-backup-server; umount /srv/backups"
    check "--new-disk takes the empty one" on "$D --disk /dev/loop72 --new-disk && findmnt /srv/backups | grep loop72"
    check "with one line in the table of disks" test "$(on "grep -c ' /srv/backups ' /etc/fstab")" = 1
    dead 0; on "umount /srv/backups; cp /root/fstab /etc/fstab; systemctl daemon-reload; losetup -D; rm -f /var/disk?" > /dev/null
fi

# A disk of its own for the backups, as people have it, so that it can be full while the machine is not.
on "truncate -s ${MANY:+3}12G /var/backup-disk && mkfs.ext4 -q /var/backup-disk && echo '/var/backup-disk /srv/backups ext4 loop 0 0' >> /etc/fstab && systemctl daemon-reload && mount /srv/backups && mountpoint /srv/backups" || exit 2

echo "== setup"
check "a folder that is not there is refused" no "make the folder" on "$S setup --at /srv/none --name keeper.test --from /root/from"
check "a file system in memory is refused" no "no local disk" on "$S setup --at /run --name keeper.test --from /root/from"
check "it stands" has "https://keeper.test:7443" on "$S setup --at /srv/backups --name keeper.test --from /root/from"
[ $failed = 0 ] || { on "systemctl status kermanich-backup-server --no-pager | tail -20; journalctl -u kermanich-backup-server -n 30 --no-pager"; exit 1; }
K=/usr/local/lib/kermanich-backup-server/kermanich S="$K backup-server"
keys() { on "cat /etc/kermanich-backup-server/authority.pem /etc/kermanich-backup-server/root.env /etc/kermanich-backup-server/server.pem | sha256sum"; }
before=$(keys)
check "again changes nothing" has "keeper.test" on "$S setup --at /srv/backups --name keeper.test --from /root/from"
check "above all no key" test "$before" = "$(keys)"
check "another folder is refused" no "the backups lie in" on "mkdir -p /srv/other; $S setup --at /srv/other --name keeper.test --from /root/from"
check "only this machine reaches the port where logins are made" has "127.0.0.1:7444" on "ss -Hltn 'sport = :7444' | awk '{print \$4}' | sort -u | tr '\n' ' '"
check "no other one listens there" test "$(on "ss -Hltn 'sport = :7444' | grep -vc 127.0.0.1")" = 0

L=/usr/local/lib/kermanich-backup-server
runs() { on "/proc/\$(systemctl show -p MainPID --value kermanich-backup-server)/exe --version" | tr '\n' ' '; } # what really runs
if [ -n "${OLD:-}" ]; then
    WAS=$(basename "$OLD" | sed 's/^versitygw_v//; s/_Linux.*//')
    echo "== it began with $WAS"
    put "$OLD" /root/old.tar.gz
    on "mkdir /root/was && tar -xzf /root/old.tar.gz -C /root/was --strip-components 1 --no-same-owner && systemctl stop kermanich-backup-server && install -m 755 /root/was/versitygw $L/versitygw && systemctl start kermanich-backup-server; sleep 2"
    check "the earlier version runs" has "$WAS" runs
else
on "L=/usr/local/lib/kermanich-backup-server; mv \$L/versitygw \$L/real; printf '#!/bin/sh\nexec \$L/real \"\$@\"\n' | sed \"s|.L/real|\$L/real|\" > \$L/versitygw; chmod 755 \$L/versitygw" > /dev/null
check "another version is replaced, and the one before is kept" on "$S setup --at /srv/backups --name keeper.test --from /root/from && cmp /usr/local/lib/kermanich-backup-server/versitygw /usr/local/lib/kermanich-backup-server/real && grep -q real /usr/local/lib/kermanich-backup-server/versitygw.before"
fi

echo "== logins"
check "a wrong name is refused" no "small letters" on "$S add ../x"
check "no folder without a limit" no "how much room" on "$S add orders"
check "two folders" on "$S add orders --limit 5Gi && $S add other --limit 1Gi"
check "all limits together leave room" no "More than 90 %" on "$S add much --limit \$((\$(df --output=size -B1 /srv/backups | tail -1) / 10 * 9))"
check "no secret goes into a terminal" no "not written into a terminal" on "script -qec '$S login orders write' /dev/null"
on "umask 77; for n in orders other; do for w in write read; do $S login \$n \$w > /root/\$n-\$w; done; done" > /dev/null
check "what each may do" on "python3 -I /root/client.py rights"
check "a new secret ends the old one" on "cp /root/orders-read /root/old && $S login orders read > /root/orders-read && python3 -I /root/client.py ended /root/old /root/orders-read"

check "the watcher and the timer run" on "$S status"
check "the look of every day works as a service" on "systemctl start kermanich-backup-clean.service && systemctl show -p Result kermanich-backup-clean.service | grep -x Result=success"
on "systemctl stop kermanich-backup-watch"
check "status says when the watcher does not run" no "no limit is kept" on "$S status"
on "systemctl start kermanich-backup-watch"

if [ -n "${OLD:-}" ]; then
    echo "== the update from $WAS while a client writes"
    writer() { on "systemd-run --unit=writer --collect -p StandardOutput=append:/root/writer.log python3 -I /root/client.py write" > /dev/null; }
    count() { on "python3 -I /root/client.py count" | tail -1; }
    rest() { on "systemctl stop writer"; }
    writer; sleep 20; rest; had=$(count); before=$(keys)
    echo "        $had before the update"
    check "files are there" test "${had%% *}" -gt 100
    # It also notes the last number. Without that the next writer begins at 1 again and writes over files that are hidden.
    check "with their content" on "python3 -I /root/client.py confirmed"
    writer; sleep 5
    check "the update" on "/root/kermanich backup-server setup --at /srv/backups --name keeper.test --from /root/from"
    check "the new version runs" has 1.12.0 runs
    check "and the earlier one is kept" on "cmp /root/was/versitygw $L/versitygw.before"
    sleep 10; rest
    check "every confirmed file is there with its content, and the hidden ones are hidden" on "python3 -I /root/client.py confirmed"; tail -1 /tmp/keeper.out | sed 's/^/        /'
    now=$(count); echo "        $now after it, $(on "grep -c . /root/writer.log" | tail -1) calls failed while it started anew"
    check "nothing is missing" test "${now%% *}" -gt "${had%% *}"
    check "no key changed" test "$before" = "$(keys)"
    check "the same logins, and each may do what it did" on "python3 -I /root/client.py rights"
    check "a new secret ends the old one" on "cp /root/orders-read /root/old && umask 77 && $S login orders read > /root/orders-read && python3 -I /root/client.py ended /root/old /root/orders-read"
    check "status is good, and each login reads it" on "$S status && systemctl start kermanich-backup-clean.service && python3 -I /root/client.py status"
    echo "== and back"
    writer; sleep 5
    check "the one before runs again" on "cp $L/versitygw.before $L/back && mv $L/back $L/versitygw && systemctl restart kermanich-backup-server"
    sleep 10; rest
    check "it is $WAS" has "$WAS" runs
    check "every confirmed file is there with its content" on "python3 -I /root/client.py confirmed"; tail -1 /tmp/keeper.out | sed 's/^/        /'
    check "and what each login may do" on "python3 -I /root/client.py rights"
    check "setup brings it to the new one again" on "$S setup --at /srv/backups --name keeper.test --from /root/from"
    check "which runs, with all files" on "python3 -I /root/client.py confirmed"
    echo "$passed passed, $failed failed"; exit $((failed > 0))
fi

if [ -n "${MANY:-}" ]; then
    echo "== $MANY files"; LONG=9000
    on "systemctl stop kermanich-backup-watch; $S add many --limit 100Gi && umask 77 && for w in write read; do $S login many \$w > /root/many-\$w; done" > /dev/null
    # Filling it is not what is measured, so it need not reach the disk each time.
    U=/etc/systemd/system/kermanich-backup-server.service
    on "cp $U /root/unit; sed -i 's/ --fsync / /' $U; systemctl daemon-reload; systemctl restart kermanich-backup-server; sleep 2"
    check "they are there" on "python3 -I /root/client.py many many $MANY"; tail -1 /tmp/keeper.out
    on "sync; cp /root/unit $U; systemctl daemon-reload; systemctl restart kermanich-backup-server; sleep 2"
    on "df -h /srv/backups | tail -1; df -i /srv/backups | tail -1"
    took() { # took <name> <command>: time and memory of our program, and of the S3 server
        on "systemctl restart kermanich-backup-server; sleep 2; echo 3 > /proc/sys/vm/drop_caches; b=\$(date +%s.%N); systemd-run --wait --pipe --collect -q -p MemoryAccounting=yes -E HOME=/root --unit=one timeout 3000 bash -c '$2; cat /sys/fs/cgroup/system.slice/one.service/memory.peak | sed s/^/PEAK\ /' > /tmp/one 2>&1; e=\$(date +%s.%N); s=\$(cat /sys/fs/cgroup/system.slice/kermanich-backup-server.service/memory.peak); echo \"        $1: \$(awk \"BEGIN{printf \\\"%.1f\\\", \$e-\$b}\") s, ours \$((\$(sed -n 's/^PEAK //p' /tmp/one) >> 20)) MiB, S3 server with its files in memory \$((s >> 20)) MiB\"; grep -v PEAK /tmp/one | tail -3"
    }
    # BEFORE=<another kermanich>, to compare.
    if [ -n "${BEFORE:-}" ]; then
        put "$BEFORE" /root/before
        took "status, before" "/root/before backup-server status"; took "the daily look, before" "/root/before backup-server clean"
    fi
    took "status" "$S status"
    took "the daily look, nothing goes" "$S clean"
    check "as if 40 days had gone by" on "python3 -I /root/client.py aged many 42"
    took "the daily look that removes half" "$S clean"
    took "the daily look after that" "$S clean"
    took "remove, only told" "$S remove many"
    took "remove --now" "$S remove many --confirm many --now"
    exit $((failed > 0))
fi

echo "== a thief who fills the disk"
new() { on "umask 77; $S add $1 --limit $2 > /dev/null && for w in write read; do $S login $1 \$w > /root/$1-\$w; done"; }
for how in same parts tiny; do
    new "thief-$how" "$([ $how = tiny ] && echo 32Mi || echo 200Mi)" > /dev/null
    check "$how: above its limit it is stopped, and only it" on "python3 -I /root/client.py fill $how thief-$how"; grep "stopped after" /tmp/keeper.out | sed 's/^/        /'
done
check "people see it" has "IT MAY WRITE NOTHING: it holds" on "$S status"
check "with a higher limit it goes on at once" on "$S add thief-same --limit 3Gi && python3 -I /root/client.py may thief-same 200"
check "somebody stops it" on "$S stop thief-same && python3 -I /root/client.py may thief-same 403 && python3 -I /root/client.py may orders 200"
check "a look does not open it again" on "$S clean; python3 -I /root/client.py may thief-same 403"
check "and lets it go on" on "$S start thief-same && python3 -I /root/client.py may thief-same 200"
check "removing only tells" no "can be taken back for 7 days" on "$S remove thief-same"
check "the wrong name removes nothing" no "can be taken back" on "$S remove thief-same --confirm orders && $S remove thief-same --confirm orders --now"
check "it warns when somebody wrote there today" no "probably the wrong one" on "python3 -I /root/client.py lives other && $S remove other"
check "and says which database" no "postgres/id1 of Postgres/orders" on "$S remove other"
check "marked, its login may write nothing" on "$S remove thief-same --confirm thief-same && python3 -I /root/client.py may thief-same 403"
check "status counts the days" has "everything goes for ever in 7 days" on "$S status"
check "it cannot be added again meanwhile" no "backup-server keep thief-same" on "$S add thief-same --limit 1Gi"
check "one command takes it back" on "$S keep thief-same && python3 -I /root/client.py may thief-same 200 && ! $S status | grep 'goes for ever'"
check "nobody can take back what nobody removes" no "nobody is removing that" on "$S keep orders"
check "--now: it goes with its logins" on "$S remove thief-same --confirm thief-same --now && python3 -I /root/client.py gone thief-same"
check "one with unfinished uploads as well" on "$S remove thief-parts --confirm thief-parts --now && python3 -I /root/client.py gone thief-parts"
check "a path must not leave the folder" no "without a slash" on "$S remove orders --path ../other"
check "only one path" on "$S remove thief-tiny --path t --confirm thief-tiny/t --now && $S status | grep -A9 thief-tiny && python3 -I /root/client.py may thief-tiny 200"

echo "== a full disk"
leave() { on "rm -f /srv/backups/one; read size free < <(df --output=size,avail -B1 /srv/backups | tail -1); fallocate -l \$((free - size / 1000 * $1)) /srv/backups/one; df -h /srv/backups | tail -1"; }
leave 30
check "with 3 % left nobody may write" until_ok 60 on "python3 -I /root/client.py may orders 403"
check "and people see why" has "almost full" on "$S status"
on "rm /srv/backups/one"
check "with room again everybody may" until_ok 60 on "python3 -I /root/client.py may orders 200"
on "systemctl stop kermanich-backup-watch"; leave 0
on "cat /dev/zero > /srv/backups/two; sync; df -B1 /srv/backups | tail -1" > /dev/null
check "without one byte it accepts only what it can keep" on "python3 -I /root/client.py nospace"; grep accepted /tmp/keeper.out | sed 's/^/        /'
check "even then a login can be stopped" on "$S stop other && python3 -I /root/client.py may other 403"
on "rm -f /srv/backups/one /srv/backups/two; systemctl start kermanich-backup-watch; $S start other"
check "after that all go on" until_ok 60 on "python3 -I /root/client.py may other 200 && python3 -I /root/client.py may orders 200"

echo "== what goes and what stays"
check "without a check nothing goes" has "no check has been good yet" on "$S clean"
new goes-later 100Mi > /dev/null
check "files of forty days, and what was removed goes after seven" on "python3 -I /root/client.py history"
check "after 30 runs and a good check only what is not needed goes" on "python3 -I /root/client.py clean"
check "a second look finds nothing more" on "python3 -I /root/client.py again"
check "status for people" has "of the disk is used" on "$S status"
check "each login can read it" on "python3 -I /root/client.py status"

echo "== another machine, and another disk"
SET="$S setup --at /srv/backups --name keeper.test --from /root/from"; SET=${SET/$K/\/root\/kermanich}
on "tar -C /etc -cf /root/saved.tar kermanich-backup-server; ls -n /srv/backups | grep objects" > /tmp/before
count() { on "python3 -I /root/client.py count"; }
had=$(count | tail -1)
dead 1
check "the old disk and the saved settings on another machine" on "tar -C /etc -xf /root/saved.tar && $SET"
check "there the user has another number" test "$(cat /tmp/before)" != "$(on "ls -n /srv/backups | grep objects")"
check "all old logins work, and all versions are there" test "$had" = "$(count | tail -1)"
check "and they write" on "python3 -I /root/client.py may orders 200"
had=$(count | tail -1); dead 2
check "the old disk without the settings: it names what lies there" has "There are backups of orders" on "$SET"
check "the old logins do not fit its new certificate" no "" on "python3 -I /root/client.py old"
on "umask 77; for n in orders other; do $S add \$n --limit 1Gi > /dev/null; for w in write read; do $S login \$n \$w > /root/\$n-\$w; done; done" > /dev/null
check "after new logins all versions are there" test "$had" = "$(count | tail -1)"
on "systemctl stop kermanich-backup-watch kermanich-backup-server; umount /srv/backups"
check "a disk that is not mounted is not taken for a new one" no "--new-disk" on "$SET"
check "and nothing was written there" test -z "$(on "ls -A /srv/backups")"
on "mkfs.ext4 -qF /var/backup-disk && mount /srv/backups"
check "a new disk" has "need a new secret" on "$SET --new-disk"
check "the old secrets are worth nothing" on "python3 -I /root/client.py may orders 403"
on "umask 77; for n in orders other; do for w in write read; do $S login \$n \$w > /root/\$n-\$w; done; done; $S add orders --limit 5Gi" > /dev/null
check "with new ones it goes on" on "python3 -I /root/client.py may orders 200"

# cuts <how many>: 0 all is there, 1 a confirmed file is lost or damaged, 2 anything else went wrong.
cuts() {
    local n
    on "rm -f /root/confirmed; systemd-run --unit=writer --collect python3 -I /root/client.py write" > /dev/null
    for n in $(seq "$1"); do
        sleep $((RANDOM % 6 + 2)).$((RANDOM % 10))
        limactl stop -f $VM > /dev/null 2>&1
        until_ok 300 start && until_ok 60 on "ss -Hltn 'sport = :7443' | grep -q ." > /dev/null || { echo "after cut $n it does not come back"; return 2; }
        r=$(on "python3 -I /root/client.py confirmed") || { echo "after cut $n: $(tail -1 <<< "$r")"; grep -q '^NOT  file ' <<< "$r"; return $((1 + $?)); }
        on "systemd-run --unit=writer --collect python3 -I /root/client.py write" > /dev/null
    done
    tail -1 <<< "$r"
}
echo "== power cuts: $CUTS"
check "every confirmed file is there with its content" cuts "$CUTS"; sed 's/^/        /' /tmp/keeper.out
check "clean works after that" has "orders" on "$S clean"
if [ "$CONTROL" -gt 0 ]; then
    echo "== without --fsync, at most $CONTROL cuts"
    on "systemctl stop writer; sed -i 's/ --fsync / /' /etc/systemd/system/kermanich-backup-server.service && systemctl daemon-reload && systemctl restart kermanich-backup-server; sleep 2" > /dev/null
    cuts "$CONTROL" > /tmp/keeper.loss 2>&1; r=$?
    check "the checker finds a lost or damaged file" test $r = 1; sed 's/^/        /' /tmp/keeper.loss | tail -3
fi
echo "$passed passed, $failed failed"; [ $failed = 0 ]

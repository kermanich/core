#!/bin/bash
# Does run.sh end by itself, and does everything go, whatever happens to it? With stand-ins for `aws`, `ssh` and our own
# programs: no account, no login, no network. Less than a minute.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) T=$(mktemp -d) BAD=0
mkdir "$T/bin" "$T/out" "$T/empty"
# What hangs here listens to no signal but KILL. Left alone it would run until the computer is switched off, and hold that
# up. So it is killed at the end, and ends by itself when its folder has gone.
end() {
    local p; for p in $(cat "$T"/*/hung 2>/dev/null); do [[ "$(ps -o args= -p "$p")" != *"$T/bin/"* ]] || kill -KILL "$p"; done
    if [ -n "${LOOK:-}" ]; then echo "$T"; else rm -r "$T"; fi
}
trap end EXIT
# The account is a folder: one file for each thing that is there. `hang` names the call that never comes back.
cat > "$T/bin/aws" <<'AWS'
#!/bin/bash
echo "$*" >> "$W/calls"
hang() { trap '' INT TERM HUP; echo $$ >> "$W/hung"; while [ -d "$W" ]; do sleep 1; done; }
[ -e "$W/hang" ] && [[ "$*" == $(cat "$W/hang") ]] && hang
[ -e "$W/broken" ] && { x=$(cat "$W/broken"); [ "$x" -gt 0 ] && { echo $((x - 1)) > "$W/broken"; echo "An error occurred (Throttling)" >&2; exit 254; }; }
arg() { local w=$1; shift; while [ $# -gt 0 ]; do [ "$1" = "$w" ] && { echo "$2"; return; }; shift; done; }
s=$(arg --stack-name "$@")
case "$1 $2" in
"sts get-caller-identity") echo 123456789012 ;;
"cloudformation deploy") [[ "$*" == *--no-execute-changeset* ]] || touch "$W/there/machine"; touch "$W/there/$s" ;;
"cloudformation delete-stack") rm -f "$W/there/$s"; case $s in *-start) rm -f "$W/there/machine" ;; esac ;;
"cloudformation describe-stacks") [ -e "$W/there/$s" ] || { echo "Stack with id $s does not exist" >&2; exit 254; }; echo "10.0.0.1	192.0.2.1" ;;
"ec2 describe-instances") [ -e "$W/there/machine" ] && echo i-0abc; true ;;
"ec2 terminate-instances") rm -f "$W/there/machine" ;;
"ec2 run-instances") echo DryRunOperation >&2; exit 254 ;;
"configure export-credentials") echo '{"AccessKeyId": "one", "SecretAccessKey": "two"}' ;;
esac
AWS
cat > "$T/empty/kermanich-aws-empty" <<'X'
#!/bin/bash
cat /dev/stdin >/dev/null; echo "empty $*" >> "$W/calls"; rm -f "$W/there/bucket"
X
# The way into the member never opens, and what kermanich made there is a bucket.
printf '#!/bin/bash\ntouch "$W/there/bucket"; [ -e "$W/hang-ssh" ] || exit 255\ntrap "" INT TERM HUP; echo $$ >> "$W/hung"; while [ -d "$W" ]; do sleep 1; done\n' > "$T/bin/ssh"
printf '#!/bin/bash\necho "aws cloudformation deploy --stack-name kermanich-$5-start"\n' > "$T/bin/kermanich"
printf '#!/bin/bash\ntouch "${@: -1}"\n' > "$T/bin/ssh-keygen"
printf '#!/bin/bash\necho 192.0.2.7\n' > "$T/bin/curl"
printf '#!/bin/bash\nexit 0\n' > "$T/bin/caffeinate"
chmod +x "$T"/bin/* "$T/empty/kermanich-aws-empty"

# begin <name> <seconds that it may take> [stages]: starts run.sh as somebody in a terminal of their own would
begin() {
    export W=$T/$1; mkdir -p "$W/there" "$W/logs"
    local limit=$2; shift 2
    # Always hours away, whatever the time is now.
    local until; until=$(python3 -Ic 'import datetime; print((datetime.datetime.now() + datetime.timedelta(hours=9)).strftime("%H:%M"))')
    PATH=$T/bin:$PATH ACCOUNT=123456789012 UNTIL=$until LIMIT=$limit PAUSE=1 ONCE=${ONCE:-60} LOGS=$W/logs EMPTY=$T/empty \
        python3 -Ic 'import os,sys; os.setsid(); os.execvp(sys.argv[1], sys.argv[1:])' "$HERE/run.sh" "$T/out" "$@" > "$W/out" 2>&1 &
    RUN=$!; disown $RUN
}
within() { local end=$((SECONDS + $1)); shift; until "$@"; do [ $SECONDS -lt $end ] || return 1; sleep 0.3; done; }
gone() { [ -n "$(ls "$W/logs"/*.gone 2>/dev/null)" ] && [ -z "$(ls "$W/there")" ]; }
log() { grep -q "$1" "$W/logs"/*.log; }
# What hung must be dead too, or it could go on later and make something.
nobody() { local p; for p in $RUN $(cat "$W/hung" 2>/dev/null); do kill -0 "$p" 2>/dev/null && return 1; done; true; }
hung() { [ -s "$W/hung" ]; }
there() { [ -n "$(ls "$W/there")" ]; }
is() { local what=$1; shift; if "$@"; then echo "PASS  $what"; else echo "FAIL  $what"; BAD=$((BAD + 1)); sed 's/^/      /' "$W/out" "$W/logs"/*.log | tail -25; fi; }

mkdir -p "$T/1" "$T/2" "$T/3" "$T/4" "$T/5" "$T/6" "$T/7"
touch "$T/1/hang-ssh"; begin 1 6 machine
is "a step hangs for ever, and something is there" eval 'within 20 hung && there'
is "when the time is over everything goes" within 40 gone
is "and what hung is dead, and so is the run" within 5 nobody
is "it says why" log "the time of the run is over"

touch "$T/2/hang-ssh"; begin 2 600 machine; within 20 hung
kill -KILL $RUN
is "the run is killed: clean.sh begins at once and everything goes" within 40 gone

touch "$T/3/hang-ssh"; begin 3 600 machine; within 20 hung
kill -KILL -- -$RUN
is "the whole window is closed: the same" within 40 gone

begin 4 600 files
is "a run that ends well takes everything away itself" within 60 gone
is "with every step" grep -q "failed steps: 0" "$W/out"
within 5 nobody; sleep 2
is "and then clean.sh is not needed" eval '! log "clean.sh, time"'

touch "$T/5/hang-ssh"; begin 5 600 machine; within 20 hung
echo 7 > "$W/broken"; kill -KILL $RUN
is "AWS does not answer at first: it is tried again until everything is gone" within 60 gone
is "more than once" log "clean.sh, time 2"

touch "$T/6/hang-ssh"; ONCE=4 begin 6 600 machine; within 20 hung
echo 'ec2 describe-spot-instance-requests*' > "$W/hang"; kill -KILL $RUN
is "clean.sh hangs too" within 20 log "clean.sh hangs"
rm "$W/hang"
is "then it is stopped and begins again" within 40 gone

touch "$T/7/hang-ssh"; KEEP=1 begin 7 25 machine; within 20 hung
kill -KILL $(cat "$W/hung"); kill -TERM $RUN; within 15 nobody
is "KEEP=1 leaves it standing" eval 'within 5 log "as it was told" && there'
is "but only until the time is over" within 40 gone

is "no log lies in the repository" eval '[ -z "$(ls "$HERE"/*.log 2>/dev/null)" ]'
echo "failed: $BAD"; exit $BAD

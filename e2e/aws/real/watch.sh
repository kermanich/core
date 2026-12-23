#!/bin/bash
# Stands beside one run of run.sh and takes away what it made, if it cannot do that itself: it hangs, it was killed, its
# window was closed, or its time is over. Started by run.sh, in a session of its own.
#   watch.sh <process ID of run.sh> <second since 1970 at which it has to be over> <file that says: all is gone> <clean.sh and its arguments>
set -uo pipefail
RUN=$1 END=$2 GONE=$3; shift 3
trap '' HUP INT TERM
PAUSE=${PAUSE:-300} ONCE=${ONCE:-2700}
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
# The ID alone could belong to another program by now.
born() { ps -o lstart= -p "$1" 2>/dev/null; }
tree() { local c; echo "$1"; for c in $(pgrep -P "$1"); do tree "$c"; done; }
# All of it at once, and without asking: what hangs does not listen, and must not make anything while clean.sh looks.
stop() { local all; all=$(tree "$1"); kill -STOP $all 2>/dev/null; all="$all $(tree "$1")"; kill -KILL $all 2>/dev/null; }
BORN=$(born "$RUN")
alive() { [ -n "$BORN" ] && [ "$(born "$RUN")" = "$BORN" ]; }
over() { [ "$(date +%s)" -ge "$END" ]; }

while alive && ! over; do sleep 1; done
if alive; then
    [ -e "$GONE" ] && exit 0
    say "the time of the run is over, and it is still there: it is stopped now"; stop "$RUN"
elif [ -e "$GONE" ]; then
    exit 0
elif [ -e "$GONE.keep" ]; then
    say "the run left everything standing, as it was told. It goes when the time is over"
    until over; do sleep 1; done
else
    say "the run has ended without taking everything away"
fi
for try in 1 2 3 4 5 6 7 8 9 10 11 12; do
    say "clean.sh, time $try"
    "$@" </dev/null & c=$! BORN=$(born $c) until=$(($(date +%s) + ONCE))
    while kill -0 $c 2>/dev/null; do
        [ "$(date +%s)" -lt $until ] || { say "clean.sh hangs: it is stopped"; stop $c; break; }
        sleep 1
    done
    if wait $c 2>/dev/null; then touch "$GONE"; say "all of it is gone"; exit 0; fi
    sleep "$PAUSE"
done
say "SOMETHING IS STILL THERE AND COSTS MONEY. A person has to look: $*"
exit 1

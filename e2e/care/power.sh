# shellcheck shell=bash
# The UPS: Network UPS Tools with its own dummy-ups on m3. The file that it reads lies in memory and says
# "mains" after each start, as if the power were back.
ups() {
    on 3 "printf 'ups.status: %s\nbattery.charge: %s\nbattery.runtime: %s\n' '$1' '$2' '$3' > /run/rack1.new && mv /run/rack1.new /run/rack1.dev"
}
power_of() { k node health $1 | grep ' power '; }
battery() { k node list --json | json 'sum("battery" in n["why"] for n in d)'; }
# Lima says "Running", and the tool of our test host "on".
running() { limactl list 2>/dev/null | awk -v n="$NAME-" 'index($1,n)==1 && / on( |$)|Running/ {sub(n,"",$1); printf "%s ", $1}'; }
# Every machine has another number of its start than before.
differ() { local now; now=$(boots); [ "$(wc -w <<<"$1")" = "$(wc -w <<<"$now")" ] && [ -z "$(comm -12 <(tr ' ' '\n' <<<"$1" | sort -u | grep .) <(tr ' ' '\n' <<<"$now" | sort -u | grep .))" ]; }
part_power() {
    local i before end last="" now t
    upkeep <<<"$UPDATES"
    on 3 "DEBIAN_FRONTEND=noninteractive apt-get -qqy -o DPkg::Lock::Timeout=300 install --no-install-recommends nut-server nut-client >/dev/null 2>&1
echo MODE=netserver > /etc/nut/nut.conf
printf '[rack1]\ndriver = dummy-ups\nport = /run/rack1.dev\nmode = dummy-loop\n' > /etc/nut/ups.conf
echo 'LISTEN 10.77.0.3 3493' > /etc/nut/upsd.conf
echo 'f /run/rack1.dev 0644 root root - ups.status: OL\nbattery.charge: 100\nbattery.runtime: 1800\n' > /etc/tmpfiles.d/rack1.conf
systemd-tmpfiles --create /etc/tmpfiles.d/rack1.conf; systemctl daemon-reload
systemctl disable --now nut-monitor; systemctl enable --now nut-driver-enumerator nut-server; systemctl restart nut-driver-enumerator nut-server" >/dev/null 2>&1
    check "upsd answers" until_ok 60 on 3 'upsc rack1@10.77.0.3 ups.status | grep -q OL'
    # Something is due on m4, so that there is something that waits. It begins only when somebody says so.
    on 4 'touch /run/reboot-required; echo e2e > /run/reboot-required.pkgs'
    for i in $ALL; do on $i "echo 'ups: rack1@10.77.0.3:3493' >> /etc/kermanich/node.yaml; systemctl restart kermanich-node"; done
    check "a machine says that it has mains" until_ok 60 has 'mains' power_of m4
    check "all as before" until_ok 120 is "m1=closed m2=closed m3=closed m4=ready m5=ready" states
    check "m4 has to start again" until_ok 60 has '^due$' due m4

    ups 'OB DISCHRG' 60 900
    check "no mains: all five say so" until_ok 60 is 5 battery
    check "an urgent alert says it" until_ok 60 has 'ups:rack1.*/battery' alerts
    k updates start >/dev/null
    check "updates wait, also when a person starts them" until_ok 30 has 'm4: waits: .*runs on the battery' k updates
    check "the programs go on" shop 4 5
    on 3 systemctl stop nut-server
    check "nobody can ask the UPS any more: another alert" until_ok 60 has 'ups:rack1.*/silent' alerts
    before=$(boots); sleep 90
    check "and nothing is switched off or started again" is "$before" boots
    k updates stop --why test >/dev/null
    check "the machines still count as on battery" is 5 battery
    on 3 systemctl start nut-server
    ups 'OL CHRG' 70 1200
    check "mains is back: they take programs again" until_ok 90 is 0 battery
    # Five minutes, and again five when another member leads meanwhile.
    check "the alerts end" until_ok 780 no has 'ups:' alerts
    ups 'OB LB CAL' 10 60; sleep 30
    check "the UPS tests itself: nothing follows" is "m1=closed m2=closed m3=closed m4=ready m5=ready" states
    ups 'OL' 100 1800; sleep 10
    check "everything is settled" until_ok 120 settled

    before=$(boots)
    check "(control) all five run" is "$(printf '%s ' $ALL)" running
    say "the battery is nearly empty"
    ups 'OB DISCHRG LB' 8 100
    end=$((SECONDS + 600))
    while [ $SECONDS -lt $end ]; do
        now=$(running); [ "$now" = "$last" ] || say "running: ${now:-none}"; last=$now
        [ -n "$now" ] || break; sleep 1
    done
    check "all five are off" [ -z "$now" ]
    say "mains is back"
    ${KERM_VM_START:-limactl --tty=false start} $(for i in $ALL; do vm $i; done) >/dev/null
    check "each has started again" differ "$before"
    check "all come back" until_ok 300 is "m1=closed m2=closed m3=closed m4=ready m5=ready" states
    check "everything settles" until_ok 300 settled
    check "the shop answers" until_ok 60 shop 4 5
    # What each machine wrote about its last minutes, in the order of time.
    for i in $ALL; do
        on $i "journalctl -b -1 -o short-unix --no-pager -u kermanich-node | sed -n 's/^\([0-9.]*\) .*\(the UPS is low.*\|goes down alone\)/\1 \2/p'; journalctl -b -1 -o short-unix --no-pager | tail -1 | cut -d' ' -f1 | sed 's/\$/ last line/'" | sed "s/^/m$i /"
    done > /tmp/care-down.$$; sort -k2 /tmp/care-down.$$ | grep 'UPS\|last\|alone'
    t=$(sort -k2 /tmp/care-down.$$); rm -f /tmp/care-down.$$
    check "programs stop before databases, on all machines" \
        python3 -Ic 'import sys
l = [x.split(None, 2) for x in sys.argv[1].splitlines() if "UPS" in x]
at = lambda w: [float(x[1]) for x in l if w in x[2]]
off = {x[0]: float(x[1]) for x in l if "switches off" in x[2]}
assert len(at("programs stop")) == 5 and max(at("programs stop")) < min(at("databases stop")), l
assert max(off["m4"], off["m5"]) < min(off["m1"], off["m2"], off["m3"]), off' "$t"
    k node list
}

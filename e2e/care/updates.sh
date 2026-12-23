# shellcheck shell=bash
# Updates of the system: real packages of Debian's security archive, and real reboots, of members and of the others.
due() { k updates --json | json "next(m['state'] for m in d['machines'] if m['name']=='$1')"; }
all_done() { k updates --json | json 'all(m["state"]=="up to date" for m in d["machines"])' | grep -q True; }
looked() { k updates --json | json 'all(m["asked"]>0 and not m["state"].startswith("unknown") for m in d["machines"])' | grep -q True; }
stopped() { k updates --json | json 'd["stopped"] and d["stopped"][1]'; }
boots() { local i; for i in $ALL; do boot $i; done; }
UPDATES='kind: Upkeep
name: machines
spec:
  updates: {watch: 1m}'
part_updates() {
    local i before after end t down=0 most=0 n who first l asked=0
    upkeep <<<"$UPDATES"
    check "every machine has asked its package servers" until_ok 300 looked
    for i in $ALL; do on $i 'touch /run/reboot-required; echo e2e > /run/reboot-required.pkgs; systemctl restart kermanich-node'; done
    check "all five are due" until_ok 120 eval '[ "$(k updates --json | json "sum(m[\"state\"]==\"due\" for m in d[\"machines\"])")" = 5 ]'
    k updates
    before=$(boots); sleep 60
    check "without a window and without a word nothing begins" is "$before" boots
    l=$(leader); say "$l leads"
    check "the plan: machines without a member first, and the one that leads last" \
        eval '[[ "$(k updates --json | json "*(m[\"name\"] for m in d[\"machines\"])")" == "m4 m5 "*" $l" ]]'
    check "it names what stops in place" has '^m4, m5: stops in place.*StatefulService/disks' k updates
    k updates start >/dev/null
    end=$((SECONDS + 3000)); first=
    # How often the shop fails while machine after machine goes down, asked where a machine is up.
    while [ $SECONDS -lt $end ] && ! all_done; do
        n=$(k node list --json | json 'sum(n["state"] not in ("ready","closed") for n in d)')
        [ "${n:-0}" -gt "$most" ] && most=$n
        # A new leader has not heard from the machines yet, and says `unknown` for some seconds.
        who=$(k updates --json | json '*(m["name"] for m in d["machines"] if m["state"] not in ("due","up to date") and not m["state"].startswith("unknown"))')
        [ -n "$who" ] && [[ " $first " != *" $who "* ]] && { first="$first $who"; say "now $who"; }
        for i in 4 5; do shop $i $i && break; done >/dev/null 2>&1 || down=$((down + 1))
        asked=$((asked + 1)); sleep 3
        [ -z "$(stopped | grep -v None)" ] || break
    done
    after=$(boots)
    check "all are up to date" all_done
    k updates
    check "each has started again, once or more" eval '[ "$(comm -12 <(sort <<<"$before") <(sort <<<"$after") | wc -l)" -eq 0 ]'
    check "in this order: $first" eval '[[ "$first" == " m4 m5 "*" $l" ]]'
    check "never two at once (most: $most)" [ "$most" -le 1 ]
    check "the shop always answered on one of the two ($asked times asked, $down failed)" [ "$down" -eq 0 ]
    check "no security update is left" eval 'for i in $ALL; do ! on $i "apt-get -s dist-upgrade" | grep "^Inst [^ ]* \[" | grep -q Security || exit 1; done'
    check "everything settles" until_ok 300 settled

    # One that does not come back: its agent does not start any more.
    for i in 4 5; do on $i 'touch /run/reboot-required; systemctl restart kermanich-node'; done
    until_ok 120 is due due m4
    on 4 systemctl disable kermanich-node >/dev/null 2>&1
    before=$(boot 5)
    k updates start >/dev/null
    check "m4 goes and does not come back: all stops" until_ok 1500 has 'm4: it did not come back' stopped
    check "an urgent alert says it" until_ok 60 has 'updates:stopped' alerts
    check "m5 was not touched" is "$before" boot 5
    check "the shop answers there" until_ok 60 shop 5 5
    on 4 systemctl enable --now kermanich-node >/dev/null 2>&1
    check "m4 is back" until_ok 120 has 'drained\|draining' state m4
    sleep 60
    check "and still nobody goes on" is "$before" boot 5
    k node undrain m4 >/dev/null; until_ok 120 is ready state m4
    k updates start >/dev/null
    check "a person goes on, and m5 follows" until_ok 600 rebooted 5 "$before"
    check "all are up to date" until_ok 600 all_done
    check "everything settles" until_ok 300 settled
}

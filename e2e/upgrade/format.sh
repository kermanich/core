# shellcheck shell=bash
# Sourced by run.sh with PUBLISHED=1, after the upgrade and before `finish`: what older programs cannot read is not written
# as long as they may come back, and `finish` goes by what each program reads. The published version and this one have the
# same number, so the number must not decide anything. m4 still has the published agent when `format_waits` begins.
#
#   up m4 …             the upgrade of m1 to m3 only
#   format_waits        with m4 left behind
#   up …                the same upgrade again, which brings m4
#   format_finishes     orders `finish` itself; nothing leads back after it
#
# BEFORE=2: the older programs are of 23 December, so what came with format 3 waits too, and `finish` takes both steps at once.
BEFORE=${BEFORE:-3}

# The role and the backups came with the published version, so they do not wait. The signature is new.
role() { quiet 1 'kermanich role grant kim tester -n /shop'; }
whole_plan() { refused 1 "$1" 'kermanich approve --plan 0123456789ab --print'; }
backup_file() { printf 'kind: Volume\nname: kept\nspec: {size: 64Mi, backup: {every: 1h, keep: 1d}}\n'; }
planned() { backup_file | on 1 'cat > /root/kept.yaml'; on 1 'cd /root/files && mkdir -p /root/try && cp -r . /root/try/ && cp /root/kept.yaml /root/try/targets/dev/kept.yaml && kermanich plan /root/try/targets/dev'; }
# format_is <n>: `finish --plan` changes nothing and says which format the store has
format_is() { on 1 "$(up "${2:-}" | sed 's/ --yes//') finish --plan 2>&1" | grep -q "store has format $1"; }

format_waits() {
    say "== m4 has the published agent, and the upgrade is not finished"
    check "one signature for a whole plan is refused, because older programs do not know it" whole_plan 'kermanich upgrade finish'
    PLANNED=$(planned 2>&1)
    check "a plan with a backup shows the volume" grep -q 'Volume/kept' <<< "$PLANNED"
    if [ "$BEFORE" -ge 3 ]; then
        check "what the published version knows does not wait: a role" role
        check "it is in the store" on 1 'kermanich role list | grep -q tester'
        check "and the plan does not ask to finish the upgrade first" no grep -q 'finish the upgrade first' <<< "$PLANNED"
    else
        check "a role waits, because older programs do not know it" refused 1 'kermanich upgrade finish' 'kermanich role grant kim tester -n /shop'
        check "nothing of it is in the store" on 1 'l=$(kermanich role list) && ! grep -q tester <<< "$l"'
        check "and the plan asks to finish the upgrade first" grep -q 'finish the upgrade first' <<< "$PLANNED"
    fi
    check "finish is refused, and names the machine that is behind" refused 1 'm4' "$(up) finish"
    check "also when it is left out" refused 1 'm4' "$(up m4) finish"
    check "the core itself takes no such order either" refused 1 'm4' 'kermanich machine raise 4'
}
format_finishes() {
    say "== every machine has the new programs"
    check "the store still has the format of the published version" format_is "$BEFORE"
    must "the upgrade is finished" quiet 1 "$(up) finish"
    check "a whole plan can be asked about now, and there is none of this name" whole_plan 'nothing waits with a plan'
    [ "$BEFORE" -ge 3 ] || check "a role can be given now" role
    check "nothing leads back" refused 1 'finished' "$(up) back"
    check "everything settles" until_ok 300 settled
}

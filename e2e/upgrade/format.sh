# Sourced by run.sh with PUBLISHED=1, after the upgrade and before `finish`: what older programs cannot read is not written
# as long as they may come back, and `finish` goes by what each program reads. The published version and this one have the
# same number, so the number must not decide anything. m4 still has the published agent when `format_waits` begins.
#
#   up m4 …             the upgrade of m1 to m3 only
#   format_waits        with m4 left behind
#   up …                the same upgrade again, which brings m4
#   format_finishes     orders `finish` itself; nothing leads back after it

role() { quiet 1 'kermanich role grant kim tester -n /shop'; }
backup_file() { printf 'kind: Volume\nname: kept\nspec: {size: 64Mi, backup: {every: 1h, keep: 1d}}\n'; }
planned() { backup_file | on 1 'cat > /root/kept.yaml'; on 1 'cd /root/files && mkdir -p /root/try && cp -r . /root/try/ && cp /root/kept.yaml /root/try/targets/dev/kept.yaml && kermanich plan /root/try/targets/dev'; }
# format_is <n>: `finish --plan` changes nothing and says which format the store has
format_is() { on 1 "$(up "${2:-}" | sed 's/ --yes//') finish --plan 2>&1" | grep -q "store has format $1"; }

format_waits() {
    say "== m4 has the published agent, and the upgrade is not finished"
    check "a role that older programs do not know is refused" refused 1 'kermanich upgrade finish' 'kermanich role grant kim tester -n /shop'
    check "and it is not in the store" no on 1 'kermanich role list | grep -q tester'
    check "a role that they know is given" quiet 1 'kermanich role grant kim viewer -n /shop'
    check "a plan with a field that they do not know says what to do" bash -c "grep -q 'finish the upgrade first' <<< \"\$1\"" _ "$(planned 2>&1)"
    check "finish is refused, and names the machine that is behind" refused 1 'm4' "$(up) finish"
    check "also when it is left out" refused 1 'm4' "$(up m4) finish"
    check "the core itself takes no such order either" refused 1 'm4' 'kermanich machine raise 3'
}
format_finishes() {
    say "== every machine has the new programs"
    check "the store still has the format of the published version" format_is 2
    must "the upgrade is finished" quiet 1 "$(up) finish"
    check "the role is given now" role
    check "nothing leads back" refused 1 'finished' "$(up) back"
    check "everything settles" until_ok 300 settled
}

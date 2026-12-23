# shellcheck shell=bash
# Hardware: a real broken page of memory, and a disk that says what a file says.
health() { k node health "$1"; }
smart() {
    on 4 "cat > /root/smart.json <<'J'
{\"model_name\":\"E2E 1TB\",\"serial_number\":\"E2E-1\",\"smart_status\":{\"passed\":$1},\"nvme_smart_health_information_log\":{\"critical_warning\":$2,\"available_spare\":100,\"available_spare_threshold\":10,\"percentage_used\":3,\"media_errors\":0}}
J"
}
moved() { k node list --json | json "any(l.startswith('Service/') for n in d if n['name']=='$1' for l in n['left'])" | grep -q False; }
part_hardware() {
    check "a disk of a VM is unknown, and not well" until_ok 60 has 'vda .*unknown' health m5
    check "so is memory without ECC" has 'corrected errors unknown' health m5
    # The agent asks a disk every 30 minutes, and at once when it starts.
    smart true 0
    on 4 "printf '#!/bin/sh\ncat /root/smart.json\n' > /usr/local/sbin/smartctl; chmod 755 /usr/local/sbin/smartctl; systemctl restart kermanich-node"
    check "a disk that answers is well" until_ok 60 has 'E2E 1TB E2E-1: says that it is well' health m4
    upkeep <<'Y'
kind: Upkeep
name: machines
spec:
  health:
    close: [disk, memory]
    drain: {disk: failing}
Y
    check "nothing happens to well machines" is "m1=closed m2=closed m3=closed m4=ready m5=ready" states
    smart false 4
    on 4 systemctl restart kermanich-node
    check "it fails: its programs move away" until_ok 120 has 'drained\|draining' state m4
    check "only what belongs there stays: its disk, and what runs on every machine" until_ok 180 moved m4
    check "why" has 'fails: it is no longer reliable' why m4
    check "an alert says it" until_ok 60 has 'hardware:m4/disk-vda/failing' alerts
    check "the shop answers from the other one" until_ok 60 shop 5 5
    k node list
    # A page of our own, so that the kernel can really take it away.
    on 5 "python3 -Ic '
import mmap, os, struct
m = mmap.mmap(-1, 4096); m[0] = 1
with open(\"/proc/self/pagemap\", \"rb\") as f:
    import ctypes
    a = ctypes.addressof(ctypes.c_char.from_buffer(m)); f.seek(a // 4096 * 8)
    page = struct.unpack(\"Q\", f.read(8))[0] & ((1 << 55) - 1)
open(\"/sys/devices/system/memory/hard_offline_page\", \"w\").write(hex(page * 4096))
os._exit(0)'"
    check "the kernel has lost a page of memory" on 5 "grep -q 'HardwareCorrupted: *4 kB' /proc/meminfo"
    check "memory fails: the machine is closed" until_ok 60 is closed state m5
    check "an alert says it" until_ok 60 has 'hardware:m5/memory/uncorrected' alerts
    sleep 30
    check "it is not emptied, because nobody has declared it" is closed state m5
    k node health
    # The disk was replaced.
    smart true 0; on 4 systemctl restart kermanich-node
    check "a repaired disk is well" until_ok 60 has 'says that it is well' health m4
    sleep 15
    check "and a person decides when the machine takes part again" is draining state m4
    k node undrain m4 >/dev/null; k node open m4 >/dev/null
    k node open m5 >/dev/null
    sleep 30
    check "whoever opens a machine is not overruled" is "m1=closed m2=closed m3=closed m4=ready m5=ready" states
    # A lost page stays lost until the machine starts, and this test is over.
    local before; before=$(boot 5)
    on 5 "systemctl stop kermanich-node; rm -f /var/lib/kermanich-node/hardware; systemctl reboot" 2>/dev/null
    check "it starts again" until_ok 120 rebooted 5 "$before"
    check "all as before" until_ok 180 is "m1=closed m2=closed m3=closed m4=ready m5=ready" states
    on 4 "rm -f /usr/local/sbin/smartctl; systemctl restart kermanich-node"
    check "everything settles" until_ok 300 settled
}

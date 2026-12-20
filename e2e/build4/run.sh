#!/bin/bash
# The final test of build 4 (spec4.md, section 10) on three VMs of this Mac. Takes about four hours with
# 200 faults. Usage: e2e/build4/run.sh <folder with the Linux programs> [faults] [seed]
# The folder needs kermanich, kermanich-core, kermanich-courier, kermanich-node, kermanich-hold,
# kermanich-ui and kerm-e2e (see build.sh). A stopped Lima VM `kerm-base` with Debian 13 is cloned.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
export KERM_OUT=$1
(cd "$here/tool" && cargo build --release --locked)
t="$here/tool/target/release/kerm-e2e"
"$t" drive down
"$t" drive up one grow disks policy people spread volumes minority 10 power faults "${2:-200}" "${3:-1}" drain replace && "$t" drive down

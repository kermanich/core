#!/bin/bash
# Before each push: from the published version to this one, as the people do who have it, with nothing cut off.
#   published.sh <folder with the Linux programs and kerm-e2e> <folder with the published programs, and dist/>
# The core leads on another machine than OpenBao. If a generated secret hangs with the published version, the upgrade must
# end that. Then the way back, all machines without power at once, and the upgrade as soon as they answer. It may wait or
# say that it cannot begin yet, but never stop half way, and nothing may be lost. Four VMs, see run.sh.
# TESTS=1: an installation for tests, so without a backup, and with patches that have to stay.
PLAIN=1 PUBLISHED=1 exec bash "$(dirname "$0")/run.sh" "$@"

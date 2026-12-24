# shellcheck shell=bash
# A disk of EBS that follows its program from one machine to another. run.sh does this in a real account, and
# ../volume.sh the same on virtual machines with the simulated one, so that the steps themselves are tried.
# It needs from them: on, check, until_ok, no, says, json, target, apply, approve, ready and
#   ebs                   names of the disks of the namespace /volume that AWS has
#   power off|on <i-…>    what a person does at the console, and waits until AWS says it
notes() { on "kermanich get $1/notes -n /volume --json" | json "$2"; }
at() { notes Volume "d['status'].get('node', '')"; }
disk() { notes Volume "d['status'].get('disk', '')"; }
inside() { on "kermanich exec Service/notes -n /volume -- $*"; }
elsewhere() { local n; n=$(at) && [ -n "$n" ] && [ "$n" != "$1" ] && ready /volume; }
content() { inside cat /data/word | tr -d '\r' | grep -qx "$WORD"; }
machine() { on "kermanich node list --json" | json "next(($2) for n in d if n['name'] == '$1')"; }
# The df of busybox breaks the line after a long name.
larger() { [ "$(inside df -Pk /data | awk 'NF >= 5 { n = $(NF - 4) } END { print n }')" -gt "$1" ]; }
quiet() { ! on "kermanich status" | grep 'kermanich approve'; }
same() { [ "$(disk)" = "$1" ] && [ "$(ebs | tr '\t' '\n' | grep -c .)" = 1 ]; }
# Says what it answers, so that a refusal is seen. 3: ordered, and something waits for a signature.
retire() { on "kermanich apply /root/targets/volume; [ \$? = 3 ]"; }
worn() { on "kermanich status" | grep 'is worn'; }
gone() { approve; none ebs; }

volume_moves() {
    local first second d id
    WORD=word-$RANDOM
    target volume
    on "cat > /root/targets/volume/all.yaml" < "$HERE/volume.yaml"
    check "the writer gets the rights" connect volume --write --from /root/targets/volume
    check "a disk and its program are applied" apply volume
    check "the program runs with its disk" until_ok 900 ready /volume || { on "kermanich status"; return 1; }
    d=$(disk) first=$(at)
    check "AWS has this one disk" same "$d"
    check "the program writes" inside "sh -c 'echo $WORD > /data/word && sync'"
    check "the same files again change nothing" on "kermanich plan /root/targets/volume"

    say "-- a machine is emptied"
    check "the machine is drained" on "kermanich node drain $first --why 'the disk shall move'"
    check "disk and program are on the other one" until_ok 900 elsewhere "$first"
    check "with what was written" until_ok 60 content
    check "it is the same disk, and there is no second one" same "$d"
    check "nobody was asked" quiet
    on "kermanich node undrain $first" >/dev/null

    say "-- it grows while the program runs"
    on "sed -i 's/size: 1Gi/size: 3Gi/' /root/targets/volume/all.yaml"
    check "a larger size is applied" apply volume
    check "the program has the room" until_ok 1200 larger 2500000
    check "what was written is there" content

    say "-- a machine is off. A person has switched it off in AWS, and says so"
    second=$(at) id=$(machine "$second" "n['labels']['ec2-instance']")
    check "AWS says that it is stopped" power off "$id"
    check "kermanich misses it" until_ok 600 eval "machine $second \"n['state']\" | grep -qx 'silent\|lost'"
    check "the person says that it is off" on "kermanich node confirm-dead $second --boot '$(machine "$second" "n['boot']")' --why 'stopped in AWS'"
    check "disk and program are on the other one again" until_ok 1200 elsewhere "$second"
    check "with what was written" until_ok 60 content
    check "it is the same disk, and there is no second one" same "$d"
    check "nobody was asked: AWS's word that it is stopped was enough" quiet
    check "the machine is started" power on "$id"
    check "and comes back" until_ok 900 eval "machine $second \"n['state']\" | grep -qx ready"

    # Disks of EBS report 0 % spare room with a limit of 0: they do not know it. By now they were asked.
    check "nobody calls the disk worn" no worn

    say "-- the end of it"
    # An empty folder deletes nothing: kermanich wants to be told.
    on "rm /root/targets/volume/all.yaml; echo 'retire: true' >> /root/targets/volume/target.yaml"
    check "the end of everything is ordered" retire
    check "and a person is asked" until_ok 300 no quiet
    sleep 180
    check "without a signature the disk stays" same_there "$d"
    check "with signatures it goes" until_ok 1200 gone
}
same_there() { ebs | tr '\t' '\n' | grep -qx "$1"; }

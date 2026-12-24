# shellcheck shell=bash
# Sourced by inside.sh: a registry with a password.
login() {
    local p wrong; p=$(random); wrong=$(random)
    (umask 077; printf %s "$p" > /root/registry-password)
    for r in "5555 " "5556 private /root/registry-password"; do
        read -r port more <<< "$r"
        printf '[Service]\nExecStart=%s registry %s %s\nRestart=always\n[Install]\nWantedBy=multi-user.target\n' \
            $BIN/kerm-e2e $BIN/shop "$more" > /etc/systemd/system/registry-$port.service
        systemctl enable --now registry-$port 2>/dev/null
    done
    local image; image=$($BIN/kerm-e2e image $BIN/shop); PRIVATE=${image/5555/5556}
    secret() { printf 'kind: Secret\nname: images\nspec:\n  registry: %s\n  source: {import: {keys: [username, password]}}\n  access: [{to: Service/web, role: pull}]\n' "$1"; }
    check "login: the registry refuses without" no curl -q -sf http://127.0.0.1:5556/v2/

    secret ghcr.io/acme > $WORK/targets/t/images.yaml
    service web "$PRIVATE" "    logins: [Secret/images]" > $WORK/targets/t/web.yaml
    k plan $WORK/targets/t > /root/plan.txt 2>&1
    check "login: the plan refuses one for another registry" grep -q "no image comes from there" /root/plan.txt
    secret 127.0.0.1:5556 > $WORK/targets/t/images.yaml
    commit "A private image"
    check "login: waits for a person" until_ok 60 says Service/web "kermanich secret set Secret/images"
    set_login() { printf 'robot\n%s\n' "$1" | k secret set Secret/images -n /t --key username --key password; }
    set_login "$wrong"
    check "login: a wrong one is refused and named" until_ok 90 says Service/web "does not take the login"
    set_login "$p"
    check "login: a new password is enough, the copy runs" until_ok 120 ask web /ready
    check "login: settles" all_settled

    # The image is on this machine now. Another program names it without a login.
    service thief "$PRIVATE" > $WORK/targets/t/thief.yaml; commit "No login"
    check "login: who has none does not get the image from the disk" until_ok 90 says Service/thief "need a login"
    check "login: it does not run" no pid thief
    rm $WORK/targets/t/thief.yaml; commit "Gone"
    systemctl stop registry-5556 kermanich-core kermanich-courier
    kill -9 "$(pid web)"; systemctl restart kermanich-node
    check "login: starts again without registry, core and courier" until_ok 60 ask web /ready
    systemctl start kermanich-courier kermanich-core registry-5556
    check "login: settles again" all_settled 180
    check "login: the password is nowhere" nowhere "$p"
    check "login: neither is the wrong one" nowhere "$wrong"
}
login_after() { check "login: runs after a power cut" until_ok 180 ask web /ready; }

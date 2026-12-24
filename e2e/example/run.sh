#!/bin/bash
# The way of a change at GitHub: a pull request is checked, planned, merged, and then runs on a server.
#   run.sh prepare <owner/repository>           puts release/example into a new, empty repository, on `main`.
#                                               HELLO=ghcr.io/kermanich/hello@sha256:… is the image of the release
#   run.sh try <owner/repository> <command>     opens a pull request, waits, merges it, and looks at the server
# <command> runs its input as root on a server that was installed with this repository as `--source`, such as
# `ssh root@192.0.2.10 bash -s`. Without it only the part at GitHub is tried.
# APP=1: the installation is connected to GitHub with its App, so its plan has to stand on the pull request before the merge.
# It writes to GitHub as whoever is signed in with `gh`: a branch, two pull requests, a merge. It needs git and gh.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); what=${1:-}; repo=${2:-}; server=${3:-}
[[ $repo =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]] || { sed -n '2,10s/^# //p' "$0" >&2; exit 1; }
w=$(mktemp -d); bad=0 pulls=(); say() { echo "== $*"; }
end() { # what was opened and not merged is closed again
    local p; for p in ${pulls[@]+"${pulls[@]}"}; do gh pr close "$p" --repo "$repo" --delete-branch >/dev/null 2>&1 || true; done; rm -rf "$w"
}
trap end EXIT
good() { echo "good  $1"; }
no() { bad=$((bad + 1)); echo "BAD   $1"; }
until_() { # seconds, name, command…
    local t=$((SECONDS + $1)) from=$SECONDS name=$2; shift 2
    until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $t ] || { no "$name"; return 1; }; sleep 5; done; good "$name ($((SECONDS - from)) s)"
}
case $what in
prepare)
    [ -z "$(gh api "repos/$repo/branches" --jq '.[].name' 2>/dev/null)" ] || { echo "$repo is not empty, and this would write over it" >&2; exit 1; }
    [[ "${HELLO:-}" =~ ^ghcr\.io/kermanich/hello@sha256:[0-9a-f]{64}$ ]] || { echo "say with HELLO which image the release has" >&2; exit 1; }
    cp -R "$HERE/../../release/example/." "$w/"; cd "$w"
    H=$HELLO perl -pi -e 's/^( *image: ).*/$1$ENV{H}/; $_ = "" if /^ *# Comes with/' targets/demo/hello.yaml
    git init -q -b main; git add -A; git commit -q -m "An example for kermanich"
    git push -q "https://github.com/$repo.git" main
    # Nobody merges past the check, and nobody rewrites `main`.
    gh api -X POST "repos/$repo/rulesets" --input - >/dev/null <<'J'
{"name": "main", "target": "branch", "enforcement": "active", "conditions": {"ref_name": {"include": ["~DEFAULT_BRANCH"], "exclude": []}},
 "rules": [{"type": "deletion"}, {"type": "non_fast_forward"}, {"type": "pull_request", "parameters": {"required_approving_review_count": 0,
   "dismiss_stale_reviews_on_push": false, "require_code_owner_review": false, "require_last_push_approval": false, "required_review_thread_resolution": false}},
  {"type": "required_status_checks", "parameters": {"strict_required_status_checks_policy": false, "required_status_checks": [{"context": "kermanich"}]}}]}
J
    say "$repo is ready. Next: a server with --installation example --source https://github.com/$repo.git";;
try)
    word="Hello $(date -u +%Y-%m-%d-%H%M%S)"
    git clone -q --depth 1 "https://github.com/$repo.git" "$w/r"; cd "$w/r"; f=targets/demo/hello.yaml
    pull() { # branch, text: opens a pull request with what was changed, and prints its number
        git switch -q -c "$1"; git commit -q -a -m "$2"; git push -q origin "$1"
        gh pr create --repo "$repo" --head "$1" --base main --title "$2" --body "Opened by e2e/example/run.sh of kermanich/core." | sed 's|.*/||'
    }
    state() { gh pr checks "$1" --repo "$repo" --json name,state --jq '.[] | select(.name == "kermanich") | .state' 2>/dev/null; }
    is() { state "$1" | grep -qx "$2"; }

    say "a mistake is found before the merge"
    b=try-mistake-$(date +%s); sed -i.old 's/^  copies: .*/  copies: many/' $f; rm $f.old
    p=$(pull "$b" "A mistake, to see it refused"); pulls+=("$p")
    until_ 600 "the check fails" is "$p" FAILURE || true
    # The rule of the branch holds, also for whoever may write.
    if gh pr merge "$p" --repo "$repo" --squash >/dev/null 2>&1; then no "it was merged"; else good "it cannot be merged"; fi
    git switch -q main

    say "a good change"
    b=try-change-$(date +%s); W=$word perl -pi -e 's/TEXT: [^,]*,/TEXT: "$ENV{W}",/' $f
    p=$(pull "$b" "Say something new"); pulls+=("$p")
    until_ 600 "the check passes" is "$p" SUCCESS || exit 1
    if [ -n "${APP:-}" ]; then
        planned() { gh api --paginate "repos/$repo/issues/$p/comments" --jq '.[] | select(.user.type == "Bot") | .body' | grep -q 'kermanich'; }
        until_ 600 "the installation has written its plan" planned || true
    fi
    answer() { $server <<< 'curl -q -sS --fail -m 10 --resolve hello.example.com:80:127.0.0.1 http://hello.example.com/'; }
    if [ -n "$server" ]; then
        old=$(answer) && good "before: $old" || no "the server does not answer before the change"
        [[ "$old" != *"$word"* ]] || no "it runs before it was merged"
    fi
    gh pr merge "$p" --repo "$repo" --squash --delete-branch >/dev/null; pulls=("${pulls[0]}"); good "merged"
    if [ -n "$server" ]; then
        runs() { answer | grep -qF "$word"; }
        until_ 900 "the server runs it" runs || $server <<< 'kermanich status; kermanich why Service/hello' || true
        until_ 600 "the installation is settled" eval "$server <<< 'kermanich status | head -1 | grep settled'" || true
        id=$(gh api "repos/$repo/commits/main" --jq .sha)
        if $server <<< "kermanich history Service/hello" | grep -q "${id:0:7}"; then good "its history names the commit"; else no "its history does not name $id"; fi
    fi;;
*) sed -n '2,10s/^# //p' "$0" >&2; exit 1;;
esac
echo; if [ $bad = 0 ]; then echo "all good"; else echo "$bad BAD"; exit 1; fi

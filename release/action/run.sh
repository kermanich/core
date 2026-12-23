#!/bin/bash
# What the action does. Nothing from the repository is run: its files are only read, and sent to be planned.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
stop() { echo "::error::$1" >&2; echo "result=broken" >> "$GITHUB_OUTPUT"; exit 1; }
case ${GITHUB_EVENT_NAME:-} in
pull_request_target | workflow_run | issue_comment | issues | discussion*)
    stop "this action does not run for $GITHUB_EVENT_NAME: such a job has rights, and may have files of a stranger. Use pull_request";;
esac
# A folder of this job alone: on your own runner the next job would find what is left.
dir=$(mktemp -d "${RUNNER_TEMP:-/tmp}/kermanich.XXXXXX"); trap 'rm -rf "$dir/remote" "$dir/bin"' EXIT
export KERMANICH_REMOTE=$dir/remote PATH=$dir/bin:$PATH; mkdir -m 700 "$KERMANICH_REMOTE"
# A copy of the installer lies here, so the version of this action fixes also who may sign.
version=(); [ -z "${VERSION:-}" ] || version=(--version "$VERSION")
XDG_DATA_HOME=$dir/data sh "$here/install.sh" --to "$dir/bin" ${version[@]+"${version[@]}"} || stop "kermanich could not be installed"

names=1; case ${NAMES:-auto} in
always) ;; never) names=;; auto) [ "${PRIVATE:-}" = true ] || names=;; *) stop "names: auto, always or never";;
esac
shopt -s nullglob; targets=()
# shellcheck disable=SC2206 # words and `*` are wanted here, and nothing else happens to them
for t in ${TARGETS:-targets/*}; do [ ! -f "$t/target.yaml" ] || targets+=("./$t"); done
[ ${#targets[@]} -gt 0 ] || stop "no folder with a target.yaml: ${TARGETS:-targets/*}"

kermanich check "${targets[@]}" --format github || stop "the files have mistakes"
if [ -z "${SERVER:-}" ]; then echo "result=checked" >> "$GITHUB_OUTPUT"; exit 0; fi
if [ -n "${PULL:-}" ] && [ "${FROM:-}" != "$GITHUB_REPOSITORY" ]; then
    # GitHub gives such a job no token, and the installation would refuse it too.
    echo "::warning::this pull request comes from a fork, so it is checked and not planned. Whoever trusts it pushes its commit to a branch here"
    echo "result=checked" >> "$GITHUB_OUTPUT"; exit 0
fi
[ -n "${RULE:-}" ] || stop "rule is missing"
kermanich ci login --server "$SERVER" --rule "$RULE" || stop "this job could not sign in"

counts=(); [ -n "$names" ] || counts=(--counts)
code=0; kermanich plan "${targets[@]}" --format markdown ${counts[@]+"${counts[@]}"} --commit "$HEAD" --output "$dir/plan.md" || code=$?
[ -s "$dir/plan.md" ] || stop "there is no plan"
kermanich plan "${targets[@]}" --format junit ${counts[@]+"${counts[@]}"} --output "$dir/plan.xml" || true
cat "$dir/plan.md" >> "$GITHUB_STEP_SUMMARY"
case $code in 0) result=nothing;; 2) result=changes;; 3) result=approval;; *) result=broken;; esac
{ echo "result=$result"; echo "junit=$dir/plan.xml"; } >> "$GITHUB_OUTPUT"

if [ "${COMMENT:-true}" = true ] && [ -n "${PULL:-}" ]; then
    mark="<!-- kermanich $RULE -->"; repo=repos/$GITHUB_REPOSITORY
    if ! command -v gh > /dev/null; then echo "::warning::no comment: the program gh is missing on this runner"
    # Another commit came meanwhile. Its own job writes the comment.
    elif [ "$(gh api "$repo/pulls/$PULL" --jq .head.sha)" != "$HEAD" ]; then echo "a newer commit is there: no comment"
    else
        { cat "$dir/plan.md"; printf '\n%s\n' "$mark"; } > "$dir/body"
        # Only a comment of our own is changed, whatever others write into theirs.
        old=$(MARK=$mark gh api --paginate "$repo/issues/$PULL/comments" \
            --jq '.[] | select(.user.login == "github-actions[bot]" and (.body | endswith(env.MARK + "\n") or endswith(env.MARK))) | .id' | sed -n 1p)
        if [ -n "$old" ]; then gh api -X PATCH "$repo/issues/comments/$old" -F "body=@$dir/body" > /dev/null
        else gh api -X POST "$repo/issues/$PULL/comments" -F "body=@$dir/body" > /dev/null; fi ||
            echo "::warning::the comment could not be written. In the file of the job, under permissions: pull-requests: write"
    fi
fi
case $result in
broken) echo "::error::a target cannot be planned. The summary says why" >&2; exit 1;;
approval) [ "${STRICT:-}" != true ] || { echo "::error::a person has to approve something. The summary says what" >&2; exit 1; }
    echo "::warning::after the merge something waits for a person. The summary says what";;
esac

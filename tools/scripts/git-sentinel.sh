#!/usr/bin/env bash
# git-sentinel.sh [out-dir]: the fixture suites that run git, run with git's
# three variables naming a scratch sentinel repository, whose git folder and
# work tree are apart. Fails when the sentinel's config, index or refs
# changed: a fixture's git reached the repository it inherited.
#
# Run from the repository root, in its dev environment. The sentinel and the
# log go under out-dir, `target/git-sentinel` by default.
set -euo pipefail
root=$(pwd)
out=${1:-$root/target/git-sentinel}
s=$out/sentinel
log=$out/suites.log
rm -rf "$s"
mkdir -p "$s/tree"
quiet() { GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git --git-dir="$s/git" --work-tree="$s/tree" "$@"; }
quiet init -q
quiet config --unset core.worktree || true
echo s >"$s/tree/s.txt"
quiet add s.txt
# A ref to the tree, so the refs have something to compare; no commit, so
# no identity is needed.
quiet update-ref refs/sentinel/tree "$(quiet write-tree)"
snap() {
  sha256sum "$s/git/config" "$s/git/index" | awk '{print $1}'
  git --git-dir="$s/git" show-ref | sha256sum | awk '{print $1}'
}
before=$(snap)
set +e
GIT_DIR=$s/git GIT_WORK_TREE=$s/tree GIT_INDEX_FILE=$s/git/index \
  cargo test -p baud --example demo provenance >"$log" 2>&1
demo=$?
GIT_DIR=$s/git GIT_WORK_TREE=$s/tree GIT_INDEX_FILE=$s/git/index \
  cargo test -p xtask --test repo_env --test features_since --test changelog --test comments \
  --test test_scope --test no_python --test forbidden_git >>"$log" 2>&1
xtask=$?
set -e
after=$(snap)
echo "git-sentinel: suites rc demo=$demo xtask=$xtask (log $log)"
if [ "$before" != "$after" ]; then
  echo "git-sentinel: FAIL: the sentinel changed"
  diff <(echo "$before") <(echo "$after") || true
  git config -f "$s/git/config" --get core.worktree && echo "git-sentinel: core.worktree was written"
  exit 1
fi
echo "git-sentinel: ok: the sentinel is unchanged"

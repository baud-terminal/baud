#!/usr/bin/env bash
# The pre-push hook: the gates the pushed commits need.
#
# prek gives the pushed range as PRE_COMMIT_FROM_REF and PRE_COMMIT_TO_REF.
# With a range, `cargo xtask scoped-test` runs the gates `cargo xtask
# test-scope` names for it; when it names every gate (exit 3), or there is
# no range to scope (a new branch), or BAUD_PUSH_FULL=1, every gate runs:
# `devenv test`, the suite `enterTest` lists. tools/scripts/fast-gates.txt runs
# before either, then `cargo xtask signatures` over the pushed range, or what
# a new branch adds to development: the full gate's own step reads
# development..HEAD, which is not what a push from another branch adds.
set -u
cd "$(git rev-parse --show-toplevel)" || exit 1
from=${PRE_COMMIT_FROM_REF:-}
to=${PRE_COMMIT_TO_REF:-}
full() {
  echo "pre-push: every gate ($1)"
  exec devenv test
}
# The fast gates first: each line of tools/scripts/fast-gates.txt, stopping at the
# first that fails.
while IFS= read -r g; do
  case "$g" in '' | '#'*) continue ;; esac
  echo "pre-push: fast gate: $g"
  devenv shell -- bash -c "$g" || {
    echo "pre-push: fast gate failed: $g"
    exit 1
  }
done <tools/scripts/fast-gates.txt
if [ -n "$to" ] && git rev-parse -q --verify "$to^{commit}" >/dev/null; then
  base=$from
  git rev-parse -q --verify "$base^{commit}" >/dev/null || base=development
  echo "pre-push: signatures: $base..$to"
  devenv shell -- cargo xtask signatures "$base" "$to" || {
    echo "pre-push: signatures failed: $base..$to"
    exit 1
  }
fi
[ "${BAUD_PUSH_FULL:-}" = 1 ] && full "BAUD_PUSH_FULL=1"
[ -n "$from" ] && [ -n "$to" ] || full "no pushed range"
git rev-parse -q --verify "$from^{commit}" >/dev/null || full "$from is not a commit here"
git rev-parse -q --verify "$to^{commit}" >/dev/null || full "$to is not a commit here"
devenv shell -- ./tools/scripts/bounded --run -- cargo xtask scoped-test "$from" "$to"
rc=$?
[ "$rc" -eq 3 ] && full "the scope names every gate"
exit "$rc"

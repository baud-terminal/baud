#!/usr/bin/env bash
# **Every commit reaches the changelog's parsers.** CHANGELOG.md is written
# from the commits since the last release, grouped by
# `tools/scripts/changelog/cliff.toml`'s `commit_parsers`, and a commit none
# of them matches would be left out of it with no error. So this reads the
# whole history, from the root to HEAD, and fails on any commit that would
# be lost (`cargo xtask changelog`, `crates/xtask/src/changelog.rs`):
#
#   1. its subject is a Conventional Commit of a listed type, `type: text`
#      or `type(scope): text`;
#   2. git-cliff, under `tools/scripts/changelog/cliff.toml`, reads it as
#      conventional and puts it in no UNPARSED group.
#
# A merge commit is not read: its changes are its parents', each of which is,
# and the merge GitHub makes to test a pull request is named "Merge <sha> into
# <sha>". A shallow clone cannot show the history, so it fails rather than
# pass on the part it has.
set -uo pipefail
cd "$(dirname "$0")/../.." || exit 1
if [ "$(git rev-parse --is-shallow-repository)" = true ]; then
  echo "check-changelog: a shallow clone; fetch the whole history" >&2
  exit 1
fi

ctx=$(mktemp)
trap 'rm -f "$ctx"' EXIT
if ! git-cliff --config tools/scripts/changelog/cliff.toml --context >"$ctx" 2>/dev/null; then
  echo "check-changelog: git-cliff failed" >&2
  exit 1
fi

git log --no-merges --format='%H%x00%s' HEAD | cargo xtask changelog "$ctx"

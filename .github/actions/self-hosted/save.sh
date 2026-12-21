#!/usr/bin/env bash
# The job's build trees out of the workspace (setup.sh moves them back on
# this job's next run on this runner): the top-level target* directories and
# firmware/*/target. A move on the same file system: no copy.
set -euo pipefail
: "${JOB:?}" "${RUNNER_NAME:?}" "${GITHUB_WORKSPACE:?}"

cache="${ZRH_CI_CACHE:-$HOME/ci-cache}"
dst="$cache/$RUNNER_NAME/jobs/$JOB"
mkdir -p "$(dirname "$dst")"
exec 9>"$dst.lock"
flock 9
rm -rf "$dst"
mkdir -p "$dst/tree"
cd "$GITHUB_WORKSPACE"
: >"$dst/paths"
for p in target* firmware/*/target; do
  [ -d "$p" ] && [ ! -L "$p" ] || continue
  mkdir -p "$dst/tree/$(dirname "$p")"
  mv "$p" "$dst/tree/$p"
  echo "$p" >>"$dst/paths"
done
touch "$dst/.last-used"
echo "build trees of $JOB on $RUNNER_NAME kept: $(tr '\n' ' ' <"$dst/paths")"

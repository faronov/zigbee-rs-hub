#!/usr/bin/env bash
# A workflow's result on main as one open issue (docs/ci.md): a failed run
# opens "main is failing: <workflow>" (or comments on the open one) with the
# commits since the last green run on main; the next green run closes it.
# Pull requests skip the jobs (and images) their changes do not reach, so
# main, which runs every job, is where a skipped failure shows. A run that a
# newer merge cancelled reports nothing (the job does not run); a run with a
# cancelled job and no failure neither fails nor closes the issue.
#
#   NEEDS='${{ toJSON(needs) }}' tools/ci-main-report.sh
#
# Needs GH_TOKEN (issues: write), GITHUB_REPOSITORY, GITHUB_WORKFLOW,
# GITHUB_WORKFLOW_REF, GITHUB_SHA, GITHUB_SERVER_URL and GITHUB_RUN_ID (set
# by Actions).
set -euo pipefail

failed=$(jq -r 'to_entries[] | select(.value.result == "failure") | .key' <<<"$NEEDS")
cancelled=$(jq -r 'to_entries[] | select(.value.result == "cancelled") | .key' <<<"$NEEDS")
title="main is failing: $GITHUB_WORKFLOW"
run="$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID"
issue=$(gh issue list -R "$GITHUB_REPOSITORY" --state open --search "in:title \"$title\"" --json number,title \
  --jq "map(select(.title == \"$title\"))[0].number // empty")

if [ -n "$failed" ]; then
  # The commits since the last green run of this workflow on main (a merge's or the nightly's): with
  # main's runs cancelled by newer merges, the failing commit is not always the one that broke it.
  workflow=${GITHUB_WORKFLOW_REF%@*}
  workflow=${workflow##*/}
  green=$(gh run list -R "$GITHUB_REPOSITORY" -w "$workflow" -b main -s success -L 50 --json headSha,event \
    -q 'map(select(.event == "push" or .event == "schedule"))[0].headSha // empty' 2>/dev/null || true)
  if [ -z "$green" ]; then
    since="No green run of $GITHUB_WORKFLOW on main among the last 50."
  elif [ "$green" = "$GITHUB_SHA" ]; then
    since="The same commit was green before: a flaky job, or a change outside the repository (a toolchain, a runner image)."
  else
    since="Since the last green run (${green:0:10}): $GITHUB_SERVER_URL/$GITHUB_REPOSITORY/compare/$green...$GITHUB_SHA"
  fi
  body=$(printf '%s on main failed at %s: %s\n\n%s\n\nFailed jobs:\n%s\n' \
    "$GITHUB_WORKFLOW" "$GITHUB_SHA" "$run" "$since" "$(sed 's/^/- /' <<<"$failed")")
  if [ -n "$issue" ]; then
    gh issue comment "$issue" -R "$GITHUB_REPOSITORY" --body "$body"
  else
    gh issue create -R "$GITHUB_REPOSITORY" --title "$title" --body "$body"
  fi
  echo "::error::$GITHUB_WORKFLOW failed on main: $(tr '\n' ' ' <<<"$failed")"
elif [ -n "$cancelled" ]; then
  echo "::notice::cancelled jobs ($(tr '\n' ' ' <<<"$cancelled")): not a green run, the issue stays as it is"
elif [ -n "$issue" ]; then
  gh issue close "$issue" -R "$GITHUB_REPOSITORY" --comment "Green again at $GITHUB_SHA: $run"
fi

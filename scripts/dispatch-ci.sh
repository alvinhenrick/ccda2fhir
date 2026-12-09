#!/usr/bin/env bash
# Start the CI workflows on a branch with `workflow_dispatch`.
#
# A pull request opened with the default GITHUB_TOKEN gets no usable `pull_request` runs (they wait
# for approval or fail without a job), but the token may start `workflow_dispatch` runs, and a run
# on the branch reports its checks on the branch's head commit, so they show on the pull request.
# The release workflow calls this for the release pull request. See docs/releasing.md.
#
# Usage: scripts/dispatch-ci.sh <branch>        Needs gh, GH_TOKEN, and GITHUB_REPOSITORY (or --repo via GH_REPO).
set -uo pipefail

branch="${1:?usage: dispatch-ci.sh <branch>}"
# The fuzz workflow is left out: it takes minutes, and a release only changes versions and the changelog.
workflows=(ci.yml docker.yml pages.yml validate.yml)

failed=0
for workflow in "${workflows[@]}"; do
  if gh workflow run "$workflow" --ref "$branch"; then
    echo "started $workflow on $branch"
  else
    echo "::error title=CI not started::could not start $workflow on $branch"
    failed=1
  fi
done
exit "$failed"

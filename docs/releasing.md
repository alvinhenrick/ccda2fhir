# Releasing

Releases are automated with [release-plz](https://release-plz.dev). The six library and tool crates
share one version and are published to crates.io together.

## How a release happens

1. Pull requests are squash-merged to `main` with a conventional title (`feat: ...`, `fix: ...`; see
   CONTRIBUTING).
2. On every push to `main` the **Release-plz** workflow opens or updates a **release pull request**. It
   bumps the version from the commits since the last release (while the version is 0.x, `feat` bumps the
   minor and `fix` the patch; a breaking change also bumps the minor) and adds them to `CHANGELOG.md`.
3. Read that pull request, then merge it. The workflow then publishes the crates to crates.io in
   dependency order, creates the `vX.Y.Z` tag and the GitHub release.

Nothing is published until a release pull request is merged, and a published version is permanent (it can
be yanked, never deleted or reused), so that merge is the one that matters.

## Setup (once)

- A crates.io API token with the `publish-new` and `publish-update` scopes, saved as `CARGO_REGISTRY_TOKEN` in the
  `release` environment (Settings > Environments), with `main` as the only branch allowed to use it. A repository
  secret would be readable by a workflow pushed on any branch.
- The `main` ruleset asks for one approval, and the repository admin may bypass it on a pull request, which is how a
  release pull request is merged.
- Settings > Actions > General > Workflow permissions > **Allow GitHub Actions to create and approve pull
  requests**.
- Optional later: switch to crates.io Trusted Publishing (no long-lived token) once the crates exist.

## Notes

- `ccda2fhir-wasm` is not released; it is built for the documentation site.
- A pull request opened with the default token starts no usable CI: GitHub does not let that token trigger
  `pull_request` workflows, and the runs that do appear on the release branch wait for approval or fail without a
  job. The token may start `workflow_dispatch` runs, though, and a run on the branch reports its checks on the
  branch's head commit. So after it opens or updates the release pull request, the workflow runs
  `scripts/dispatch-ci.sh` for its branch, which starts `ci.yml`, `docker.yml`, `pages.yml` and `validate.yml`
  (not the fuzz run: a release changes only versions and the changelog). The leftover `pull_request` runs
  stay as they are and have no checks. If the step fails, the job is red and the release pull request has no CI.
  To start it again, run **Release-plz** by hand from the Actions tab with the `ci_branch` input set to the
  release branch, or `gh workflow run release-plz.yml -f ci_branch=<branch>`. Before you merge a release pull
  request, check that its checks are green. A new workflow that should run on it needs a `workflow_dispatch`
  trigger and a line in `scripts/dispatch-ci.sh`.
- The changelog and the release notes list the commits that touch `ccda2fhir` and, through `changelog_include` in
  `release-plz.toml`, the commits that touch `ccda-model`, `ccda-terminology`, `fhir-out` and `ccda-map`. A crate
  added to the workspace later needs adding there too, or its fixes are left out of the notes.
- The first run published 0.1.0, because it was not on crates.io yet.

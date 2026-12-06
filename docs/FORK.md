# Maintaining the Cua fork

`pi-computer-use` is the integration branch for the Windows Pi Agent Computer
Use changes described in [What this fork changes](../FORK.md). `main` is a
source-only mirror of the [`main` branch of trycua/cua](https://github.com/trycua/cua/tree/main):
its tree is identical to upstream, and only its merge history records the
updates. Never put fork changes on `main`.

## Scheduled upstream sync

**Fork sync upstream** runs every day at 05:43 UTC. Dispatch it manually on
`pi-computer-use` from Actions, or run:

```sh
gh workflow run fork-sync-upstream.yml --repo alexshpunt/cua --ref pi-computer-use
```

The sync merges upstream into a disposable `automation/upstream-*` branch. It
compares Quick checks with the candidate's actual fork parent, runs **Windows
fork build** including tests, and calls the canonical **E2E: Rust Windows
interactive** matrix with all lanes. Every gate checks out the same full
candidate SHA. The call works even when standalone Windows E2E dispatch is
administratively disabled. Check the `rust-windows-e2e-certification` artifact
for the source SHA and lane verdicts.

After every gate passes, the workflow confirms the fork and candidate refs
still match and fast-forwards `pi-computer-use` without a force-push. It removes
the candidate branch in the same push. A separate job mirrors upstream into
`main` even when `pi-computer-use` needs a manual merge. The sync also
fast-forwards `image-doctor-ledger` from upstream before Quick so the image
checks see current published evidence. A diverged ledger requires manual
repair; the workflow never creates or waives a doctor report. Automated
candidate and `main` commits carry `[skip ci]` so they do not launch inherited
workflows or rerun the gates that certified the candidate. Keep inherited
publish, sign and deploy workflows disabled in the fork. The sync does not
create a runtime release or update the adapter's runtime pin.

The owner supplies `FORK_SYNC_TOKEN` as a repository Actions secret. Use a
fine-grained token limited to `alexshpunt/cua`, with **Actions**, **Contents** and
**Workflows** read/write. GitHub requires workflow-write permission because
upstream commits can change `.github/workflows`. Pass the token on standard
input to `gh secret set FORK_SYNC_TOKEN --repo alexshpunt/cua`. The merge and
verification jobs never receive this token. The publication job receives the
candidate as a Git bundle and does not check it out.

## Inherited release workflows

A sync creates no tags and dispatches no upstream release workflow. The
uncustomized evidence commits go only to `image-doctor-ledger`, which does not
trigger any publisher. The fork's Windows build and E2E jobs produce Actions
artifacts only.

| Inherited workflow files | Fork behavior |
| --- | --- |
| `cd-cua-spaces-build.yml`, `nightly-cua-spaces.yml`, `nightly-lume.yml` | Disabled. The first can sign with configured credentials; the nightly workflows can publish releases. |
| `cd-image-linux.yml` | Disabled. Its ordinary path checks the repository, but manual promotion and child attestation can write without that guard. |
| `release-installers-feed.yml`, `release-notes.yml`, `release-rollout.yml`, `release-spaces-bundle-cua.yml` | Disabled. These can update assets or release text, change rollout feeds, or push a bundle PR without a canonical-repository guard. |
| `cd-image-macos.yml`, `cd-image-omarchy.yml`, `pypi-promote.yml` | Their publish paths require `trycua/cua`; fork runs can build or verify but cannot publish. |
| `backfill-downloads-cdn.yml`, `release-latest-guard.yml`, `release-pr-auto-merge.yml`, `release-rollout-auto.yml`, `release-spaces-bundle-cua-driver.yml`, `release-spaces-guard.yml`, `release-sweep-drafts.yml`, `release-unreleased-digest.yml` | The job or its prerequisite plan requires `trycua/cua`. |
| `cd-cua-spaces-natives-main.yml`, `release-pipeline-guard.yml` | The former warms build caches only; the latter checks release state and updates a tracking issue, not releases. |
| `native-runtime-build.yml` | The Actions record is historical; neither fork branch carries a runnable workflow at that path. |

When upstream adds a release workflow, check the repository guard on every
publish, sign or deploy path. Disable the workflow in the fork if any such
path is unguarded.

## Recover from failure

The GitHub intake receiver sends email, opens or updates the Linear issue
**Upstream sync of alexshpunt/cua is failing**, and shows an entry in the GitHub
Inbox. It looks for `upstream` in the workflow name and quotes `::error::`
annotations from the run. There is no separate alert secret to configure.

If the merge conflicts, start on the current fork base and merge the upstream
commit reported by the failed run. Preserve the fork's Windows behavior and
keep upstream changes unless they conflict with the fork's contract.

```sh
git fetch origin pi-computer-use
git fetch https://github.com/trycua/cua.git main
git switch -c repair/upstream-sync origin/pi-computer-use
git merge --no-ff FETCH_HEAD
```

Resolve conflicts, regenerate affected contracts and bindings, and push a PR to
`pi-computer-use`. Run hosted CI and the canonical Windows desktop E2E on the
exact candidate SHA before merging. Use a merge commit (not squash or rebase)
so the upstream commits remain in its history. If a candidate is present and
CI failed, inspect the linked gate before preparing a replacement. A stale base
or candidate needs a new verification, not a force-push. If `main` diverged,
inspect the fork-only tree before restoring it as a mirror; the workflow will
not silently discard edits. After repair, dispatch the sync again and close the
Linear issue. Remove failed candidate branches once they are no longer needed.

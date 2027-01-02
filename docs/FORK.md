# Maintain the fork

Work on the branch `pi-computer-use`. [What this fork changes](../FORK.md) describes the changes.

## Daily sync

The workflow **Fork sync upstream** runs each day at 05:43 UTC. To start it by hand:

```sh
gh workflow run fork-sync-upstream.yml --repo alexshpunt/cua --ref pi-computer-use
```

1. `prepare` merges upstream `main` into the branch in a temporary checkout. If nothing is new, the run ends here.
2. `publish` pushes the merge to a branch `automation/upstream-*`.
3. `windows_build` and `windows_e2e` build and test exactly this commit. The first one also runs each command of `desktop-axi` with the new build. The second one is the full set of Windows desktop tests of upstream.
4. `land` moves the branch to the tested commit and deletes the candidate. It never force-pushes. If the branch moved after the merge, it stops, and the next run makes a new merge.

The sync follows `main` and not the release tags. A tag of upstream is on a side branch, so the version files would conflict at each release.

The commits of the sync carry `[skip ci]`, so their push does not start other workflows. The sync does not make a release. To release the driver, take the artifact `windows-runtime-<commit>` of a build.

The secret `FORK_SYNC_TOKEN` is a fine-grained token for this repository only, with read and write for **Contents** and **Workflows**. Only `publish` and `land` get it, and they do not run code of the candidate.

## Workflows of upstream

Workflows that sign, publish or deploy stay disabled in the fork. When a merge brings a new one, check that each such job runs only in `trycua/cua`. If not, disable it:

```sh
gh workflow disable NAME.yml --repo alexshpunt/cua
```

`e2e-rust-windows.yml` is disabled too. The sync can call it nevertheless. Enable it for the time of a start by hand.

## Repair a failed sync

A failed run sends an alert with the failed stage.

**Conflict.** The alert names the files. Merge by hand:

```sh
git fetch origin pi-computer-use
git fetch https://github.com/trycua/cua.git main
git switch -c repair/upstream-sync origin/pi-computer-use
git merge --no-ff FETCH_HEAD
```

Keep the code of upstream and put our hook into it again. Push the branch, run **Fork Windows build** and **E2E: Rust Windows interactive** on it, and fast-forward `pi-computer-use` to it. Do not squash or rebase, because the next merge needs the history of upstream.

**Build or test.** Look at the failed job. If the fault comes from our code, repair it on the candidate branch and continue as after a conflict. If it comes from upstream, wait for its repair or report it there.

Then start the sync again and delete the candidate branch.

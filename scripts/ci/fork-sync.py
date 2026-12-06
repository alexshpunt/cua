#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Cua AI, Inc.
"""Prepare and land a tested fork merge, or advance the source-only main mirror."""

import argparse
import json
import os
import re
import subprocess
import sys

UPSTREAM = "https://github.com/trycua/cua.git"
FORK_BRANCH = "pi-computer-use"
MIRROR_BRANCH = "main"
LEDGER_BRANCH = "image-doctor-ledger"
CANDIDATE_PREFIX = "automation/upstream-"
SHA_PATTERN = re.compile(r"[0-9a-f]{40}")


def git(*args: str, check: bool = True) -> subprocess.CompletedProcess[str]:
    result = subprocess.run(["git", *args], text=True, capture_output=True)
    if check and result.returncode:
        raise RuntimeError(result.stderr.strip() or result.stdout.strip())
    return result


def revision(ref: str) -> str:
    return git("rev-parse", "--verify", ref).stdout.strip()


def ancestor(older: str, newer: str) -> bool:
    result = git("merge-base", "--is-ancestor", older, newer, check=False)
    if result.returncode not in (0, 1):
        raise RuntimeError(result.stderr.strip())
    return result.returncode == 0


def upstream_tip(url: str, branch: str = MIRROR_BRANCH) -> str:
    git("fetch", "--no-tags", url, f"refs/heads/{branch}")
    return revision("FETCH_HEAD")


def remote_ref(branch: str) -> str:
    return f"refs/remotes/origin/{branch}"


def fetch_fork(*branches: str) -> None:
    git("fetch", "--no-tags", "origin", *(f"refs/heads/{b}:{remote_ref(b)}" for b in branches))


def prepare(branch: str, upstream_url: str) -> dict:
    """Use a disposable checkout of the exact approved workflow revision."""
    base = revision("HEAD")
    upstream = upstream_tip(upstream_url)
    if ancestor(upstream, base):
        return {"changed": False, "upstream": upstream}

    git("switch", "-c", branch)
    merged = git("merge", "--no-ff", "--no-commit", upstream, check=False)
    conflicts = git("diff", "--name-only", "--diff-filter=U").stdout.splitlines()
    if conflicts:
        raise RuntimeError("Resolve upstream merge conflicts by hand: " + ", ".join(conflicts))
    if merged.returncode:
        raise RuntimeError(merged.stderr.strip() or merged.stdout.strip())
    # The caller runs the gates explicitly. In particular, do not launch workflow
    # files from the unverified candidate on push or duplicate E2E on landing.
    git("commit", "-m", "Merge upstream main into pi-computer-use [skip ci]")
    return {
        "changed": True,
        "branch": branch,
        "base": base,
        "sha": revision("HEAD"),
        "upstream": upstream,
    }


def publish(branch: str, sha: str) -> dict:
    if revision(f"refs/heads/{branch}") != sha:
        raise RuntimeError("The candidate changed after preparation")
    fetch_fork(FORK_BRANCH)
    if revision(f"{sha}^1") != revision(remote_ref(FORK_BRANCH)):
        raise RuntimeError(f"{FORK_BRANCH} advanced after preparation; prepare a new candidate")
    git("push", "origin", f"{sha}:refs/heads/{branch}")
    return {"published": sha}


def land(branch: str, sha: str) -> dict:
    fetch_fork(FORK_BRANCH, branch)
    if revision(remote_ref(branch)) != sha:
        raise RuntimeError("The candidate changed after verification")
    base = revision(remote_ref(FORK_BRANCH))
    if base != sha:
        if revision(f"{sha}^1") != base:
            raise RuntimeError(
                f"{FORK_BRANCH} advanced after preparation; prepare and verify a new candidate"
            )
    # Git rejects a non-fast-forward update if another writer races this push.
    # The candidate ref is removed only if the default branch update succeeds.
    git("push", "--atomic", "origin", f"{sha}:refs/heads/{FORK_BRANCH}", f":refs/heads/{branch}")
    return {"landed": sha}


def mirror_main(upstream_url: str) -> dict:
    """Keep the old fork main history without carrying a fork-only tree."""
    fetch_fork(MIRROR_BRANCH)
    before = revision(remote_ref(MIRROR_BRANCH))
    upstream = upstream_tip(upstream_url)
    previous_upstream = git("merge-base", before, upstream).stdout.strip()
    if revision(f"{before}^{{tree}}") != revision(f"{previous_upstream}^{{tree}}"):
        raise RuntimeError(
            "Fork main no longer mirrors upstream; inspect the divergent tree before updating it"
        )
    if previous_upstream == upstream:
        return {"changed": False, "upstream": upstream}

    # Use the upstream tree exactly and retain both parents. A PAT push would
    # otherwise trigger inherited main workflows, including publish workflows.
    mirror = git(
        "commit-tree",
        f"{upstream}^{{tree}}",
        "-p",
        before,
        "-p",
        upstream,
        "-m",
        "chore: mirror upstream main [skip ci]",
    ).stdout.strip()
    git("push", "origin", f"{mirror}:refs/heads/{MIRROR_BRANCH}")
    return {"changed": True, "upstream": upstream, "mirror": mirror}


def mirror_ledger(upstream_url: str) -> dict:
    """Use upstream's actual doctor reports, never synthesize or waive evidence."""
    fetch_fork(LEDGER_BRANCH)
    before = revision(remote_ref(LEDGER_BRANCH))
    upstream = upstream_tip(upstream_url, LEDGER_BRANCH)
    if before == upstream:
        return {"changed": False, "upstream": upstream}
    if not ancestor(before, upstream):
        raise RuntimeError(
            f"Fork {LEDGER_BRANCH} diverged; cannot mirror upstream without rewriting history"
        )
    git("push", "origin", f"{upstream}:refs/heads/{LEDGER_BRANCH}")
    return {"changed": True, "upstream": upstream}


def report(message: str) -> None:
    if os.environ.get("GITHUB_ACTIONS") == "true":
        message = "::error title=Upstream sync::" + message.replace("%", "%25").replace(
            "\r", "%0D"
        ).replace("\n", "%0A")
    print(message, file=sys.stderr)


class SyncArguments(argparse.ArgumentParser):
    def error(self, message: str) -> None:
        report(message)
        self.exit(2)


def main() -> None:
    parser = SyncArguments(description=__doc__)
    parser.add_argument(
        "action", choices=["prepare", "publish", "land", "mirror-main", "mirror-ledger"]
    )
    parser.add_argument("--upstream", default=UPSTREAM)
    parser.add_argument("--branch")
    parser.add_argument("--sha")
    args = parser.parse_args()

    if args.action in {"prepare", "publish", "land"}:
        if not args.branch or not args.branch.startswith(CANDIDATE_PREFIX):
            parser.error(f"candidate branches must start with {CANDIDATE_PREFIX}")
        git("check-ref-format", "--branch", args.branch)
    if args.action in {"publish", "land"} and not SHA_PATTERN.fullmatch(args.sha or ""):
        parser.error("publish and land require a full candidate commit SHA")
    if git("status", "--porcelain").stdout.strip():
        raise RuntimeError("Use a clean disposable checkout for fork synchronization")

    if args.action == "prepare":
        result = prepare(args.branch, args.upstream)
    elif args.action == "publish":
        result = publish(args.branch, args.sha)
    elif args.action == "land":
        result = land(args.branch, args.sha)
    elif args.action == "mirror-main":
        result = mirror_main(args.upstream)
    else:
        result = mirror_ledger(args.upstream)
    print(json.dumps(result))


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError) as error:
        report(str(error))
        sys.exit(1)

#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Cua AI, Inc.
"""Merge upstream main into the branch of this fork, and land the merge after its tests."""

import argparse
import json
import os
import re
import subprocess
import sys

UPSTREAM = "https://github.com/trycua/cua.git"
CANDIDATE_PREFIX = "automation/upstream-"
SHA_PATTERN = re.compile(r"[0-9a-f]{40}")


def git(*args: str, check: bool = True) -> subprocess.CompletedProcess[str]:
    result = subprocess.run(["git", *args], text=True, capture_output=True)
    if check and result.returncode:
        raise RuntimeError(result.stderr.strip() or result.stdout.strip())
    return result


def revision(ref: str) -> str:
    return git("rev-parse", "--verify", ref).stdout.strip()


def fetched(source: str, branch: str) -> str:
    git("fetch", "--no-tags", source, f"refs/heads/{branch}")
    return revision("FETCH_HEAD")


def prepare(target: str, branch: str, upstream_url: str) -> dict:
    """Merge in a disposable checkout of the target."""
    base = revision("HEAD")
    upstream = fetched(upstream_url, "main")
    if git("merge-base", "--is-ancestor", upstream, base, check=False).returncode == 0:
        return {"changed": False, "upstream": upstream}

    git("switch", "-c", branch)
    merged = git("merge", "--no-ff", "--no-commit", upstream, check=False)
    conflicts = git("diff", "--name-only", "--diff-filter=U").stdout.splitlines()
    if conflicts:
        raise RuntimeError("Resolve upstream merge conflicts by hand: " + ", ".join(conflicts))
    if merged.returncode:
        raise RuntimeError(merged.stderr.strip() or merged.stdout.strip())
    # The caller runs the tests. A push of the candidate must not start workflows
    # that came with the merge, and the landing must not run the tests again.
    git("commit", "-m", f"Merge upstream main into {target} [skip ci]")
    return {"changed": True, "branch": branch, "sha": revision("HEAD"), "upstream": upstream}


def require_base(target: str, sha: str) -> None:
    if revision(f"{sha}^1") != fetched("origin", target):
        raise RuntimeError(f"{target} advanced after the merge; run the sync again")


def publish(target: str, branch: str, sha: str) -> dict:
    if revision(f"refs/heads/{branch}") != sha:
        raise RuntimeError("The candidate changed after the merge")
    require_base(target, sha)
    git("push", "origin", f"{sha}:refs/heads/{branch}")
    return {"published": sha}


def land(target: str, branch: str, sha: str) -> dict:
    if fetched("origin", branch) != sha:
        raise RuntimeError("The candidate changed after its tests")
    require_base(target, sha)
    # Git refuses this push if the target moved since the check. The candidate
    # branch goes only together with the landing.
    git("push", "--atomic", "origin", f"{sha}:refs/heads/{target}", f":refs/heads/{branch}")
    return {"landed": sha}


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
    parser.add_argument("action", choices=["prepare", "publish", "land"])
    parser.add_argument("--target", required=True, help="the branch of this fork")
    parser.add_argument("--branch", required=True, help="the branch of the candidate")
    parser.add_argument("--sha", default="")
    parser.add_argument("--upstream", default=UPSTREAM)
    args = parser.parse_args()

    if not args.branch.startswith(CANDIDATE_PREFIX):
        parser.error(f"the branch of a candidate must start with {CANDIDATE_PREFIX}")
    if args.action == "prepare":
        if git("status", "--porcelain").stdout.strip():
            raise RuntimeError("Use a clean disposable checkout")
        result = prepare(args.target, args.branch, args.upstream)
    else:
        if not SHA_PATTERN.fullmatch(args.sha):
            parser.error("publish and land need the full commit SHA of the candidate")
        action = publish if args.action == "publish" else land
        result = action(args.target, args.branch, args.sha)
    print(json.dumps(result))


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError) as error:
        report(str(error))
        sys.exit(1)

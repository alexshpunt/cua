# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Cua AI, Inc.

"""Exercise the sync CLI against disposable Git repositories, without network."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "fork-sync.py"
BRANCH = "automation/upstream-test"
FORK = "pi-computer-use"


def git(where: Path, *args: str) -> str:
    return subprocess.check_output(
        ["git", "-C", str(where), *args], text=True, stderr=subprocess.DEVNULL
    ).strip()


def commit(repo: Path, filename: str, content: str) -> str:
    (repo / filename).write_text(content, encoding="utf-8")
    git(repo, "add", filename)
    git(repo, "commit", "-m", filename)
    return git(repo, "rev-parse", "HEAD")


def identity(repo: Path) -> None:
    git(repo, "config", "user.name", "Fork Sync Test")
    git(repo, "config", "user.email", "test@example.invalid")


class ForkSync(unittest.TestCase):
    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.upstream = self.root / "upstream"
        self.upstream.mkdir()
        git(self.upstream, "init", "-b", "main")
        identity(self.upstream)
        commit(self.upstream, "shared.txt", "base")
        self.remote = self.root / "fork.git"
        git(self.root, "clone", "--bare", str(self.upstream), str(self.remote))
        self.work = self.cloned("prepare")
        git(self.work, "switch", "-c", FORK)
        self.before = commit(self.work, "fork.txt", "preserve this")
        git(self.work, "push", "origin", FORK)

    def cloned(self, name: str) -> Path:
        repo = self.root / name
        git(self.root, "clone", str(self.remote), str(repo))
        identity(repo)
        return repo

    def sync(self, repo: Path, action: str, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, str(SCRIPT), action, "--upstream", str(self.upstream), *args],
            cwd=repo,
            env={**os.environ, "GITHUB_ACTIONS": "true"},
            capture_output=True,
            text=True,
        )

    def run_sync(self, repo: Path, action: str, *args: str) -> dict:
        result = self.sync(repo, action, *args)
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def publish_candidate(self) -> tuple[Path, str]:
        candidate = self.run_sync(self.work, "prepare", "--branch", BRANCH)
        sha = candidate["sha"]
        self.assertEqual(candidate["base"], self.before)
        self.assertEqual(git(self.remote, "rev-parse", FORK), self.before)
        self.assertEqual(git(self.remote, "branch", "--list", BRANCH), "")
        bundle = self.root / "candidate.bundle"
        git(self.work, "bundle", "create", str(bundle), BRANCH, f"^{self.before}")
        publisher = self.cloned("publish")
        git(publisher, "bundle", "verify", str(bundle))
        git(publisher, "fetch", str(bundle), f"refs/heads/{BRANCH}:refs/heads/{BRANCH}")
        self.run_sync(publisher, "publish", "--branch", BRANCH, "--sha", sha)
        return publisher, sha

    def test_only_the_exact_verified_merge_lands_and_candidate_ref_is_deleted(self) -> None:
        upstream = commit(self.upstream, "upstream.txt", "new upstream")
        _, sha = self.publish_candidate()
        self.assertEqual(git(self.remote, "rev-parse", BRANCH), sha)
        self.assertEqual(git(self.remote, "rev-parse", FORK), self.before)
        self.assertEqual(git(self.remote, "rev-parse", f"{sha}^1"), self.before)
        self.assertEqual(git(self.remote, "rev-parse", f"{sha}^2"), upstream)
        lander = self.cloned("land")
        self.run_sync(lander, "land", "--branch", BRANCH, "--sha", sha)
        self.assertEqual(git(self.remote, "rev-parse", FORK), sha)
        self.assertEqual(git(self.remote, "branch", "--list", BRANCH), "")
        self.assertEqual(git(self.remote, "show", f"{FORK}:fork.txt"), "preserve this")

    def test_conflict_names_the_file_without_moving_the_fork(self) -> None:
        commit(self.work, "shared.txt", "fork version")
        git(self.work, "push", "origin", FORK)
        before = git(self.remote, "rev-parse", FORK)
        commit(self.upstream, "shared.txt", "upstream version")
        result = self.sync(self.work, "prepare", "--branch", BRANCH)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, "")
        self.assertIn(
            "::error title=Upstream sync::Resolve upstream merge conflicts by hand: shared.txt",
            result.stderr,
        )
        self.assertEqual(git(self.remote, "rev-parse", FORK), before)
        self.assertEqual(git(self.remote, "branch", "--list", BRANCH), "")

    def test_invalid_candidate_argument_has_an_annotation_instead_of_a_traceback(self) -> None:
        result = self.sync(self.work, "publish", "--branch", BRANCH, "--sha", "deadbeef")
        self.assertEqual(result.returncode, 2)
        self.assertIn(
            "::error title=Upstream sync::publish and land require a full candidate commit SHA",
            result.stderr,
        )
        self.assertNotIn("Traceback", result.stderr)
        self.assertEqual(git(self.remote, "rev-parse", FORK), self.before)

    def test_no_upstream_changes_creates_no_candidate(self) -> None:
        reply = self.run_sync(self.work, "prepare", "--branch", BRANCH)
        self.assertFalse(reply["changed"])
        self.assertEqual(git(self.work, "branch", "--list", BRANCH), "")

    def test_a_replaced_candidate_cannot_be_landed(self) -> None:
        commit(self.upstream, "upstream.txt", "new upstream")
        publisher, sha = self.publish_candidate()
        git(publisher, "switch", BRANCH)
        moved = commit(publisher, "not-tested.txt", "not tested")
        git(publisher, "push", "origin", BRANCH)
        result = self.sync(publisher, "land", "--branch", BRANCH, "--sha", sha)
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "::error title=Upstream sync::The candidate changed after verification", result.stderr
        )
        self.assertEqual(git(self.remote, "rev-parse", FORK), self.before)
        self.assertEqual(git(self.remote, "rev-parse", BRANCH), moved)

    def test_base_change_requires_a_new_candidate_and_gate(self) -> None:
        commit(self.upstream, "upstream.txt", "new upstream")
        publisher, sha = self.publish_candidate()
        git(self.work, "switch", FORK)
        moved = commit(self.work, "later.txt", "another change")
        git(self.work, "push", "origin", f"HEAD:refs/heads/{FORK}")
        result = self.sync(publisher, "land", "--branch", BRANCH, "--sha", sha)
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            f"::error title=Upstream sync::{FORK} advanced after preparation", result.stderr
        )
        self.assertEqual(git(self.remote, "rev-parse", FORK), moved)
        self.assertEqual(git(self.remote, "rev-parse", BRANCH), sha)

    def test_main_mirrors_upstream_tree_and_never_touches_the_working_branch(self) -> None:
        old = git(self.remote, "rev-parse", "main")
        upstream = commit(self.upstream, "upstream.txt", "new upstream")
        reply = self.run_sync(self.work, "mirror-main")
        self.assertEqual(git(self.remote, "rev-parse", "main"), reply["mirror"])
        self.assertEqual(git(self.remote, "rev-parse", "main^1"), old)
        self.assertEqual(git(self.remote, "rev-parse", "main^2"), upstream)
        self.assertEqual(
            git(self.remote, "rev-parse", "main^{tree}"),
            git(self.upstream, "rev-parse", "main^{tree}"),
        )
        self.assertEqual(git(self.remote, "rev-parse", FORK), self.before)
        self.assertFalse(self.run_sync(self.work, "mirror-main")["changed"])

    def test_main_refuses_to_erase_an_unexpected_fork_only_tree(self) -> None:
        writer = self.cloned("main-writer")
        local = commit(writer, "local.txt", "unexpected local change")
        git(writer, "push", "origin", "main")
        commit(self.upstream, "upstream.txt", "new upstream")
        result = self.sync(self.work, "mirror-main")
        self.assertEqual(result.returncode, 1)
        self.assertIn(
            "::error title=Upstream sync::Fork main no longer mirrors upstream", result.stderr
        )
        self.assertEqual(git(self.remote, "rev-parse", "main"), local)

    def test_mirror_ledger_fast_forwards_only_authoritative_evidence(self) -> None:
        git(self.upstream, "switch", "-c", "image-doctor-ledger")
        base = commit(self.upstream, "doctor.json", "first upstream report")
        git(self.upstream, "push", str(self.remote), "image-doctor-ledger")
        head = commit(self.upstream, "doctor.json", "latest upstream report")
        result = self.run_sync(self.work, "mirror-ledger")
        self.assertEqual(result, {"changed": True, "upstream": head})
        self.assertEqual(git(self.remote, "rev-parse", "image-doctor-ledger"), head)
        self.assertEqual(git(self.remote, "rev-parse", "image-doctor-ledger^"), base)
        self.assertFalse(self.run_sync(self.work, "mirror-ledger")["changed"])

        git(self.work, "switch", "-c", "image-doctor-ledger", "origin/image-doctor-ledger")
        fork_only = commit(self.work, "fork-report.json", "not upstream evidence")
        git(self.work, "push", "origin", "image-doctor-ledger")
        commit(self.upstream, "doctor.json", "another upstream report")
        refusal = self.sync(self.work, "mirror-ledger")
        self.assertEqual(refusal.returncode, 1)
        self.assertIn(
            "::error title=Upstream sync::Fork image-doctor-ledger diverged", refusal.stderr
        )
        self.assertEqual(git(self.remote, "rev-parse", "image-doctor-ledger"), fork_only)

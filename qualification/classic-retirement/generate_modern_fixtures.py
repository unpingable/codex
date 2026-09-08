#!/usr/bin/env python3
"""Regenerate both registered fixture copies using one explicitly pinned NQ-ng.

This does not discover a classic command or fallback. The NQ CLI owns all
qualification artifact bytes; Python creates only ordinary Git test inputs.
"""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile

parser = argparse.ArgumentParser()
parser.add_argument("--nq", type=Path, required=True)
parser.add_argument("--sha256", required=True)
args = parser.parse_args()
binary = args.nq.resolve(strict=True)
digest = "sha256:" + hashlib.sha256(binary.read_bytes()).hexdigest()
if digest != args.sha256:
    raise SystemExit("NQ-ng executable identity mismatch")
root = Path(__file__).resolve().parents[2]
destinations = [root / "codex-rs/ext/external-reviewer/tests/fixtures/nq", root / "codex-rs/core/tests/fixtures/nq"]

def git(repo, *arguments):
    subprocess.run(["/usr/bin/git", "-C", str(repo), *arguments], check=True, stdout=subprocess.DEVNULL)

with tempfile.TemporaryDirectory(prefix="codex-nq-ng-") as temporary:
    temp = Path(temporary)
    repo = temp / "repository"
    repo.mkdir()
    git(repo, "init", "-q")
    results = {}

    def observe(name, path=repo):
        artifact = temp / (name + ".json")
        subprocess.run([str(binary), "repository-state", "observe", "--worktree", str(path), "--output", str(artifact)], check=True)
        subprocess.run([str(binary), "repository-state", "replay", "--artifact", str(artifact), "--producer-sha256", digest], check=True, stdout=subprocess.DEVNULL)
        results[name] = artifact

    observe("receipt_repo_clean_needs_more_evidence")
    git(repo, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--allow-empty", "-qm", "fixture")
    observe("receipt_repo_clean_verified")
    (repo / "new-file").write_text("untracked fixture\n")
    observe("receipt_repo_clean_not_verified")
    other = temp / "other"
    other.mkdir()
    git(other, "init", "-q")
    git(other, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--allow-empty", "-qm", "other")
    observe("receipt_repo_clean_other_subject", other)
    # Age is a consuming-policy judgment, not rewritten producer testimony.
    results["receipt_repo_clean_verified_stale"] = results["receipt_repo_clean_verified"]
    verified = json.loads(results["receipt_repo_clean_verified"].read_text())
    manifest = {"schema": "codex.nq-ng.fixture-producer.v1", "executable_sha256": digest,
                "evaluator_source": verified["evaluator_source"],
                "subject_identity": verified["evidence"]["subject_identity"],
                "observed_at": verified["evidence"]["ended_at"],
                "artifacts": {name: "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest() for name, path in results.items()}}
    for destination in destinations:
        for name, path in results.items():
            shutil.copyfile(path, destination / (name + ".json"))
        (destination / "modern-producer.json").write_text(json.dumps(manifest, indent=2) + "\n")

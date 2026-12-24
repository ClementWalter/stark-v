#!/usr/bin/env -S uv run
# /// script
# requires-python = ">=3.11"
# dependencies = ["pytest"]
# ///
"""Tests of `tools/stwo.py` on small local repositories.

Run with `uv run tools/test_stwo.py`.
"""

from __future__ import annotations

import importlib.util
import subprocess
import sys
from pathlib import Path

import pytest

SOURCE = Path(__file__).with_name("stwo.py")
SPEC = importlib.util.spec_from_file_location("stwo", SOURCE)
assert SPEC is not None and SPEC.loader is not None
stwo = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(stwo)


def commit(folder: Path, message: str) -> str:
    identity = ["-c", "user.name=test", "-c", "user.email=test@example.com"]
    stwo.git(
        folder,
        *identity,
        *("-c", "commit.gpgsign=false", "commit", "--allow-empty", "-qm", message),
    )
    return stwo.git(folder, "rev-parse", "HEAD")


@pytest.fixture
def repos(tmp_path: Path) -> dict:
    """StarkWare's repository, whose branch moved on after the commit that an
    optimized fork starts from, and a project that pins the fork, cloned shallow."""
    upstream, fork, root = (tmp_path / name for name in ("upstream", "fork", "root"))
    subprocess.run(["git", "init", "-qb", "dev", upstream], check=True)
    commit(upstream, "first")
    base = commit(upstream, "base")
    subprocess.run(["git", "clone", "-q", upstream, fork], check=True)
    pin = commit(fork, "faster")
    commit(upstream, "later")
    subprocess.run(["git", "init", "-q", root], check=True)
    inside = root / stwo.SUBMODULE
    source = f"file://{fork}"
    subprocess.run(["git", "clone", "-q", "--depth=1", source, inside], check=True)
    stwo.git(root, "update-index", "--add", "--cacheinfo", f"160000,{pin},external/stwo")
    commit(root, "pin")
    return {"root": root, "url": str(upstream), "base": base, "pin": pin}


def test_the_official_version_is_where_the_optimizations_start(repos):
    assert stwo.official(repos["root"], repos["url"]) == repos["base"]


def test_the_optimized_version_is_the_pinned_commit(repos):
    assert stwo.pinned(repos["root"]) == repos["pin"]


def test_a_switch_to_the_official_version_is_reported(repos):
    stwo.switch(repos["root"], stwo.official(repos["root"], repos["url"]))
    assert stwo.describe(repos["root"], repos["url"]) == f"official {repos['base']}"


def test_a_switch_back_to_the_optimized_version_is_reported(repos):
    stwo.switch(repos["root"], stwo.official(repos["root"], repos["url"]))
    stwo.switch(repos["root"], stwo.pinned(repos["root"]))
    assert stwo.describe(repos["root"], repos["url"]) == f"optimized {repos['pin']}"


def test_another_commit_is_reported_as_neither(repos):
    other = commit(repos["root"] / stwo.SUBMODULE, "mine")
    assert stwo.describe(repos["root"], repos["url"]) == f"neither {other}"


def test_a_failing_git_command_stops_with_its_message(repos):
    with pytest.raises(SystemExit, match="git checkout"):
        stwo.switch(repos["root"], "0" * 40)


if __name__ == "__main__":
    sys.exit(pytest.main([__file__, "-q"]))

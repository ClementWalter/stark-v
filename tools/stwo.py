#!/usr/bin/env -S uv run
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Choose the Stwo that `external/stwo` holds: StarkWare's own, or the optimized one.

    uv run tools/stwo.py status
    uv run tools/stwo.py official     # StarkWare's commit under the optimizations
    uv run tools/stwo.py optimized    # the commit this repository pins

The pinned commit is StarkWare's `dev` plus prover optimizations, so the official
version is the last commit the two share: no second pin to keep in step. stark-v
builds on either without a change, and both give the same proof bytes.
"""

from __future__ import annotations

import argparse
import logging
import subprocess
from pathlib import Path

LOGGER = logging.getLogger("stwo")
ROOT = Path(__file__).resolve().parents[1]
SUBMODULE = "external/stwo"
OFFICIAL = "https://github.com/starkware-libs/stwo.git"
OFFICIAL_BRANCH = "dev"


def git(folder: Path, *args: str) -> str:
    """The output of a git command, which must succeed."""
    done = subprocess.run(["git", *args], cwd=folder, capture_output=True, text=True)
    if done.returncode:
        raise SystemExit(f"git {' '.join(args)}: {done.stderr.strip()}")
    return done.stdout.strip()


def pinned(root: Path) -> str:
    """The Stwo commit that the current commit of stark-v records."""
    return git(root, "rev-parse", f"HEAD:{SUBMODULE}")


def official(root: Path, url: str = OFFICIAL) -> str:
    """The last commit that the pinned Stwo shares with StarkWare's branch."""
    stwo = root / SUBMODULE
    # A shallow clone, as CI makes, does not hold the shared history.
    if git(stwo, "rev-parse", "--is-shallow-repository") == "true":
        git(stwo, "fetch", "--quiet", "--unshallow", "origin")
    git(stwo, "fetch", "--quiet", url, OFFICIAL_BRANCH)
    return git(stwo, "merge-base", pinned(root), "FETCH_HEAD")


def switch(root: Path, commit: str) -> None:
    """Check a commit out in the submodule; git refuses to lose local changes."""
    git(root / SUBMODULE, "checkout", "--quiet", "--detach", commit)


def describe(root: Path, url: str = OFFICIAL) -> str:
    """Which of the two versions the submodule holds."""
    head = git(root / SUBMODULE, "rev-parse", "HEAD")
    if head == official(root, url):
        return f"official {head}"
    if head == pinned(root):
        return f"optimized {head}"
    return f"neither {head}"


def main() -> int:
    logging.basicConfig(level=logging.INFO, format="%(message)s")
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    parser.add_argument("version", choices=("status", "official", "optimized"))
    version = parser.parse_args().version
    if version == "official":
        switch(ROOT, official(ROOT))
    elif version == "optimized":
        switch(ROOT, pinned(ROOT))
    LOGGER.info("%s", describe(ROOT))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

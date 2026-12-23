#!/usr/bin/env -S uv run
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Show that the guest's constants follow the machine's declaration.

An edit of `machine.rs` that keeps the machine valid but moves a column or a
tuple must change the constants the aggregation crate bakes into the guest, and
with them the guest's bytecode. This compiles the guest before and after one
such edit, lists the constants that changed, then restores the declaration and
rebuilds. It proves nothing and edits no other file.

It exits 0 if both the constants and the bytecode changed, 1 if the guest did
not notice the edit.

Usage::

    uv run leanvm/tools/guest_sensitivity.py                  # swap two count columns of XOR and MUL_NATIVE
    uv run leanvm/tools/guest_sensitivity.py --edit accesses  # swap two of their memory accesses instead
"""

from __future__ import annotations

import argparse
import hashlib
import logging
import os
import subprocess
import sys
import tempfile
from pathlib import Path

LOGGER = logging.getLogger("guest_sensitivity")
LEANVM = Path(__file__).resolve().parents[1]
MACHINE = LEANVM / "crates/verifier/src/machine.rs"
DRIVER = "leanvm-conformance"

# Each edit swaps two consecutive lines of the XOR and MUL_NATIVE table.
EDITS = {
    "counts": ("cnt_a: count = ctx.g_at(row.ra);", "cnt_b: count = ctx.g_at(row.rb);"),
    "accesses": (
        "access(cnt_a) memory(fp * o_a, va[0], va[1], va[2]);",
        "access(cnt_b) memory(fp * o_b, vb[0], vb[1], vb[2]);",
    ),
}


def swapped(source: str, first: str, second: str) -> str:
    """`source` with the consecutive lines `first` and `second` exchanged."""
    lines = source.split("\n")
    at = [i for i, line in enumerate(lines) if line.strip() == first]
    if len(at) != 1 or lines[at[0] + 1].strip() != second:
        raise ValueError(f"expected one `{first}` followed by `{second}`")
    lines[at[0]], lines[at[0] + 1] = lines[at[0] + 1], lines[at[0]]
    return "\n".join(lines)


def build() -> Path:
    """Build the driver and return its path."""
    subprocess.run(["cargo", "build", "--release", "--locked", "-p", DRIVER], cwd=LEANVM, check=True)
    return Path(os.environ.get("CARGO_TARGET_DIR", LEANVM / "target")) / "release" / DRIVER


def guest(root: Path) -> tuple[bytes, dict[str, str]]:
    """Compile the guest alone: its bytecode, and the constants baked into it by name."""
    dump = root / "constants"
    root.mkdir()
    # The aggregation crate writes the constants it substitutes in the guest's source to this path.
    subprocess.run(
        [build(), "guest", root, "guest", "1", "0"],
        env={**os.environ, "DBG_PLACEHOLDERS": str(dump)},
        check=True,
    )
    constants = dict(line.split(" = ", 1) for line in dump.read_text().splitlines())
    return (root / "guest" / "bytecode").read_bytes(), constants


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--edit", choices=sorted(EDITS), default="counts")
    parser.add_argument("--no-rebuild", action="store_true", help="leave the build of the edited declaration")
    args = parser.parse_args()
    logging.basicConfig(level=logging.INFO, format="%(message)s")

    tracked = subprocess.run(["git", "diff", "--quiet", "--", MACHINE], cwd=LEANVM, check=False)
    if tracked.returncode != 0:
        LOGGER.error("%s has uncommitted changes: refusing to edit it", MACHINE)
        return 2
    declared = MACHINE.read_bytes()
    edited = swapped(declared.decode(), *EDITS[args.edit])
    with tempfile.TemporaryDirectory() as scratch:
        before = guest(Path(scratch) / "declared")
        try:
            MACHINE.write_text(edited)
            after = guest(Path(scratch) / "edited")
        finally:
            # The declaration comes back whatever happened to the build.
            MACHINE.write_bytes(declared)
            if not args.no_rebuild:
                build()
    (bytecode, constants), (edited_bytecode, edited_constants) = before, after
    changed = sorted(name for name in constants if constants[name] != edited_constants.get(name))
    LOGGER.info("constants: %d, changed by the edit: %d", len(constants), len(changed))
    LOGGER.info("changed: %s", ", ".join(changed))
    LOGGER.info("bytecode before: %s", hashlib.sha256(bytecode).hexdigest())
    LOGGER.info("bytecode after:  %s", hashlib.sha256(edited_bytecode).hexdigest())
    LOGGER.info("declaration restored: %s", MACHINE.read_bytes() == declared)
    return 0 if changed and bytecode != edited_bytecode else 1


if __name__ == "__main__":
    sys.exit(main())

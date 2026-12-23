# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Count handwritten production lines changed across the two leanVM crates."""

import argparse
from collections import Counter
import json
from pathlib import Path
import re


TEST_MODULE = re.compile(
    r'^#\[cfg\(test\)\]\s+(?:#\[path = "([^"]+)"\]\s+)?mod (\w+);', re.MULTILINE
)


def source_lines(path):
    """Normalize indentation and skip blank lines, line comments and trailing test modules."""
    lines = Counter()
    for raw in TEST_MODULE.sub("", path.read_text()).splitlines():
        if raw.startswith("mod tests {"):
            break
        line = raw.partition("//")[0].strip()
        if line and line != "#[cfg(test)]":
            lines[line] += 1
    return lines


def sources(root):
    if not root.is_dir():
        raise FileNotFoundError(root)
    files = {
        p.relative_to(root): p
        for p in root.rglob("*.rs")
        if "tests" not in p.relative_to(root).parts and p.name != "tests.rs"
    }

    excluded = set()
    for path, source in files.items():
        parent = path.parent if path.name in {"lib.rs", "main.rs", "mod.rs"} else path.with_suffix("")
        for override, name in TEST_MODULE.findall(source.read_text()):
            if override:
                excluded.add(path.parent / override)
            else:
                excluded.add(parent / f"{name}.rs")
                excluded.add(parent / name / "mod.rs")
    return {path: source for path, source in files.items() if path not in excluded}


def count(workspace):
    before, after = Counter(), Counter()
    files = {}
    for crate, upstream in (("verifier", "verifier"), ("lean_vm_core", "prover/lean_vm_core")):
        old = sources(workspace / "reference/crates" / upstream / "src")
        new = sources(workspace / "crates" / crate / "src")
        for path in sorted(old.keys() | new.keys()):
            if path in old and path in new and old[path].samefile(new[path]):
                continue
            left = source_lines(old[path]) if path in old else Counter()
            right = source_lines(new[path]) if path in new else Counter()
            if left != right:
                files[f"{crate}/src/{path}"] = dict(reference=left.total(), candidate=right.total())
                before.update(left)
                after.update(right)
    return dict(
        changed_files=files,
        removed=(before - after).total(),
        added=(after - before).total(),
        net_reduction=before.total() - after.total(),
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workspace", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--extra", type=Path, action="append", default=[],
                        help="report a declaration file or macro source directory separately")
    args = parser.parse_args()
    report = count(args.workspace)
    report["extra"] = {
        str(path): sum(source_lines(p).total() for p in sources(path).values())
        if path.is_dir() else source_lines(path).total()
        for path in args.extra
    }
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()

#!/usr/bin/env -S uv run
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Exercise independent VM and recursion DSL extensions in a disposable checkout.

Run with uv run tools/air_propagation.py [vm|recursion]. Each run first proves
the unmodified guest. Only DSL declarations vary between builds. Use export
to prepare both extensions together and log the root benchmark command.
For time-limited workers, run --stage baseline once, then dimensions,
variant, column and tuple for each mode at the same commit.
"""

import argparse
import json
import logging
import shlex
import shutil
import subprocess
import tempfile
from pathlib import Path

LOG = logging.getLogger(__name__)
ROOT = Path(__file__).resolve().parents[1]
BUILD = [
    "--release",
    "--target-dir",
    str(ROOT / "target"),
    "-p",
    "recursion",
    "--features",
    "parallel",
]
NATIVE = "profiled_vm_proof_is_accepted_by_the_native_stwo_verifier"
LEAF = "real_poseidon_leaf_materializes_the_universal_witness"


def replace(path: Path, old: str, new: str, count: int = 1):
    """Refuse partial patches if a declaration moves."""
    source = path.read_text()
    if source.count(old) != count:
        raise ValueError(f"{path}: expected {count} occurrences of {old!r}")
    path.write_text(source.replace(old, new))


def require_registry_width(path: Path, relation: str):
    """Local component signatures must leave the tuple width to the registry."""
    prefix = f"relation {relation}"
    declarations = [
        line.strip()
        for line in path.read_text().splitlines()
        if line.strip().startswith((prefix + "(", prefix + ";", prefix + " "))
    ]
    if not declarations or any(line != prefix + ";" for line in declarations):
        raise ValueError(f"{path}: expected registry width for {relation}")


def extend_vm(root: Path):
    air = root / "crates/air/src"
    schema = air / "schema.rs"
    replace(schema, "value_2, value_3;\n", "value_2, value_3, next_pc;\n")
    replace(schema, "Ecall as u32), 0, 0, 0,", "Ecall as u32), 0, 0, 0, pc + 4,")
    replace(
        schema,
        "program_access(addr, value_0, value_1, value_2, value_3)",
        "program_access(addr, value_0, value_1, value_2, value_3, addr + 4)",
    )
    addi = air / "opcodes/base_alu_imm.rs"
    for path in (air / "opcodes").glob("*.rs"):
        source = path.read_text()
        if "consume program_access(" not in source:
            continue
        require_registry_width(path, "program_access")
        # DSL statements terminate at a semicolon even with nested constant calls.
        start = source.index("consume program_access(")
        call = source[start : source.index(");", start)]
        pc = "pc_copy" if path == addi else "pc"
        replace(path, call, call.rstrip().removesuffix(",") + f", {pc} + 4")
    replace(
        addi,
        "let opcode =",
        "hint pc_copy = pc;\n        assert pc_copy == pc;\n        let opcode =",
    )
    return addi


def extend_recursion(root: Path):
    src = root / "crates/recursion/src"
    pow_air = src / "pow.rs"
    replace(
        src / "universal_relations.rs", "PowCheckRelation(5)", "PowCheckRelation(6)"
    )
    require_registry_width(pow_air, "pow_check")
    replace(
        pow_air,
        "let pow_tag =",
        """hint bits_next = bits + 1;
            constrain enabler * (bits_next - bits - 1);
            let pow_tag =""",
    )
    replace(pow_air, "call_id, bits, word);", "call_id, bits, word, bits + 1);")
    replace(pow_air, "call_id, bits, word_0);", "call_id, bits, word_0, bits_next);")
    return pow_air


def checkout(root: Path):
    # Only tracked files belong in the copy. Submodule sources are read-only inputs.
    files = subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT)
    for name in files.decode().split("\0")[:-1]:
        path = ROOT / name
        dest = root / name
        dest.parent.mkdir(parents=True, exist_ok=True)
        if path.is_symlink():
            dest.symlink_to(path.readlink())
        elif path.is_dir():
            dest.symlink_to(path, target_is_directory=True)
        else:
            shutil.copy2(path, dest)


def dimensions(root: Path):
    report = root / "dimensions"
    subprocess.run(
        [
            "cargo",
            "run",
            *BUILD,
            "--example",
            "air_dimensions",
            "--",
            str(report),
        ],
        cwd=root,
        check=True,
    )
    values = report.read_text().split(maxsplit=6)
    LOG.info("VM and recursion columns, constraints, arities and protocol %s", values)
    return values


def check(root: Path):
    # One harness shares the real fixture and keeps assembly serial.
    tests = [
        "recursion_air_program::tests::universal_composition_matches_stwo_point_evaluation",
        f"segment_leaf::tests::{NATIVE}",
        f"segment_leaf::tests::{LEAF}",
    ]
    result = subprocess.run(
        ["cargo", "test", *BUILD, "--lib", "--", "--exact", "--test-threads=1", *tests],
        check=False,
        cwd=root,
        stdout=subprocess.PIPE,
        text=True,
    )
    LOG.info("%s", result.stdout)
    if (
        result.returncode
        or f"test result: ok. {len(tests)} passed;" not in result.stdout
    ):
        raise RuntimeError(
            "expected composition, native verification and universal leaf acceptance"
        )


def reject(root: Path, path: Path, old: str, new: str, test: str, reason: str):
    original = path.read_text()
    replace(path, old, new)
    try:
        result = subprocess.run(
            ["cargo", "test", *BUILD, "--lib", test],
            check=False,
            cwd=root,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        LOG.info("%s", result.stdout[-3000:])
        if (
            result.returncode != 101
            or "test result: FAILED. 0 passed; 1 failed;" not in result.stdout
            or reason not in result.stdout
        ):
            raise RuntimeError(f"expected rejection of {new} by {test}")
        LOG.info("REJECTED %s in %s (%s)", new, test, reason)
    finally:
        path.write_text(original)


def compare(mode: str, baseline: list[str], changed: list[str]):
    expected = list(map(int, baseline[:6]))
    offset = 0 if mode == "vm" else 3
    expected[offset : offset + 3] = [n + 1 for n in expected[offset : offset + 3]]
    if list(map(int, changed[:6])) != expected or changed[6] == baseline[6]:
        raise RuntimeError(f"unexpected AIR dimensions or protocol {changed}")
    LOG.info(
        "%s columns, constraints and arity increased by one. Protocol ID changed.", mode
    )


def run(root: Path, mode: str, stage: str):
    checkout(root)
    if stage in ("all", "baseline"):
        check(root)
    if stage == "baseline":
        return
    measure = stage in ("all", "dimensions")
    if measure:
        baseline = dimensions(root)
    vm = mode == "vm"
    path = (extend_vm if vm else extend_recursion)(root)
    if measure:
        compare(mode, baseline, dimensions(root))
    if stage in ("all", "variant"):
        check(root)
    # Isolate a bad hint from a bad tuple by keeping the lookup honest.
    if vm and stage in ("all", "column"):
        replace(path, "pc_copy + 4", "pc + 4")
        reject(
            root,
            path,
            "hint pc_copy = pc;",
            "hint pc_copy = pc + 1;",
            NATIVE,
            "ConstraintsNotSatisfied",
        )
        replace(path, "rs1_addr, imm, pc + 4", "rs1_addr, imm, pc_copy + 4")
    if vm and stage in ("all", "tuple"):
        reject(
            root, path, "pc_copy + 4", "pc_copy + 5", NATIVE, "SharedRelationMismatch"
        )
    if not vm and stage in ("all", "column"):
        replace(path, "word_0, bits_next);", "word_0, bits + 1);")
        reject(
            root,
            path,
            "hint bits_next = bits + 1;",
            "hint bits_next = bits + 2;",
            LEAF,
            "constraint #",
        )
        replace(path, "word_0, bits + 1);", "word_0, bits_next);")
    if not vm and stage in ("all", "tuple"):
        reject(
            root,
            path,
            "word, bits + 1);",
            "word, bits + 2);",
            LEAF,
            "global LogUp sum is nonzero",
        )


def benchmark():
    """Require a verified binary root from the exported tree."""
    # A baseline benchmark cannot demonstrate propagation of either extension.
    if not (ROOT / ".air-variant").is_file():
        raise ValueError("benchmark requires the tree produced by export")
    if (ROOT / "root.bin").exists() or (ROOT / "metrics.json").exists():
        raise FileExistsError("export a fresh variant to preserve benchmark results")
    guest = ROOT / "guest/guest-bin"
    subprocess.run(
        [
            "cargo",
            "build",
            "--release",
            "--target-dir",
            str(guest / "target"),
            "--bin",
            "mulhu_alias",
        ],
        cwd=guest,
        check=True,
    )
    elf = guest / "target/riscv32im-unknown-none-elf/release/mulhu_alias"
    metrics = ROOT / "metrics.json"
    subprocess.run(
        [
            "cargo",
            "run",
            "--release",
            "--features",
            "parallel",
            "--bin",
            "stark-v-bench",
            "--",
            "recursion",
            "--elf",
            str(elf),
            # Split the short guest so verification covers a binary node.
            "--segment-cycles",
            "64",
            "--metrics-out",
            str(metrics),
            "--proof-out",
            "root.bin",
        ],
        cwd=ROOT,
        check=True,
    )
    result = json.loads(metrics.read_text())
    if result["segments"] != 2 or result["verified"] is not True:
        raise RuntimeError(f"expected a verified two-segment root, see {metrics}")
    LOG.info("Verified two-segment root. Metrics in %s", metrics)


def export(target: Path, *, prove: bool):
    """Keep the combined variant and the benchmark outputs together."""
    tree = Path(tempfile.mkdtemp(prefix="air-variant-", dir=target))
    checkout(tree)
    extend_vm(tree)
    extend_recursion(tree)
    (tree / ".air-variant").touch()
    command = ["uv", "run", str(tree / "tools/air_propagation.py"), "benchmark"]
    LOG.info("%s", shlex.join(command))
    if prove:
        subprocess.run(command, cwd=tree, check=True)


if __name__ == "__main__":
    logging.basicConfig(level=logging.INFO)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "mode", choices=["vm", "recursion", "export", "root", "benchmark"]
    )
    parser.add_argument(
        "--stage",
        choices=["all", "baseline", "dimensions", "variant", "column", "tuple"],
        default="all",
    )
    args = parser.parse_args()
    target = ROOT / "target"
    target.mkdir(exist_ok=True)
    if args.mode in ("export", "root"):
        export(target, prove=args.mode == "root")
    elif args.mode == "benchmark":
        benchmark()
    else:
        with tempfile.TemporaryDirectory(dir=target) as tmp:
            run(Path(tmp), args.mode, args.stage)

# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Build the reference driver or run isolated Ethereum proof comparisons."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
from statistics import median
import subprocess
import tomllib

HERE = Path(__file__).resolve().parent
REV = "9c35d8392099d4938c52b251a8bbc575d64e11db"
CASES = ("xmss", "sphincs", "da", "recursion")
METRICS = ("prove_ns", "peak_rss_bytes", "proof_bytes")


def build(source, dest):
    """Use a standalone workspace so Cargo leaves the reference untouched."""
    head = subprocess.check_output(["git", "-C", source, "rev-parse", "HEAD"], text=True)
    if head.strip() != REV:
        raise ValueError(f"expected reference {REV}")
    if dest.is_relative_to(source):
        raise ValueError("the reference checkout is read-only")
    marker = dest / ".leanvm-conformance"
    if dest.exists() and any(dest.iterdir()) and not marker.is_file():
        raise ValueError("use an empty directory for the baseline workspace")
    dest.mkdir(parents=True, exist_ok=True)
    marker.touch()
    driver = (HERE / "Cargo.toml").read_text()
    manifest = tomllib.loads(driver)
    deps = tomllib.loads((source / "Cargo.toml").read_text())["workspace"]["dependencies"]
    lines = ["[workspace]", 'resolver = "3"', "[workspace.lints]", "[workspace.dependencies]"]
    for name in manifest["dependencies"]:
        path = source / deps[name]["path"]
        lines.append(f"{name} = {{ path = {json.dumps(str(path))} }}")
    lines.extend(["[profile.release]", 'lto = "thin"', "codegen-units = 1", ""])
    (dest / "Cargo.toml").write_text(driver + "\n".join(lines))
    shutil.copyfile(source / "Cargo.lock", dest / "Cargo.lock")
    (dest / "src").mkdir(exist_ok=True)
    shutil.copyfile(HERE / "src/main.rs", dest / "src/main.rs")
    subprocess.run(
        ["cargo", "build", "--release", "--target-dir", dest / "target"],
        cwd=dest,
        env={**os.environ, "RUSTFLAGS": "-C target-cpu=native"},
        check=True,
    )


def measure(binary, root, case, threads, size):
    report = subprocess.check_output([binary, "prove", root, case, threads, str(size)], text=True)
    ns, rss, cycles = map(int, report.strip().splitlines()[-1].split())
    row = dict(prove_ns=ns, peak_rss_bytes=rss, cycles=cycles)
    for name in ("bytecode", "input", "claims", "proof"):
        data = (root / case / name).read_bytes()
        row[name + "_bytes"] = len(data)
        row[name + "_sha256"] = hashlib.sha256(data).hexdigest()
    if row["input_bytes"] != 32 or min(ns, rss, cycles, row["proof_bytes"]) <= 0:
        raise ValueError(f"invalid driver output for {case}")
    return row


def check_pair(binaries, output, case, threads, size):
    for label, peer in (("reference", "candidate"), ("candidate", "reference")):
        subprocess.run(
            [binaries[label], "verify", output / peer, case, threads, str(size)],
            check=True,
        )
    for name in ("bytecode", "input", "claims", "proof"):
        left, right = (output / side / case / name for side in binaries)
        if left.read_bytes() != right.read_bytes():
            raise ValueError(f"{case}: different {name}")


def summarize(rows):
    result = {k: v for k, v in rows[0].items() if k not in METRICS}
    if any(row[k] != value for row in rows for k, value in result.items()):
        raise ValueError("non-reproducible proof, guest, claims, input or cycle count")
    for metric in METRICS:
        values = [row[metric] for row in rows]
        result[metric] = median(values)
        result[metric + "_range"] = [min(values), max(values)]
        result[metric + "_samples"] = values
    return result


def compare(args):
    binaries = {"reference": args.reference}
    if args.candidate:
        if args.candidate.samefile(args.reference):
            raise ValueError("the two drivers must be distinct")
        binaries["candidate"] = args.candidate
    if args.repeat < 3:
        raise ValueError("at least three measurements are required")
    sizes = dict(xmss=1300, sphincs=500, da=32) if args.readme else dict(xmss=1, sphincs=1, da=1)
    for spec in args.size:
        case, count = spec.split("=")
        if case not in sizes or int(count) < 1 or (case == "da" and int(count) > 32):
            raise ValueError(f"invalid leaf size: {spec}")
        sizes[case] = int(count)
    sizes.update(second=sizes["xmss"], recursion=sizes["xmss"])
    cases = set(args.case or CASES)
    if "recursion" in cases:
        cases.update(("xmss", "second"))
    args.output.mkdir(parents=True, exist_ok=False)
    for case, size in sizes.items():
        if case not in cases:
            continue
        row = dict(case=case, size=size, threads=int(args.threads), revision=REV,
                   log_inv_rate=2 if case in ("xmss", "second") else 1)
        if case == "recursion":
            row.update(children=2, leaf_log_inv_rate=2, xmss_per_leaf=size)
        samples = {label: [] for label in binaries}
        for index in range(args.repeat):
            order = reversed(binaries) if index % 2 else iter(binaries)
            for label in order:
                samples[label].append(
                    measure(binaries[label], args.output / label, case, args.threads, size)
                )
            if args.candidate:
                check_pair(binaries, args.output, case, args.threads, size)
        row.update({label: summarize(values) for label, values in samples.items()})
        if args.candidate:
            row["cross_verified"] = True
            row["candidate_over_reference"] = {
                k: row["candidate"][k] / row["reference"][k] for k in METRICS
            }
        print(json.dumps(row), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True)
    baseline = commands.add_parser("build-reference")
    baseline.add_argument("source", type=Path)
    baseline.add_argument("dest", type=Path)
    baseline.set_defaults(run=lambda a: build(a.source.resolve(), a.dest.resolve()))
    run = commands.add_parser("run")
    run.add_argument("reference", type=Path)
    run.add_argument("output", type=Path)
    run.add_argument("--candidate", type=Path)
    run.add_argument("--threads", default="4", choices=["1", "2", "3", "4"])
    run.add_argument("--case", action="append", choices=CASES)
    run.add_argument("--repeat", type=int, default=3)
    run.add_argument("--readme", action="store_true", help="1300 XMSS per leaf, 500 SPHINCS, 32 blobs")
    run.add_argument("--size", action="append", default=[], metavar="xmss=N|sphincs=N|da=N",
                     help="override a leaf size, including both XMSS leaves of recursion")
    run.set_defaults(run=compare)
    args = parser.parse_args()
    args.run(args)


if __name__ == "__main__":
    main()

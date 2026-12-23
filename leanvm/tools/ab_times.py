#!/usr/bin/env -S uv run
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Tell a real difference between Ethereum prover builds from the machine's noise.

Takes two or more named builds of the `leanvm-conformance` driver and proves one
leaf case with each, one process per proof, for a number of rounds. The builds
rotate through the positions of a round, so none always runs first; after a
round each proof is verified by the next build, as `compare.py` does. Naming one
executable twice gives an A/A control: whatever it reports is noise.

Each build is compared with the first by its round-by-round ratios: their
median, their range, how many are above 1, the median by position in the round,
and the exact two-sided p-value of a sign-flip test on their logarithms. With
--stages the driver also reports its tracing spans, compared the same way. Many
stages are compared at once, so one low p-value among them proves nothing.

Run it with nothing else on the machine.

Usage::

    uv run leanvm/tools/ab_times.py --case da --size 32 \\
        reference=REF_DRIVER again=REF_DRIVER ours=OUR_DRIVER
    uv run leanvm/tools/ab_times.py --case da --size 32 --stages \\
        reference=REF_DRIVER ours=OUR_DRIVER
"""

from __future__ import annotations

import argparse
import itertools
import json
import logging
import math
import os
import re
import statistics
import subprocess
import tempfile
from collections import Counter
from pathlib import Path

LOGGER = logging.getLogger("ab_times")
CASES = ("xmss", "second", "sphincs", "da")
UNITS = {"ns": 1e-9, "µs": 1e-6, "μs": 1e-6, "us": 1e-6, "ms": 1e-3, "s": 1.0}
ANSI = re.compile(r"\x1b\[[0-9;]*m")
SPAN = re.compile(
    r"^INFO {5}(?P<tree>(?:[│┝┕ ][ ━] )*)(?P<name>\S.*?) \[ (?P<time>[\d.]+)"
    rf"(?P<unit>{'|'.join(UNITS)}) \|"
)
WHOLE = "whole proof"

Times = dict[str, float]


def stages(output: str) -> Times:
    """Seconds per span, repeated spans of one path summed, from the driver's trace tree."""
    times: Counter[str] = Counter()
    path: list[tuple[int, str]] = []
    for line in ANSI.sub("", output).splitlines():
        if not (span := SPAN.match(line)):
            continue
        depth = len(span["tree"])
        while path and path[-1][0] >= depth:
            path.pop()
        path.append((depth, span["name"]))
        name = " / ".join(name for _, name in path)
        times[name] += float(span["time"]) * UNITS[span["unit"]]
    return dict(times)


def prove(binary: Path, root: Path, args: argparse.Namespace) -> Times:
    """One proof in a process of its own."""
    environment = {key: value for key, value in os.environ.items() if key != "BENCH_TRACING"}
    if args.stages:
        environment["BENCH_TRACING"] = "1"
    command = [binary, "prove", root, args.case, str(args.threads), str(args.size)]
    output = subprocess.run(
        command, check=True, stdout=subprocess.PIPE, text=True, env=environment
    ).stdout
    # The driver's own line: nanoseconds, peak memory, cycles.
    report = [line for line in output.splitlines() if re.fullmatch(r"\d+ \d+ \d+", line)]
    if len(report) != 1:
        raise ValueError(f"{binary} printed {len(report)} result lines")
    times = {WHOLE: int(report[0].split()[0]) / 1e9}
    if args.stages:
        spans = stages(output)
        if not spans:
            raise ValueError(f"{binary} printed no span: is it built with the tracing hook?")
        times |= spans
    return times


def sign_flip(logs: list[float]) -> float:
    """The share of sign assignments whose mean is at least as far from 0 as the observed one."""
    observed = abs(sum(logs)) - 1e-12
    flips = itertools.product((1, -1), repeat=len(logs))
    hits = sum(abs(sum(s * v for s, v in zip(signs, logs, strict=True))) >= observed for signs in flips)
    return hits / 2 ** len(logs)


def compare(rounds: list[dict], base: str, label: str, stage: str) -> dict:
    """One build against `base` on one stage."""
    pairs = [(entry["times"][label][stage], entry["times"][base][stage]) for entry in rounds]
    ratios = [ours / theirs for ours, theirs in pairs]
    by_position: dict[int, list[float]] = {}
    for entry, ratio in zip(rounds, ratios, strict=True):
        by_position.setdefault(entry["order"].index(label) + 1, []).append(ratio)
    return {
        "build": label,
        "stage": stage,
        "base_seconds": statistics.median(theirs for _, theirs in pairs),
        "seconds": statistics.median(ours for ours, _ in pairs),
        "ratio": statistics.median(ratios),
        "range": [min(ratios), max(ratios)],
        "above_one": sum(ratio > 1 for ratio in ratios),
        "p_value": sign_flip([math.log(ratio) for ratio in ratios]),
        "ratio_by_position": {k: statistics.median(v) for k, v in sorted(by_position.items())},
    }


def measure(builds: dict[str, Path], root: Path, args: argparse.Namespace) -> list[dict]:
    """Every round's order and times."""
    labels = list(builds)
    for label in labels:
        prove(builds[label], root / label, args)
    LOGGER.info("warm-up done, one unmeasured proof per build")
    rounds = []
    for index in range(args.rounds):
        shift = index % len(labels)
        order = labels[shift:] + labels[:shift]
        times = {label: prove(builds[label], root / label, args) for label in order}
        for label, peer in zip(labels, labels[1:] + labels[:1], strict=True):
            command = [builds[label], "verify", root / peer, args.case, str(args.threads), str(args.size)]
            subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
        rounds.append({"order": order, "times": times, "load": os.getloadavg()})
        whole = ", ".join(f"{label} {times[label][WHOLE]:.3f} s" for label in order)
        LOGGER.info("round %d of %d: %s", index + 1, args.rounds, whole)
    return rounds


def build(text: str) -> tuple[str, Path]:
    """`label=path` of a driver."""
    label, separator, path = text.partition("=")
    if not (label and separator and Path(path).is_file()):
        raise argparse.ArgumentTypeError(f"{text} is no label=EXECUTABLE")
    return label, Path(path).resolve()


def main() -> None:
    """Measure and report."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("builds", nargs="+", type=build, metavar="label=driver")
    parser.add_argument("--case", choices=CASES, default="da")
    parser.add_argument("--size", type=int, default=32, help="signatures or blobs in the leaf")
    parser.add_argument("--threads", type=int, default=4)
    parser.add_argument("--rounds", type=int, default=10)
    parser.add_argument("--stages", action="store_true", help="also compare the tracing spans")
    parser.add_argument("--least", type=float, default=0.02, help="seconds below which a stage is left out")
    parser.add_argument("--json", type=Path, help="also write every time and comparison here")
    args = parser.parse_args()
    logging.basicConfig(level=logging.INFO, format="%(message)s")
    builds = dict(args.builds)
    if len(builds) != len(args.builds) or len(builds) < 2:
        parser.error("name at least two builds, each once")
    if not 3 <= args.rounds <= 16:
        parser.error("between 3 and 16 rounds: the exact test enumerates every sign assignment")

    with tempfile.TemporaryDirectory(prefix="ab-times-") as root:
        rounds = measure(builds, Path(root), args)
    base, *others = builds
    first = rounds[0]["times"][base]
    shared = [s for s in first if all(s in t for entry in rounds for t in entry["times"].values())]
    if dropped := sorted(set(first) - set(shared)):
        LOGGER.warning("stages missing from some proof: %s", dropped)
    rows = [compare(rounds, base, label, stage) for label in others for stage in shared]
    LOGGER.info("each build / %s, %s, size %d, %d rounds", base, args.case, args.size, args.rounds)
    LOGGER.info("  %9s %9s %7s  %-14s %5s %7s  build: stage", base, "build", "ratio", "range", ">1", "p")
    for row in rows:
        if row["base_seconds"] < args.least:
            continue
        low, high = row["range"]
        LOGGER.info(
            "  %9.3f %9.3f %7.3f  %.3f..%.3f %3d/%-2d %7.3f  %s: %s",
            row["base_seconds"], row["seconds"], row["ratio"], low, high,
            row["above_one"], args.rounds, row["p_value"], row["build"], row["stage"],
        )
    for row in (row for row in rows if row["stage"] == WHOLE):
        LOGGER.info("  %s by position in the round: %s", row["build"], row["ratio_by_position"])
    if args.json:
        report = {"case": args.case, "size": args.size, "threads": args.threads,
                  "builds": {label: str(path) for label, path in builds.items()},
                  "comparisons": rows, "rounds": rounds}
        args.json.write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()

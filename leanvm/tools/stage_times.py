#!/usr/bin/env -S uv run
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Compare our prover's and verifier's stage times with the untouched reference's.

Builds the conformance crate's `stage_times` example in release mode, then runs
the two graphs in processes of their own, in alternating order so that a drift
of the machine weighs on both. Per stage it reports each graph's median and the
median over rounds of ours / reference, with the lowest and highest round: a
difference inside that range is noise.

Run it with nothing else on the machine.

Usage::

    uv run leanvm/tools/stage_times.py
    uv run leanvm/tools/stage_times.py --steps 16384 --rounds 8 --json times.json
"""

from __future__ import annotations

import argparse
import json
import logging
import os
import statistics
import subprocess
from pathlib import Path

LOGGER = logging.getLogger("stage_times")
WORKSPACE = Path(__file__).resolve().parents[1]
GRAPHS = ("ours", "reference")

Times = dict[str, list[int]]


def build() -> Path:
    """Build the example and return the executable cargo names."""
    command = "cargo build --release --locked -p conformance --example stage_times --message-format=json"
    result = subprocess.run(
        command.split(), cwd=WORKSPACE, check=True, stdout=subprocess.PIPE, text=True
    )
    for line in result.stdout.splitlines():
        message = json.loads(line)
        if message.get("target", {}).get("name") == "stage_times" and message.get("executable"):
            return Path(message["executable"])
    raise RuntimeError("cargo named no stage_times executable")


def run(executable: Path, graph: str, steps: int, repetitions: int) -> Times:
    """Each stage's times in one process, in nanoseconds."""
    result = subprocess.run(
        [str(executable), graph, str(steps), str(repetitions)],
        check=True,
        stdout=subprocess.PIPE,
        text=True,
    )
    times: Times = {}
    for line in result.stdout.splitlines():
        stage, nanoseconds = line.split("\t")
        times.setdefault(stage, []).append(int(nanoseconds))
    return times


def report(rounds: list[dict[str, Times]]) -> list[dict[str, float | str]]:
    """One row per stage of both graphs, in the order the stages ran."""
    first = rounds[0]
    names = {graph: set(first[graph]) for graph in GRAPHS}
    if names["ours"] != names["reference"]:
        LOGGER.warning("stages in one graph only: %s", sorted(names["ours"] ^ names["reference"]))
    rows: list[dict[str, float | str]] = []
    for stage in (stage for stage in first["ours"] if stage in names["reference"]):
        medians = {
            graph: [statistics.median(times[graph][stage]) for times in rounds] for graph in GRAPHS
        }
        ratios = [
            ours / reference
            for ours, reference in zip(medians["ours"], medians["reference"], strict=True)
        ]
        rows.append(
            {
                "stage": stage,
                "ours_us": statistics.median(medians["ours"]) / 1e3,
                "reference_us": statistics.median(medians["reference"]) / 1e3,
                "ratio": statistics.median(ratios),
                "lowest": min(ratios),
                "highest": max(ratios),
            }
        )
    return rows


def main() -> None:
    """Build, measure and report."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--steps", type=int, default=4096, help="loop steps, a KECCAK row each")
    parser.add_argument("--repetitions", type=int, default=3, help="measured proofs per process")
    parser.add_argument("--rounds", type=int, default=6, help="processes per graph")
    parser.add_argument("--json", type=Path, help="also write the rows and every time here")
    args = parser.parse_args()
    logging.basicConfig(level=logging.INFO, format="%(message)s")

    executable = build()
    LOGGER.info("load average before: %.2f %.2f %.2f", *os.getloadavg())
    rounds = []
    for index in range(args.rounds):
        order = GRAPHS if index % 2 == 0 else GRAPHS[::-1]
        times = {graph: run(executable, graph, args.steps, args.repetitions) for graph in order}
        rounds.append(times)
        LOGGER.info("round %d of %d done", index + 1, args.rounds)

    rows = report(rounds)
    LOGGER.info(
        "%-24s %14s %14s %7s   %s", "stage", "ours (us)", "reference (us)", "ratio", "range"
    )
    for row in rows:
        LOGGER.info(
            "%-24s %14.1f %14.1f %7.3f   %.3f..%.3f",
            row["stage"],
            row["ours_us"],
            row["reference_us"],
            row["ratio"],
            row["lowest"],
            row["highest"],
        )
    if args.json:
        args.json.write_text(json.dumps({"rows": rows, "rounds": rounds}, indent=2) + "\n")


if __name__ == "__main__":
    main()

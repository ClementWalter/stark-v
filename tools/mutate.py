#!/usr/bin/env -S uv run
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
r"""Remove one rule of an AIR at a time and record whether a forgery notices.

A rule is a constraint, a relation entry, or the multiplicity or one value of
an entry. The machines are the VM and the universal recursion components. A
`rule_campaign` test of each reads the rules from the AIRs and removes them:
the switch lives in the dev-only `rule-probe` crate, so no source is edited
and one build serves every rule. OUTCOMES defines what a rule can come out as,
and the results table repeats it. A rule whose outcome is not a verdict needs a
new forgery, or an entry in tools/mutation/<machine>_redundant.json naming the
rules that imply it.

Usage::

    uv run tools/mutate.py --rules                         # rewrite the rule list (builds)
    uv run tools/mutate.py --list --only '^jalr\.'
    uv run tools/mutate.py --shard 0-3/8 --report night    # four processes, resumable
    uv run tools/mutate.py --merge night-*.json            # results and their table
    uv run tools/mutate.py --merge night-*.json --longer long-*of6.json --guests a,b,c
    uv run tools/mutate.py --check                         # every rule has a verdict, no build

`--machine recursion` does the same for the recursion components. `--longer`
takes the reports of later searches of some components with a larger budget,
oldest run first: every forgery of every search counts. A run says which of its
components the time limit stopped when it is complete: for the VM, every shard
`NAME-IofN.json` of one name and count, each with all the guests of its shard,
read from `--guests`; for the recursion, one report. It decides for a component
only when it searched it on every witness of each earlier report that cut it:
the guests of a VM report, the units a recursion report lists for the component.
Of several such runs the last decides. Anything else adds its forgeries and
lifts no limit.
"""

from __future__ import annotations

import argparse
import collections
import json
import logging
import os
import re
import subprocess
import sys
import time
import tomllib
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path

LOGGER = logging.getLogger("mutate")
REPOSITORY = Path(__file__).resolve().parents[1]
FILES = REPOSITORY / "tools/mutation"
TABLE = REPOSITORY / "docs/mutation-results.md"
# Outside the tracked tree: what a merge finds with every rule in place.
UNTRACKED = REPOSITORY / "target/mutation"
NEXTEST = REPOSITORY / ".config/nextest.toml"
NATIVE_TOOL = REPOSITORY / "tools/mutate_native.py"
NATIVE = FILES / "native_results.json"
NATIVE_NOTES = FILES / "native_notes.json"
NATIVE_MEASURED = FILES / "native_measured.json"
# What `tools/mutate_native.py` can say of a removed check, kills first.
NATIVE_OUTCOMES = {
    "caught": "every test that owns the check failed, and its output shows that "
    "the verifier accepted the forgery",
    "own assertion": "every owner failed on its own assertion, which pins the "
    "error of this check: it shows which check refuses, not that a forgery would "
    "be accepted without it",
    "other verdict": "an owner passed, or failed outside its assertion",
    "honest broken": "a test of an honest run failed: the edit is more than a "
    "missing check",
    "elsewhere": "only tests that do not own the check failed",
    "survived": "owners are named and every test passed",
    "no test": "no test owns the check and none failed",
    "timed out": "the tests ran three times longer than unmutated and were stopped",
    "no build": "the code without the check does not compile",
    "no verdict": "cargo failed and no test did, or the suite fails unmutated",
    "not run": "no report holds the check",
}
NATIVE_KILLS = ("caught", "own assertion")
NOT_RUN = "not run"
LIST_TEST = "the_committed_list_holds_every_rule_of_the_airs"


@dataclass(frozen=True)
class Machine:
    """A set of AIRs, the cargo target of its campaign and the module of its tests."""

    name: str
    target: tuple[str, ...]
    module: str = ""
    # What a false claim of this machine is, and what the search leaves out.
    scope: str = ""

    @property
    def test(self) -> list[str]:
        return ["cargo", "test", "--release", *self.target]

    @property
    def rules(self) -> Path:
        return FILES / f"{self.name}_rules.json"

    @property
    def results(self) -> Path:
        return FILES / f"{self.name}_results.json"

    @property
    def redundant(self) -> Path:
        return FILES / f"{self.name}_redundant.json"

    @property
    def needed(self) -> Path:
        return FILES / f"{self.name}_needed.json"

    @property
    def fixed(self) -> Path:
        return FILES / f"{self.name}_fixed.json"

    @property
    def measured(self) -> Path:
        return FILES / f"{self.name}_measured.json"

    @property
    def cut(self) -> Path:
        return FILES / f"{self.name}_cut.json"

    @property
    def unbound(self) -> Path:
        return UNTRACKED / f"{self.name}_unbound.json"

    @property
    def evidence(self) -> Path:
        return UNTRACKED / f"{self.name}_evidence.json"


MACHINES = {
    "vm": Machine(
        "vm",
        ("-p", "prover", "--test", "rule_campaign"),
        scope="The witnesses are segments of the guest suite: of one cycle, of two "
        "cycles, and whole runs. Another claim is a set of public values of the "
        "segment that passes `check_public_data`. Runs are deterministic, so a claim "
        "about the honest program, input and initial state is true exactly when it "
        "is the claim of the honest run of as many cycles: the driver compares it "
        "with that run. A forgery accepted for the claim of the honest shorter run "
        "is no evidence and is not recorded.",
    ),
    "recursion": Machine(
        "recursion",
        ("-p", "recursion", "--lib"),
        "rule_campaign::",
        scope="The witnesses are an empty leaf and a segment leaf. Another claim "
        "is a statement word that the components accept: the checks that "
        "`recursive_proof` makes on the statement outside the components are not "
        "applied to it, `tools/mutate_native.py` removes those. The driver does not "
        "decide whether such a claim is false.",
    ),
}

# What a report says of a rule, best first: a rule keeps the best one that any
# witness gave it.
FOUND = ("caught", "joint", "honest only", "survived")
FALSE_CLAIM = "caught, false claim"
OTHER_CLAIM = "caught, other claim"
BY_PARTS = "caught by parts"
LOCAL = "caught locally"
VOID = "void"
# The outcomes of a rule, best first.
OUTCOMES = {
    "caught": "a forged witness is rejected with every rule and accepted without "
    "this one, under the public values of the honest run. The claim proven is "
    "still the true one: this shows that the other rules do not imply this one, "
    "not that a false claim gets through",
    FALSE_CLAIM: "the same, and the accepted forgery proves public values that no "
    "honest run has: the program, the input and the initial state are the honest "
    "ones, and the honest run of as many cycles claims something else",
    OTHER_CLAIM: "the same, and the accepted forgery proves other public values "
    "than the honest run, which the driver could not compare with an honest run: "
    "another program, input or initial state, or a length it has no honest run "
    "of. Not shown to be a false claim",
    BY_PARTS: "a lookup entry that the honest run needs: without it the honest "
    "witness is rejected. Its multiplicity and each value of its tuple are rules of "
    "their own, and each of them is caught",
    LOCAL: "one row decides it, and the rows that read what it gives are not "
    "followed. With this rule alone removed, the row keeps every other constraint, "
    "takes the tuples the honest row takes, and gives another tuple; with the rule "
    "the same row is refused. This shows the rule is what binds what the row gives "
    "to what it takes, not that a false public value is reachable. No forgery of "
    "the whole witness was found",
    "joint": "a forgery is rejected with every rule, accepted without this rule and "
    "the ones named with it, and rejected when any one of them alone is removed. No "
    "forgery was found that this rule alone rejects. The forgery is one the search "
    "built, or the one of a test named in `tools/mutation/<machine>_fixed.json`",
    "honest only": "a lookup entry that the honest run needs, with a part that is "
    "not caught: without it no honest proof balances, so its removal is noticed by "
    "the test named for its component, if one is named below. A test outside the "
    "`ci` profile notices only when the heavy tests are run",
    VOID: "a constraint that is the zero polynomial: on random cells, fixed and "
    "committed, it evaluates to zero, in every proof kind of the machine. Removing "
    "it changes nothing, so no forgery can tell it from its absence",
    "undecided": "the search of the component was stopped by its time limit before "
    "a forgery decided the rule",
    "survived": "the search ended, and every forgery it built is rejected without "
    "the rule too. No forgery was found: this shows neither that the rule is "
    "redundant nor that there is a hole",
    "not run": "no witness of the campaign has a row of the component that is not "
    "padding",
}
# Outcomes that are verdicts on the whole witness: the rule is noticed.
SETTLED = {"caught", FALSE_CLAIM, OTHER_CLAIM, BY_PARTS}
# Verdicts, the one of a single row included.
NOTICED = SETTLED | {LOCAL}
# A rule that needs nothing more: its removal is noticed, or it removes nothing.
CLOSED = NOTICED | {VOID}
# Manifest tables that may name the crate holding the switch.
DEV_TABLES = {"dev-dependencies"}


def zero_fingerprint() -> str:
    """The fingerprint the probe gives a constraint that evaluates to zero: FNV-1a
    over the four zero limbs of the value."""
    value = 14_695_981_039_346_656_037
    for _ in range(16):
        value = value * 1_099_511_628_211 % (1 << 64)
    return f"{value:016x}"


def void(rule: str, fingerprint: str) -> bool:
    """Whether a rule is a constraint that is the zero polynomial in every kind."""
    constraint = rule.count(".") == 1 and rule.split(".")[1].startswith("c")
    return constraint and set(fingerprint.split("/")) == {zero_fingerprint()}


def component(rule: str) -> str:
    return rule.split(".", 1)[0]


def read_rules(machine: Machine) -> dict[str, str]:
    """Fingerprint of each committed rule, in the order of the AIRs."""
    rules = json.loads(machine.rules.read_text())
    return {rule["id"]: rule["fingerprint"] for rule in rules}


def cargo(
    machine: Machine, *arguments: str, environment: dict[str, str] | None = None
) -> int:
    command = [*machine.test, *arguments]
    LOGGER.info("%s", " ".join(command))
    return subprocess.run(
        command,
        check=False,
        cwd=REPOSITORY,
        env=os.environ | (environment or {}),
    ).returncode


def write_rules(machine: Machine) -> int:
    """Rewrite the committed list from the AIRs."""
    test = machine.module + LIST_TEST
    code = cargo(machine, "--", test, "--exact", environment={"RULE_LIST_WRITE": "1"})
    if code == 0:
        count = len(read_rules(machine))
        LOGGER.info("%d rules in %s", count, machine.rules.relative_to(REPOSITORY))
    return code


def shards(text: str) -> tuple[list[int], int]:
    """`i/n` or `i-j/n`: the shard indices to run and the shard count."""
    match = re.fullmatch(r"(\d+)(?:-(\d+))?/(\d+)", text)
    if not match:
        raise argparse.ArgumentTypeError(f"{text!r} is not i/n or i-j/n")
    first, last, count = (int(group or match[1]) for group in match.groups())
    if not first <= last < count:
        raise argparse.ArgumentTypeError(f"{text!r} names no shard of {count}")
    return list(range(first, last + 1)), count


def campaign(args: argparse.Namespace) -> int:
    """Run the shards as one process each and wait for them."""
    machine = MACHINES[args.machine]
    if cargo(machine, "--no-run") != 0:
        return 1
    indices, count = args.shard
    rules = read_rules(machine)
    selected = {component(rule) for rule in rules if re.search(args.only, rule)}
    environment = {
        "RULE_ONLY": ",".join(sorted(selected)) if args.only else "",
        "RULE_GUESTS": args.guests,
        "RULE_LIMIT": str(args.limit),
        "RULE_BUDGET": str(args.budget),
    }
    start = time.monotonic()
    running = []
    for index in indices:
        report = args.report.with_name(f"{args.report.name}-{index}of{count}.json")
        shard = {"RULE_SHARD": f"{index}/{count}", "RULE_REPORT": str(report.resolve())}
        test = machine.module + "campaign"
        command = [*machine.test, "--", test, "--exact", "--ignored", "--nocapture"]
        log = report.with_suffix(".log").open("w")
        process = subprocess.Popen(
            command,
            cwd=REPOSITORY,
            env=os.environ | environment | shard,
            stdout=log,
            stderr=subprocess.STDOUT,
        )
        running.append((index, report, process))
        LOGGER.info("shard %d/%d writes %s", index, count, report)
    failed = 0
    for index, report, process in running:
        code = process.wait()
        failed += code != 0
        minutes = (time.monotonic() - start) / 60
        LOGGER.info("shard %d/%d: exit %d after %.1f min", index, count, code, minutes)
        if code != 0:
            LOGGER.error("see %s", report.with_suffix(".log"))
    return int(failed > 0)


def claim(record: dict) -> int:
    """What the forgery of a record proves: 0 the public values of the honest run, 1
    values shown to be false, 2 other values nobody compared."""
    evidence = record.get("evidence") or {}
    if not evidence.get("restated"):
        return 0
    return 1 if evidence.get("claim") == "false" else 2


# A false claim that gets through says most, then a forgery under the honest
# public values, then other values nobody compared.
STRENGTH = (1, 0, 2)


def better(left: dict, right: dict) -> dict:
    """The record with the better outcome; of two joint ones, the fewer rules; of
    two caught ones, the forgery whose public values are shown to be false, then
    the one that keeps the public values."""
    ranks = FOUND.index(left["status"]), FOUND.index(right["status"])
    if ranks[0] != ranks[1]:
        return left if ranks[0] < ranks[1] else right
    claims = STRENGTH.index(claim(left)), STRENGTH.index(claim(right))
    if claims[0] != claims[1]:
        return left if claims[0] < claims[1] else right
    return left if len(left["with"]) <= len(right["with"]) else right


def outcome(record: dict | None, attacked: bool, cut: bool) -> str:
    """The outcome of a rule from what the reports found, apart from its parts."""
    if record is None:
        return "undecided" if cut else "survived" if attacked else "not run"
    status = record["status"]
    if status == "caught":
        return ("caught", FALSE_CLAIM, OTHER_CLAIM)[claim(record)]
    # A search that was cut tried only some forgeries: it shows no absence.
    return "undecided" if cut and status in ("joint", "survived") else status


SHARD = re.compile(r"(.+)-(\d+)of(\d+)\.json")


def runs_of(machine: Machine, longer: Sequence[Path]) -> list[list[Path]]:
    """The longer reports by run, in the order given: the VM shards of one name
    and count are one run, any other report is a run of its own."""
    runs: dict[object, list[Path]] = {}
    for path in longer:
        name = SHARD.fullmatch(path.name)
        shards = machine.name == "vm" and name
        runs.setdefault((name[1], name[3]) if shards else path, []).append(path)
    return list(runs.values())


def searched(machine: Machine, report: dict, name: str) -> set[str]:
    """The witnesses on which a report ended its search of a component."""
    if machine.name == "vm":
        return set(report["done"])
    pieces = (piece.rsplit("/", 1) for piece in report["done"])
    return {unit for unit, component in pieces if component == name}


def partial(machine: Machine, longer: Sequence[Path], guests: str) -> str:
    """Why the reports are not every ended shard of one run; empty when they are."""
    if machine.name != "vm":
        # Its report lists each component with the units it was searched on.
        return "" if len(longer) == 1 else "a recursion report is a run of its own"
    if not guests:
        return "without --guests the guests of a shard are not known"
    names = [SHARD.fullmatch(path.name) for path in longer]
    if not all(names):
        return "a report does not name its shard as -IofN.json"
    if len({(name[1], name[3]) for name in names}) != 1:
        return "the reports are of several runs"
    count = int(names[0][3])
    held = {int(name[2]): path for name, path in zip(names, longer, strict=True)}
    for index in range(count):
        if index not in held:
            return f"shard {index} of {count} is missing"
        done = json.loads(held[index].read_text())["done"]
        left = [guest for guest in guests.split(",")[index::count] if guest not in done]
        if left:
            return f"shard {index} of {count} lacks {', '.join(left)}"
    return ""


def merge(
    machine: Machine,
    reports: list[Path],
    longer: Sequence[Path] = (),
    guests: str = "",
) -> int:
    """Write the outcome of every listed rule and the table of the outcomes."""
    rules = read_rules(machine)
    found: dict[str, dict] = {}
    local: dict[str, dict] = {}
    chosen: dict[str, dict | None] = {}
    reads: dict[str, set[str]] = {}
    attacked: set[str] = set()
    cut: set[str] = set()
    # Witnesses of the reports that cut a component: its search on them was
    # stopped, and only a longer search of the same witnesses ends it.
    owed: dict[str, set[str]] = {}
    complete: list[list[Path]] = []
    lifting: set[Path] = set()
    for run in runs_of(machine, longer):
        reason = partial(machine, run, guests)
        if reason:
            LOGGER.warning(
                "the longer reports %s lift no time limit: %s",
                ", ".join(path.name for path in run),
                reason,
            )
        else:
            complete.append(run)
            lifting |= set(run)
    for path in [*reports, *longer]:
        report = json.loads(path.read_text())
        attacked |= set(report["attacked"])
        if path not in lifting:
            cut |= set(report["cut"])
            for name in report["cut"]:
                owed.setdefault(name, set()).update(searched(machine, report, name))
        for rule, record in report["ledger"]["rules"].items():
            found[rule] = better(found[rule], record) if rule in found else record
        for rule, evidence in report["ledger"].get("local", {}).items():
            local.setdefault(rule, evidence)
        picked = report["ledger"].get("chosen", {})
        # A report written before the forged cell was kept lists names alone.
        picked = picked if isinstance(picked, dict) else dict.fromkeys(picked)
        for column, choice in picked.items():
            chosen[column] = chosen.get(column) or choice
        for rule, columns in report["ledger"].get("reads", {}).items():
            reads.setdefault(rule, set()).update(columns)
    # A longer search of a component replaces the time limit of the shorter
    # ones on the witnesses it repeats: all of them, or the limit stands. Of
    # two longer runs the later decides.
    for run in complete:
        shards = [json.loads(path.read_text()) for path in run]
        for name in sorted({name for shard in shards for name in shard["attacked"]}):
            ended = {
                unit for shard in shards for unit in searched(machine, shard, name)
            }
            left = sorted(owed.get(name, set()) - ended)
            stopped = any(name in shard["cut"] for shard in shards)
            if stopped:
                cut.add(name)
                owed.setdefault(name, set()).update(ended)
            if left:
                LOGGER.warning(
                    "the longer search of %s leaves out %s: its time limit stands",
                    name,
                    ", ".join(left),
                )
            elif not stopped:
                cut.discard(name)
    unknown = sorted(set(found) - set(rules))
    for rule in unknown:
        LOGGER.error("a report names %s, which the rule list does not hold", rule)
    results = {}
    for rule, fingerprint in rules.items():
        name = component(rule)
        record = found.get(rule)
        status = outcome(record, name in attacked, name in cut)
        record = record or {"evidence": None, "with": []}
        results[rule] = {"fingerprint": fingerprint, **record, "status": status}
        if rule in reads:
            results[rule]["reads"] = sorted(reads[rule])
    for rule, record in results.items():
        parts = [results[part] for part in results if part.startswith(f"{rule}.")]
        covered = parts and all(part["status"] in SETTLED for part in parts)
        if record["status"] == "honest only" and covered:
            record["status"] = BY_PARTS
    # A verdict on the whole witness says more than the one of a row.
    for rule, record in results.items():
        if record["status"] not in SETTLED and rule in local:
            record["whole_witness"] = named(record)
            record["status"] = LOCAL
            record["local"] = local[rule]
    # Whatever a search made of it, the zero polynomial removes nothing.
    for rule, record in results.items():
        if void(rule, record["fingerprint"]):
            record["status"] = VOID
    for rule, entry in load(machine.fixed).items():
        if rule in results and results[rule]["status"] not in SETTLED:
            results[rule] |= {"status": "joint", "with": entry["with"]}
            results[rule]["fixed"] = entry["test"]
    # The forged cells are large: the committed results keep where each
    # forgery is and what it claims, the cells stay outside the tracked tree.
    machine.unbound.parent.mkdir(parents=True, exist_ok=True)
    machine.evidence.write_text(json.dumps(results))
    kept = {rule: summary(record) for rule, record in results.items()}
    stored = {"cut": sorted(cut), "rules": kept}
    machine.results.write_text(json.dumps(stored, indent=1) + "\n")
    # A column that no rule of its row binds is a lead to follow, not a result.
    machine.unbound.write_text(json.dumps(dict(sorted(chosen.items())), indent=1))
    LOGGER.info(
        "%d columns no rule of their row binds: %s", len(chosen), machine.unbound
    )
    TABLE.write_text(table())
    tally = collections.Counter(record["status"] for record in results.values())
    LOGGER.info("%d rules: %s", len(results), dict(tally))
    return int(bool(unknown))


def summary(record: dict) -> dict:
    """A record without the cells of its forgery."""
    kept = dict(record)
    for part in ("evidence", "local"):
        if isinstance(kept.get(part), dict):
            kept[part] = {
                name: value
                for name, value in kept[part].items()
                if not isinstance(value, list | dict)
            }
    return kept


def table() -> str:
    """The outcomes of every machine that has results."""
    lines = [
        "# One rule removed at a time",
        "",
        "Written by `uv run tools/mutate.py --merge`: do not edit. A rule is a",
        "constraint, a lookup entry, or the multiplicity or one value of an entry. The",
        "outcome of every rule is in `tools/mutation/<machine>_results.json`, with the",
        "witness its forgery was built on; the merge writes the forged cells under",
        "`target/mutation/`.",
        "",
        "The probe is a search on traces, not on proofs: it evaluates the constraints",
        "and sums the lookup tuples of a witness with chosen rules left out. Its",
        "refusals are calibrated on whole runs with every rule in place: on the runs",
        "of `calibration::` in `crates/prover/tests/rule_campaign.rs`, the honest one",
        "and forged ones, its verdict is the verdict of the stock prover and verifier.",
        "Its acceptances are calibrated by the `air.*` rules of",
        "`tools/mutate_native.py`, which remove an AIR rule in the source and run a",
        f"real proof: {calibrated(load(NATIVE))}.",
        "",
        "## Outcomes",
        "",
        "| outcome | meaning |",
        "| --- | --- |",
        *(f"| {name} | {meaning}. |" for name, meaning in OUTCOMES.items()),
        "",
        f"The first {len(SETTLED)} are verdicts on the whole witness: the removal of",
        f"the rule is noticed. `{LOCAL}` is the verdict of one row, counted apart,",
        f"and a `{VOID}` rule removes nothing. A",
        "rule with another outcome needs a new forgery, an entry in",
        "`tools/mutation/<machine>_redundant.json` naming the rules that imply it or",
        "the reason it cannot bind, or,",
        "for a lookup entry honest runs need, a test of its component named in",
        "`tools/mutation/<machine>_needed.json`.",
    ]
    for machine in MACHINES.values():
        if machine.results.is_file():
            stored = json.loads(machine.results.read_text())
            lines += section(machine, stored["rules"], set(stored["cut"]))
            lines += reasons(machine, stored["rules"])
    lines += native_section(load(NATIVE))
    return "\n".join(lines) + "\n"


def calibrated(native: dict[str, dict]) -> str:
    """How many of the AIR rules removed in the source have run."""
    removed = [record for rule, record in native.items() if rule.startswith("air.")]
    ran = sum(record["outcome"] != NOT_RUN for record in removed)
    caught = sum(record["outcome"] == "caught" for record in removed)
    return f"{ran} of {len(removed)} ran, {caught} caught" if removed else "none ran"


def family(rule: str) -> str:
    """The verifier a native check belongs to; the AIR rules removed the same way
    calibrate the probe and are counted together."""
    kind, name = rule.split(".")[:2]
    return name if kind == "native" else f"{kind} (calibration)"


def native_rules() -> dict[str, str]:
    """Every check the native tool removes, with the pattern of its owning tests."""
    listed = subprocess.run(
        [sys.executable, str(NATIVE_TOOL), "--list"],
        capture_output=True,
        text=True,
        check=True,
    )
    rules = {}
    for line in listed.stdout.splitlines():
        rule, _, owner = line.split(maxsplit=2)
        rules[rule] = "" if owner.startswith("- ") else owner
    return rules


def merge_native(reports: list[Path]) -> int:
    """Keep the outcome and the owner of every native check, without the output of
    its tests, and write the table again. A kill in one report stands."""
    rules = native_rules()
    kept = {rule: {"outcome": NOT_RUN, "test": test} for rule, test in rules.items()}
    for path in reports:
        for entry in json.loads(path.read_text()):
            record = kept.get(entry["rule"])
            if record is not None and record["outcome"] not in NATIVE_KILLS:
                record["outcome"] = entry["outcome"]
                # The sources an outcome was measured on, when the report says.
                commit = entry.get("commit")
                where = f"sources of the commit `{commit}`" if commit else ""
                where = entry.get("measured") or where
                record |= {"measured": where} if where else {}
    NATIVE.write_text(json.dumps(kept, indent=1) + "\n")
    TABLE.write_text(table())
    tally = collections.Counter(record["outcome"] for record in kept.values())
    LOGGER.info("%d native checks: %s", len(kept), dict(tally))
    return 0


def native_section(results: dict[str, dict]) -> list[str]:
    """The outcomes of the native checks by verifier, then each one that is no kill."""
    if not results:
        return []
    notes = load(NATIVE_NOTES)
    seen = [
        name
        for name in NATIVE_OUTCOMES
        if any(r["outcome"] == name for r in results.values())
    ]
    by_family: dict[str, collections.Counter] = {}
    for rule, record in results.items():
        by_family.setdefault(family(rule), collections.Counter())[
            record["outcome"]
        ] += 1
    lines = [
        "",
        "## Checks of the native verifiers",
        "",
        "A native check is a line of Rust a verifier runs outside any AIR.",
        "`tools/mutate_native.py` removes one at a time in a copy of the repository",
        "and runs the tests that own it.",
        *runs(load(NATIVE_MEASURED)),
        "",
        "| outcome | meaning |",
        "| --- | --- |",
        *(f"| {name} | {NATIVE_OUTCOMES[name]}. |" for name in seen),
        "",
        "| verifier | checks | " + " | ".join(seen) + " |",
        "| --- | ---: | " + " | ".join("---:" for _ in seen) + " |",
    ]
    total: collections.Counter = collections.Counter()
    for name, tally in by_family.items():
        total += tally
        counts = " | ".join(str(tally[outcome]) for outcome in seen)
        lines.append(f"| {name} | {sum(tally.values())} | {counts} |")
    counts = " | ".join(str(total[outcome]) for outcome in seen)
    lines.append(f"| all | {sum(total.values())} | {counts} |")
    lines += revisions(results)
    lines += ["", "### Native checks that no test catches on an assertion", ""]
    lines += [
        f"- `{rule}`: {record['outcome']}; {owned(record)}"
        + (f"; {notes[rule]}" if rule in notes else "")
        for rule, record in results.items()
        if record["outcome"] not in NATIVE_KILLS or not record["test"]
    ] or ["None."]
    noted = [
        f"- `{rule}`: {results[rule]['outcome']}; {note}"
        for rule, note in notes.items()
        if rule in results and results[rule]["outcome"] in NATIVE_KILLS
    ]
    return (
        lines
        + ["", "### Notes on native checks that a test notices", ""] * bool(noted)
        + noted
    )


def revisions(results: dict[str, dict]) -> list[str]:
    """The sources each outcome was measured on, with the verifiers it covers."""
    measured: dict[str, list[str]] = {}
    for rule, record in results.items():
        if record.get("measured"):
            measured.setdefault(record["measured"], []).append(family(rule))
    return [""] * bool(measured) + [
        f"- {where}: {len(names)} check{'s' * (len(names) > 1)}"
        f" ({', '.join(dict.fromkeys(names))})"
        for where, names in measured.items()
    ]


def owned(record: dict) -> str:
    """The tests that own a native check, as the pattern over their names."""
    test = record["test"].removesuffix("$")
    return f"owned by `{test}`" if test else "no test of its own"


def section(machine: Machine, results: dict[str, dict], cut: set[str]) -> list[str]:
    """The outcomes of a machine by kind of rule, then by component."""
    by_component: dict[str, collections.Counter] = {}
    for rule, record in results.items():
        by_component.setdefault(component(rule), collections.Counter())[
            record["status"]
        ] += 1
    lines = [
        "",
        f"## Rules of the {machine.name} components",
        "",
        machine.scope,
        *measurements(machine),
        *by_kind(results),
        "",
        "| component | rules | " + " | ".join(OUTCOMES) + " |",
        "| --- | ---: | " + " | ".join("---:" for _ in OUTCOMES) + " |",
    ]
    total: collections.Counter = collections.Counter()
    for name, tally in by_component.items():
        total += tally
        counts = " | ".join(str(tally[outcome]) for outcome in OUTCOMES)
        mark = " (search cut)" if name in cut else ""
        lines.append(f"| {name}{mark} | {sum(tally.values())} | {counts} |")
    counts = " | ".join(str(total[outcome]) for outcome in OUTCOMES)
    lines.append(f"| all | {sum(total.values())} | {counts} |")
    return lines + stopped(machine, results, cut)


KINDS = ("constraints", "lookup entries", "counts of an entry", "values of an entry")


def kind(rule: str) -> str:
    """What a rule is, from its name."""
    parts = rule.split(".")
    if parts[1].startswith("c"):
        return KINDS[0]
    return KINDS[1] if len(parts) == 3 else KINDS[2] if parts[3] == "m" else KINDS[3]


def by_kind(results: dict[str, dict]) -> list[str]:
    """The outcomes of a machine by kind of rule, the constraints first."""
    tallies = {name: collections.Counter() for name in KINDS}
    for rule, record in results.items():
        tallies[kind(rule)][record["status"]] += 1
    lines = [
        "",
        "| kind of rule | rules | " + " | ".join(OUTCOMES) + " |",
        "| --- | ---: | " + " | ".join("---:" for _ in OUTCOMES) + " |",
    ]
    for name, tally in tallies.items():
        counts = " | ".join(str(tally[outcome]) for outcome in OUTCOMES)
        lines.append(f"| {name} | {sum(tally.values())} | {counts} |")
    return lines


def stopped(machine: Machine, results: dict[str, dict], cut: set[str]) -> list[str]:
    """What is not known of each component whose search was stopped."""
    others = load(machine.cut)
    lines = []
    for name in sorted(cut):
        open_ = [
            rule
            for rule, record in results.items()
            if component(rule) == name and record["status"] == "undecided"
        ]
        constraints = sum(kind(rule) == KINDS[0] for rule in open_)
        other = others.get(name, "Other tests of the component are not listed here")
        lines.append(
            f"- `{name}`: the search was stopped by its time limit, so nothing is"
            f" known from it about its {len(open_)} undecided rules, {constraints}"
            f" of them constraints. {other}."
        )
    return [""] * bool(lines) + lines


def measurements(machine: Machine) -> list[str]:
    """The runs behind the results of a machine: where, at which commit, how."""
    return runs(load(machine.measured))


def runs(measured: dict) -> list[str]:
    if not measured:
        return []
    return [
        "",
        f"Measured on {measured['hardware']}:",
        "",
        *(
            f"- sources of the commit `{run['commit']}`, `{run['command']}`:"
            f" {run['result']}"
            for run in measured["runs"]
        ),
        # What the runs show together, as the measurement file words it.
        *(line for remark in measured.get("remarks", []) for line in ("", remark)),
    ]


def named(record: dict) -> str:
    """The outcome of a record with the rules it was found with, and the test that
    holds the forgery when a search did not build it."""
    others = f" with {', '.join(record['with'])}" if record["with"] else ""
    test = f", by the forgery of `{record['fixed']}`" if record.get("fixed") else ""
    return record["status"] + others + test


def read_by(results: dict[str, dict], rule: str) -> str:
    """The cells that move a rule on an attacked row, or its entry for a part of one."""
    entry = rule.rsplit(".", 1)[0]
    columns = results[rule].get("reads") or results.get(entry, {}).get("reads")
    if columns:
        return f"; moved by {', '.join(columns)}"
    # Silence says nothing where the search kept no record for the component.
    recorded = any(
        "reads" in record
        for other, record in results.items()
        if component(other) == component(rule)
    )
    return "; moved by no cell" if recorded else ""


def outside_ci(test: str) -> bool:
    """Whether the `ci` profile of nextest leaves the test out."""
    profile = tomllib.loads(NEXTEST.read_text())["profile"]["ci"]
    excluded = re.findall(r"test\(([^)]+)\)", profile.get("default-filter", ""))
    return any(pattern in test for pattern in excluded)


def needs(test: str) -> str:
    """How the table names the test that needs the entries of a component."""
    where = ", which is outside the `ci` profile," if outside_ci(test) else ""
    return f"`{test}`{where}"


def written(entry: dict) -> str:
    """The written reason of a rule: the rules that imply it, then why."""
    implied = entry.get("implied_by", [])
    parts = [f"implied by {', '.join(implied)}"] if implied else []
    return "; ".join(parts + ([entry["reason"]] if entry.get("reason") else []))


def explained(machine: Machine, rule: str, record: dict) -> bool:
    """Whether a rule without a verdict has a written reason."""
    needed = record["status"] == "honest only" and component(rule) in load(
        machine.needed
    )
    return needed or rule in load(machine.redundant)


def reasons(machine: Machine, results: dict[str, dict]) -> list[str]:
    """The rules no forgery settles: the void ones, those a written reason or a
    named test covers, then the ones that are not covered."""
    redundant = load(machine.redundant)
    needed = load(machine.needed)
    pending = [rule for rule in results if results[rule]["status"] not in CLOSED]
    implied = [rule for rule in pending if rule in redundant]
    lines = [
        "",
        f"### Constraints of the {machine.name} that are the zero polynomial",
        "",
    ]
    lines += [
        f"- `{rule}`: {written(redundant.get(rule, {})) or 'no reason written'}"
        for rule in results
        if results[rule]["status"] == VOID
    ] or ["None."]
    lines += ["", f"### Rules of the {machine.name} with a written reason", ""]
    lines += [
        f"- `{rule}`: {named(results[rule])}; {written(redundant[rule])}"
        for rule in implied
    ] or ["None."]
    lines += ["", f"### Lookup entries of the {machine.name} that honest runs need", ""]
    lines += [
        f"- `{name}`: {count} entries; without one of them {needs(needed[name])} fails"
        for name, count in collections.Counter(
            component(rule)
            for rule in pending
            if results[rule]["status"] == "honest only" and component(rule) in needed
        ).items()
    ] or ["None."]
    lines += [
        "",
        f"### Rules of the {machine.name} that are not covered",
        "",
        "No forgery of the campaign is refused by one of these rules alone, and none",
        "has a written reason. Each is listed with what the search found: `joint`",
        "with the rules named, `survived`, `undecided` when the search of its",
        "component was cut, `not run`, or `honest only` for an entry whose component",
        "names no test.",
        "",
        "`moved by` names the cells of the attacked rows that change the value of",
        "the rule when one of them alone is changed. A rule that no cell moves was",
        "not exercised: on those rows a factor of it is zero, or it reads fixed",
        "columns only.",
        "",
    ]
    lines += [
        f"- `{rule}`: {named(results[rule])}{read_by(results, rule)}"
        for rule in pending
        if not explained(machine, rule, results[rule])
    ] or ["None."]
    return lines + again(machine, results)


def again(machine: Machine, results: dict[str, dict]) -> list[str]:
    """What to search again first: the rules the time limit left undecided."""
    undecided = sum(record["status"] == "undecided" for record in results.values())
    if not undecided:
        return []
    budget = load(machine.measured).get("budget")
    spent = f" than the {budget} s of this run" if budget else ""
    first = f"The {undecided} undecided rules are the ones to search again first"
    return ["", f"{first}, with a larger `--budget`{spent}."]


def release_tables() -> list[str]:
    """Manifest tables that would link the switch into a release artefact."""
    offenders = []
    for path in sorted(REPOSITORY.rglob("Cargo.toml")):
        relative = path.relative_to(REPOSITORY)
        if {"target", "external"} & set(relative.parts):
            continue
        manifest = tomllib.loads(path.read_text())
        tables = dict(manifest)
        tables |= {
            f"target.{name}": value
            for name, value in manifest.get("target", {}).items()
        }
        offenders += [
            f"{relative}: [{name}]"
            for name, value in tables.items()
            if name.endswith("dependencies")
            and name.split(".")[-1] not in DEV_TABLES
            and "rule-probe" in value
        ]
    return offenders


def load(path: Path) -> dict:
    return json.loads(path.read_text()) if path.is_file() else {}


def unsettled(machine: Machine) -> list[str]:
    """The rules of a machine without a current verdict that needs nothing more."""
    rules = read_rules(machine)
    results = load(machine.results).get("rules", {})
    problems = []
    for rule, fingerprint in rules.items():
        record = results.get(rule)
        if record is None:
            problems.append(f"{rule}: no verdict")
        elif record["fingerprint"] != fingerprint:
            problems.append(f"{rule}: changed since its verdict")
        elif record["status"] not in CLOSED and not explained(machine, rule, record):
            problems.append(f"{rule}: {record['status']}")
        elif record["status"] == VOID and not explained(machine, rule, record):
            problems.append(f"{rule}: void without a written reason")
    extra = sorted(set(results) - set(rules))
    LOGGER.info("%s: %d rules, %d open", machine.name, len(rules), len(problems))
    return problems + [f"{rule}: a verdict for no rule" for rule in extra]


def check() -> int:
    """Whether every rule has a verdict that holds and no release links the switch."""
    problems = release_tables()
    for machine in MACHINES.values():
        problems += [f"{machine.name} {problem}" for problem in unsettled(machine)]
    for problem in problems:
        LOGGER.error("%s", problem)
    return int(bool(problems))


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    parser.add_argument("--machine", choices=sorted(MACHINES), default="vm")
    parser.add_argument("--only", default="", help="regex over the rules")
    parser.add_argument("--check", action="store_true", help="verdicts cover the rules")
    parser.add_argument("--list", action="store_true", help="name the rules")
    parser.add_argument("--rules", action="store_true", help="rewrite the rule list")
    parser.add_argument("--merge", nargs="+", type=Path, metavar="REPORT")
    parser.add_argument(
        "--longer",
        nargs="+",
        type=Path,
        default=[],
        metavar="REPORT",
        help="with --merge: the reports of longer searches, oldest run first",
    )
    parser.add_argument(
        "--native",
        nargs="*",
        type=Path,
        metavar="REPORT",
        help="keep the outcomes of tools/mutate_native.py reports for the table",
    )
    parser.add_argument("--shard", type=shards, default=([0], 1), metavar="I[-J]/N")
    parser.add_argument("--report", type=Path, help="prefix of the shard reports")
    parser.add_argument("--guests", default="", help="witnesses instead of the default")
    parser.add_argument("--limit", type=int, default=1, help="witnesses per opcode")
    parser.add_argument("--budget", type=int, default=600, help="seconds per search")
    return parser.parse_args()


def main() -> int:
    logging.basicConfig(level=logging.INFO, format="%(message)s", stream=sys.stdout)
    args = parse_args()
    machine = MACHINES[args.machine]
    if args.rules:
        return write_rules(machine)
    if args.list:
        for rule in read_rules(machine):
            if re.search(args.only, rule):
                LOGGER.info("%s", rule)
        return 0
    if args.check:
        return check()
    if args.merge:
        return merge(machine, args.merge, args.longer, args.guests)
    if args.native is not None:
        return merge_native(args.native)
    if not args.report:
        LOGGER.error("--report names where the shards write")
        return 1
    return campaign(args)


if __name__ == "__main__":
    sys.exit(main())

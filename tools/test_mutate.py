#!/usr/bin/env -S uv run
# /// script
# requires-python = ">=3.11"
# dependencies = ["pytest"]
# ///
"""Tests of the parts of `tools/mutate.py` that need no build.

Run with `uv run tools/test_mutate.py`.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import sys
from pathlib import Path

import pytest

SOURCE = Path(__file__).with_name("mutate.py")
SPEC = importlib.util.spec_from_file_location("mutate", SOURCE)
assert SPEC is not None and SPEC.loader is not None
mutate = importlib.util.module_from_spec(SPEC)
# Dataclasses look their module up while the class is being built.
sys.modules["mutate"] = mutate
SPEC.loader.exec_module(mutate)

RULES = {
    "add.c000": "a",
    "add.c001": "b",
    "add.l00.Program": "c",
    "add.l01.State.m": "d",
    "mul.c000": "e",
    "sub.c000": "f",
    "sub.c001": "g",
    "sub.c002": "h",
    "sub.l00.State": "i",
    "sub.l00.State.m": "j",
    "sub.l00.State.f00": "k",
    "sub.l01.Program": "l",
    "sub.l01.Program.m": "m",
}


def record(
    status: str, *others: str, restated: bool = False, claim: str = "false"
) -> dict:
    evidence = {"unit": "add#0/1", "cells": [], "free": None, "restated": restated}
    if restated:
        evidence["claim"] = claim
    return {"status": status, "evidence": evidence, "with": list(others)}


# The search of `add` is cut in the second report, the one of `sub` in none.
REPORTS = [
    {
        "done": ["add"],
        "attacked": ["add", "sub"],
        "cut": [],
        "ledger": {
            "rules": {
                "add.c000": record("joint", "add.c001"),
                "add.l00.Program": record("honest only"),
                "sub.c000": record("joint", "sub.c001"),
                "sub.c001": record("caught", restated=True),
                "sub.l00.State": record("honest only"),
                "sub.l00.State.m": record("caught"),
                "sub.l00.State.f00": record("caught", restated=True, claim="other"),
                "sub.l01.Program": record("honest only"),
            },
            "local": {
                "sub.c001": record("caught")["evidence"],
                "sub.c002": record("caught")["evidence"],
            },
            "chosen": {
                "sub.hint": {
                    "unit": "add#0/1",
                    "row": 3,
                    "from": 5,
                    "to": 6,
                    "driver": "sub.hint",
                },
                "sub.carry": {
                    "unit": "add#0/1",
                    "row": 3,
                    "from": 0,
                    "to": 1,
                    "driver": "sub.hint",
                },
            },
            "reads": {"sub.l01.Program": ["pc", "opcode"]},
        },
    },
    {
        "done": ["sub"],
        "attacked": ["add"],
        "cut": ["add"],
        "ledger": {
            "rules": {
                "add.c000": record("caught"),
                "add.c001": record("joint", "add.c000"),
            },
            "reads": {"sub.l01.Program": ["imm"]},
            "chosen": ["sub.old"],
        },
    },
]


@pytest.fixture
def vm(tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
    """The VM machine over the rule list in an empty directory."""
    monkeypatch.setattr(mutate, "FILES", tmp_path)
    monkeypatch.setattr(mutate, "TABLE", tmp_path / "table.md")
    monkeypatch.setattr(mutate, "UNTRACKED", tmp_path / "untracked")
    profile = "[profile.ci]\ndefault-filter = 'not (test(heavy::) | test(sub_leaf))'\n"
    (tmp_path / "nextest.toml").write_text(profile)
    monkeypatch.setattr(mutate, "NEXTEST", tmp_path / "nextest.toml")
    machine = mutate.MACHINES["vm"]
    listed = [{"id": rule, "fingerprint": print_} for rule, print_ in RULES.items()]
    machine.rules.write_text(json.dumps(listed))
    return machine


@pytest.fixture
def merged(vm, tmp_path: Path) -> dict:
    """The stored results of the two reports."""
    paths = []
    for index, report in enumerate(REPORTS):
        paths.append(tmp_path / f"night-{index}of2.json")
        paths[-1].write_text(json.dumps(report))
    mutate.merge(vm, paths)
    return json.loads(vm.results.read_text())


def longer(
    vm,
    tmp_path: Path,
    cut: list[str],
    shards: int = 1,
    guests: str = "sub",
    first: tuple[str, ...] = ("sub",),
    other: tuple[str, ...] = ("add",),
) -> dict:
    """The stored results of the two reports and of shard 0 of a longer search of
    `add`, which finished the guest `sub`. The first report that cut `add` did the
    guests `first`; the one that cut nothing did the guests `other`."""
    paths = []
    for index, report in enumerate(REPORTS):
        done = list(first if "add" in report["cut"] else other)
        paths.append(tmp_path / f"night-{index}of2.json")
        paths[-1].write_text(json.dumps(report | {"done": done}))
    found = {"sub.c000": record("caught")}
    again = {
        "done": ["sub"],
        "attacked": ["add"],
        "cut": cut,
        "ledger": {"rules": found},
    }
    path = tmp_path / f"long-0of{shards}.json"
    path.write_text(json.dumps(again))
    mutate.merge(vm, paths, [path], guests)
    return json.loads(vm.results.read_text())


def test_a_longer_search_that_ended_lifts_the_time_limit_of_the_first(vm, tmp_path):
    assert longer(vm, tmp_path, [])["rules"]["add.c001"]["status"] == "joint"


def test_a_longer_search_that_was_cut_leaves_the_rule_undecided(vm, tmp_path):
    assert longer(vm, tmp_path, ["add"])["rules"]["add.c001"]["status"] == "undecided"


def test_a_longer_search_keeps_the_forgeries_of_the_first(vm, tmp_path):
    assert longer(vm, tmp_path, [])["rules"]["add.c000"]["status"] == "caught"


def test_a_longer_search_that_ended_takes_its_component_off_the_cut_list(vm, tmp_path):
    assert longer(vm, tmp_path, [])["cut"] == []


def test_a_longer_search_with_a_shard_missing_lifts_no_time_limit(vm, tmp_path):
    results = longer(vm, tmp_path, [], shards=2)
    assert results["rules"]["add.c001"]["status"] == "undecided"


def test_a_longer_search_with_a_shard_missing_still_adds_its_forgeries(vm, tmp_path):
    results = longer(vm, tmp_path, [], shards=2)
    assert results["rules"]["sub.c000"]["status"] == "caught"


def test_a_longer_search_without_a_guest_of_the_cut_report_lifts_nothing(vm, tmp_path):
    results = longer(vm, tmp_path, [], first=("sub", "h"))
    assert results["rules"]["add.c001"]["status"] == "undecided"


def test_a_first_report_that_cut_nothing_asks_for_none_of_its_guests(vm, tmp_path):
    results = longer(vm, tmp_path, [], other=("add", "long_run"))
    assert results["rules"]["add.c001"]["status"] == "joint"


def test_a_longer_shard_that_left_a_guest_lifts_no_time_limit(vm, tmp_path):
    results = longer(vm, tmp_path, [], guests="sub,h")
    assert results["rules"]["add.c001"]["status"] == "undecided"


def test_a_longer_search_without_its_guests_lifts_no_time_limit(vm, tmp_path):
    results = longer(vm, tmp_path, [], guests="")
    assert results["rules"]["add.c001"]["status"] == "undecided"


def test_the_reason_names_the_shard_of_a_longer_search_that_is_missing(vm, tmp_path):
    longer(vm, tmp_path, [], shards=2)
    reason = mutate.partial(vm, [tmp_path / "long-0of2.json"], "sub")
    assert reason == "shard 1 of 2 is missing"


def test_the_reason_names_the_guests_a_longer_shard_left(vm, tmp_path):
    longer(vm, tmp_path, [])
    reason = mutate.partial(vm, [tmp_path / "long-0of1.json"], "sub,h")
    assert reason == "shard 0 of 1 lacks h"


def run_again(
    tmp_path: Path,
    name: str,
    cut: list[str],
    done: tuple[str, ...] = ("sub",),
    found: dict | None = None,
) -> Path:
    """Shard 0 of 1 of the longer run `name`, which searched `add` on `done`."""
    path = tmp_path / f"{name}-0of1.json"
    ledger = {"rules": found or {}}
    report = {"done": list(done), "attacked": ["add"], "cut": cut, "ledger": ledger}
    path.write_text(json.dumps(report))
    return path


def two_runs(vm, tmp_path: Path, long: Path, more: Path) -> dict:
    """The stored results of the two reports and of two longer runs, `long` first,
    with `sub` as the guest of a run."""
    paths = []
    for index, report in enumerate(REPORTS):
        paths.append(tmp_path / f"night-{index}of2.json")
        paths[-1].write_text(json.dumps(report))
    mutate.merge(vm, paths, [long, more], "sub")
    return json.loads(vm.results.read_text())


def test_of_two_longer_runs_the_later_one_lifts_the_time_limit(vm, tmp_path):
    long = run_again(tmp_path, "long", ["add"])
    results = two_runs(vm, tmp_path, long, run_again(tmp_path, "more", []))
    assert results["rules"]["add.c001"]["status"] == "joint"


def test_of_two_longer_runs_the_later_one_keeps_the_time_limit(vm, tmp_path):
    long = run_again(tmp_path, "long", [])
    results = two_runs(vm, tmp_path, long, run_again(tmp_path, "more", ["add"]))
    assert results["rules"]["add.c001"]["status"] == "undecided"


def test_a_longer_run_on_other_guests_lifts_no_time_limit(vm, tmp_path):
    long = run_again(tmp_path, "long", ["add"])
    more = run_again(tmp_path, "more", [], done=("mul",))
    results = two_runs(vm, tmp_path, long, more)
    assert results["rules"]["add.c001"]["status"] == "undecided"


def test_a_longer_run_on_other_guests_leaves_the_verdict_of_a_whole_one(vm, tmp_path):
    long = run_again(tmp_path, "long", [])
    more = run_again(tmp_path, "more", [], done=("mul",))
    results = two_runs(vm, tmp_path, long, more)
    assert results["rules"]["add.c001"]["status"] == "joint"


def test_a_longer_run_on_other_guests_adds_its_forgeries(vm, tmp_path):
    long = run_again(tmp_path, "long", [])
    found = {"sub.c000": record("caught")}
    more = run_again(tmp_path, "more", [], done=("mul",), found=found)
    results = two_runs(vm, tmp_path, long, more)
    assert results["rules"]["sub.c000"]["status"] == "caught"


@pytest.fixture
def recursion(vm):
    """The recursion machine over the rule list, in the same empty directory."""
    machine = mutate.MACHINES["recursion"]
    machine.rules.write_text(vm.rules.read_text())
    return machine


def units(recursion, tmp_path: Path, done: list[str], cut: list[str]) -> dict:
    """The stored results of a recursion report that cut `add` on two units and
    of a longer one that ended the pieces `done`."""
    found = {"add.c001": record("joint", "add.c000")}
    first = {
        "done": ["leaf/add", "pair/add", "leaf/sub"],
        "attacked": ["add", "sub"],
        "cut": ["add"],
        "ledger": {"rules": found},
    }
    again = {"done": done, "attacked": ["add"], "cut": cut, "ledger": {"rules": {}}}
    (tmp_path / "first.json").write_text(json.dumps(first))
    (tmp_path / "again.json").write_text(json.dumps(again))
    mutate.merge(recursion, [tmp_path / "first.json"], [tmp_path / "again.json"])
    return json.loads(recursion.results.read_text())


def test_a_longer_recursion_search_of_the_same_units_lifts_the_limit(
    recursion, tmp_path
):
    results = units(recursion, tmp_path, ["leaf/add", "pair/add"], [])
    assert results["rules"]["add.c001"]["status"] == "joint"


def test_a_longer_recursion_search_that_left_a_unit_lifts_nothing(recursion, tmp_path):
    results = units(recursion, tmp_path, ["leaf/add", "pair/sub"], [])
    assert results["rules"]["add.c001"]["status"] == "undecided"


def test_a_longer_recursion_search_that_was_cut_lifts_nothing(recursion, tmp_path):
    results = units(recursion, tmp_path, ["leaf/add", "pair/add"], ["add"])
    assert results["rules"]["add.c001"]["status"] == "undecided"


def test_a_cut_on_another_unit_outlasts_a_longer_search_that_left_it(
    recursion, tmp_path
):
    paths = []
    for name, done, cut in (
        ("first", "leaf/add", ["add"]),
        ("second", "pair/add", ["add"]),
        ("third", "leaf/add", []),
    ):
        found = {"add.c001": record("joint", "add.c000")}
        report = {"done": [done], "attacked": ["add"], "cut": cut}
        paths.append(tmp_path / f"{name}.json")
        paths[-1].write_text(json.dumps(report | {"ledger": {"rules": found}}))
    mutate.merge(recursion, paths[:1], paths[1:])
    results = json.loads(recursion.results.read_text())
    assert results["rules"]["add.c001"]["status"] == "undecided"


def test_without_a_longer_search_the_time_limit_stands(merged):
    assert merged["rules"]["add.c001"]["status"] == "undecided"


@pytest.mark.parametrize(
    ("text", "expected"),
    [("0-3/8", ([0, 1, 2, 3], 8)), ("2/4", ([2], 4)), ("0/1", ([0], 1))],
)
def test_a_shard_range_names_its_indices(text, expected):
    assert mutate.shards(text) == expected


@pytest.mark.parametrize("text", ["4/4", "3-1/4", "1", "a/b"])
def test_a_shard_outside_its_count_is_refused(text):
    with pytest.raises(argparse.ArgumentTypeError):
        mutate.shards(text)


def test_the_component_of_a_rule_is_its_first_name():
    assert mutate.component("load_store.l03.memory_access.f02") == "load_store"


def test_a_caught_rule_wins_over_a_joint_one():
    assert mutate.better(record("joint", "x"), record("caught"))["status"] == "caught"


def test_the_joint_verdict_with_fewer_rules_wins():
    fewer = mutate.better(record("joint", "x", "y"), record("joint", "x"))
    assert fewer["with"] == ["x"]


def test_the_forgery_of_a_false_claim_wins_over_the_honest_public_values():
    shown = mutate.better(record("caught", restated=True), record("caught"))
    assert shown["evidence"]["claim"] == "false"


def test_the_forgery_that_keeps_the_public_values_wins_over_another_claim():
    other = record("caught", restated=True, claim="other")
    kept = mutate.better(other, record("caught"))
    assert kept["evidence"]["restated"] is False


def test_the_forgery_whose_other_values_are_shown_false_wins():
    other = record("caught", restated=True, claim="other")
    shown = mutate.better(other, record("caught", restated=True, claim="false"))
    assert shown["evidence"]["claim"] == "false"


def test_a_forgery_from_a_report_without_the_claim_is_another_claim():
    old = record("caught", restated=True)
    del old["evidence"]["claim"]
    assert mutate.outcome(old, attacked=True, cut=False) == "caught, other claim"


@pytest.mark.parametrize(
    ("rule", "status"),
    [
        ("add.c000", "caught"),
        ("add.c001", "undecided"),
        ("add.l00.Program", "honest only"),
        ("add.l01.State.m", "undecided"),
        ("mul.c000", "not run"),
        ("sub.c000", "joint"),
        ("sub.c001", "caught, false claim"),
        ("sub.c002", "caught locally"),
        ("sub.l00.State.f00", "caught, other claim"),
        ("sub.l00.State", "caught by parts"),
        ("sub.l01.Program", "honest only"),
    ],
)
def test_a_merged_rule_has_the_outcome_of_its_best_record(merged, rule, status):
    assert merged["rules"][rule]["status"] == status


def test_a_rule_cut_while_joint_keeps_the_rules_it_was_found_with(merged):
    assert merged["rules"]["add.c001"]["with"] == ["add.c000"]


def test_a_merged_rule_keeps_its_fingerprint(merged):
    assert merged["rules"]["add.c001"]["fingerprint"] == "b"


def test_the_merge_names_the_components_whose_search_was_cut(merged):
    assert merged["cut"] == ["add"]


def test_the_table_marks_a_cut_search(merged, tmp_path: Path):
    assert (
        "| add (search cut) | 4 | 1 | 0 | 0 | 0 | 0 | 0 | 1 | 0 | 2 | 0 | 0 |"
        in (tmp_path / "table.md").read_text().splitlines()
    )


def test_the_table_counts_each_outcome_of_a_component(merged, tmp_path: Path):
    assert (
        "| sub | 8 | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 0 | 0 | 1 | 0 |"
        in (tmp_path / "table.md").read_text().splitlines()
    )


@pytest.mark.parametrize("outcome", list(mutate.OUTCOMES))
def test_the_table_defines_each_outcome(merged, tmp_path: Path, outcome):
    lines = (tmp_path / "table.md").read_text().splitlines()
    assert f"| {outcome} | {mutate.OUTCOMES[outcome]}. |" in lines


def test_the_table_lists_the_rules_without_a_verdict(merged, tmp_path: Path):
    lines = (tmp_path / "table.md").read_text().splitlines()
    assert "- `add.c001`: undecided with add.c000" in lines


def test_the_table_names_the_rules_that_imply_a_redundant_one(vm, tmp_path: Path):
    vm.redundant.write_text(json.dumps({"sub.c000": {"implied_by": ["sub.c001"]}}))
    path = tmp_path / "night.json"
    path.write_text(json.dumps(REPORTS[0]))
    mutate.merge(vm, [path])
    lines = (tmp_path / "table.md").read_text().splitlines()
    assert "- `sub.c000`: joint with sub.c001; implied by sub.c001" in lines


def test_a_report_about_an_unlisted_rule_fails_the_merge(vm, tmp_path: Path):
    report = dict(REPORTS[0], ledger={"rules": {"div.c000": record("caught")}})
    path = tmp_path / "stray.json"
    path.write_text(json.dumps(report))
    assert mutate.merge(vm, [path]) == 1


def test_the_open_rules_are_the_ones_without_a_settled_verdict(merged, vm):
    assert mutate.unsettled(vm) == [
        "add.c001: undecided",
        "add.l00.Program: honest only",
        "add.l01.State.m: undecided",
        "mul.c000: not run",
        "sub.c000: joint",
        "sub.l01.Program: honest only",
        "sub.l01.Program.m: survived",
    ]


def test_a_rule_caught_locally_keeps_what_the_whole_witness_showed(merged):
    assert merged["rules"]["sub.c002"]["whole_witness"] == "survived"


def test_a_rule_caught_locally_keeps_the_row_that_shows_it(merged):
    assert merged["rules"]["sub.c002"]["local"]["unit"] == "add#0/1"


@pytest.fixture
def unbound(merged, vm) -> dict:
    """The columns the merge found free with every rule in place."""
    return json.loads(vm.unbound.read_text())


def test_the_merge_keeps_the_columns_no_rule_binds_apart(unbound):
    assert list(unbound) == ["sub.carry", "sub.hint", "sub.old"]


def test_the_merge_keeps_the_cell_that_shows_an_unbound_column(unbound):
    assert unbound["sub.hint"]["row"] == 3


def test_a_report_that_names_an_unbound_column_alone_is_still_read(unbound):
    assert unbound["sub.old"] is None


def test_the_stored_results_do_not_hold_the_forged_cells(merged):
    assert "cells" not in merged["rules"]["add.c000"]["evidence"]


def test_the_forged_cells_are_kept_outside_the_tracked_tree(merged, vm):
    assert "cells" in json.loads(vm.evidence.read_text())["add.c000"]["evidence"]


def test_the_stored_results_do_not_hold_the_unbound_columns(merged):
    assert set(merged) == {"cut", "rules"}


def test_without_native_results_no_removed_air_rule_ran():
    assert mutate.calibrated({}) == "none ran"


def test_the_table_counts_the_removed_air_rules_that_ran(native_table):
    assert "real proof: 1 of 1 ran, 0 caught." in native_table


def test_the_removed_air_rules_that_a_real_proof_caught_are_counted():
    native = {"air.a": {"outcome": "caught"}, "air.b": {"outcome": "own assertion"}}
    assert mutate.calibrated(native) == "2 of 2 ran, 1 caught"


def test_the_table_does_not_name_the_unbound_columns(merged, tmp_path: Path):
    assert "sub.hint" not in (tmp_path / "table.md").read_text()


def test_undecided_rules_are_the_ones_to_search_again_first(vm):
    vm.measured.write_text(json.dumps({"hardware": "4 cores", "runs": [], "budget": 9}))
    line = (
        "The 1 undecided rules are the ones to search again first, "
        "with a larger `--budget` than the 9 s of this run."
    )
    assert mutate.again(vm, {"add.c000": {"status": "undecided"}})[-1] == line


def test_a_machine_with_every_rule_decided_names_nothing_to_search_again(vm):
    assert mutate.again(vm, {"add.c000": {"status": "caught"}}) == []


def test_the_table_says_how_the_results_were_measured(vm, tmp_path: Path):
    run = {"commit": "test: a probe", "command": "cargo test", "result": "ok in 3 s"}
    vm.measured.write_text(json.dumps({"hardware": "4 cores", "runs": [run]}))
    path = tmp_path / "night.json"
    path.write_text(json.dumps(REPORTS[0]))
    mutate.merge(vm, [path])
    lines = (tmp_path / "table.md").read_text().splitlines()
    assert "- sources of the commit `test: a probe`, `cargo test`: ok in 3 s" in lines


def test_the_table_repeats_a_remark_of_the_measurement_file():
    measured = {"hardware": "4 cores", "runs": [], "remarks": ["Two runs agree."]}
    assert mutate.runs(measured)[-2:] == ["", "Two runs agree."]


@pytest.fixture
def with_a_fixed_forgery(vm, tmp_path: Path) -> dict:
    """The stored results when a test holds a forgery that `add.c001` and
    `add.c000` refuse together."""
    entry = {"with": ["add.c000"], "test": "a_forged_sum"}
    vm.fixed.write_text(json.dumps({"add.c001": entry, "add.c000": entry}))
    path = tmp_path / "night.json"
    path.write_text(json.dumps(REPORTS[1]))
    mutate.merge(vm, [path])
    return json.loads(vm.results.read_text())["rules"]


def test_a_fixed_forgery_makes_a_rule_joint(with_a_fixed_forgery):
    assert with_a_fixed_forgery["add.c001"]["status"] == "joint"


def test_a_fixed_forgery_names_its_test(with_a_fixed_forgery):
    assert with_a_fixed_forgery["add.c001"]["fixed"] == "a_forged_sum"


def test_a_fixed_forgery_leaves_a_caught_rule_as_it_is(with_a_fixed_forgery):
    assert "fixed" not in with_a_fixed_forgery["add.c000"]


def test_the_table_names_the_test_of_a_fixed_forgery(
    with_a_fixed_forgery, tmp_path: Path
):
    line = "- `add.c001`: joint with add.c000, by the forgery of `a_forged_sum`"
    assert line in (tmp_path / "table.md").read_text().splitlines()


def test_the_merge_keeps_the_columns_a_rule_reads_on_any_witness(merged):
    assert merged["rules"]["sub.l01.Program"]["reads"] == ["imm", "opcode", "pc"]


def test_the_table_names_the_columns_of_the_entry_of_an_open_part(
    merged, tmp_path: Path
):
    line = "- `sub.l01.Program.m`: survived; moved by imm, opcode, pc"
    assert line in (tmp_path / "table.md").read_text().splitlines()


def test_a_test_the_ci_profile_filters_out_is_outside_it(vm):
    assert mutate.outside_ci("recursion::heavy::proves")


def test_a_test_the_ci_profile_keeps_is_inside_it(vm):
    assert not mutate.outside_ci("prover::sub_proves")


def test_the_table_says_when_the_needed_test_is_outside_ci(vm):
    assert mutate.needs("sub_leaf_cancels").endswith("outside the `ci` profile,")


NEEDED = [
    (machine.name, component, test)
    for machine in mutate.MACHINES.values()
    for component, test in mutate.load(machine.needed).items()
]


@pytest.mark.parametrize(("machine", "component", "test"), NEEDED)
def test_the_test_named_for_a_needed_entry_exists(machine, component, test):
    crate = mutate.REPOSITORY / "crates" / mutate.MACHINES[machine].target[1]
    sources = (path.read_text() for path in crate.rglob("*.rs"))
    assert any(f"fn {test}(" in source for source in sources)


@pytest.mark.parametrize(("machine", "component", "test"), NEEDED)
def test_a_needed_entry_names_a_component_of_the_list(machine, component, test):
    listed = {
        mutate.component(rule) for rule in mutate.read_rules(mutate.MACHINES[machine])
    }
    assert component in listed


def test_a_needed_entry_whose_component_names_a_test_is_settled(merged, vm):
    vm.needed.write_text(json.dumps({"sub": "prover::sub_proves"}))
    assert "sub.l01.Program: honest only" not in mutate.unsettled(vm)


def test_a_needed_entry_without_a_named_test_is_open(merged, vm):
    vm.needed.write_text(json.dumps({"sub": "prover::sub_proves"}))
    assert "add.l00.Program: honest only" in mutate.unsettled(vm)


def test_the_table_names_the_test_of_a_needed_entry(vm, tmp_path: Path):
    vm.needed.write_text(json.dumps({"sub": "prover::sub_proves"}))
    path = tmp_path / "night.json"
    path.write_text(json.dumps(REPORTS[0]))
    mutate.merge(vm, [path])
    lines = (tmp_path / "table.md").read_text().splitlines()
    assert "- `sub`: 1 entries; without one of them `prover::sub_proves` fails" in lines


def test_a_redundant_rule_is_settled(merged, vm):
    vm.redundant.write_text(json.dumps({"sub.c000": {"implied_by": ["sub.c001"]}}))
    assert "sub.c000: joint" not in mutate.unsettled(vm)


@pytest.fixture
def with_a_zero(vm, tmp_path: Path) -> dict:
    """The stored results when `sub.c001`, caught, is the zero polynomial."""
    prints = RULES | {"sub.c001": mutate.zero_fingerprint()}
    listed = [{"id": rule, "fingerprint": print_} for rule, print_ in prints.items()]
    vm.rules.write_text(json.dumps(listed))
    path = tmp_path / "night.json"
    path.write_text(json.dumps(REPORTS[0]))
    mutate.merge(vm, [path])
    return json.loads(vm.results.read_text())


def test_the_fingerprint_of_zero_is_the_one_the_probe_writes():
    assert mutate.zero_fingerprint() == "88201fb960ff6465"


def test_a_constraint_that_is_zero_in_every_kind_is_void(with_a_zero):
    assert with_a_zero["rules"]["sub.c001"]["status"] == "void"


def test_a_constraint_that_is_zero_in_one_kind_only_is_not_void():
    assert not mutate.void("sub.c001", f"{mutate.zero_fingerprint()}/a")


def test_an_entry_is_never_void():
    assert not mutate.void("sub.l00.State", mutate.zero_fingerprint())


def test_a_void_rule_without_a_reason_is_open(with_a_zero, vm):
    assert "sub.c001: void without a written reason" in mutate.unsettled(vm)


def test_a_void_rule_with_a_reason_is_closed(with_a_zero, vm):
    vm.redundant.write_text(json.dumps({"sub.c001": {"reason": "no subtraction"}}))
    assert "sub.c001: void without a written reason" not in mutate.unsettled(vm)


def test_the_table_gives_the_reason_of_a_void_rule(vm, tmp_path: Path):
    vm.redundant.write_text(json.dumps({"sub.c001": {"reason": "no subtraction"}}))
    prints = RULES | {"sub.c001": mutate.zero_fingerprint()}
    listed = [{"id": rule, "fingerprint": print_} for rule, print_ in prints.items()]
    vm.rules.write_text(json.dumps(listed))
    path = tmp_path / "night.json"
    path.write_text(json.dumps(REPORTS[0]))
    mutate.merge(vm, [path])
    lines = (tmp_path / "table.md").read_text().splitlines()
    assert "- `sub.c001`: no subtraction" in lines


def test_the_table_gives_the_reason_next_to_the_rules_that_imply(vm, tmp_path: Path):
    entry = {"implied_by": ["sub.c001"], "reason": "at this profile"}
    vm.redundant.write_text(json.dumps({"sub.c000": entry}))
    path = tmp_path / "night.json"
    path.write_text(json.dumps(REPORTS[0]))
    mutate.merge(vm, [path])
    lines = (tmp_path / "table.md").read_text().splitlines()
    line = "- `sub.c000`: joint with sub.c001; implied by sub.c001; at this profile"
    assert line in lines


def test_the_table_says_when_no_cell_moves_a_rule_of_a_recorded_component(
    merged, tmp_path: Path
):
    lines = (tmp_path / "table.md").read_text().splitlines()
    assert "- `sub.c000`: joint with sub.c001; moved by no cell" in lines


def test_a_rule_changed_since_its_verdict_is_open(merged, vm):
    listed = [{"id": rule, "fingerprint": "new"} for rule in RULES]
    vm.rules.write_text(json.dumps(listed))
    assert mutate.unsettled(vm)[0] == "add.c000: changed since its verdict"


def test_a_rule_without_results_is_open(vm):
    assert mutate.unsettled(vm)[0] == "add.c000: no verdict"


def test_a_verdict_for_no_rule_is_reported(merged, vm):
    vm.rules.write_text(json.dumps([]))
    assert mutate.unsettled(vm)[0] == "add.c000: a verdict for no rule"


def test_a_rule_is_a_constraint_by_its_name():
    assert mutate.kind("add.c001") == "constraints"


def test_a_rule_is_a_lookup_entry_by_its_name():
    assert mutate.kind("sub.l01.Program") == "lookup entries"


def test_a_rule_is_the_count_of_an_entry_by_its_name():
    assert mutate.kind("sub.l01.Program.m") == "counts of an entry"


def test_a_rule_is_a_value_of_an_entry_by_its_name():
    assert mutate.kind("sub.l01.Program.f02") == "values of an entry"


def test_the_table_counts_the_constraints_first(merged, tmp_path: Path):
    lines = (tmp_path / "table.md").read_text().splitlines()
    header = next(
        n for n, line in enumerate(lines) if line.startswith("| kind of rule")
    )
    assert lines[header + 2].startswith("| constraints | ")


def test_the_table_says_what_a_stopped_search_leaves_unknown(merged, tmp_path: Path):
    lines = (tmp_path / "table.md").read_text().splitlines()
    assert any(line.startswith("- `add`: the search was stopped") for line in lines)


NATIVE_RULES = {
    "native.root.kind": "root::tests::kind$",
    "native.root.span": "",
    "native.public.clock": "public::tests::clock$",
    "air.add.carry": "calibration::",
}
NATIVE_REPORTS = [
    [
        {"rule": "native.root.kind", "outcome": "caught", "evidence": {"t": "boom"}},
        {
            "rule": "native.root.span",
            "outcome": "no test",
            "measured": "an earlier revision",
        },
        {"rule": "native.gone.check", "outcome": "caught", "evidence": {}},
    ],
    [
        {"rule": "native.root.kind", "outcome": "survived", "evidence": {}},
        {"rule": "air.add.carry", "outcome": "survived", "commit": "abc123"},
    ],
]


@pytest.fixture
def native(vm, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> dict:
    """The kept outcomes of two native reports over four checks, one with a note."""
    monkeypatch.setattr(mutate, "NATIVE", tmp_path / "native_results.json")
    monkeypatch.setattr(mutate, "NATIVE_NOTES", tmp_path / "native_notes.json")
    monkeypatch.setattr(mutate, "NATIVE_MEASURED", tmp_path / "native_measured.json")
    monkeypatch.setattr(mutate, "native_rules", lambda: dict(NATIVE_RULES))
    notes = {"native.root.span": "to be written", "native.root.kind": "by its name"}
    mutate.NATIVE_NOTES.write_text(json.dumps(notes))
    paths = []
    for index, report in enumerate(NATIVE_REPORTS):
        paths.append(tmp_path / f"native-{index}.json")
        paths[-1].write_text(json.dumps(report))
    mutate.merge_native(paths)
    return json.loads(mutate.NATIVE.read_text())


@pytest.fixture
def native_table(native, tmp_path: Path) -> list[str]:
    return (tmp_path / "table.md").read_text().splitlines()


def test_a_native_kill_stands_whatever_a_later_report_says(native):
    assert native["native.root.kind"]["outcome"] == "caught"


def test_a_native_check_no_report_holds_is_not_run(native):
    assert native["native.public.clock"]["outcome"] == "not run"


def test_a_report_entry_for_no_native_check_is_dropped(native):
    assert "native.gone.check" not in native


def test_the_kept_native_outcomes_hold_no_test_output(native):
    assert set(native["native.root.kind"]) == {"outcome", "test"}


def test_a_report_may_say_in_words_what_an_outcome_was_measured_on(native):
    assert native["native.root.span"]["measured"] == "an earlier revision"


def test_the_table_counts_the_native_checks_of_a_verifier(native_table):
    assert "| root | 2 | 1 | 0 | 1 | 0 |" in native_table


def test_the_table_counts_the_calibration_rules_apart(native_table):
    assert "| air (calibration) | 1 | 0 | 1 | 0 | 0 |" in native_table


def test_the_table_names_the_commit_an_outcome_was_measured_at(native_table):
    line = "- sources of the commit `abc123`: 1 checks (air (calibration))"
    assert line in native_table


def test_the_table_names_a_native_check_without_a_test_and_its_note(native_table):
    line = "- `native.root.span`: no test; no test of its own; to be written"
    assert line in native_table


def test_the_table_names_the_owner_of_a_native_check_that_was_not_run(native_table):
    line = "- `native.public.clock`: not run; owned by `public::tests::clock`"
    assert line in native_table


def test_the_table_lists_a_native_kill_only_for_its_note(native_table):
    assert "- `native.root.kind`: caught; by its name" in native_table


def test_the_native_tool_lists_its_checks():
    assert "native.recursive_proof.statement_protocol" in mutate.native_rules()


def test_no_release_manifest_names_the_probe():
    assert mutate.release_tables() == []


if __name__ == "__main__":
    sys.exit(pytest.main([__file__, "-q"]))

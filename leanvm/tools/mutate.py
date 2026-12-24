#!/usr/bin/env -S uv run
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Remove one declared rule at a time and record which soundness test turns red.

Every mutation edits a copy of the repository, never the repository itself: the
copy holds real files where the workspace links to the reference. The copy and its
builds live under leanvm/target/mutation, one campaign at a time. The outcomes:

caught        each of the rule's own tests failed because its forgery was accepted
other verdict some did, or a forgery was rejected for another reason
honest only   a rule no forgery needs: honest runs failed, and no forgery was accepted
elsewhere     other tests failed, the rule's own did not
survived      every test passed
no build      the mutated code does not compile: nothing was tested
no verdict    cargo failed and no test did

Only "caught" and, for the rules named in HONEST_ONLY, "honest only" count. With --report, a campaign resumes: a mutation whose edits
and sources are those of a recorded outcome is not run again.

Usage::

    uv run leanvm/tools/mutate.py --check             # the edits apply, no build
    uv run leanvm/tools/mutate.py --only 'memory\\.xor'
    uv run leanvm/tools/mutate.py --report report.json
"""

from __future__ import annotations

import argparse
import collections
import fcntl
import hashlib
import json
import logging
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from collections.abc import Iterator
from dataclasses import asdict, dataclass
from pathlib import Path

LOGGER = logging.getLogger("mutate")
REPOSITORY = Path(__file__).resolve().parents[2]
WORKDIR = REPOSITORY / "leanvm/target/mutation"
SKIPPED = shutil.ignore_patterns("target", ".git", ".trunk", "external", "formal")

VERIFIER = "leanvm/crates/verifier/src"
MACHINE = f"{VERIFIER}/machine.rs"
LAYOUT = f"{VERIFIER}/layout.rs"
BYTECODE = f"{VERIFIER}/bytecode.rs"
BUS = f"{VERIFIER}/bus.rs"
REDUCTION = f"{VERIFIER}/keccak.rs"
PROTOCOL = f"{VERIFIER}/lib.rs"
PROVER = "leanvm/crates/lean_vm_core/src/cpu/mod.rs"
# The workspace of the machine whose SET permutes too: the copy holds its own files.
SECOND = "leanvm/two_carriers"

# Each package's test targets and filter, so the reference's own tests stay out.
TARGETS = {
    "soundness": ["--tests"],
    "lean_vm_core": ["--lib"],
    "two_carriers": ["--lib"],
}
FILTERS = {
    "soundness": [],
    "lean_vm_core": ["cpu::forged::"],
    "two_carriers": ["cpu::forged::"],
}
# Where a package's tests run, and its name there.
WORKSPACES = {"two_carriers": (SECOND, "lean_vm_core")}
# Rules whose removal rejects honest runs and lets no forgery in.
HONEST_ONLY = {
    f"boundary.{array}.{part}"
    for array in ("memory", "bytecode")
    for part in ("seed", "final")
}
# Checks of the proof itself: without one a later check still rejects the altered proof,
# so its test fails on the error it names.
ANY_VERDICT = {
    f"protocol.{check}" for check in ("gkr_layer", "rows", "memory", "high_limb")
}


@dataclass(frozen=True)
class Edit:
    """Replace `old` by `new`: its first occurrence past the anchors in their order, in
    the table the first anchor opens, or its only one in the file without anchors."""

    path: str
    old: str
    new: str
    anchors: tuple[str, ...] = ()

    def apply(self, root: Path) -> None:
        path = root / self.path
        text = path.read_text()
        start = 0
        for anchor in self.anchors:
            start = text.find(anchor, start)
            if start < 0:
                raise LookupError(f"{self.path} has no {anchor!r} in {self.anchors}")
        first = text.find(self.anchors[0]) if self.anchors else 0
        end = text.find("\n            table ", first) if self.anchors else -1
        end = end if end >= 0 else len(text)
        found = text.count(self.old, start, end)
        if found == 0 or (found > 1 and not self.anchors):
            raise LookupError(f"{self.path} holds {self.old!r} {found} times")
        at = text.index(self.old, start, end)
        path.write_text(text[:at] + self.new + text[at + len(self.old) :])


@dataclass(frozen=True)
class Mutation:
    """A rule taken out, and the pattern of the tests that own it."""

    rule: str
    edits: tuple[Edit, ...]
    test: str
    package: str = "soundness"


@dataclass(frozen=True)
class Table:
    """A table as the declaration writes it."""

    name: str
    anchor: str
    opcode: int
    fetch: tuple[str, ...]  # the operand columns, in the program's order
    neighbors: tuple[int, ...]  # the operand each one repeats in the tests
    cases: tuple[str, ...]  # the operands' names there

    def edit(self, old: str, new: str, *within: str) -> Edit:
        return Edit(MACHINE, old, new, (self.anchor, *within))

    def only(self, mutated: str, kept: str) -> str:
        """`mutated` here, `kept` in the table that shares this body."""
        if self.name not in ("xor", "mul"):
            return mutated
        return f"if opcode == {self.opcode} {{ {mutated} }} else {{ {kept} }}"


ARITH = "table xor = 0"
XOR = Table("xor", ARITH, 0, ("o_a", "o_b", "o_c"), (1, 2, 1), ("a", "b", "c"))
MUL = Table("mul", ARITH, 1, ("o_a", "o_b", "o_c"), (1, 2, 1), ("a", "b", "c"))
SET = Table(
    "set",
    "table set = 2",
    2,
    ("o", "k[0]", "k[1]", "k[2]"),
    (1, 2, 3, 2),
    ("o", "k0", "k1", "k2"),
)
DEREF = Table(
    "deref",
    "table deref = 3",
    3,
    ("o1", "o2", "o3", "f_pc", "f_fp"),
    (1, 2, 1, 4, 3),
    ("o1", "o2", "o3", "f_pc", "f_fp"),
)
JUMP = Table(
    "jump", "table jump = 4", 4, ("o_c", "o_d", "o_f"), (1, 2, 1), ("oc", "od", "of")
)
KECCAK = Table(
    "keccak",
    "table keccak = 5",
    5,
    ("o_m0", "o_m1", "o_m2", "o_m3", "o_tail", "o_b8", "o_cap", "o_out")
    + ("o_x0", "o_x1", "F"),
    (1, 2, 3, 4, 5, 6, 7, 8, 9, 8, 9),
    ("m0", "m1", "m2", "m3", "tail", "b8", "cap", "out", "x0", "x1", "flags"),
)
TABLES = (XOR, MUL, SET, DEREF, JUMP, KECCAK)

# Per table, each cell it reads: its count column, the limbs its tuple carries, and its
# test cases.
CELLS = {
    "xor": (
        ("cnt_a", "va", "xor_a"),
        ("cnt_b", "vb", "xor_b"),
        ("cnt_c", "vc", "xor_c"),
    ),
    "mul": (
        ("cnt_a", "va", "mul_a"),
        ("cnt_b", "vb", "mul_b"),
        ("cnt_c", "vc", "mul_c"),
    ),
    "set": (("cnt", "k", "set_o"),),
    "deref": (
        ("cnt_ptr", "ptr", "deref_pointer"),
        ("cnt_target", "", "deref_target_cell"),
        ("cnt_local", "v3", "deref_local"),
    ),
    "jump": (
        ("cnt_c", "v_cond", ""),
        ("cnt_d", "v_pc", "jump_destination"),
        ("cnt_f", "v_fp", "jump_frame"),
    ),
}


def case(test: str, name: str) -> str:
    """The pattern of `test`'s case `name`, alone or before its listed values."""
    return rf"\b{test}\w*::case_\d+_{name}(::|$)"


def at(test: str, argument: str, listed: object) -> str:
    """The pattern of `test` run with `argument` at the listed value."""
    return rf"\b{test}\w*::(\w+::)*{argument}_\d+_{listed}(::|$)"


def state() -> Iterator[Mutation]:
    """The state pairs and their successors."""
    for table in TABLES:
        if table is JUMP:
            continue
        step = "emit state(g * pc, fp);"

        def owner(suffix: str, name: str = table.name) -> str:
            if name == "keccak":
                return rf"state::a_keccak_{suffix}"
            return case(f"state::a_step_{suffix}", name)

        for part, pc, fp, test in (
            ("pair", "pc", "fp", owner("outside")),
            ("pc", "g ** 2 * pc", "fp", owner("that_skips")),
            ("fp", "g * pc", "g * fp", owner("that_changes")),
        ):
            new = f"emit state({table.only(pc, 'g * pc')}, {table.only(fp, 'fp')});"
            yield Mutation(f"state.{table.name}.{part}", (table.edit(step, new),), test)
    pc, fp = "pick(b, g * pc, v_pc)", "pick(b, fp, v_fp)"
    falls = "state::a_taken_jump_that_falls"
    for part, old, new, test in (
        (
            "pair",
            f"emit state({pc}, {fp});",
            "emit state(pc, fp);",
            "state::a_jump_outside",
        ),
        ("taken_pc", pc, "g * pc", case(falls, "to_the_next_pc")),
        ("taken_fp", fp, "fp", case(falls, "to_the_same_frame")),
        ("fall_pc", pc, "v_pc", "a_jump_on_zero_that_moves_the_pc"),
        ("fall_fp", fp, "v_fp", "a_jump_on_zero_that_moves_the_frame"),
    ):
        yield Mutation(f"state.jump.{part}", (JUMP.edit(old, new),), test)


def fetches() -> Iterator[Mutation]:
    """The bytecode pairs, their opcode and their operands."""
    other_opcode = {"xor": "g", "mul": "1", "set": "g ** 3", "deref": "g ** 2"}
    other_opcode |= {"jump": "1"}
    for table in TABLES:
        gate = table.only("0", "1")
        yield Mutation(
            f"bytecode.{table.name}.pair",
            (table.edit("access(cnt_bc)", f"access(cnt_bc, {gate})"),),
            "bytecode::a_keccak_where"
            if table is KECCAK
            else case("bytecode::a_row_of_another_instruction", table.name),
        )
        if table.name in other_opcode:
            tag = table.only(other_opcode[table.name], "tag")
            yield Mutation(
                f"bytecode.{table.name}.opcode",
                (table.edit("bytecode(pc, tag,", f"bytecode(pc, {tag},"),),
                rf"bytecode::a_row_of_another_opcode\w*::case_\d+_{table.name}_for_",
            )
        fetch = f"bytecode(pc, tag, {', '.join(table.fetch)}"
        for i, neighbor in enumerate(table.neighbors):
            operands = list(table.fetch)
            operands[i] = table.only(table.fetch[neighbor], table.fetch[i])
            fetched = table.edit(fetch, f"bytecode(pc, tag, {', '.join(operands)}")
            if table.fetch[i] in {"f_pc", "f_fp", "F"}:
                # The program still checks the original operand. Change only the row's bus tuple.
                fetched = Edit(
                    LAYOUT,
                    "tuple.iter().map(|&form| Form::declared(form)).collect()",
                    "let mut forms: Vec<_> = tuple.iter().map(|&form| Form::declared(form)).collect();"
                    f"if declared.opcode == {table.opcode} && tuple[0][0].coefficient == machine::separator::BYTECODE {{"
                    f"forms[{4 + i}] = forms[{4 + neighbor}].clone(); }} forms",
                )
            yield Mutation(
                f"bytecode.{table.name}.operand_{i}",
                (fetched,),
                case("bytecode::a_keccak_with", table.cases[i])
                if table is KECCAK
                else case("bytecode::a_row_with", f"{table.name}_{table.cases[i]}"),
            )


def cells() -> Iterator[Mutation]:
    """The memory pairs of the five step tables, then each limb they carry."""
    for table in TABLES[:5]:
        for count, column, name in CELLS[table.name]:
            rule = f"memory.{table.name}.{count}"
            gated = f"access({count}, {table.only('0', '1')})"
            pair = table.edit(f"access({count})", gated)
            owner = "memory::a_taken_condition"
            if name:
                owner = rf"memory::a_word_memory\w*::case_\d+_{name}"
            yield Mutation(f"{rule}.pair", (pair,), owner)
            if not column:
                continue
            word = len(column) == 2 or column == "k"
            limbs = [column, "0", "0"]
            if word:
                limbs = [f"{column}[{i}]" for i in range(3)]
            old = ", ".join(limbs) + ");"
            for i, source in enumerate((1, 0, 0)):
                new = list(limbs)
                new[i] = table.only(limbs[source], limbs[i])
                access = f"access({count}) memory("
                edit = table.edit(old, ", ".join(new) + ");", access)
                yield Mutation(f"{rule}.limb_{i}", (edit,), at(owner, "limb", i))


def stores() -> Iterator[Mutation]:
    """The gated terms of a `DEREF`'s target."""
    owner = r"memory::a_store_of_another_mode\w*::case_\d+_"
    low = "keep * v3[0] + g ** 2 * f_pc * pc + f_fp * fp"
    for part, old, new, name in (
        ("return_address", low, "keep * v3[0] + f_fp * fp", "pc_without"),
        ("frame", low, "keep * v3[0] + g ** 2 * f_pc * pc", "fp_without"),
        (
            "pc_gate",
            "let keep = 1 + f_pc + f_fp;",
            "let keep = 1 + f_fp;",
            "pc_with_the_local_cell",
        ),
        (
            "fp_gate",
            "let keep = 1 + f_pc + f_fp;",
            "let keep = 1 + f_pc;",
            "fp_with_the_local_cell",
        ),
    ):
        yield Mutation(
            f"memory.deref.target.{part}", (DEREF.edit(old, new),), owner + name
        )


def constraints() -> Iterator[Mutation]:
    """`JUMP`'s two equations."""
    # The declaration refuses a column nothing reads, so `w` stays in an equation that
    # says nothing of a zero condition: it holds for any `b` at `w = 0`.
    for name, equation, weaker, test in (
        ("inverse", "constrain b + v_cond * w;", "constrain w * (b + 1);", "taken_on"),
        ("taken", "constrain v_cond * (b + 1);", "", "not_taken_on"),
    ):
        edit = JUMP.edit(equation, weaker)
        owner = rf"constraints::a_jump_{test}"
        yield Mutation(f"constraint.{name}", (edit,), owner)


def keccak() -> Iterator[Mutation]:
    """`KECCAK`'s reads, writes, layouts, values and gates."""
    for cell in range(17):
        if cell == 8:
            old, new = "access(cnt[8])", "access(cnt[8], 0)"
        elif cell < 13:
            old = "access(cnt[cell])"
            new = f"access(cnt[cell], if cell == {cell} {{ 0 }} else {{ 1 }})"
        else:
            old = "access(cnt[KECCAK_STATE_CELLS + k])"
            gate = f"if k == {cell - 13} {{ 0 }} else {{ 1 }}"
            new = f"access(cnt[KECCAK_STATE_CELLS + k], {gate})"
        loop = {
            0: "for cell in 0..4 {",
            4: "for cell in 4..8 {",
            9: "for cell in 9..13 {",
        }
        starts = [start for start in loop if start <= cell]
        within = [loop[max(starts)]] if cell < 13 and cell != 8 else []
        edit = KECCAK.edit(old, new, *within)
        yield Mutation(
            f"memory.keccak.read_{cell}",
            (edit,),
            at("keccak::a_read_memory", "cell", cell),
        )
    gate = "if cell < 2 { 1 } else {"
    for cell in range(13):
        new = f"if cell == {cell} {{ 0 }} else {{ {gate[:-1]}{{"
        closing = "place[c] } else { 0 })\n                        }"
        edits = (KECCAK.edit(gate, new), KECCAK.edit(closing, closing + " }"))
        owner = at("keccak::a_write_memory", "cell", cell)
        yield Mutation(f"memory.keccak.write_{cell}", edits, owner)
    yield Mutation(
        "memory.keccak.gate_place_14",
        (KECCAK.edit("if cell < PLACED_CELLS[c] { place[c] }", "if cell < 0 { 1 }"),),
        "keccak::a_third_placed_cell",
    )
    layout = "pick(in_odd, lane_or(lanes, EVEN_LANES[k], fill), lane_or(lanes, ODD_LANES[k], fill))"
    written = (
        "pick(out_odd, lane_or(out, EVEN_LANES[k], 0), lane_or(out, ODD_LANES[k], 0))"
    )
    clear = "if EVEN_LANES[k] < 0 { 0 }"
    for limb in range(18):
        for name, old, source, even, test in (
            (
                "in_odd",
                layout,
                "lanes",
                "fill",
                r"keccak::a_message_limb_in_the_other\w*::case_\d_odd_read_as_even",
            ),
            (
                "out_odd",
                written,
                "out",
                "0",
                r"keccak::a_state_limb_in_the_other\w*::case_\d_odd_written_as_even",
            ),
        ):
            kept = f"lane_or({source}, EVEN_LANES[k], {even})"
            new = f"if k == {limb} {{ {kept} }} else {{ {old} }}"
            yield Mutation(
                f"keccak.{name}.limb_{limb}",
                (Edit(MACHINE, old, new),),
                rf"{test}::cell_\d+_{limb // 2}::limb_\d+_{limb % 2}$",
            )
    for limb in range(5, 11):
        new = f"if k == {limb} || EVEN_LANES[k] < 0 {{ 0 }}"
        owner = case("keccak::a_message_limb_that_keeps", f"lane_{limb}")
        yield Mutation(f"keccak.val.clear_{limb}", (Edit(MACHINE, clear, new),), owner)
    for k, limb in ((0, 0), (0, 1), (1, 0), (2, 0), (2, 1), (3, 0)):
        old = f"val * slot_limb(r#in, k, {limb})"
        for part, kept in (("limb", "0"), ("gate", f"slot_limb(r#in, k, {limb})")):
            new = f"if k == {k} {{ {kept} }} else {{ {old} }}"
            name = "missing_under_val" if part == "limb" else "present_without_val"
            owner = rf"keccak::a_slot_limb_{name}\w*::case_\d_slot_{k}_{limb}$"
            rule = f"keccak.val.slot_{k}_{limb}.{part}"
            yield Mutation(rule, (KECCAK.edit(old, new),), owner)
    place = "place[c] * (out[k] + placed_limb("
    window = "word(value_window(output, 8 * k - o))"
    # A mutation reaches one limb, as each forgery changes one.
    for byte in range(0, 16, 2):
        for limb in range(2 * ((byte + 20 + 15) // 16)):
            suffix = f"byte_{byte}_limb_{limb}$"
            rule = f"keccak.placed.byte_{byte}_limb_{limb}"
            # At byte 0 the first two limbs are the output's lanes, placed or not.
            if byte > 0 or limb > 1:
                gate = f"(if c == {byte // 2} && k == {limb} {{ 0 }} else {{ 1 }})"
                edit = Edit(MACHINE, place, f"{gate} * {place}")
                owner = rf"keccak::a_placed_limb_that_ignores\w*::case_\d+_{suffix}"
                yield Mutation(f"{rule}.place", (edit,), owner)
            if 8 * limb + 8 > byte and 8 * limb < byte + 20:
                kept = f"(if o == {byte} && k == {limb} {{ 0 }} else {{ {window} }})"
                edit = Edit(MACHINE, window, kept)
                owner = rf"keccak::a_placed_limb_without_the\w*::case_\d+_{suffix}"
                yield Mutation(f"{rule}.value", (edit,), owner)
    for part, old, test in (
        (
            "part_b",
            "word(bits(part_b, 0..8 * below))",
            r"keccak::a_placed_limb_without_its_kept\w*::case_\d+_byte_4_limb_0$",
        ),
        (
            "part_a",
            "part_a + word(bits(part_a, 0..8 * (8 - past)))",
            r"keccak::a_placed_limb_without_its_kept\w*::case_\d+_byte_8_limb_3$",
        ),
    ):
        yield Mutation(f"keccak.placed.{part}", (Edit(MACHINE, old, "0"),), test)


def masks() -> Iterator[Mutation]:
    """Where a placed write's kept bytes stop, and what a slot holds past its value."""
    for part, old, new, test in (
        (
            "part_b",
            "word(bits(part_b, 0..8 * below))",
            "if below > 0 { part_b } else { 0 }",
            "keccak::a_value_changed_by_the_bytes_kept_below",
        ),
        (
            "part_a",
            "part_a + word(bits(part_a, 0..8 * (8 - past)))",
            "part_a",
            "keccak::a_value_changed_by_the_bytes_kept_past",
        ),
    ):
        edit = Edit(MACHINE, old, new)
        yield Mutation(f"keccak.placed.{part}_mask", (edit,), test)
    old = "val * slot_limb(r#in, k, 1)"
    for slot in range(2):
        repeated = "val * slot_limb(r#in, k, 0)"
        new = f"if k == {2 * slot + 1} {{ {repeated} }} else {{ {old} }}"
        owner = case("keccak::a_slot_with_a_limb_past", f"slot_{slot}")
        edit = KECCAK.edit(old, new)
        yield Mutation(f"keccak.val.slot_{slot}.past", (edit,), owner)


def products() -> Iterator[Mutation]:
    """The reduction of `MUL_NATIVE`'s product, term by term."""
    limbs = "[c[0] + c[3], c[1] + c[3] + c[4], c[2] + c[4]]"
    for name, reduced in (
        ("cube_in_limb_0", "[c[0], c[1] + c[3] + c[4], c[2] + c[4]]"),
        ("cube_in_limb_1", "[c[0] + c[3], c[1] + c[4], c[2] + c[4]]"),
        ("fourth_power_in_limb_1", "[c[0] + c[3], c[1] + c[3], c[2] + c[4]]"),
        ("fourth_power_in_limb_2", "[c[0] + c[3], c[1] + c[3] + c[4], c[2]]"),
    ):
        owner = case("memory::a_product_without_a_reduction_term", name)
        edit = Edit(MACHINE, limbs, reduced)
        yield Mutation(f"memory.mul.product.{name}", (edit,), owner)


def words() -> Iterator[Mutation]:
    """The ties between the virtual words and the permutation, dropped on both sides of the reduction."""
    for index in range(36 + 27):
        batched = "add_word(weights, WINDOWS.get(table, w), scale);"
        dropped = f"let scale = if table == OP_KECCAK && w == {index} {{ E::ZERO }} else {{ scale }};"
        edits = (Edit(REDUCTION, batched, f"{dropped} {batched}"),)
        word = index - 36
        if index < 36:
            name, owner = (
                f"output_{index}",
                at("forged::an_output_word", "word", index),
            )
        elif word < 13:
            name, owner = (
                f"flag_{word}",
                at("forged::a_flag_that_is_not", "flag", word),
            )
        else:
            name, owner = f"input_{word}", at("forged::an_input_word", "word", word)
        yield Mutation(f"word.{name}", edits, owner, "lean_vm_core")


def counts() -> Iterator[Mutation]:
    """The count product, column by column, then the verifier's check of it."""
    columns = {name: [cell[0] for cell in cells] for name, cells in CELLS.items()}
    columns["keccak"] = [f"cnt_{i}" for i in range(30)]
    # As rustfmt lays out the one place that builds the count channel.
    listed = "table\n                .count_columns()"
    for table in TABLES:
        for column in [*columns[table.name], "cnt_bc"]:
            keep = f"|&c| table.opcode != {table.opcode} || table.columns[c] != {json.dumps(column)}"
            if column == "cnt_bc":
                owner = case("counts::a_false_fetch", table.name)
            elif table is not KECCAK:
                owner = case("counts::a_false_read", f"{table.name}_{column}")
            elif (cell := int(column.removeprefix("cnt_"))) < 17:
                owner = at("counts::a_false_keccak_read", "cell", cell)
            else:
                owner = at("counts::a_false_keccak_write", "cell", cell - 17)
            yield Mutation(
                f"count.{table.name}.{column}",
                (Edit(LAYOUT, listed, f"{listed}.filter({keep})"),),
                owner,
            )
    yield Mutation(
        "count.product",
        (Edit(BUS, "require(count_root != E::ZERO,", "require(true,"),),
        "forged::a_false_read_at_count_zero",
        "lean_vm_core",
    )


def boundaries() -> Iterator[Mutation]:
    """The first and last state."""
    for part, old, new, test in (
        (
            "start_pc",
            "emit state(1, 1);",
            "emit state(g, 1);",
            "boundary::a_run_from_the_second",
        ),
        (
            "start_fp",
            "emit state(1, 1);",
            "emit state(1, g);",
            "boundary::a_run_from_another",
        ),
        (
            "end_pc",
            "consume state(last_pc, 1);",
            "consume state(g, 1);",
            "boundary::a_run_that_stops",
        ),
        (
            "end_fp",
            "consume state(last_pc, 1);",
            "consume state(last_pc, g);",
            "boundary::a_run_that_ends",
        ),
    ):
        yield Mutation(f"boundary.{part}", (Edit(MACHINE, old, new),), test)


def arrays() -> Iterator[Mutation]:
    """The seed and final count of the memory and the bytecode. A wrong one unbalances
    honest runs and lets no forgery in, so these can only be "honest only"."""
    honest = r"honest::a_step_is_accepted"
    for array, final in (("memory", "mem_final"), ("bytecode", "bytecode_final")):
        seed = f"emit {array}(index, 1,"
        last = f"consume {array}(index, {final},"
        for part, old, new in (
            ("seed", seed, seed.replace("1,", "g,")),
            ("final", last, last.replace(final, "1")),
        ):
            edit = Edit(MACHINE, old, new)
            yield Mutation(f"boundary.{array}.{part}", (edit,), honest)


def programs() -> Iterator[Mutation]:
    """What makes a bytecode a program: the gates and flags the tables take as bits."""
    flags, slot = "keccak_flags_no_mode_has", "a_slot_no_instruction_fills"
    unused = "None | Some([]) => slot(s) == 0"
    for part, condition, owner in (
        (
            "modes",
            "F[KECCAK_FLAG_STATE..KECCAK_FLAGS]) in 1..=1",
            case(flags, "state_and_two"),
        ),
        (
            "out_odd",
            "F[KECCAK_FLAG_OUT_ODD], F[KECCAK_FLAG_TWO..KECCAK_FLAGS]) in 0..=1",
            case(flags, "odd_output_of_two"),
        ),
        (
            "val",
            "F[KECCAK_FLAG_IN_ODD], F[KECCAK_FLAG_VAL]) in 0..=1",
            case(flags, "values_in_the_odd_layout"),
        ),
        (
            "high_bits",
            "F[KECCAK_FLAGS..64]) in 0..=0",
            case(flags, "state_and_a_bit_past_the_flags"),
        ),
        (
            "deref_high_bits",
            "f_pc[1..64], f_fp[1..64]) in 0..=0",
            case(slot, "deref(_fp)?_flag_that_is_no_bit"),
        ),
        ("deref", "f_pc[0], f_fp[0]) in 0..=1", "a_deref_of_two_modes"),
    ):
        edit = Edit(MACHINE, f"program ones({condition};", "")
        yield Mutation(f"program.{part}", (edit,), owner)
    for part, old, new, owner in (
        (
            "leading_slots",
            "_ if s < FIRST_PROGRAM_SLOT => slot(s) == 0",
            "_ if s < FIRST_PROGRAM_SLOT => true",
            case(slot, "(separator|address|count)"),
        ),
        (
            "constant_slots",
            unused,
            "None => slot(s) == 0, Some([]) => true",
            case(slot, "(xor|mul|set|jump)_unused_slot"),
        ),
        (
            "slots_past_the_tuple",
            unused,
            "None => true, Some([]) => slot(s) == 0",
            case(slot, "(deref|keccak)_unused_slot"),
        ),
        (
            "opcode_value",
            "slot(s) == *coefficient",
            "true",
            case(slot, "(two_opcodes|opcode_past_the_tables)"),
        ),
        ("opcode", "None => false", "None => true", case(slot, "no_opcode")),
        ("length", "n.is_power_of_two()\n        && ", "", "a_length_that_is_no_power"),
    ):
        yield Mutation(f"program.{part}", (Edit(BYTECODE, old, new),), owner)


def protocol() -> Iterator[Mutation]:
    """The verifier's own checks: the bus products, the statement and the announced sizes."""
    gkr = "require(claim == poly_eval(&products, combiner),"
    value = "layout.bytecode.evaluate(&bus.bytecode_point)? == bus.bytecode_value"
    rows = "&& table_rows.iter().all(|&rows| rows <= 1 << MAX_TABLE_LOG)"
    memory = "(MIN_LOG_MEMORY as u64..=MAX_LOG_MEMORY as u64).contains(&log_memory)"
    limb = "announced.iter().all(|value| value.c1 == 0 && value.c2 == 0)"
    for part, edit, test in (
        (
            "gkr_layer",
            Edit(BUS, gkr, "require(true,"),
            "forged::an_altered_bus_product",
        ),
        ("bytecode", Edit(PROTOCOL, value, "true"), "forged::a_run_of_another_program"),
        ("rows", Edit(LAYOUT, rows, ""), "forged::rows_past_the_limit"),
        (
            "memory",
            Edit(LAYOUT, memory, "true"),
            case("forged::an_announced_size_out", "memory_past_the_limit"),
        ),
        (
            "high_limb",
            Edit(PROTOCOL, limb, "true"),
            "forged::an_announced_size_with_a_high_limb",
        ),
    ):
        yield Mutation(f"protocol.{part}", (edit,), test, "lean_vm_core")
    loop = "in public_input_lines(words) {"
    bind = "claims.extend(bind_pi_claim(r_pi, public_input, l));"
    for i in range(3):
        skip = f"{loop} if column == layout::MEMORY_{i} {{ continue; }}"
        kept = f"bind_pi_claim(r_pi, public_input, l).into_iter().filter(|c| c.col != verifier::layout::MEMORY_{i})"
        edits = (
            Edit(PROTOCOL, loop, skip),
            Edit(PROVER, bind, f"claims.extend({kept});"),
        )
        owner = "forged::a_public_cell_with_a_top_limb"
        if i < 2:
            owner = at("forged::a_public_input", "limb", i)
        yield Mutation(f"protocol.public_input_{i}", edits, owner, "lean_vm_core")


def carriers() -> Iterator[Mutation]:
    """What ties a second permuting table to its own shared column, dropped on both sides of the proof."""
    source = {
        name: path.replace("leanvm/crates", f"{SECOND}/crates")
        for name, path in {
            "words": REDUCTION,
            "layout": LAYOUT,
            "protocol": PROTOCOL,
            "prover": PROVER,
        }.items()
    }

    def second(rule: str, owner: str, *edits: tuple[str, str, str]) -> Mutation:
        changed = tuple(Edit(source[name], old, new) for name, old, new in edits)
        return Mutation(f"carrier.set.{rule}", changed, owner, "two_carriers")

    batched = "add_word(weights, WINDOWS.get(table, w), scale);"
    # SET declares the complete output followed by its one input word.
    for index in range(26):
        owner = (
            at("forged::an_output_word", "word", index)
            if index < 25
            else "forged::an_input_word"
        )
        dropped = f"let scale = if table == crate::layout::OP_SET && w == {index} {{ E::ZERO }} else {{ scale }};"
        yield second(
            f"word_{index}", owner, ("words", batched, f"{dropped} {batched}")
        )
    located = "claims.iter().filter_map(|claim| claim.on_stack(&layout))"
    skipped = "if column_kind(col) == Kind::Virtual {"
    for column, name in (("PC", "first_spare"), ("O", "last_spare")):
        local = f"layout::machine::set::{column}"
        base = "layout::GLOBAL_COLUMN_BASES[layout::OP_SET]"
        kept = located.replace(
            ".iter()", f".iter().filter(|claim| claim.column != {base} + {local})"
        )
        either = f"if column_kind(col) == Kind::Virtual || col == GLOBAL_COLUMN_BASES[verifier::layout::OP_SET] + verifier::{local} {{"
        yield second(
            f"slot_{column.lower()}",
            case("forged::a_slot_that_is_not", name),
            ("protocol", located, kept),
            ("prover", skipped, either),
        )
    carrier = "state_carrier(table).map(|carrier|"
    yield second(
        "reduction",
        "forged::a_state_off_the_permutation",
        (
            "layout",
            carrier,
            carrier.replace(".map", ".filter(|_| table != OP_SET).map"),
        ),
    )
    placed = "let carrier = layout.placements[reduction.carrier]"
    yield second(
        "slices",
        "forged::slices_off_the_commitment",
        (
            "protocol",
            placed,
            f"if reduction.table == layout::OP_SET {{ continue; }} {placed}",
        ),
        ("prover", "claims: claims.collect()", "claims: claims.skip(1).collect()"),
    )


FAMILIES = (state, fetches, cells, stores, constraints, keccak, words, counts)
FAMILIES += (masks, products, arrays)
FAMILIES += (boundaries, programs, protocol, carriers)


def paths(mutations: list[Mutation]) -> set[str]:
    return {edit.path for mutation in mutations for edit in mutation.edits}


def check(mutation: Mutation, root: Path, originals: dict[str, str]) -> str | None:
    """Apply `mutation` and undo it: why it does not apply, if it does not."""
    try:
        for edit in mutation.edits:
            edit.apply(root)
    except (LookupError, OSError) as error:
        return str(error)
    finally:
        restore(mutation, root, originals)
    return None


def restore(mutation: Mutation, root: Path, originals: dict[str, str]) -> None:
    for edit in mutation.edits:
        if edit.path in originals:
            (root / edit.path).write_text(originals[edit.path])


@dataclass
class Run:
    """One cargo run: its tests by outcome, the failed ones whose forgery was accepted,
    and why it gave no verdict, if it gave none."""

    passed: list[str]
    failed: list[str]
    accepted: list[str]
    error: str = ""
    built: bool = True


# What an accepted forgery leaves on the left of its assertion: no violation, no error.
ACCEPTED = re.compile(r"^\s*left: (\{\}|None)$", re.MULTILINE)
# Release code, but without the link-time optimization a short test never repays.
BUILD = {
    "CARGO_PROFILE_RELEASE_LTO": "off",
    "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": "16",
}


def cargo_test(root: Path, package: str, *arguments: str) -> tuple[int, str, str]:
    workspace, name = WORKSPACES.get(package, ("leanvm", package))
    command = ["cargo", "test", "--release", "--locked", "--no-fail-fast"]
    command += ["-p", name, *TARGETS[package], *arguments]
    # Both workspaces build a lean_vm_core test binary with different tests.
    target = root.parent / "target" / Path(workspace).name
    environment = os.environ | BUILD | {"CARGO_TARGET_DIR": str(target)}
    done = subprocess.run(
        command,
        check=False,
        cwd=root / workspace,
        env=environment,
        capture_output=True,
        text=True,
    )
    return done.returncode, done.stdout, done.stderr


def run_tests(root: Path, package: str) -> Run:
    # Built apart, so a compile error is never taken for a failed test.
    code, _, stderr = cargo_test(root, package, "--no-run")
    if code != 0:
        errors = [line for line in stderr.splitlines() if line.startswith("error")]
        return Run([], [], [], "\n".join(errors[:3]) or stderr[-500:], built=False)
    code, stdout, stderr = cargo_test(root, package, "--", *FILTERS[package])
    outcomes = re.findall(r"^test (\S+) \.\.\. (ok|FAILED)$", stdout, re.MULTILINE)
    passed = [name for name, outcome in outcomes if outcome == "ok"]
    failed = [name for name, outcome in outcomes if outcome == "FAILED"]
    sections = re.split(r"^---- (\S+) stdout ----$", stdout, flags=re.MULTILINE)[1:]
    reports = zip(sections[::2], sections[1::2], strict=True)
    accepted = [name for name, report in reports if ACCEPTED.search(report)]
    error = stderr[-500:] if code != 0 and not failed else ""
    return Run(passed, failed, accepted, error)


def judge(mutation: Mutation, run: Run) -> str:
    if not run.built:
        return "no build"
    if run.error:
        return "no verdict"
    names = [*run.passed, *run.failed]
    owners = {name for name in names if re.search(mutation.test, name)}
    owned = owners & set(run.failed)
    if mutation.rule in HONEST_ONLY:
        only = owned == owners and not run.accepted
        return "honest only" if only else "other verdict"
    if owned and (mutation.rule in ANY_VERDICT or owners <= set(run.accepted)):
        return "caught"
    if owned:
        return "other verdict"
    return "elsewhere" if run.failed else "survived"


def fingerprint(mutation: Mutation, sources: str) -> str:
    return hashlib.sha256(f"{sources}{mutation!r}".encode()).hexdigest()


def digest(root: Path) -> str:
    """The digest of every source the tests build."""
    total = hashlib.sha256()
    for path in sorted(root.rglob("*")):
        if path.suffix in {".rs", ".toml", ".lock"} and path.is_file():
            total.update(str(path.relative_to(root)).encode() + path.read_bytes())
    return total.hexdigest()


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--only", default="", help="regex over the rules")
    parser.add_argument(
        "--check", action="store_true", help="apply the edits, no build"
    )
    parser.add_argument("--list", action="store_true", help="name the rules")
    parser.add_argument("--report", type=Path, help="write the outcomes as JSON")
    parser.add_argument(
        "--workdir", type=Path, default=WORKDIR, help="where the copy and its builds go"
    )
    return parser.parse_args()


def main() -> int:
    logging.basicConfig(level=logging.INFO, format="%(message)s", stream=sys.stdout)
    args = parse_args()
    every = [mutation for family in FAMILIES for mutation in family()]
    selected = [mutation for mutation in every if re.search(args.only, mutation.rule)]
    if args.list:
        for mutation in selected:
            LOGGER.info("%s", mutation.rule)
        return 0
    if args.check:
        # Apart from a campaign that may be running.
        with tempfile.TemporaryDirectory() as temporary:
            return int(prepare(selected, Path(temporary) / "repository") is None)
    workdir = args.workdir.resolve()
    workdir.mkdir(parents=True, exist_ok=True)
    with (workdir / "lock").open("w") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            LOGGER.error("another campaign runs in %s", workdir)
            return 1
        root = workdir / "repository"
        originals = prepare(selected, root)
        return (
            1 if originals is None else mutate(selected, root, originals, args.report)
        )


def prepare(selected: list[Mutation], root: Path) -> dict[str, str] | None:
    """Copy the repository to `root`: the text of each file `selected` edits, or None if
    an edit does not apply."""
    # A copy left by an interrupted campaign may hold a mutation.
    shutil.rmtree(root, ignore_errors=True)
    shutil.copytree(REPOSITORY, root, ignore=SKIPPED)
    present = [path for path in paths(selected) if (root / path).is_file()]
    originals = {path: (root / path).read_text() for path in present}
    broken = {m.rule: why for m in selected if (why := check(m, root, originals))}
    for rule, why in broken.items():
        LOGGER.error("does not apply: %s: %s", rule, why)
    LOGGER.info("%d of %d edits apply", len(selected) - len(broken), len(selected))
    return None if broken else originals


def resumed(report: Path | None, sources: str) -> dict[str, dict]:
    """The recorded outcomes, by fingerprint; one that is no verdict is run again."""
    if not report or not report.is_file():
        return {}
    records = json.loads(report.read_text())
    return {
        record["fingerprint"]: record
        for record in records
        if record["sources"] == sources and record["outcome"] != "no verdict"
    }


def unowned(selected: list[Mutation], names: list[str]) -> list[str]:
    """The rules whose pattern names no test."""
    return [m.rule for m in selected if not any(re.search(m.test, n) for n in names)]


def mutate(
    selected: list[Mutation],
    root: Path,
    originals: dict[str, str],
    report: Path | None,
) -> int:
    sources = digest(root)
    done = resumed(report, sources)
    results = []
    # The rules that need no proof first.
    for package in TARGETS:
        of_package = [m for m in selected if m.package == package]
        known = [m for m in of_package if fingerprint(m, sources) in done]
        results += [done[fingerprint(m, sources)] for m in known]
        waiting = [m for m in of_package if m not in known]
        LOGGER.info("%s: %d recorded, %d to run", package, len(known), len(waiting))
        if not waiting:
            continue
        baseline = run_tests(root, package)
        if baseline.failed or baseline.error or not baseline.passed:
            LOGGER.error("%s fails unmutated: %s", package, baseline)
            return 1
        LOGGER.info("%s unmutated: %d passed", package, len(baseline.passed))
        if nameless := unowned(waiting, baseline.passed):
            LOGGER.error("no test is named for: %s", ", ".join(nameless))
            return 1
        times = []
        for mutation in waiting:
            start = time.monotonic()
            try:
                for edit in mutation.edits:
                    edit.apply(root)
                run = run_tests(root, package)
            finally:
                restore(mutation, root, originals)
            outcome = judge(mutation, run)
            times.append(time.monotonic() - start)
            LOGGER.info("%-13s %s (%.0fs)", outcome, mutation.rule, times[-1])
            if len(times) == 10:
                left = statistics.median(times) * (len(waiting) - 10) / 60
                LOGGER.info("%s: about %.0f minutes left", package, left)
            record = {"outcome": outcome, "sources": sources}
            record["fingerprint"] = fingerprint(mutation, sources)
            record = {**asdict(mutation), **asdict(run), **record}
            results.append(record)
            done[record["fingerprint"]] = record
            # Written after each run, so an interrupted campaign keeps its outcomes.
            if report:
                partial = report.with_suffix(".partial")
                partial.write_text(json.dumps(list(done.values()), indent=1))
                partial.replace(report)
    tally = collections.Counter(record["outcome"] for record in results)
    LOGGER.info("%d rules: %s", len(results), dict(tally))
    missed = [r for r in results if r["outcome"] not in ("caught", "honest only")]
    for record in missed:
        LOGGER.info("%-13s %s %s", record["outcome"], record["rule"], record["error"])
    return int(bool(missed))


if __name__ == "__main__":
    sys.exit(main())

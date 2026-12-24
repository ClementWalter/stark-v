#!/usr/bin/env -S uv run
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Disable one native verifier check at a time and record which test turns red.

A native check is a line of Rust the verifier runs outside any AIR: a comparison of
public data, a proof-shape count, a sum that must cancel. Every mutation edits a copy
of the repository under target/mutation-native, never the repository itself, builds
one test target in release mode and runs it. The `air.*` family removes one AIR rule
the same way, to calibrate the run-time rule probe against a real proof. The outcomes:

caught        every test that owns the check failed, and its output shows that the
              verifier accepted the forgery
own assertion every owner failed on its own assertion, which pins an error and does
              not show whether the forgery was accepted or refused by a later check
other verdict an owner passed, or failed outside its assertion (a panic on the way)
honest broken a test of an honest run failed: the edit is more than a missing check
elsewhere     only tests that do not own the check failed
survived      owners are named and every test passed
no test       no test owns the check and none failed: the check is not tested
timed out     the tests ran three times longer than unmutated and were stopped
no build      the mutated code does not compile: nothing was tested
no verdict    cargo failed and no test did, or the suite fails unmutated

"caught" and "own assertion" are kills. A mutation runs its owners and the honest
tests of its suite; one without owner runs the whole suite. A campaign resumes from
its report: a mutation whose edits and sources are those of a recorded outcome is not
run again, and its outcome is printed again. The log ends with one line per rule,
kills first, then the tally.

Usage::

    uv run tools/mutate_native.py --check             # edits apply, owners exist
    uv run tools/mutate_native.py --list
    uv run tools/mutate_native.py --only '^native\\.public'
    uv run tools/mutate_native.py --skip recursive_proof --shard 0/2

The checks of a recursion proof need one proof of the universal AIR. This makes it
once, keeps it in the folder, and reads it back for every removed check::

    STARK_V_RECURSION_PROOF_CACHE_DIR="$PWD/target/mutation-native/proofs" \\
        uv run tools/mutate_native.py --only '^native\\.recursive_proof' \\
        --features parallel --timeout 14400
"""

from __future__ import annotations

import argparse
import collections
import contextlib
import fcntl
import hashlib
import json
import logging
import os
import re
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import time
from collections.abc import Iterator
from dataclasses import asdict, dataclass, field, replace
from pathlib import Path

LOGGER = logging.getLogger("mutate_native")
REPOSITORY = Path(__file__).resolve().parents[1]
WORKDIR = REPOSITORY / "target/mutation-native"
# Skipped at any depth, and at the top only. `external` is linked, never copied.
SKIPPED = {"target", ".git"}
SKIPPED_AT_TOP = {".trunk", "external", "leanvm"}
PACKAGES = {
    "prover": "crates/prover",
    "continuation": "crates/continuation",
    "recursion": "crates/recursion",
    "stark-v-sdk": "crates/sdk",
}

PUBLIC = "crates/prover/src/public_checks.rs"
VERIFIER = "crates/prover/src/verifier.rs"
SHAPE = "crates/prover/src/proof_shape.rs"
SECURITY = "crates/prover/src/security.rs"
POSEIDON2 = "crates/prover/src/poseidon2_precompile.rs"
PRECOMPILE = "crates/prover/src/precompile.rs"
PROGRAM = "crates/prover/src/program_binding.rs"
CONTINUATION = "crates/continuation/src/lib.rs"
ROOT = "crates/recursion/src/root.rs"
ROOT_EXECUTION = "crates/recursion/src/root_execution.rs"
TREE = "crates/recursion/src/tree.rs"
RECURSIVE = "crates/recursion/src/recursive_proof.rs"
SCHEMA = "crates/air/src/schema.rs"
DEFINE_AIR = "crates/stwo-macros/src/define_air.rs"
AIR_FNS = "crates/stwo-macros/src/air_fns.rs"


@dataclass(frozen=True)
class Edit:
    """Replace `old` by `new`. `old` occurs exactly once in the file, or exactly once
    in the item that `within` opens."""

    path: str
    old: str
    new: str
    within: str = ""

    def apply(self, root: Path) -> None:
        path = root / self.path
        text = path.read_text()
        start, end = 0, len(text)
        if self.within:
            if text.count(self.within) != 1:
                raise LookupError(f"{self.path} does not hold {self.within!r} once")
            start = text.index(self.within)
            # An item ends at the first closing brace of its own indentation.
            line = text[text.rfind("\n", 0, start) + 1 : start]
            indent = len(line) - len(line.lstrip(" "))
            close = text.find("\n" + " " * indent + "}\n", start)
            end = close + 1 if close >= 0 else len(text)
        found = text.count(self.old, start, end)
        if found != 1:
            raise LookupError(f"{self.path} holds {self.old!r} {found} times")
        at = text.index(self.old, start, end)
        path.write_text(text[:at] + self.new + text[at + len(self.old) :])


@dataclass(frozen=True)
class Suite:
    """One cargo test run: a package, its test targets, the name filters of its tests,
    and how many of them run at once (0: as many as cores)."""

    package: str
    targets: tuple[str, ...]
    filters: tuple[str, ...] = ()
    threads: int = 0
    # What an owner prints when the honest run it also makes is refused.
    broken: str = ""
    # Cargo features of the package, for a machine that proves with them.
    features: str = ""


@dataclass(frozen=True)
class Mutation:
    """A check taken out. `test` is a pattern over the names of the tests that own it,
    or None when no test does. `shown` is what an owner prints when the forgery is
    accepted, beyond ACCEPTED. `note` is the forgery a missing owner would need."""

    rule: str
    edits: tuple[Edit, ...]
    test: str | None
    suite: str
    shown: str = ""
    note: str = ""


FORGED = (
    "forged_memory_root",
    "forged_program_row",
    "forged_program_word",
    "forged_public_input_word",
)
EMPTY_PROOF = (
    "recursive_proof::tests::empty_proof_binds_every_public_claim_and_stark_region"
)
SUITES = {
    "public": Suite("prover", ("--lib",), ("public_checks::tests::",)),
    "verifier": Suite("prover", ("--lib",), ("verifier::tests::",)),
    "queries": Suite("prover", ("--lib",), ("proof_shape::tests::",)),
    "poseidon2": Suite("prover", ("--lib",), ("poseidon2_precompile::tests::",)),
    "precompile": Suite("prover", ("--lib",), ("precompile::tests::",)),
    "public_e2e": Suite("prover", ("--test", "public_checks")),
    "shape": Suite("prover", ("--test", "proof_shape")),
    "access_chain": Suite("prover", ("--test", "forged_access_chain")),
    "preprocessing": Suite(
        "prover",
        ("--test", "integration"),
        (
            "test_verify_rejects_mismatched_preprocessing_commitment",
            "test_prove_verify_mulhu_alias",
        ),
    ),
    "program": Suite("prover", ("--test", "program_binding")),
    "security": Suite("stark-v-sdk", ("--lib",), ("tests::test_secure_pcs_config",)),
    "chain": Suite("continuation", ("--lib",)),
    "segments": Suite("continuation", ("--test", "segmented_run")),
    "execution": Suite("continuation", ("--test", "execution")),
    "root": Suite("recursion", ("--lib",), ("root::tests::",)),
    "root_execution": Suite("recursion", ("--lib",), ("root_execution::tests::",)),
    "tree": Suite("recursion", ("--lib",), ("tree::tests::tree_plan",)),
    # One proof of the universal AIR: tens of GiB, so alone. With
    # STARK_V_RECURSION_PROOF_CACHE_DIR the test reads a proof made elsewhere.
    "recursive_proof": Suite(
        "recursion", ("--lib",), (EMPTY_PROOF,), threads=1, broken=r"left: \[false"
    ),
    "air_trees": Suite(
        "prover", tuple(part for name in FORGED for part in ("--test", name))
    ),
    # Forged runs that the probe of `tools/mutate.py` judges too.
    "calibration": Suite("prover", ("--test", "rule_campaign"), ("calibration::",)),
}


def never(path: str, condition: str, within: str = "") -> Edit:
    """The `if` that returns an error on `condition` no longer fires."""
    guarded = f"({condition})" if " || " in condition else condition
    return Edit(path, f"if {condition} {{", f"if false && {guarded} {{", within)


def drop(path: str, text: str, within: str = "") -> Edit:
    return Edit(path, text, "", within)


def case(test: str, *names: str) -> str:
    """The cases of `test` with these names, whatever their numbers."""
    return rf"{test}::case_\d+_(?:{'|'.join(names)})$"


def public() -> Iterator[Mutation]:
    tests = "public_checks::tests::"
    words = (
        ("initial_pc", 'words("initial program counter", &[data.initial_pc])?;', ""),
        ("final_pc", 'words("final program counter", &[data.final_pc])?;', ""),
        ("clock", 'words("cycle count", &[data.clock])?;', ""),
        ("journal_count", 'words("journal count", &[data.journal_count])?;', ""),
        (
            "journal_timestamp",
            'words("journal timestamp", &[data.journal_last_clock])?;',
            "",
        ),
        (
            "register_timestamp",
            'words("register timestamp", &data.reg_last_clock)?;',
            "",
        ),
        ("program_root", 'words("program root", &program)?;', "let _ = program;"),
        (
            "initial_root",
            'words("initial memory root", &initial_rw)?;',
            "let _ = initial_rw;",
        ),
        (
            "final_root",
            'words("final memory root", &final_rw)?;',
            "let _ = final_rw;",
        ),
        (
            "initial_journal",
            'words("initial journal", &data.initial_public_io_state)?;',
            "",
        ),
        (
            "final_journal",
            'words("final journal", &data.final_public_io_state)?;',
            "",
        ),
        (
            "output_timestamp",
            'words("output timestamp", &[word.clock])?;',
            "let _ = word;",
        ),
    )
    alias = f"{tests}an_alias_of_a_field_element_is_rejected"
    for name, old, new in words:
        edit = Edit(PUBLIC, old, new)
        yield Mutation(
            f"native.public.canonical.{name}", (edit,), case(alias, name), "public"
        )
    roots = "let roots = [data.program_root, data.initial_rw_root, data.final_rw_root];"
    missing = f"{tests}a_missing_root_is_rejected"
    for name, root in (
        ("program", "data.program_root"),
        ("initial_memory", "data.initial_rw_root"),
        ("final_memory", "data.final_rw_root"),
    ):
        # A missing root reads as the zero root.
        edit = Edit(PUBLIC, roots, roots.replace(root, f"{root}.or(Some([0; 8]))"))
        yield Mutation(
            f"native.public.missing_root.{name}", (edit,), case(missing, name), "public"
        )
    x0 = "if data.initial_regs[0] != 0 || data.final_regs[0] != 0 {"
    late = ".into_iter()\n        .chain(output_clocks)"
    layout = "if ordered && aligned && in_range &&"
    output = "if io.output_words.len() as u64 == count && contiguous {"
    layouts = f"{tests}another_io_layout_is_rejected"
    outputs = f"{tests}malformed_output_words_are_rejected"
    late_access = f"{tests}an_access_after_the_last_cycle_is_rejected"
    for name, edit, test in (
        (
            "canonical.call",
            drop(PUBLIC, "    check_canonical(data)?;\n"),
            f"{alias}::|{missing}::",
        ),
        (
            "io_layout.call",
            drop(PUBLIC, "    check_io_layout(io)?;\n"),
            f"{layouts}::",
        ),
        (
            "output.call",
            Edit(PUBLIC, "    check_output_words(io)\n}", "    Ok(())\n}"),
            f"{outputs}::",
        ),
        (
            "final_pc",
            never(PUBLIC, "data.final_pc >= JUMP_ADDRESS_LIMIT"),
            f"{tests}a_final_pc_past_the_limit_is_rejected::",
        ),
        (
            "x0.initial",
            Edit(PUBLIC, x0, "if data.final_regs[0] != 0 {"),
            case(f"{tests}a_nonzero_x0_is_rejected", "initial"),
        ),
        (
            "x0.final",
            Edit(PUBLIC, x0, "if data.initial_regs[0] != 0 {"),
            case(f"{tests}a_nonzero_x0_is_rejected", "at_exit"),
        ),
        (
            "late_access.registers",
            Edit(PUBLIC, late, late.replace(".chain", ".take(0)\n        .chain")),
            case(late_access, "register"),
        ),
        (
            "late_access.outputs",
            Edit(PUBLIC, ".chain(output_clocks)", ".chain(output_clocks.take(0))"),
            case(late_access, "output"),
        ),
        (
            "io_layout.ordered",
            Edit(PUBLIC, layout, "if aligned && in_range &&"),
            case(layouts, "input_overlaps_the_output_length", "input_after_the_output"),
        ),
        (
            "io_layout.aligned",
            Edit(PUBLIC, layout, "if ordered && in_range &&"),
            case(layouts, "misaligned_input", "misaligned_output"),
        ),
        (
            "io_layout.in_range",
            Edit(PUBLIC, layout, "if ordered && aligned &&"),
            case(layouts, "output_past_the_address_limit"),
        ),
        (
            "io_layout.data_follows_length",
            Edit(
                PUBLIC,
                "in_range && io.output_data_addr == io.output_len_addr + WORD_BYTES {",
                "in_range {",
            ),
            case(layouts, "gap_before_the_output_data"),
        ),
        (
            "input_canonical",
            never(PUBLIC, "!io.input_is_canonical()"),
            f"{tests}an_input_length_other_than_the_length_word_is_rejected$",
        ),
        (
            "output.length_word",
            Edit(
                PUBLIC,
                "Some(length) if length.value == io.output_len => {",
                "Some(_) => {",
            ),
            case(outputs, "length_word_disagrees"),
        ),
        (
            "output.no_words",
            Edit(PUBLIC, "None if io.output_len == 0 => 0,", "None => 0,"),
            case(outputs, "length_without_words"),
        ),
        (
            "output.count",
            Edit(PUBLIC, output, "if contiguous {"),
            case(outputs, "missing_data_word"),
        ),
        (
            "output.contiguous",
            Edit(PUBLIC, output, "if io.output_words.len() as u64 == count {"),
            case(outputs, "repeated_address", "aliased_address"),
        ),
    ):
        yield Mutation(f"native.public.{name}", (edit,), test, "public")


def verifier() -> Iterator[Mutation]:
    tests = "verifier::tests::"
    rows = "Some(rows) if rows < u64::from(M31_MODULUS) => Ok(()),"
    overflow = f"{rows}\n        _ => Err(VerificationError::TraceTooLarge),"
    refused = (
        "Some(rows) if rows >= u64::from(M31_MODULUS) => "
        "Err(VerificationError::TraceTooLarge),\n        _ => Ok(()),"
    )
    rejects = f"{tests}clock_range_rejects"
    outside = f"{tests}terms_outside_the_vm_tables_count"
    tables = (
        f"{tests}a_relation_with_as_many_terms_as_the_field_order_is_refused$"
        f"|{tests}a_tree_table_at_the_domain_limit_is_refused::"
    )
    bound = "if terms < u64::from(M31_MODULUS) {"
    visit = "components.visit_components(&claimed_sum, &mut counts);"
    for name, edit, test in (
        (
            "clock.segment",
            never(VERIFIER, "clock > MAX_SEGMENT_CLOCK"),
            case(rejects, "segment_too_long"),
        ),
        (
            "clock.rows",
            Edit(VERIFIER, rows, "Some(_) => Ok(()),"),
            case(rejects, "rows_reach_the_field"),
        ),
        (
            "clock.overflow",
            Edit(VERIFIER, overflow, refused),
            case(rejects, "log_size_overflows"),
        ),
        (
            "terms.bound",
            Edit(VERIFIER, bound, bound.replace("if ", "if true || ")),
            f"{tables}|{outside}::",
        ),
        (
            "terms.public",
            Edit(VERIFIER, "saturating_add(public_terms)", "saturating_add(0)"),
            case(outside, "public_terms"),
        ),
        (
            "terms.poseidon2",
            Edit(
                VERIFIER,
                "log_size: poseidon2_log_size,",
                "log_size: poseidon2_log_size.min(0),",
            ),
            case(outside, "poseidon2_table", "poseidon2_size_overflows"),
        ),
        (
            "terms.vm_tables",
            Edit(VERIFIER, visit, visit.replace("counts", "TermCounts::default()")),
            tables,
        ),
        (
            "terms.size_overflow",
            Edit(VERIFIER, ".unwrap_or(u64::MAX);", ".unwrap_or(0);"),
            case(outside, "poseidon2_size_overflows"),
        ),
    ):
        yield Mutation(f"native.verifier.{name}", (edit,), test, "verifier")

    clock = "check_clock_range(vm.public_data.clock, &vm.claim.component_log_sizes())?;"
    yield Mutation(
        "native.verifier.clock.call",
        (drop(VERIFIER, clock),),
        "the_verifier_bounds_the_segment_clock$",
        "public_e2e",
    )
    yield Mutation(
        "native.verifier.public_data.call",
        (drop(VERIFIER, "check_public_data(&vm.public_data)?;"),),
        "the_verifier_checks_public_data::",
        "public_e2e",
    )

    claim = "a_claim_of_another_shape_is_refused"
    stark = "a_stark_proof_of_another_shape_is_refused"
    sums = "if !sums.chain([*shared_relation_sum])"
    fixed = (
        "check_fixed_columns(&components.verifiers(), &preprocessing.log_sizes, 0)?;"
    )
    vm_stark = (
        "    verify_stark(\n        &components.verifiers(),\n        &mut vm_channel,\n"
        "        &mut vm_commitment_scheme,\n        vm.stark_proof,\n    )?;\n"
    )
    for name, edit, test in (
        (
            "claim.component_sums",
            Edit(VERIFIER, sums, f"{sums}.skip(COMPONENT_COUNT)"),
            case(claim, "non_canonical_component_sum"),
        ),
        (
            "claim.shared_sum",
            Edit(VERIFIER, sums, f"{sums}.take(COMPONENT_COUNT)"),
            case(claim, "non_canonical_sum"),
        ),
        (
            "claim.fixed_columns",
            drop(VERIFIER, fixed),
            case(claim, "another_fixed_table_size"),
        ),
        (
            "claim.interaction_sizes",
            never(VERIFIER, "*log_sizes != expected"),
            case(
                claim,
                "no_interaction_sizes",
                "one_interaction_size_missing",
                "one_interaction_size_more",
                "another_interaction_size",
            ),
        ),
        (
            "vm_stark",
            drop(VERIFIER, vm_stark),
            case(
                stark,
                "configuration",
                "one_commitment_more",
                "one_decommitment_missing",
                "one_sampled_tree_missing",
                "one_queried_tree_missing",
                "one_composition_sample_missing",
                "one_composition_query_missing",
                "one_point_missing",
                "two_coefficients",
                "overstated_last_layer",
                "non_canonical_sample",
                "non_canonical_query",
                "non_canonical_fri_value",
            )
            + "|an_opening_of_another_length_is_refused::",
        ),
    ):
        yield Mutation(f"native.verifier.{name}", (edit,), test, "shape")

    total = "!(shared_relation_sum + poseidon2_verifier.claimed_sum()).is_zero()"
    yield Mutation(
        "native.verifier.lookup_total",
        (never(VERIFIER, total),),
        "test_full_proof_rejects_a_(?:register_read|final_register|committed_word"
        "|commit_selector|load_linked)",
        "access_chain",
    )
    root = "*proof_preprocessing_root != verifier_preprocessing_root"
    yield Mutation(
        "native.verifier.preprocessing_root",
        (never(VERIFIER, root),),
        "test_verify_rejects_mismatched_preprocessing_commitment$",
        "preprocessing",
    )
    terms = (
        "    check_term_counts(\n        vm.claim.component_log_sizes(),\n"
        "        poseidon2_log_size,\n        vm.public_data.term_count(),\n    )?;\n"
    )
    claimed = "shared_relation_sum != vm.interaction_claim.shared_relation_sum"
    grind = "!channel.verify_pow_nonce(INTERACTION_POW_BITS, proof.pow_nonce)"
    in_channel = "pub(crate) fn verify_joint_interaction_in_channel<C>("
    for name, edit, note in (
        (
            "terms.call",
            Edit(VERIFIER, terms, "    let _ = poseidon2_log_size;\n"),
            (
                "a proof whose claim and interaction sizes state a table of 2^29 rows: "
                "TooManyTerms expected from verify_rv32im"
            ),
        ),
        (
            "shared_sum_claim",
            never(VERIFIER, claimed),
            (
                "interaction_claim.shared_relation_sum set to another canonical value: "
                "InvalidSharedRelationClaim expected"
            ),
        ),
        (
            "joint_pow",
            never(PRECOMPILE, grind, in_channel),
            (
                "a segment proof made with a joint nonce that fails the grind: a nonce "
                "changed after proving also moves the transcript"
            ),
        ),
    ):
        yield Mutation(f"native.verifier.{name}", (edit,), None, "shape", note=note)


def shape() -> Iterator[Mutation]:
    claim = "a_claim_of_another_shape_is_refused"
    stark = "a_stark_proof_of_another_shape_is_refused"
    opening = "an_opening_of_another_length_is_refused"
    sizes = (
        "            .eq(expected)\n        {\n"
        "            return Err(ProofShapeError::ColumnSizes { tree });"
    )
    degree = (
        "        .ok_or(ProofShapeError::TraceSize {\n"
        "            log_size: log_degree,\n        })?;"
    )
    samples = 'check_column("samples", tree, column, points.len(), actual)?;'
    queried = "            positions.len(),\n            values.len(),\n        )?;"
    upstream = (
        "check_columns called on trees that differ from the components: every "
        "caller compares the claim with the AIR first"
    )
    for name, edit, test, note in (
        (
            "trace_size.empty",
            Edit(SHAPE, "(1..=largest)", "(0..=largest)"),
            case(claim, "empty_poseidon2_trace"),
            "",
        ),
        (
            "trace_size.huge",
            Edit(SHAPE, "(1..=largest)", "(1..=largest.max(u32::MAX))"),
            case(claim, "huge_poseidon2_trace"),
            "",
        ),
        (
            "columns.fixed",
            Edit(
                SHAPE,
                "check_fixed_columns(components, fixed, blowup)?;",
                "let _ = fixed;",
            ),
            None,
            upstream,
        ),
        (
            "columns.tree_count",
            drop(
                SHAPE,
                'check_count("committed traces", bounds.len(), scheme.trees.len())?;',
            ),
            None,
            upstream,
        ),
        (
            "columns.sizes",
            Edit(
                SHAPE,
                sizes,
                sizes.replace("\n        {", "\n            && false\n        {"),
            ),
            None,
            upstream,
        ),
        (
            "fixed_columns",
            Edit(
                SHAPE,
                "fixed.get(index) != Some(&(size + blowup)))",
                "false && fixed.get(index) != Some(&(size + blowup)))",
            ),
            case(claim, "another_fixed_table_size"),
            "",
        ),
        (
            "config",
            never(SHAPE, "proof.config != config"),
            case(stark, "configuration"),
            "",
        ),
        (
            "count.commitments",
            drop(SHAPE, 'check_count("commitments", trees, proof.commitments.len())?;'),
            case(stark, "one_commitment_more"),
            "",
        ),
        (
            "count.sampled_trees",
            drop(
                SHAPE,
                'check_count("sampled trees", trees, proof.sampled_values.len())?;',
            ),
            case(stark, "one_sampled_tree_missing"),
            "",
        ),
        (
            "count.queried_trees",
            drop(
                SHAPE,
                'check_count("queried trees", trees, proof.queried_values.len())?;',
            ),
            case(stark, "one_queried_tree_missing"),
            "",
        ),
        (
            "count.decommitments",
            drop(
                SHAPE,
                'check_count("decommitments", trees, proof.decommitments.len())?;',
            ),
            case(stark, "one_decommitment_missing"),
            "",
        ),
        (
            "sampled_columns",
            drop(SHAPE, '("sampled columns", proof.sampled_values[tree].len()),'),
            case(stark, "one_composition_sample_missing"),
            "",
        ),
        (
            "queried_columns",
            drop(SHAPE, '("queried columns", proof.queried_values[tree].len()),'),
            case(
                stark,
                "one_composition_query_missing",
                "a_query_column_in_an_empty_tree",
            ),
            "",
        ),
        (
            "empty_tree_witness",
            never(SHAPE, "committed.height == 0 && witness != 0"),
            case(stark, "a_witness_for_an_empty_tree"),
            "",
        ),
        (
            "composition_domain",
            never(SHAPE, "split + blowup > MAX_CIRCLE_DOMAIN_LOG_SIZE"),
            None,
            (
                "a claim and interaction sizes that state a table of 2^30 rows, so that "
                "the composition domain passes 2^31: TraceSize expected"
            ),
        ),
        (
            "samples",
            Edit(SHAPE, samples, "let _ = actual;"),
            case(stark, "one_point_missing"),
            "",
        ),
        (
            "fri.layers",
            Edit(
                SHAPE,
                'check_count("inner FRI layers", layers, proof.inner_layers.len())?;',
                "let _ = layers;",
            ),
            case(opening, "one_layer_missing"),
            "",
        ),
        (
            "fri.last_layer_count",
            Edit(
                SHAPE,
                'check_count("last-layer coefficients", expected, coefficients.len())?;',
                "let _ = expected;",
            ),
            case(stark, "two_coefficients"),
            "",
        ),
        (
            "fri.last_layer_length",
            never(
                SHAPE, "proof.last_layer_poly != LinePoly::new(coefficients.to_vec())"
            ),
            case(stark, "overstated_last_layer"),
            "",
        ),
        (
            "fri.degree",
            Edit(SHAPE, degree, "        .unwrap_or(0);"),
            None,
            "a Poseidon2 claim of log size 1, below one fold step: TraceSize expected",
        ),
        (
            "canonical.samples",
            Edit(
                SHAPE,
                '("sampled values", samples.',
                '("sampled values", true || samples.',
            ),
            case(stark, "non_canonical_sample"),
            "",
        ),
        (
            "canonical.queries",
            Edit(
                SHAPE,
                '("queried values", queried.',
                '("queried values", true || queried.',
            ),
            case(stark, "non_canonical_query"),
            "",
        ),
        (
            "canonical.fri",
            Edit(
                SHAPE,
                '"FRI values",\n            layers',
                '"FRI values",\n            true || layers',
            ),
            case(stark, "non_canonical_fri_value"),
            "",
        ),
        (
            "pow",
            never(
                SHAPE, "!channel.verify_pow_nonce(config.pow_bits, proof.proof_of_work)"
            ),
            None,
            (
                "proof_of_work changed after proving: no test alters it, and stwo's own "
                "verify repeats the check"
            ),
        ),
        (
            "queried_values.count",
            Edit(SHAPE, queried, queried.replace("positions.len()", "values.len()")),
            case(opening, "one_query_value_missing", "one_query_value_more"),
            "",
        ),
    ):
        yield Mutation(f"native.shape.{name}", (edit,), test, "shape", note=note)

    agree = ".any(|values| values[index] != values[earlier])"
    yield Mutation(
        "native.shape.queried_values.agree",
        (Edit(SHAPE, agree, agree.replace("values[index]", "false && values[index]")),),
        case("proof_shape::tests::queries_at_one_position_agree", "different"),
        "queries",
    )
    hashes = "poseidon2_precompile::tests::a_hash_with_a_non_canonical_word_is_refused"
    layer = (
        "core::iter::once(&layer.commitment).chain(&layer.decommitment.hash_witness)"
    )
    witness = ".flat_map(|opening| &opening.hash_witness)"
    for name, edit, test in (
        (
            "canonical_hashes.call",
            drop(SHAPE, "    check_canonical_hashes(proof)?;\n"),
            f"{hashes}::",
        ),
        (
            "canonical_hashes.commitments",
            Edit(
                SHAPE,
                "proof.commitments.iter().chain(",
                "proof.commitments.iter().take(0).chain(",
            ),
            case(hashes, "commitment"),
        ),
        (
            "canonical_hashes.tree_witness",
            Edit(SHAPE, witness, witness.replace("hash_witness", "hash_witness[..0]")),
            case(hashes, "tree_witness"),
        ),
        (
            "canonical_hashes.fri_commitment",
            Edit(SHAPE, layer, layer.replace(".chain", ".take(0).chain")),
            case(hashes, "fri_commitment"),
        ),
        (
            "canonical_hashes.fri_witness",
            Edit(SHAPE, layer, layer.replace("hash_witness", "hash_witness[..0]")),
            case(hashes, "fri_witness"),
        ),
        (
            "stwo_verify",
            Edit(
                SHAPE,
                "Ok(verify(components, channel, scheme, proof)?)",
                "let _ = proof;\n    Ok(())",
            ),
            "poseidon2_precompile::tests::forged_poseidon2_shared_sum_is_rejected$",
        ),
    ):
        yield Mutation(f"native.shape.{name}", (edit,), test, "poseidon2")


def security() -> Iterator[Mutation]:
    pins = (
        "tests::test_secure_pcs_config_(?:matches_expected_parameters|security_bits)$"
    )
    for name, old, weaker in (
        ("pow_bits", "pub const PCS_POW_BITS: u32 = 16;", 1),
        ("log_blowup", "pub const FRI_LOG_BLOWUP_FACTOR: u32 = 1;", 2),
        ("query_count", "pub const FRI_QUERY_COUNT: usize = 193;", 1),
        ("fold_step", "pub const FRI_FOLD_STEP: u32 = 4;", 1),
        ("last_layer", "pub const FRI_LOG_LAST_LAYER_DEGREE_BOUND: u32 = 0;", 1),
    ):
        # A parameter, not a check: its tests pin the value and accept no forgery.
        edit = Edit(SECURITY, old, re.sub(r"= \d+;", f"= {weaker};", old))
        yield Mutation(f"native.security.{name}", (edit,), pins, "security")


def poseidon2() -> Iterator[Mutation]:
    claim = "a_claim_of_another_shape_is_refused"
    stark = "a_stark_proof_of_another_shape_is_refused"
    bound = "pub(crate) fn verify_bound("
    size = "    check_trace_log_size(proof.claim.log_size, config.fri_config)?;\n"
    table_stark = (
        "        verify_stark(\n            &[&component],\n            &mut self.channel,\n"
        "            &mut self.commitment_scheme,\n            self.proof.stark_proof,\n"
        "        )\n"
    )
    for name, edit, test in (
        (
            "trace_size.call",
            drop(POSEIDON2, size),
            case(claim, "empty_poseidon2_trace", "huge_poseidon2_trace"),
        ),
        (
            "canonical_sum",
            never(POSEIDON2, "!is_canonical(proof.interaction_claim.claimed_sum)"),
            case(claim, "non_canonical_poseidon2_sum"),
        ),
        (
            "interaction_sizes",
            never(
                POSEIDON2,
                "self.proof.interaction_claim.log_sizes != *interaction_log_sizes",
            ),
            case(
                claim,
                "no_poseidon2_interaction_sizes",
                "one_poseidon2_interaction_size_missing",
            ),
        ),
        (
            "stark",
            Edit(POSEIDON2, table_stark, "        Ok(())\n", bound),
            case(
                stark, "a_query_column_in_an_empty_tree", "a_witness_for_an_empty_tree"
            ),
        ),
    ):
        yield Mutation(f"native.poseidon2.{name}", (edit,), test, "shape")
    grind = "!channel.verify_pow_nonce(INTERACTION_POW_BITS, proof.pow_nonce)"
    yield Mutation(
        "native.poseidon2.standalone_joint_pow",
        (never(PRECOMPILE, grind, "pub(crate) fn verify_joint_interaction<C>("),),
        "precompile::tests::test_(?:hash_)?binding_rejects_invalid_joint_interaction_pow$",
        "precompile",
    )
    yield Mutation(
        "native.poseidon2.bound_seed",
        (never(POSEIDON2, "seeds[1] != self.interaction_seed", bound),),
        None,
        "shape",
        note="none from outside: the segment verifier draws both seeds itself, so "
        "no proof reaches this comparison with another seed",
    )


def continuation() -> Iterator[Mutation]:
    yield Mutation(
        "native.continuation.empty_chain",
        (never(CONTINUATION, "public_data.is_empty()"),),
        "tests::empty_chain_is_rejected$",
        "chain",
    )
    for name, condition, test in (
        ("pc", "previous.final_pc != next.initial_pc", "program_counter"),
        ("registers", "previous.final_regs != next.initial_regs", "register"),
        (
            "memory_root",
            "previous.final_rw_root != next.initial_rw_root",
            "memory_root",
        ),
        (
            "journal",
            "previous.final_public_io_state != next.initial_public_io_state",
            "public_io_state",
        ),
        ("program_root", "previous.program_root != next.program_root", "program_root"),
    ):
        yield Mutation(
            f"native.continuation.boundary.{name}",
            (never(CONTINUATION, condition),),
            f"tests::{test}_mismatch_is_rejected$",
            "chain",
        )
    each = "verify_rv32im_with_channel::<MC>(proof, config, preprocessing)?;"
    yield Mutation(
        "native.continuation.each_proof",
        (Edit(CONTINUATION, each, f"let _ = {each[:-2]};"),),
        "continuation_rejects_(?:a_missing_poseidon2_tuple_set|an_extra_poseidon2_tuple)$",
        "segments",
    )
    yield Mutation(
        "native.continuation.chain.call",
        (drop(CONTINUATION, "    validate_segment_chain(&public_data)?;\n"),),
        None,
        "segments",
        note="two valid segment proofs that do not chain (two runs, or one run in "
        "another order) given to verify_segments: BoundaryMismatch expected",
    )
    yield Mutation(
        "native.continuation.execution.proofs",
        (
            Edit(
                CONTINUATION,
                "    verify_segments(proofs, config, preprocessing)?;",
                "    let _ = (proofs, config, preprocessing);",
            ),
        ),
        None,
        "execution",
        note="verify_execution given a segment proof that does not verify",
    )


def root() -> Iterator[Mutation]:
    changed = "root::tests::every_changed_application_field_is_rejected"
    for name in (
        "protocol",
        "program",
        "initial_state",
        "final_state",
        "public_input",
        "public_output",
        "total_cycles",
    ):
        condition = f"expected.{name}() != actual.{name}()"
        yield Mutation(
            f"native.root.expected.{name}",
            (never(ROOT, condition),),
            case(changed, name),
            "root",
        )
    yield Mutation(
        "native.root.expected.call",
        (
            drop(
                ROOT,
                "    validate_expected_execution(expected, root.complete_execution())?;\n",
            ),
        ),
        None,
        "root",
        note="a valid root given to verify_recursive_root with another expected "
        "execution: the unit tests call the comparison alone",
    )
    yield Mutation(
        "native.root.proof",
        (Edit(ROOT, ".map_err(RootVerificationError::Proof)", ".or(Ok(()))"),),
        None,
        "root",
        note="a root whose proof does not verify given to verify_recursive_root: "
        "only ignored tests of honest trees reach it",
    )


def root_execution() -> Iterator[Mutation]:
    tests = "root_execution::tests::"
    another = f"{tests}a_root_of_another_execution_is_rejected"
    program = (
        "execution.program() == ProgramDigest::from(digest(program.program_root)?)"
    )
    for name, edit, test in (
        (
            "input_shape",
            drop(ROOT_EXECUTION, "    check_input(program, io)?;\n"),
            f"{tests}a_root_over_malformed_input_words_is_rejected::",
        ),
        (
            "output_shape",
            drop(ROOT_EXECUTION, "    check_output(program, io)?;\n"),
            f"{tests}a_root_over_malformed_output_words_is_rejected::",
        ),
        (
            "program",
            Edit(ROOT_EXECUTION, f"{program},", f"{program} || true,"),
            case(another, "program"),
        ),
        (
            "initial_state",
            Edit(
                ROOT_EXECUTION,
                "execution.initial_state() == initial_state,",
                "execution.initial_state() == initial_state || true,",
            ),
            case(another, "initial_memory", "initial_pc"),
        ),
        (
            "public_input",
            Edit(
                ROOT_EXECUTION,
                "public_input_digest(io, shape)?,",
                "public_input_digest(io, shape)? || true,",
            ),
            case(another, "input"),
        ),
        (
            "public_output",
            Edit(
                ROOT_EXECUTION,
                "public_output_digest(io, shape)?,",
                "public_output_digest(io, shape)? || true,",
            ),
            case(another, "output"),
        ),
    ):
        yield Mutation(f"native.root_execution.{name}", (edit,), test, "root_execution")
    yield Mutation(
        "native.root_execution.protocol",
        (
            Edit(
                ROOT_EXECUTION,
                "execution.protocol() == profile.manifest().protocol_id(),",
                "true,",
            ),
        ),
        None,
        "root_execution",
        note="a statement of another protocol given to check_root_execution: "
        "verify_recursion_proof compares the same protocol before",
    )
    yield Mutation(
        "native.root_execution.root.call",
        (
            Edit(
                ROOT_EXECUTION,
                "    verify_recursive_root(profile, preprocessing, &execution, proof)?;",
                "    let _ = (preprocessing, proof);",
            ),
        ),
        None,
        "root_execution",
        note="verify_recursive_execution given a root that does not verify: no "
        "test calls it",
    )


def tree() -> Iterator[Mutation]:
    yield Mutation(
        "native.tree.empty_run",
        (never(TREE, "segment_count == 0"),),
        "tree::tests::tree_plan_rejects_an_empty_run$",
        "tree",
    )
    guard = "a guard of the prover, not of a verifier: prove_recursion_tree given "
    yield Mutation(
        "native.tree.leaf_count",
        (never(TREE, "job.segment_count() != plan.segment_count"),),
        None,
        "tree",
        note=f"{guard}another number of leaves than their job states",
    )
    yield Mutation(
        "native.tree.leaf",
        (
            Edit(
                TREE,
                "if leaf.statement.job() != &job\n",
                "if false\n            && (leaf.statement.job() != &job\n",
            ),
            Edit(
                TREE,
                "|| leaf.statement.body().is_empty()\n",
                "|| leaf.statement.body().is_empty())\n",
            ),
        ),
        None,
        "tree",
        note=f"{guard}a leaf of another job, height or slot, or without body",
    )


def flag(index: int) -> str:
    """The honest proof still verifies and the forgery of this index is accepted, in
    the verdicts that EMPTY_PROOF compares at once."""
    return rf"left: \[true(?:, (?:true|false)){{{index - 1}}}, false"


def recursive_proof() -> Iterator[Mutation]:
    scope = "pub fn verify_recursion_proof("
    protocol = "if expected_protocol != preprocessing.protocol || proof.protocol != expected_protocol {"
    total = "        .is_zero()\n    {\n        return Err(RecursionProofError::GlobalRelationSum);"
    hashes = "    check_canonical_hashes(&proof.stark_proof).map_err(RecursionProofError::Shape)?;\n"
    for name, edit, accepted in (
        (
            "protocol.expected",
            Edit(
                RECURSIVE, protocol, "if proof.protocol != expected_protocol {", scope
            ),
            1,
        ),
        (
            "protocol.claimed",
            Edit(
                RECURSIVE,
                protocol,
                "if expected_protocol != preprocessing.protocol {",
                scope,
            ),
            2,
        ),
        (
            "statement",
            never(RECURSIVE, "expected_statement != &proof.statement", scope),
            4,
        ),
        # The verdicts of these three pin an error: they do not show an acceptance.
        (
            "recursion_root",
            drop(
                RECURSIVE,
                "    check_recursion_root(preprocessing, expected_statement)?;\n",
                scope,
            ),
            0,
        ),
        ("canonical_hashes", drop(RECURSIVE, hashes, scope), 0),
        (
            "canonical_sums",
            never(RECURSIVE, "!sums.into_iter().all(is_canonical)", scope),
            0,
        ),
        (
            "proof_kind",
            never(
                RECURSIVE, "proof.component_claim.proof_kind != expected_kind", scope
            ),
            6,
        ),
        (
            "component_sizes",
            never(
                RECURSIVE,
                "proof.component_claim.log_sizes != preprocessing.component_log_sizes",
                scope,
            ),
            8,
        ),
        (
            "interaction_sizes",
            never(
                RECURSIVE,
                "proof.interaction_claim.log_sizes != preprocessing.column_log_sizes[2]",
                scope,
            ),
            9,
        ),
        (
            "pcs_config",
            never(RECURSIVE, "proof.stark_proof.config != config", scope),
            12,
        ),
        (
            "commitment_count",
            never(
                RECURSIVE,
                "proof.stark_proof.commitments.len() != crate::kernel::COMMITMENT_TREE_COUNT",
                scope,
            ),
            14,
        ),
        (
            "preprocessing_commitment",
            never(
                RECURSIVE,
                "proof.stark_proof.commitments[0] != preprocessing.committed.commitment.root()",
                scope,
            ),
            15,
        ),
        (
            "interaction_pow",
            never(
                RECURSIVE,
                "!channel.verify_pow_nonce(interaction_pow_bits, proof.interaction_pow)",
                scope,
            ),
            13,
        ),
        (
            "public_sum",
            never(
                RECURSIVE,
                "public_relation_sum != proof.interaction_claim.public_relation_sum",
                scope,
            ),
            11,
        ),
        (
            "global_sum",
            Edit(
                RECURSIVE,
                total,
                total.replace("\n    {", "\n        && false\n    {"),
                scope,
            ),
            10,
        ),
    ):
        yield Mutation(
            f"native.recursive_proof.{name}",
            (edit,),
            f"{EMPTY_PROOF}$",
            "recursive_proof",
            shown=flag(accepted) if accepted else "",
        )
    yield Mutation(
        "native.recursive_proof.statement_protocol",
        (
            never(
                RECURSIVE,
                "expected_statement.job().complete().protocol() != expected_protocol",
                scope,
            ),
        ),
        None,
        "recursive_proof",
        note="a statement whose complete execution names another protocol than "
        "the expected one, which the preprocessing also names",
    )


def program() -> Iterator[Mutation]:
    entry = "a_changed_entry_field_is_rejected"
    output = "a_changed_output_field_is_rejected"
    partial = "a_partial_execution_is_rejected"
    addresses = (
        "io.output_len_addr == layout.output_len_addr\n"
        "            && io.output_data_addr == layout.output_data_addr,"
    )
    length = "length.addr == layout.output_len_addr && length.value == io.output_len,"
    data = "data.iter().map(|word| word.addr).eq(expected)"

    def holds(condition: str) -> Edit:
        return Edit(PROGRAM, condition, f"{condition} || true")

    for name, edit, test in (
        (
            "late_input",
            holds("segment == 0 || !has_input"),
            case(partial, "late_input"),
        ),
        (
            "early_output",
            holds("segment + 1 == segments.len() || !has_output"),
            case(partial, "early_output"),
        ),
        (
            "output.call",
            drop(PROGRAM, "    check_output(program, &last.io_entries)?;\n"),
            case(partial, "missing_last"),
        ),
        (
            "halted",
            holds("halt.flag_raised || halt.self_loop"),
            (
                "a_run_stopped_before_the_flag_store_is_rejected$"
                "|a_final_pc_that_can_move_is_not_halted::"
            ),
        ),
        (
            "entry.program_root",
            holds("public_data.program_root == Some(program.program_root)"),
            case(entry, "program_root", "missing_program_root"),
        ),
        (
            "entry.initial_memory",
            holds("public_data.initial_rw_root == Some(program.initial_rw_root)"),
            case(entry, "initial_memory", "missing_initial_memory"),
        ),
        (
            "entry.initial_pc",
            holds("public_data.initial_pc == program.initial_pc"),
            case(entry, "initial_pc"),
        ),
        (
            "entry.registers",
            holds("public_data.initial_regs == program.initial_regs"),
            case(entry, "zero_register", "register"),
        ),
        (
            "entry.journal",
            holds(
                "public_data.initial_public_io_state == program.initial_public_io_state"
            ),
            case(entry, "journal"),
        ),
        (
            "input.address",
            holds("io.input_len_addr == layout.input_len_addr"),
            case(entry, "input_address"),
        ),
        (
            "input.length_word",
            drop(PROGRAM, "!io.input_words.is_empty() && "),
            case(entry, "no_length_word"),
        ),
        (
            "input.canonical",
            drop(PROGRAM, "io.input_is_canonical() && "),
            case(
                entry, "input_length", "extra_input_word", "input_tail", "length_word"
            ),
        ),
        (
            "input.capacity",
            drop(PROGRAM, " && io.input_len <= capacity"),
            case(entry, "input_beyond_buffer"),
        ),
        (
            "output.length_address",
            Edit(PROGRAM, addresses, "io.output_data_addr == layout.output_data_addr,"),
            case(output, "length_address"),
        ),
        (
            "output.data_address",
            Edit(PROGRAM, addresses, "io.output_len_addr == layout.output_len_addr,"),
            case(output, "data_address"),
        ),
        (
            "output.capacity",
            holds("io.output_len <= capacity"),
            case(output, "length_beyond_buffer"),
        ),
        (
            "output.length_word_address",
            Edit(PROGRAM, length, "length.value == io.output_len,"),
            case(output, "length_word_address"),
        ),
        (
            "output.length_word_value",
            Edit(PROGRAM, length, "length.addr == layout.output_len_addr,"),
            case(output, "length", "length_word"),
        ),
        (
            "output.data_words",
            holds(data),
            case(
                output, "missing_data_word", "repeated_data_word", "data_word_address"
            ),
        ),
    ):
        yield Mutation(f"native.program.{name}", (edit,), test, "program")


def air() -> Iterator[Mutation]:
    rejects = "test_full_proof_rejects_"
    for name, old, new, test, suite in (
        (
            "commit.selector_clock_gap",
            "                -enabler * range_check_20(selector_clock_diff_minus_one),\n",
            "",
            "a_commit_selector_linked_to_itself$",
            "access_chain",
        ),
        (
            "commit.argument_clock_gap",
            "                -enabler * range_check_20(argument_clock_diff_minus_one),\n",
            "",
            "a_committed_word_the_register_never_held$",
            "access_chain",
        ),
        (
            "program.instruction_boundary",
            "                -enabler * range_check_20(addr * inv(4)),\n",
            "",
            "a_program_row_between_two_instructions$",
            "air_trees",
        ),
        (
            # The only constraint of its table: it stays, as zero.
            "program.multiplicity_needs_enabler",
            "multiplicity * (1 - enabler),",
            "multiplicity - multiplicity,",
            "a_program_word_emitted_by_a_disabled_row$",
            "air_trees",
        ),
        (
            "memory.role_enables",
            "                role * role - enabler,\n",
            "",
            (
                "(?:a_final_word_consumed_by_a_disabled_row"
                "|a_second_word_under_a_public_input_word_closed_by_a_disabled_row)$"
            ),
            "air_trees",
        ),
        (
            "memory.multiplicity_follows_role",
            "                multiplicity * (multiplicity - role),\n",
            "",
            "a_zero_word_emitted_by_its_final_row$",
            "air_trees",
        ),
        (
            "memory.public_word_leaf_0",
            "                (role - multiplicity) * value_0,\n",
            "",
            "a_nonzero_leaf_under_a_public_(?:output|input)_word$",
            "air_trees",
        ),
        (
            "memory.initial_clock_zero",
            "                multiplicity * (role + 1) * clock,\n",
            "",
            "an_initial_memory_word_dated_after_the_start$",
            "access_chain",
        ),
    ):
        edit = Edit(SCHEMA, old, new)
        yield Mutation(f"air.{name}", (edit,), f"{rejects}{test}", suite)
    yield Mutation(
        "air.clock_update.start_high_bound",
        (
            drop(
                DEFINE_AIR,
                "                    -enabler * #high_bound_by(clock_prev_high, 0),\n",
            ),
        ),
        f"{rejects}a_register_read_closed_by_wrapping_clock_gaps$",
        "access_chain",
    )
    # The four carries of a selected sum, which the macro writes for every table.
    carry = (
        "                        self.raw_constraints.push(syn::parse_quote!(\n"
        "                            #add_selector * #carry * (1 - #carry)\n"
        "                        ));\n"
    )
    yield Mutation(
        "air.binary_u32.add_carry_is_a_bit",
        (drop(AIR_FNS, carry),),
        "a_sum_off_by_one$",
        "calibration",
    )
    # The gap check of one access statement, which the macro writes for every table.
    gap = (
        "        self.add_relation_entry(\n"
        '            format_ident!("range_check_20"),\n'
        "            &[clock_diff],\n            false,\n            None,\n"
        "            scope,\n            budget,\n        )?;\n"
    )
    for table, access, test in (
        ("base_alu_imm", "rs1", "a_register_read_linked_to_itself$"),
        ("base_alu_imm", "rd", "a_final_register_that_omits_its_last_write$"),
        ("load_store", "source", "a_load_linked_to_itself$"),
    ):
        kept = gap.replace("\n    ", "\n        ").replace(
            "        self.", "            self.", 1
        )
        skipped = (
            f'        if !(self.fn_name == "{table}" && *name == "{access}") {{\n'
            f"{kept}        }}\n"
        )
        yield Mutation(
            f"air.{table}.{access}_clock_gap",
            (Edit(AIR_FNS, gap, skipped),),
            f"{rejects}{test}",
            "access_chain",
        )


FAMILIES = (public, verifier, shape, security, poseidon2, continuation)
FAMILIES += (root, root_execution, tree, recursive_proof, program, air)

# What the verifier's yes leaves in a failed assertion: an `Ok` or an `Accepted` on the
# left of an equality, or an `is_err()` that does not hold.
ACCEPTED = re.compile(
    r"^\s*left: (?:Ok\(|Accepted$)"
    r"|assertion failed: (?!matches!\()[\s\S]{0,600}?\.is_err\(\)",
    re.MULTILINE,
)
ASSERTED = re.compile(r"assertion failed|assertion `left [=!]= right` failed")
# Tests of honest runs, by their names in the suites above.
HONEST = re.compile(
    r"accept|honest|verifies|prove_verify|provable|produces_a_valid|ends_in_success"
    r"|starts_from_its_program|fills_the_output_buffer|has_the_committed_root"
)
EVIDENCE = 2000
KILLS = ("caught", "own assertion")
TIMED_OUT = "timed out"

TEST = re.compile(r"^\s*#\[(?:test|rstest|test_log::test)\]")
NAMED_CASE = re.compile(r"^\s*#\[case(?:::(\w+))?\(")
FUNCTION = re.compile(r"^\s*(?:pub(?:\([a-z]+\))? )?(?:async )?fn (\w+)")
MODULE = re.compile(r"^\s*(?:pub(?:\([a-z]+\))? )?mod (\w+) \{")


def declared(path: Path, prefix: str) -> Iterator[str]:
    """The tests a source file declares, as cargo names them. Modules are told by
    their indentation, and the cases of a test by their order."""
    modules: list[tuple[int, str]] = []
    cases: list[str] = []
    test = ignored = False
    for line in path.read_text().splitlines():
        indent = len(line) - len(line.lstrip())
        if modules and line.strip() == "}" and indent == modules[-1][0]:
            modules.pop()
        elif found := MODULE.match(line):
            modules.append((indent, found[1]))
        elif found := NAMED_CASE.match(line):
            cases.append(found[1] or "")
        elif TEST.match(line):
            test = True
        elif line.lstrip().startswith("#[ignore"):
            ignored = True
        elif found := FUNCTION.match(line):
            if test and not ignored:
                name = (
                    prefix + "".join(f"{module}::" for _, module in modules) + found[1]
                )
                width = len(str(len(cases)))
                numbered = enumerate(cases, start=1)
                yield from (
                    f"{name}::case_{index:0{width}}{'_' if case else ''}{case}"
                    for index, case in numbered
                )
                if not cases:
                    yield name
            cases, test, ignored = [], False, False


def declared_in(root: Path, suite: Suite) -> list[str]:
    """The tests of the suite's targets that its filters keep."""
    package = root / PACKAGES[suite.package]
    names: list[str] = []
    if "--lib" in suite.targets:
        for path in sorted((package / "src").rglob("*.rs")):
            parts = list(path.relative_to(package / "src").with_suffix("").parts)
            if parts[-1] in ("lib", "main", "mod"):
                parts.pop()
            names += declared(path, "".join(f"{part}::" for part in parts))
    for flag_, target in zip(suite.targets, suite.targets[1:], strict=False):
        if flag_ == "--test":
            names += declared(package / "tests" / f"{target}.rs", "")
    return [name for name in names if kept(suite, name)]


def kept(suite: Suite, name: str) -> bool:
    return not suite.filters or any(part in name for part in suite.filters)


def unnamed(selected: list[Mutation], root: Path) -> dict[str, str]:
    """Why each mutation names no declared test, for those that do not."""
    broken = {}
    tests = {name: declared_in(root, suite) for name, suite in SUITES.items()}
    for mutation in selected:
        names = tests[mutation.suite]
        if not names:
            broken[mutation.rule] = f"suite {mutation.suite} declares no test"
        elif mutation.test and not any(re.search(mutation.test, n) for n in names):
            broken[mutation.rule] = (
                f"{mutation.test!r} names no test of {mutation.suite}"
            )
    return broken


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
    """One cargo run: its tests by outcome, the last panic of each failed one, the
    seconds its tests took, and why it gave no verdict, if it gave none."""

    passed: list[str]
    failed: list[str]
    evidence: dict[str, str] = field(default_factory=dict)
    error: str = ""
    built: bool = True
    seconds: float = 0.0


def descendants(pid: int) -> list[int]:
    """The processes started under `pid`, as `ps` lists them on Linux and macOS."""
    listed = subprocess.run(
        ["ps", "-axo", "pid=,ppid="], capture_output=True, text=True, check=False
    )
    born = collections.defaultdict(list)
    for line in listed.stdout.splitlines():
        child, parent = (int(part) for part in line.split())
        born[parent].append(child)
    found, parents = [], [pid]
    while parents:
        children = born[parents.pop()]
        found += children
        parents += children
    return found


def cargo_test(
    root: Path, suite: Suite, limit: int, *arguments: str
) -> tuple[int, str, str]:
    # The target directory is a flag: an environment variable would also move the
    # guest build that the tests start, away from where they read it.
    command = ["cargo", "test", "--release", "--locked", "--no-fail-fast"]
    command += ["--target-dir", str(root.parent / "target")]
    command += ["--features", suite.features] if suite.features else []
    command += ["-p", suite.package, *suite.targets, *arguments]
    with subprocess.Popen(
        command, cwd=root, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True
    ) as process:
        try:
            stdout, stderr = process.communicate(timeout=limit)
        except subprocess.TimeoutExpired:
            # Cargo stays in the process group of the campaign, so that stopping
            # the campaign stops it too; a late run is stopped process by process.
            for pid in [process.pid, *descendants(process.pid)]:
                with contextlib.suppress(ProcessLookupError):
                    os.kill(pid, signal.SIGKILL)
            try:
                stdout, _ = process.communicate(timeout=60)
            except subprocess.TimeoutExpired:
                stdout = ""
            return 124, stdout, TIMED_OUT
        return process.returncode, stdout, stderr


def last_panic(report: str) -> str:
    """The failure of the test itself, after any panic that it caught."""
    start = max(report.rfind("panicked at"), 0)
    ends = (report.find(mark, start) for mark in ("\nnote: run with", "\n\n"))
    end = min((end for end in ends if end >= 0), default=len(report))
    return report[start:end][:EVIDENCE].strip()


def run_tests(
    root: Path, suite: Suite, limits: tuple[int, int], names: list[str] | None
) -> Run:
    """Run the suite, or only `names` of it, within the seconds that `limits` gives to
    the build and to the tests."""
    # Built apart, so a compile error is never taken for a failed test.
    code, _, stderr = cargo_test(root, suite, limits[0], "--no-run")
    if code == 124:
        return Run([], [], error="the build timed out")
    if code != 0:
        errors = [line for line in stderr.splitlines() if line.startswith("error")]
        return Run([], [], error="\n".join(errors[:3]) or stderr[-500:], built=False)
    chosen = ["--exact", *names] if names else list(suite.filters)
    threads = [f"--test-threads={suite.threads}"] if suite.threads else []
    start = time.monotonic()
    code, stdout, stderr = cargo_test(root, suite, limits[1], "--", *chosen, *threads)
    seconds = time.monotonic() - start
    outcomes = re.findall(r"^test (\S+) \.\.\. (ok|FAILED)$", stdout, re.MULTILINE)
    passed = [name for name, outcome in outcomes if outcome == "ok"]
    failed = [name for name, outcome in outcomes if outcome == "FAILED"]
    sections = re.split(r"^---- (\S+) stdout ----$", stdout, flags=re.MULTILINE)[1:]
    reports = zip(sections[::2], sections[1::2], strict=True)
    evidence = {
        name: last_panic(report.split("\nfailures:\n")[0]) for name, report in reports
    }
    silent = code != 0 and (not failed or stderr == TIMED_OUT)
    return Run(passed, failed, evidence, stderr[-500:] if silent else "", True, seconds)


def own(suite: Suite, panic: str) -> bool:
    """Whether the panic is an assertion of the test. In a library target the panic
    of an assertion of the library reads the same."""
    first = panic.split("\n", 1)[0]
    return bool(ASSERTED.search(panic)) and (
        "--lib" in suite.targets or "/tests/" in first
    )


def judge(mutation: Mutation, run: Run) -> str:
    if not run.built:
        return "no build"
    if run.error:
        return "timed out" if run.error == TIMED_OUT else "no verdict"
    suite = SUITES[mutation.suite]
    failed = set(run.failed)
    names = failed | set(run.passed)
    pattern = mutation.test
    owners = {name for name in names if pattern and re.search(pattern, name)}
    panics = [run.evidence.get(name, "") for name in owners & failed]
    refused = suite.broken and any(re.search(suite.broken, p) for p in panics)
    if refused or any(HONEST.search(name) for name in failed - owners):
        return "honest broken"
    if not owners & failed:
        if failed:
            return "elsewhere"
        return "survived" if pattern else "no test"
    if owners <= failed and all(own(suite, panic) for panic in panics):
        shown = re.compile(mutation.shown) if mutation.shown else ACCEPTED
        accepted = all(ACCEPTED.search(p) or shown.search(p) for p in panics)
        return "caught" if accepted else "own assertion"
    return "other verdict"


def fingerprint(mutation: Mutation, sources: str) -> str:
    text = f"{sources}{mutation!r}{SUITES[mutation.suite]!r}"
    return hashlib.sha256(text.encode()).hexdigest()


def digest(root: Path) -> str:
    """The digest of every source of the copy. `external` is a link and stays out."""
    total = hashlib.sha256()
    for directory, folders, files in os.walk(root):
        folders.sort()
        for name in sorted(files):
            path = Path(directory) / name
            if path.suffix in {".rs", ".toml", ".lock"} and path.is_file():
                total.update(str(path.relative_to(root)).encode() + path.read_bytes())
    return total.hexdigest()


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--only", default="", help="regex over the rules to keep")
    parser.add_argument("--skip", default="", help="regex over the rules to leave out")
    parser.add_argument(
        "--shard", default="0/1", help="i/n: the kept rules of index i modulo n"
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="apply the edits, find the owners, no build",
    )
    parser.add_argument("--list", action="store_true", help="name the rules")
    parser.add_argument(
        "--whole", action="store_true", help="run the whole suite for every mutation"
    )
    parser.add_argument(
        "--report",
        type=Path,
        help="outcomes as JSON (default: report.json in --workdir)",
    )
    parser.add_argument(
        "--timeout", type=int, default=3600, help="most seconds for one cargo run"
    )
    parser.add_argument(
        "--workdir", type=Path, default=WORKDIR, help="where the copy and its builds go"
    )
    parser.add_argument(
        "--features", default="", help="cargo features of the tested packages"
    )
    return parser.parse_args()


def chosen(args: argparse.Namespace) -> list[Mutation]:
    every = [mutation for family in FAMILIES for mutation in family()]
    rules = collections.Counter(mutation.rule for mutation in every)
    if repeated := [rule for rule, count in rules.items() if count > 1]:
        raise SystemExit(f"rules named twice: {repeated}")
    index, count = (int(part) for part in args.shard.split("/"))
    if not 0 <= index < count:
        raise SystemExit(f"--shard {args.shard}: the index is below the count")
    kept_rules = [
        mutation
        for mutation in every
        if re.search(args.only, mutation.rule)
        and not (args.skip and re.search(args.skip, mutation.rule))
    ]
    return kept_rules[index::count]


def main() -> int:
    logging.basicConfig(level=logging.INFO, format="%(message)s", stream=sys.stdout)
    args = parse_args()
    selected = chosen(args)
    if args.list:
        for mutation in selected:
            owner = mutation.test or f"- {mutation.note}"
            LOGGER.info("%-50s %-15s %s", mutation.rule, mutation.suite, owner)
        return 0
    if args.check:
        # Apart from a campaign that may be running.
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "repository"
            applied = prepare(selected, root) is not None
            nameless = unnamed(selected, root)
            for rule, why in nameless.items():
                LOGGER.error("no owner: %s: %s", rule, why)
            owned = [mutation for mutation in selected if mutation.test]
            LOGGER.info(
                "%d of %d owners are declared, %d rules have none",
                sum(1 for mutation in owned if mutation.rule not in nameless),
                len(owned),
                len(selected) - len(owned),
            )
            return int(not applied or bool(nameless))
    workdir = args.workdir.resolve()
    workdir.mkdir(parents=True, exist_ok=True)
    args.report = args.report or workdir / "report.json"
    with (workdir / "lock").open("w") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            LOGGER.error("another campaign runs in %s", workdir)
            return 1
        root = workdir / "repository"
        originals = prepare(selected, root)
        if originals is None:
            return 1
        return mutate(selected, root, originals, args)


def skipped(directory: str, names: list[str]) -> set[str]:
    top = Path(directory) == REPOSITORY
    return {
        name for name in names if name in SKIPPED or (top and name in SKIPPED_AT_TOP)
    }


def prepare(selected: list[Mutation], root: Path) -> dict[str, str] | None:
    """Copy the repository to `root`: the text of each file `selected` edits, or None if
    an edit does not apply."""
    # A copy left by an interrupted campaign may hold a mutation.
    shutil.rmtree(root, ignore_errors=True)
    shutil.copytree(REPOSITORY, root, ignore=skipped, symlinks=True)
    # STWO is a path dependency under `external`, which no mutation edits.
    (root / "external").symlink_to(REPOSITORY / "external", target_is_directory=True)
    # The guest programs are built once and outlive the copy.
    guests = root.parent / "guest-target"
    guests.mkdir(exist_ok=True)
    (root / "guest/guest-bin/target").symlink_to(guests, target_is_directory=True)
    present = [path for path in paths(selected) if (root / path).is_file()]
    originals = {path: (root / path).read_text() for path in present}
    broken = {m.rule: why for m in selected if (why := check(m, root, originals))}
    for rule, why in broken.items():
        LOGGER.error("does not apply: %s: %s", rule, why)
    LOGGER.info("%d of %d edits apply", len(selected) - len(broken), len(selected))
    return None if broken else originals


def resumed(report: Path, sources: str) -> dict[str, dict]:
    """The recorded outcomes, by fingerprint; one that is no verdict is run again."""
    if not report.is_file():
        return {}
    records = json.loads(report.read_text())
    return {
        record["fingerprint"]: record
        for record in records
        if record["sources"] == sources and record["outcome"] != "no verdict"
    }


def narrowed(mutation: Mutation, baseline: Run, whole: bool) -> list[str] | None:
    """The owners of the mutation and the honest tests of its suite, or None for the
    whole suite: a check without owner may be noticed by any test."""
    if whole or not mutation.test:
        return None
    return sorted(
        name
        for name in baseline.passed
        if re.search(mutation.test, name) or HONEST.search(name)
    )


def summary(entry: dict) -> str:
    """One line for a record: its outcome, its rule and the tests that own it; for one
    that is no kill, also why."""
    owner = (entry["test"] or "no owner").removesuffix("$")
    line = f"{entry['outcome']:<13} {entry['rule']:<48} {owner}"
    if entry["outcome"] in KILLS:
        return line
    failed = ", ".join(entry["failed"][:3])
    why = entry["error"].strip() or (failed and f"failed: {failed}") or entry["note"]
    return f"{line}: {why.splitlines()[0][:160]}" if why else line


def mutate(
    selected: list[Mutation],
    root: Path,
    originals: dict[str, str],
    args: argparse.Namespace,
) -> int:
    sources = digest(root)
    done = resumed(args.report, sources)
    results = []

    def record(mutation: Mutation, run: Run, outcome: str, seconds: float) -> None:
        stamp = {"outcome": outcome, "sources": sources, "seconds": round(seconds)}
        stamp["fingerprint"] = fingerprint(mutation, sources)
        entry = {**asdict(mutation), **asdict(run), **stamp}
        results.append(entry)
        done[entry["fingerprint"]] = entry
        LOGGER.info("%-13s %s (%.0fs)", outcome, mutation.rule, seconds)
        # Written after each run, so an interrupted campaign keeps its outcomes.
        partial = args.report.with_suffix(".partial")
        partial.write_text(json.dumps(list(done.values()), indent=1))
        partial.replace(args.report)

    for name in dict.fromkeys(mutation.suite for mutation in selected):
        suite = replace(SUITES[name], features=args.features)
        of_suite = [m for m in selected if m.suite == name]
        known = [m for m in of_suite if fingerprint(m, sources) in done]
        results += [done[fingerprint(m, sources)] for m in known]
        waiting = [m for m in of_suite if m not in known]
        LOGGER.info("%s: %d recorded, %d to run", name, len(known), len(waiting))
        if not waiting:
            continue
        start = time.monotonic()
        baseline = run_tests(root, suite, (args.timeout, args.timeout), None)
        spent = time.monotonic() - start
        if baseline.failed or baseline.error or not baseline.passed:
            LOGGER.error(
                "%s fails unmutated: %s %s", name, baseline.failed[:5], baseline.error
            )
            unmutated = Run([], [], error="the suite fails unmutated")
            for mutation in waiting:
                record(mutation, unmutated, "no verdict", 0)
            continue
        LOGGER.info(
            "%s unmutated: %d passed, %.0fs of which %.0fs of tests",
            name,
            len(baseline.passed),
            spent,
            baseline.seconds,
        )
        # A mutation may make a test run on: its tests get three times the honest ones.
        limits = (args.timeout, min(args.timeout, int(3 * baseline.seconds) + 120))
        times = []
        for mutation in waiting:
            pattern = mutation.test
            if pattern and not any(re.search(pattern, n) for n in baseline.passed):
                record(mutation, Run([], [], error="names no test"), "no verdict", 0)
                continue
            start = time.monotonic()
            try:
                for edit in mutation.edits:
                    edit.apply(root)
                names = narrowed(mutation, baseline, args.whole)
                run = run_tests(root, suite, limits, names)
            finally:
                restore(mutation, root, originals)
            times.append(time.monotonic() - start)
            record(mutation, run, judge(mutation, run), times[-1])
            if len(times) == 5:
                left = statistics.median(times) * (len(waiting) - 5) / 60
                LOGGER.info("%s: about %.0f minutes left", name, left)
    # Kills first and the tally last: a reader may see only the end of the log.
    for entry in sorted(results, key=lambda entry: entry["outcome"] not in KILLS):
        LOGGER.info("%s", summary(entry))
    tally = collections.Counter(entry["outcome"] for entry in results)
    LOGGER.info("%d rules: %s", len(results), dict(tally))
    return int(any(entry["outcome"] not in KILLS for entry in results))


if __name__ == "__main__":
    sys.exit(main())

# AIR declarations and their consumers

Use this index to find the owner of a proof fact. The field names, lookup signs
and formulas live in the linked declarations. The tests below identify what
compares independent representations. Only the [ledger](roadmap.md) records
which tests ran on a particular revision.

## Checking a DSL extension

The [propagation driver](../tools/air_propagation.py) copies tracked files under
`target/` and builds in release mode. Run `uv run tools/air_propagation.py vm`
for the ADDI family and `program_access`, or use `recursion` for the PoW frame
and `pow_check`. Each adds a constrained hint and a sixth lookup coordinate.
The driver compares compiled column and constraint counts, tuple widths and
protocol IDs. The same tests check composition, native replay of a `commit_once`
proof and the universal leaf constraints before and after the edit.

For separate jobs, run `--stage baseline` once per revision, then use
`--stage dimensions`, `--stage variant`, `--stage column` and `--stage tuple`
for each mode. The last two isolate a wrong hint and an inconsistent lookup.
The VM checks require rejection during proving and segment adaptation,
respectively. The recursion checks require a failing row constraint and a
nonzero global lookup sum.

Use `export` to keep both extensions in one tree. The `root` mode also runs
the parallel benchmark on `mulhu_alias` with a 64-cycle cut target and
requires a verified two-segment root. The tree retains `metrics.json` and
`root.bin`.

## VM and detached Poseidon2

[The schema](../crates/air/src/schema.rs) names the relations in challenge
order. `relations.rs` in `stwo-macros` generates the tuple widths, draw,
descriptors and counter types. Embedded components import a registered relation
with `relation name;`. The compiler counts the flattened values in each lookup,
checks that all uses agree and emits a constant assertion against the generated
VM relation type or `UniversalRelations::arity`.

For the instruction groups below, each family name is the stem of a file in
[air/src/opcodes](../crates/air/src/opcodes). Its function parameters, hints,
arithmetic, accesses, assertions and signed relation calls determine the row.
The decoder selects a handler in [runner/src/ops](../crates/runner/src/ops).

`dispatched_row_fetches_the_executed_opcode` executes every opcode, selects the
expected family and compares the generated program lookup to the PC and opcode,
including the COMMIT syscall. Its exhaustive match requires a case for each new
opcode. `a_row_fetches_its_opcode` checks the AIR flags independently.

| Runner adapter     | Family declarations                    |
| ------------------ | -------------------------------------- |
| `upper`            | `auipc`, `lui`                         |
| `jump`             | `jal`, `jalr`                          |
| `branch`           | `branch_eq`, `branch_lt`               |
| `alu`              | `base_alu_reg`, `lt_reg`, `shifts_reg` |
| `alu_imm`          | `base_alu_imm`, `lt_imm`, `shifts_imm` |
| `muldiv`           | `mul`, `mulh`, `div`                   |
| `load` and `store` | `load_store`                           |

[The felt compiler](../crates/stwo-macros/src/air_fns.rs) expands the built-in
word operations, bitwise functions, range checks and access timestamps. Its
degree budget determines materialized cells and their defining equalities. The
same lowered operations supply the fill, evaluator, interaction witness and
dynamic relation evaluator. The latter feeds VM composition in recursion. The
schema's `external` list names tracer fields. The
[component router](../crates/prover/src/components/mod.rs) selects proof
membership and order. The tracer must also hold the detached permutation.
`vm_component_router_uses_only_the_expected_dsl_routes` and
`component_claim_positional_layout_round_trips` check this boundary.

### Trace tables and counter domains

The verifier computes the image root without opening individual words. The
runner opens each accessed word in both trees, including code reads.
`an_unopened_word_counts_in_the_root` checks that opening a word preserves the
digest. `opening_a_code_word_preserves_both_segment_boundaries` checks the
change from an unopened word to a read in each of two later segments.

The schema's `committed`, `derived`, `constraints` and `lookups` blocks for
`commit`, `program`, `memory` and `merkle` feed
[trace_tables.rs](../crates/stwo-macros/src/trace_tables.rs). It emits
`constraints()` and `lookup_entries()` in declaration order. The generated AIR
and interaction code use those entries, including the multiplicity expressions
and batching. Preprocessed uses also feed the counters.
`padding_multiplicity_tests.rs` checks inactive rows across both rosters.

- **Clock gaps.** The schema chooses the access relation and the low and high
  bounds. `define_air.rs` constructs the synthetic row. Mutable clocks and
  catch-up writes live in `air/src/clock.rs`. Named `ClockUpdateColumns`
  serialize in generated order. `clock_gap_witness_preserves_named_values` reads
  the emitted cells through the generated layout.
- **Address spaces.** The access compiler exports its register and memory tags
  with `ACCESS_SLOTS`. The clock, public boundary and schema read these tags.
  Dynamic accesses use a Boolean memory selector directly.
  `word_access_spaces_follow_the_instruction` compares the emitted spaces for
  both loads and stores.
- **Commitments.** `runner/src/commitment.rs` traverses the actual sparse trees
  and writes the program, memory and Merkle rows. The roles in
  `air/src/trees.rs` also label the public roots. Their numeric values
  participate in the multiplicity equations. `role_is_the_signed_multiplicity`
  pins the signs and `single_leaf_root_matches_full_width_path_recomputation`
  checks traversal.
- **COMMIT.** The runner must hash the argument before it can fill the output
  columns. The schema describes the complete input and output tuple.
  `commit_lookup_consumes_the_traced_permutation` compares the schema lookup
  with the activation actually recorded by dispatch. The guest has a separate
  build for RISC-V. `guest_and_dispatcher_share_the_commit_selector` compares
  the two crates and `guest_sdk_commit_records_the_authenticated_register_reads`
  executes the ABI.
- **Poseidon2.** [The permutation](../crates/air/src/poseidon2.rs) shares
  constants between a native hash for callers without a trace and the felt
  function used for traced hashes. `test_fill_matches_permutation` checks the
  two. The adapter in `air_fns.rs` maps its activation to input, narrow, wide
  and atomic I/O entries. `adapter_width_matches_registry` checks widths. The VM
  constituent and the recursive roster use the same component.

The schema's `preprocessed` field names produce each fixed column ID.
`#[cartesian(...)]` supplies bit widths for `range_check_20`,
`range_check_8_11`, `range_check_8_8_4` and `range_check_8_8`. `cartesian_table`
computes the shifts once for enumeration and packed indexing. The other
[table implementations](../crates/air/src/preprocessed) describe non-Cartesian
behavior. Bitwise chooses a result by operation and includes a padding
operation. The M31 range duplicates a valid row at the excluded endpoint. Each
table has `test_index_roundtrip`. The profile test
`the_pinned_vm_root_commits_to_the_vm_lookup_tables` recomputes the commitment.

## Recursion and binary aggregation

The [compiler](felt-air-compiler.md#embedded-verifier-components) emits named
activations. `named_activation_computes_the_committed_hint` tests the fill on a
component with fixed columns. The `recursive_witnesses_use_named_activations`
guard checks callers. `statement_word_tuple` in `statement_input_air.rs` orders
the public statement coordinates for both native and recursive sums.
`child_public_statement_sum_matches_native_terms` compares their evaluation.

[The roster](../crates/recursion/src/roster.rs) gives each component's exact
module path, commitment position, interaction call and claimed-sum slot.
`universal_relations.rs` draws the VM bundle followed by local relations. Each
local component's `define_air_fns!` block specifies columns, fixed IDs, verifier
parameters, constraints and lookup weights. The generated fixed row and
`fixed_columns.rs` determine flattening and padding. `universal_witness.rs`
assembles these rows for a segment, an empty slot or two children. The following
groups cover the roster. A name without a directory refers to
[recursion/src](../crates/recursion/src).

| Components                                                                                                                | Where the schedule or witness originates                                                                                                                                     |
| ------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `control`, `transcript_air`, `transcript_binding`, `transcript_state`, `transcript_word`, `transcript_payload`            | `kernel.rs` plans operations, `transcript_program.rs` and `transcript_layout.rs` assign calls and words.                                                                     |
| `pow_check`, `pow_frame`, `relation_challenge`, `verifier_randomness`                                                     | `pow.rs`, `relation_challenge_air.rs` and `verifier_randomness_air.rs` bind the draws to planned verifier lanes.                                                             |
| `statement_input`, `statement_semantics_input`                                                                            | `statement.rs` encodes spans. `statement_semantics_circuit.rs` checks leaves and folds.                                                                                      |
| `vm_public_claim_input`, `vm_public_claim_hash`, `vm_public_io_hash`, `vm_public_claim_semantics_input`                   | `vm_public_claim.rs` declares widths, offsets, slot kinds and encodings. `vm_public_claim_semantics_circuit.rs` binds them to the statement.                                 |
| `vm_public_logup_input`, `vm_public_logup_control`                                                                        | `vm_public_logup_circuit.rs` visits the shared boundary and records the public sum.                                                                                          |
| `vm_air_composition_input`, `vm_air_composition_control`                                                                  | `vm_air_program.rs` and `recursion_air_program.rs` compile their rosters through `air_program.rs`. Composition circuits use its mask and sample order.                       |
| `query_bits`, `query_mapping`, `merkle_root`, `trace_merkle`, `merkle_path`                                               | `query_position_air.rs`, `merkle_root_air.rs`, `trace_merkle_air.rs` and `merkle_path.rs` consume authenticated openings expanded in `stark_openings.rs`.                    |
| `pcs_deep_input`, `fri_merkle_leaf`, `fri_merkle_node`, `fri_merkle_anchor`, `fri_verifier_control`, `fri_verifier_input` | `pcs_deep_circuit.rs`, `fri_merkle_air.rs`, `fri_verifier_circuit.rs` and their input and control schedules use the proof geometry from `profile.rs`.                        |
| `qm31_mul`, `qm31_inv`, `linear_ops`                                                                                      | `recorder.rs` captures the arithmetic graph. `fixed_circuits.rs`, `verifier_circuit.rs`, `input_lanes.rs` and the lowering modules bind the recorded sources and use counts. |
| `poseidon2`, `range_check_8_8`                                                                                            | The roster imports the VM permutation and generated byte table directly.                                                                                                     |

The schedule depends on the trusted profile. Only the host constructs the graph
and enumerates its rows. The AIR consumes the committed schedule.
`fixed_tables_schedule_no_entry_on_a_padding_row` checks the masks.
`recorder_matches_framework_component_info`,
`dynamic_vm_composition_matches_stwo_point_evaluation` and
`universal_composition_matches_stwo_point_evaluation` compare the compiled views
against STWO. The guards in [recursion/tests](../crates/recursion/tests) also
check the owner modules, claim layout, boundary visitor and circuit input
sources.

## Native verification and public claims

- [VM verification](../crates/prover/src/verifier.rs) checks the clock, public
  values (`public_checks.rs`) and claim geometry (`proof_shape.rs`). It replays
  the VM and detached claims, checks term counts and the joint interaction,
  closes the LogUp sum and verifies both STARKs. `precompile.rs` and
  `poseidon2_precompile.rs` supply the detached verifier. `security.rs` owns the
  native security policy.
- [The boundary visitor](../crates/prover/src/public_boundary.rs) orders
  register, memory, Merkle and journal terms for `PublicData::logup_sum` and the
  circuit. `circuit_public_sum_matches_native_vm_public_data` compares
  evaluations. The native transcript serializes optional data and lengths
  separately because it authenticates the whole claim.
- The host branches on integers. The fixed circuit uses presence masks and
  bounded limbs. `the_native_verifier_has_the_same_public_rules` and
  `native_and_recursive_segment_clock_limits_agree` compare the covered public
  claims. The circuit bounds the gap between input and output to keep the
  address sum below the field modulus. The native verifier compares integer
  addresses directly. Only the native check inspects padding in the last input
  word. `a_root_over_malformed_input_words_is_rejected` exercises the outer
  check. Adding a public rule requires a corresponding comparison case.
- [Continuation](../crates/continuation/src/lib.rs) checks adjacent segments.
  `statement.rs` and `statement_semantics_circuit.rs` express the typed and
  constrained folds. `every_valid_binary_body_case_satisfies_the_fold_circuit`
  and `every_binary_fold_boundary_rejects_substitution` exercise the fold.
  `tree.rs` controls pairing. `wire.rs` classifies proofs for serialization,
  native verification and `recursion_child.rs` from the same statement.
- [Recursive verification](../crates/recursion/src/recursive_proof.rs) checks
  the protocol, profile, statement, kind, trusted preprocessing, proof shape,
  configuration, commitments and sums before delegating the STARK check to STWO.
  `root.rs` compares the expected execution and `root_execution.rs` binds it to
  the executable and public data.

## Profile and schedule

`profile.rs` derives table and sample counts from the component rosters. The
last LogUp accumulator needs the previous row as well as the current one.
`generated_profile_geometry_matches_the_checked_in_dimensions` and
`detached_dimensions_match_the_conformance_vector` pin the resulting counts.
`FriGeometry` in `protocol.rs` computes the layer count, fold widths and heights
for profile construction and manifest validation.
`fri_geometry_stops_at_the_last_layer_degree` covers a partial final fold.
`wire_depths_cover_the_largest_extended_domains` checks the depths against the
extended tables. The frozen profile compares the compiled programs with
framework layouts. Its digest vectors belong in conformance tests.

The backend bounds in `fixed_columns.rs` limit possible domains.
`recursion_component_log_sizes` budgets each component because verifying a child
requires knowing the very profile used to compile its verifier.
`UniversalPreprocessing::validate_capacities` checks structural rows.
`structural_tables_fit_the_frozen_component_capacities` and
`arithmetic_capacities_cover_segment_and_binary_circuits` check the budgets. An
overflow needs an explicit profile revision.

`bind_vm_main` and `bind_vm_interaction` order the native VM claims and
commitments in both directions.
`native_claim_transcript_follows_the_commitment_order` checks their order with
distinct tree markers. `commit_standard_relations_prove_and_verify` exercises
actual trees. `VerifierControlPlan` supplies the profiled transcript program.
`ProfiledPoseidon2M31Channel` checks each host step and completion because STWO
runs part of the transcript internally.
`profiled_prover_and_fixed_executor_draw_identical_randomness` compares the
draws and `profiled_vm_proof_is_accepted_by_the_native_stwo_verifier` checks
interoperability.

## Consumer literals and names

The following groups distinguish values computed from declarations from
independently specified encodings. Tests that pin a protocol vector deliberately
contain literal expected values.

- **Runner.** `range_check_20::Table::LOG_SIZE` bounds both segment budgets.
  `cycle_budget_stops_at_the_commit_clock_limit` and
  `row_budget_stops_at_the_commit_clock_limit` check them. CPU decode, memory
  shifts and register indices implement RV32. `air::WORD_BYTES` and
  `air::word_base` supply address alignment for ELF loading, memory tracing and
  public claims. `output_word_range` supplies both output collection and
  commitment filtering. `output_covers_exactly_the_touched_words` covers partial
  and empty ranges.
- **Prover and SDK.** Program binding computes the expected address sequence
  from the program layout independently of the runner's reported words.
  `an_execution_fills_the_output_buffer` compares them. The SDK extracts bytes
  from serialized little-endian words, including unaligned slices.
  `test_extract_output_payload_bytes_handles_unaligned_output_start` checks the
  byte offsets. The SDK cycle budget is a caller policy.
- **Continuation and statements.** Adjacent pairs in continuation are execution
  order. The binary fold tests above compare the statement rules. Canonical
  statement fields have wire offsets because the decoder consumes flat words.
  `every_statement_word_has_one_fixed_circuit_input` checks their circuit map.
  The child sum uses the registry descriptor and `statement_word_tuple`.
  `child_public_statement_sum_matches_native_terms` compares the two
  evaluations.
- **Recursion schedules.** Fixed column names identify preprocessing entries.
  The statement and transcript reader lists name the consumers that determine
  multiplicity. `statement_words_are_read_by_the_declared_tables` and
  `exported_words_are_read_by_the_declared_tables` compare the lists to actual
  reads. `each_statement_scope_keeps_its_readers` and
  `each_absorbed_value_keeps_its_readers` pin the intended consumers.
- **Channel and arithmetic.** The draw width comes from the permutation rate,
  secure limbs from `SECURE_WORD_COUNT` and nonce limbs from the integer
  encoding. The operation header encodes the tag, sequence, step tag, arity and
  four step arguments. `trusted_layout_matches_the_recording_backend` and
  `typed_transcript_matches_its_conformance_digest` check layout and order. The
  detached program's `poseidon2` label identifies its sole diagnostic context.
  The component comes directly from the permutation constructor.
  `detached_poseidon2_program_has_frozen_dimensions` pins its geometry.

## Decisions from the prover DSL study

The [felt compiler](felt-air-compiler.md), [recursive verifier](recursion.md)
and [LeanVM assessment](leanvm-dsl-assessment.md) describe the language, the
verifier and the cost of porting to another VM.

| Decision                      | What belongs in the declaration                                                        | What stays outside and why                                                                                                                                                |
| ----------------------------- | -------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Module paths and construction | The rosters select the modules and share component order.                              | Re-exports resolve generated names across crates. Rust type checks these aliases.                                                                                         |
| Fixed tables                  | The schema declares IDs and Cartesian domains. Embedded components declare fixed rows. | Bitwise and M31 have bespoke endpoints or results, guarded by index round trips. Trusted schedules compute actual rows from a profile.                                    |
| Public values                 | The signed tuple walk is shared.                                                       | The host transcript serializes complete claims. Its ordering has a separate purpose from lookup ordering.                                                                 |
| Proving order                 | The plan supplies the profiled transcript and its checks.                              | STWO owns internal steps. Host phases produce different Rust types. Matching draws guard the two paths.                                                                   |
| Finalization and clocks       | The schema supplies access tags, gap bounds and row order.                             | The runner owns mutable state and sparse traversal. Adding a separate finalization language would duplicate the only algorithm.                                           |
| Dispatch                      | Generated fill supplies the operands and constraints.                                  | The exhaustive match in `runner/src/execute.rs` owns decoding and syscall policy. The runner tests and the [integration tests](../crates/prover/tests) exercise dispatch. |

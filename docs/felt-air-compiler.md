# A felt language that compiles to AIR

> **Status: current compiler architecture.** `define_air_fns!` implements static
> control flow, functions, hints, degree-budget materialization, relation
> statements, embedded components, proof-bound VM access, and word intrinsics.
> Every ordinary RV32IM opcode family and Poseidon2 use it for execution,
> witness filling, and AIR generation. `define_air!` owns the common schema,
> lookup tables, COMMIT, and support tables. Macro source and tests are
> authoritative for implemented syntax.

## The observation

Write-once (single-assignment) memory with Cairo-style call frames is already a
circuit description. Each frame only references values in the window
`[fp - arg_size, fp + frame_size)`; every cell is written exactly once as a felt
expression of earlier cells. That is precisely a row of an AIR table: the
frame's cells are the columns, the write expressions are the wires, and a
"function" is a reusable sub-circuit. The Cairo VM's memory model is not an
execution detail — it is the reason Cairo programs _define_ AIRs instead of
merely running on one.

So instead of writing components as flattened column lists plus hand-named
intermediates, we should write them as straight-line felt code and compile to
the AIR, with the **maximum constraint degree as a compiler parameter**.

## What the compiler does

This document describes the M31 backend. The field-independent `air-syntax`
crate parses felt functions and shared statements and supplies substitution and
constant index evaluation. Each backend controls loop expansion and interprets
relation statements. In `stwo-macros`, `define_air_fns!` adds VM access
statements and lowers the functions to M31, LogUp and STWO. The
[leanVM backend](binary-air-dsl.md) uses the same statement syntax for its
binary-field bus. The `define_air!` schema parser stays in `stwo-macros`.

The program is felt-valued single-assignment code over the table's input
columns. The compiler builds the expression DAG and decides, per node, whether
it stays **inline** (a derived expression, free) or is **materialized** (a
committed trace column plus one equality constraint):

- Multiplication compounds degree: `x * y * z` at `max_degree = 2` splits into
  `t = x * y` (materialized, constraint `t - x * y`) and the inline `t * z`.
- Addition does not: `a + b + c + d` stays one inline expression no matter its
  length — it never increases the degree.
- Common subexpressions that must be materialized are deduplicated. The compiler
  does not yet decide to materialize an otherwise valid expression based on
  prover cost; that cost model remains future work.

The generated backend contains a column list (inputs plus materialized
intermediates), inline derived expressions, materialization equalities and
program assertions, and LogUp entries for relation calls.

The same lowered program generates AIR evaluation and concrete `BaseField`
witness calls for executable functions. Embedded verifier components can also
take fixed columns from a trusted schedule and witness values from a recorded
circuit. Their evaluation and interaction traces share the lowered expressions.

## Poseidon2, the implemented reference

Poseidon2 is the production reference for the felt-function path. Its
permutation is written with static loops and helper functions in
`crates/air/src/poseidon2.rs`, and `define_air_fns!` generates its materialized
columns, constraints, witness calls, and embedded prover component. Its source
uses the following loop for the 14 partial rounds between two groups of four
full rounds.

```text
for r in 0..14 {
    let state = update(state, 0, (state[0] + constant(INTERNAL_ROUND_CONSTS[r])) ** 5);
    let total = sum(j, 0..16, state[j]);
    let state = map(j, 0..16, state[j] * constant(INTERNAL_MATRIX[j]) + total);
}
```

At `max_degree = 3` the compiler materializes the cells needed to stay within
the constraint bound and derives the column layout, constraints, and witness
fill together. The flattened table is generated output, not source. Every AIR
reachable from the M31 recursion roster has the same single-source property. The
guard lives in `crates/recursion/tests/air_dsl_guard.rs`.

## Control flow: the calling convention is a LogUp relation

The Cairo frame layout completes the model. A call frame receives its inputs at
`[fp - n, fp - 3)` and leaves its outputs at the final `[ap - m, ap - 1)`; the
two remaining slots — `fp - 2` (saved fp) and `fp - 1` (return pc) — are pure
control-flow plumbing. In the AIR view those two slots disappear entirely: LogUp
replaces sequencing. What remains per activation is exactly one natural tuple,
`(inputs..., outputs...)`, and that tuple **is** the function's relation.

- Each table function has one row per activation. The compiler expands
  `inline fn` calls in the caller's row.
- A row starts by **consuming** its own activation tuple
  (`-enabler * fn_io(args..., rets...)`) and its constraints enforce
  `rets = body(args)`.
- A caller **emits** the tuple for every call it makes
  (`+enabler * callee_io(call_args..., call_rets...)`) — the returned values are
  witness columns in the caller's frame, received through the relation, and the
  callee's constraints are what make them right.
- A recursive call is the same emission against the function's own relation:
  rows of one AIR consuming and emitting each other, telescoping exactly like
  the recursion crate's `merkle_node` paths and transcript state relations.
- The standalone verifier uses `public_activation_terms` to emit
  `+fn_io(inputs, outputs)` for the public `Activation` values. The whole
  multiset must cancel.

Purity makes the unkeyed tuple sound: a function is a relation in the
mathematical sense, so two activations with the same inputs have the same
outputs and collapse into multiplicity — no call-site nonce needed.

The codebase already runs on this pattern without naming it: the opcode tables
are "functions" consuming `program_access` and `memory_access` tuples;
`poseidon2_io(in16, out16)` is precisely an activation tuple; the recursion
circuit's `wire` relation connects QM31 values across verifier-scheduled
arithmetic rows. The language makes the pattern first-class: `let c = cube(a)`
in source compiles to a column `c`, an emission into `cube`'s relation, and a
row in `cube`'s table — wiring, table layout, and witness fill all from one
line.

## Fixed columns

`embedded_preprocessed` declares the fixed row layout. The host builds a
schedule of those rows from the verifier profile. Each entry binds a parameter
of the AIR function to a preprocessed column ID. Repeated columns use `{}` for
the index.

```rust
embedded_preprocessed: {
    row_mask: "leaf_row_mask",
    control_arg: ["leaf_control_arg_{}"; 4],
    chunk: [{
        source_mask: "leaf_chunk_{}_source_mask",
        constant: "leaf_chunk_{}_constant",
    }; 8],
},
```

The function body reads the flat parameters `row_mask`, `control_arg_0`,
`chunk_0_source_mask`, and so on. For a function `leaf`, the macro also
generates `LeafFixedRow` with the fields `row_mask: u32`,
`control_arg: [u32; 4]` and `chunk: [LeafFixedChunk; 8]`. A schedule is a list
of such rows, and `recursion::fixed_columns` transposes it into zero-padded
columns in declaration order. `LeafFixedRow::COLUMNS` holds the position of
every column for code that reads the preprocessed trace directly. No other
source states a column position.

## Embedded verifier components

For an embedded verifier function with committed cells, the macro generates a
named activation. A witness supplies the arguments by name. For example,
`pow_frame` receives its draw words as a single array.

```rust
table.activate(pow_frame_dsl::PowFrameActivation {
    verifier_id,
    sequence,
    pow_kind: kind.as_u32(),
    hash_id: frame.hash_id,
    call_id: check.call_id,
    bits: check.bits,
    word: frame.output.map(air::digest::M31Word::as_u32),
});
```

The compiler groups consecutive arguments `word_0`, `word_1`, … into `word` when
the stem is free. Arrays in the DSL flatten to the same names. The generated
writer sets the enabler and evaluates hints and materialized expressions in
dependency order. A fixed or verifier parameter appears in the activation only
if a committed computation reads it. `activate_if` sets the enabler
independently of the supplied arguments. `push_padding` writes zeros to every
committed column.

The universal roster calls the generated `eval` and `gen_interaction_trace`
constructors with the same relation bundle and proof kind. For example, the DEEP
input component declares these parameters alongside its fixed columns.

```text
embedded_relations: crate::universal_relations::UniversalRelations,
embedded_proof_kind: crate::wire::ProofKind,
embedded_params: {
    segment_active: u32::from(proof_kind == ProofKind::SegmentLeaf),
    binary_active: u32::from(proof_kind == ProofKind::BinaryNode),
},
```

In an input AIR, `input!` in a lookup weight declares the mask, typed circuit
source and fixed coordinates. The compiler generates the source enum and its
`InputSource::source_row` implementation, then lowers the weight with just the
mask. `selector!` and `private_input!` declare locally checked values in
expressions outside lookup weights. See the
[DEEP example](recursion.md#circuit-input-declarations) for the full lookup.

## Relation to the current DSL

`define_air!` provides the table-schema path for common relations, preprocessed
lookups, COMMIT, and VM support tables. It generates column layouts, witness
evaluation, constraints, lookups, and component integration from one
declaration.

`define_air_fns!` provides the felt-function path: degree-budget
materialization, static `for`/`map`/`sum`, inline functions and function I/O,
hints, external relation statements, canonical M31 splitting, byte-level lookup
operations, wrapping and selected word arithmetic, embedded flag columns, and
embedded component integration. Poseidon2 and every ordinary RV32IM opcode
family use this path.

Opcode and runner migration is complete. Every component reachable from either
M31 proof roster is authored directly through `define_air!` or
`define_air_fns!`; the structural guard rejects a handwritten `FrameworkEval`,
standalone `define_component_tables!`, or wrapper macro in an owner source.
Remaining compiler work concerns reusable language features and measured cost,
not a second component-authoring path.

## Opcode AIR and runner path

Each ordinary opcode family has a function that generates execution, witness
rows and constraints. The runner supplies decoded operands and family flags. For
AUIPC, the adapter passes the bytes of the wrapping PC-relative sum, which the
AIR checks against the instruction's committed program row.

Opcode compiler capabilities, in dependency order:

1. **External relation statements.** ✅ _Implemented._ VM and recursion
   components import a registered relation with `relation name;`. Bodies use
   `emit name(args)` or `consume name(args)`. The compiler counts flattened
   values in the first entry, including entries from built-ins. It rejects
   inconsistent calls, unused imports and explicit widths. A constant assertion
   compares the inferred width with the registry. Standalone functions and
   custom bundles without a registry use `relation name(arity);`. The generated
   `evaluation()` produces the entries. In
   `crates/stwo-macros/tests/air_fns.rs`, the test
   `test_external_relation_balances_across_functions` pairs a `source` that
   emits `pass(x)` with a `sink` that consumes it. LUI imports the program
   relation from the VM registry.

   ```text
   fn lui(clock, pc, rd_addr, imm_0, imm_1, imm_2) {
       let imm = imm_0 + 16 * imm_1 + 4096 * imm_2;
       consume program_access(
           pc, constant(crate::instructions::Opcode::Lui as u32), rd_addr, imm, 0
       );
       consume registers_state(pc, clock);
       emit registers_state(pc + 4, clock + 1);
       consume range_check_8_8_4(imm_1, imm_2, imm_0);
       write_reg rd(clock, rd_addr, [0, 16 * imm_0, imm_1, imm_2]);
       return pc + 4;
   }
   ```

   `write_reg rd(...)` generates the `rd_addr`, `rd_prev`, `rd_clock_prev`, and
   `rd_next` bindings, the paired `memory_access` consume/emit entries, the
   strict `range_check_20` timestamp-difference entry, and x0-safe write
   constraints. The compiler numbers the accesses of a row in statement order
   and rejects a fifth one, so an instruction's accesses are ordered. Slots are
   counted per table function, so one instruction must be one row of one
   function. `read_reg` additionally proves that a read cannot mutate the value.
   `read_mem` and `write_mem` provide the same behavior for aligned words in
   address space 1. `read_word name(clock, address_space, address)` and
   `write_word name(clock, address_space, address, limbs)` select register
   address space 0 or aligned-memory address space 1 in the felt function; the
   compiler constrains the selector to be boolean and preserves x0 semantics for
   dynamic register writes. Byte and half-word opcodes select and replace lanes
   in felt code before the aligned-word write. State transitions and
   opcode-specific range checks stay explicit relation statements.

2. **Witness-side access resolution.** ✅ _Implemented._ A `vm_access` block
   supplies the architectural-state trait and tracer paths. Generated calls read
   or update that state, invoke `Tracer::trace_reg_access` or
   `Tracer::trace_mem_access`, bind the returned access cells, and push the same
   function row into the configured tracer table in embedded mode. The tracer
   performs gap filling and preserves `mem_initial`; the `clock_gap:` section of
   `define_air!` generates the corresponding AIR component. `ClockGapTable` is
   its columnar witness container, not a separately authored AIR component.
   Adding a push-by-`Access` API to `define_air!` would duplicate this
   resolution path and is intentionally not part of the design.

3. **Witness hints.** ✅ _Implemented._ `hint name = expr;` declares a
   prover-chosen committed column, free in the AIR (the body constrains it with
   `assert`s) and filled by evaluating `expr` on the witness path — for the
   carry bits, sign decompositions, and `diff_inv` markers opcodes commit but do
   not derive in-row. See `test_hint_*` in
   `crates/stwo-macros/tests/air_fns.rs`.

4. **Word intrinsics.** ✅ _Implemented._ `split_m31(value)` commits the
   canonical four-byte representation, constrains its recomposition, and
   consumes `range_check_8_8` plus `range_check_m31`. `bitand`, `bitor`, and
   `bitxor` commit one byte output and consume the corresponding preprocessed
   `bitwise` row, optionally under an opcode multiplicity. `add_u32` and
   `sub_u32` commit four wrapping result limbs plus the carry/borrow chain,
   constrain every chain bit, and range-check an active result.
   `binary_u32(lhs, rhs, active, add, sub, and, or, xor)` instead commits one
   range-bound result word, constrains each selector boolean and their sum to
   `active`, derives the arithmetic carry/borrow chains, and uses one
   multiplicity-gated bitwise relation per limb with the selected operation ID.
   The base ALU families use this shared-output form. `divrem_u32` commits RV32
   signed or unsigned quotient, remainder, zero, overflow, and inverse
   witnesses; it adds no implicit soundness rule, so the felt body binds those
   columns through the wide product identity, absolute-remainder bound,
   special-case constraints, and explicit range relations. JAL uses the split
   for its written word. AUIPC writes the 32-bit sum of its address and
   immediate, which the committed program row holds as two 16-bit halves. JALR
   bounds its base below 2^30, splits its canonical target and binds the cleared
   low bit through `bitand`; a verifier refuses a final program counter at 2^30
   or above, where the field places negative targets. Comparisons use the
   terminal borrow from `sub_u32`; signed comparisons authenticate the standard
   sign-bit ordering transform through `bitxor`. Equality branches prove
   equality by checking that neither directional subtraction borrows.

5. **Dispatch.** Opcode families with flag columns (`base_alu_reg`'s
   add/sub/xor/or/and) are one function with one-hot felt parameters. Arithmetic
   selectors and relation multiplicities gate each variant; there is no dynamic
   branch in the AIR language. The runner uses `air::instructions` to decode the
   instruction. `crates/runner/src/execute.rs` selects an adapter in
   `crates/runner/src/ops/`, which calls the generated family function.

The capabilities (1) through (5) are in place. Tests in
`crates/stwo-macros/tests/air_fns.rs` prove generated register and memory
accesses through external relation boundaries, reject stale clocks, incorrect
prior values, read-side writes, and non-zero x0 writes, and exercise gap filling
with the real tracer. The `mini_vm` tests separately cover function activation,
state-relation telescoping, and hint-backed witness columns.

The integration seam is also complete. `define_air!`'s `external:` section lists
every fn-DSL table folded into the `Tracer`; the list in
`crates/air/src/schema.rs` is authoritative. Each entry generates its tracer
field, initialization, row count, debug support, and column re-export. The
component router assigns Poseidon2 to the detached hash proof and every opcode
table to the VM proof.

### The `components!` boundary

`components!` is not an alternate AIR-authoring surface. It assembles generated
components into proof rosters and derives `Claim`, `Components`, and trace
orchestration using prover-side STWO types that the AIR crate does not depend
on. Opcode-specific `define_air!` tables and handwritten runner semantics are
gone. `runner/src/ops/` remains as the decode-to-generated-fill adapter layer;
deleting it would require moving instruction dispatch, not removing duplicate
AIR semantics.

## Relation names and domain tags

The VM schema names each relation once. Recursion's `universal_relations!`
declaration pairs a field name with a Rust relation type. Both registries
generate descriptor names with `stringify!`. Components refer to fields by name
in imports and lookups. The statement boundary resolves
`descriptor("statement_word")` at compile time. The independent name lists in
`vm_registry_matches_the_relation_draw_order` and the word-flow tests pin
transcript order and identify which reads to inspect.

Hash domains belong to the encoding they distinguish. The channel owns the leaf,
draw and native PoW tags, `instructions.rs` the COMMIT domain and
`vm_public_claim.rs` the public claim and I/O domains. The manifest, profile,
plan and operation encoders own their tags in `protocol.rs`, `profile.rs`,
`kernel.rs` and `transcript_program.rs`. `shared_constants_are_defined_once`
checks the shared names. `hash_domain_values_are_written_once` checks the draw
and public claim domain literals. The manifest hash test uses an independent
literal as a conformance check.

Both PoW witness tables read the same verifier steps. The frame AIR derives its
affine map from the two step encodings in `kernel.rs`. The test
`pow_tables_follow_the_encoded_step` checks both kinds and the transcript lookup
tag against the control plan.

## Open questions

- **Materialization vs masks**: stwo also allows referencing neighboring rows
  (masks). A frame that reads its caller's cells maps naturally to a mask
  offset; deciding when a value crosses rows vs stays in-row is a layout
  question the compiler eventually owns.
- **Lookup placement** — Embedded components choose `logup_batch: 1` or
  `logup_batch: 2` for all their entries. Could the compiler choose batches from
  the degree of each entry?
- **Cost model**: columns are committed (Merkle + FRI cost per column); inline
  expressions cost composition-evaluation work. The right objective is prover
  time, with max_degree as the hard constraint.

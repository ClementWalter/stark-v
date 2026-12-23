# From AIR declarations to proofs

This is the decision record for the six stages of the prover DSL study. The
[roadmap](roadmap.md) tracks commits, test results and production line counts.
The [felt compiler](felt-air-compiler.md) describes the language and
[recursion](recursion.md) describes the verifier that consumes it. The
[LeanVM assessment](leanvm-dsl-assessment.md) considers what a different VM
would need.

The useful unit of reuse is a fact that two consumers must agree on. For
example, the host and the recursive verifier must agree on every signed VM
boundary tuple. They can evaluate that tuple with different arithmetic. A single
Rust visitor lets them share exactly the part with a protocol meaning.

## Stage 1 — Module paths and component construction

**Done differently.** The recursion roster instantiates components with a common
relation bundle and proof kind. An embedded function names its
`embedded_relations`, `embedded_proof_kind` and any `embedded_params` it needs.
The generated evaluator and interaction trace use the same parameter
expressions. `universal_roster!` names each component module once and generates
the visits and named interaction wiring. `universal_relations!` owns the local
relation types, arities and draw order after the VM bundle.

The VM macros still expect modules such as `crate::trace`, `crate::preprocessed`
and `crate::relations`. The runner forwards `trace_op!` and the prover
re-exports the AIR types. These aliases give generated code access to the same
types across crates. Making each caller configure those paths would repeat the
module map without removing a second definition of any type. A second VM with a
different module layout would be a reason to revisit this choice.

## Stage 2 — Preprocessed tables

**Done differently.** Recursion components declare fixed columns, including
repeated groups, in `embedded_preprocessed`. The compiler derives the column
IDs, typed row, positions and flattening order. Rust schedules build those rows
from the trusted verifier profile. `fixed_columns` transposes the rows and pads
the columns. A schedule can name a field without knowing its physical offset.

The VM's `preprocessed` section in `crates/air/src/schema.rs` declares six
lookup tuples. Their `PreprocessedTable` implementations in
`crates/air/src/preprocessed/` still supply the domain, column IDs, enumeration
and packed index. These are execution-independent tables. The prover also needs
a fast inverse mapping from packed lookup values to counter indices. The byte
ranges are Cartesian products, the bitwise table computes a result and reserves
an operation for padding, and the M31 table duplicates a valid row at the
excluded endpoint. A generic range syntax alone would leave the latter two
policies in separate code. Keeping each enumerator next to its packed index
makes the lane arithmetic visible. For example, `range_check_8_8_4` builds three
aligned columns directly and packs each index with two constant shifts. The row
transposer can share column allocation, but it knows neither the limb widths nor
how to pack a counter index. Each of the six tables has an index round-trip
test.

## Stage 3 — Public data and boundary terms

**Done.** `visit_public_terms` in `crates/prover/src/public_boundary.rs` owns
the ordered signed register, memory, Merkle and journal terms. Relation arities
and challenge positions come from the AIR schema. Both `PublicData::logup_sum`
and the VM public LogUp circuit supply a `BoundaryClaim` and consume the same
tuples. The host can skip missing roots and batch inversions. The circuit uses
fixed-capacity slots, constrained limbs and presence masks.
`public_boundary_guard` scans every crate for a VM tuple built elsewhere.

`PublicData` and `mix_into` remain explicit Rust. The serialized claim includes
machine words, optional roots and variable-length I/O. Its transcript has
presence flags, lengths and a specific word order. A signed relation tuple can
use only part of a word or use it several times. Deriving the transcript from
the lookup walk would conflate these two orders.

## Stage 4 — Proving and verification order

**Done differently.** For recursion-targeted VM, detached Poseidon2 and
recursive proofs, `VerifierControlPlan` builds the ordered `VerifierStep`
sequence. The transcript program and its AIR use that sequence.
`ProfiledPoseidon2M31Channel` checks the host operations against it and checks
for an unconsumed tail. VM and recursive composition checks share `AirProgram`
for the STWO sample order, offsets, masks and circuit evaluation. Their roster
visitors choose the component evaluators.

The host still commits trees, draws relations and constructs interaction traces
in ordinary Rust. Each phase produces a different type needed by the next. STWO
owns the later transcript operations inside proving and verification. A macro
wrapping the host prefix would therefore miss part of the schedule. The ordinary
VM prover retains its native claim encoding through `VmClaimTranscript`. The
[transcript schedule](recursion.md#transcript-schedule) explains where the two
proof channels meet.

## Stage 5 — Witness finalization and clock gaps

**Not worth doing as a new declaration.** The VM schema's `clock_gap` already
chooses the access relation and range bound. The tracer uses the generated clock
bound to insert rows when a location has gone untouched for too long.
`crates/air/src/clock.rs` owns the mutable clocks and catch-up algorithm.
`crates/runner/src/commitment.rs` builds program and memory witnesses from the
execution's address layout, reads, touched memory and Merkle paths.

A `finalize` block would have to express the VM's mutable state, sparse tree
traversal and trace writes as well as the existing lookup rules. There is one
implementation of those algorithms. A second memory model would need to share
the traversal before a common language could remove that code.

## Stage 6 — Opcode dispatch

**Not worth doing as a new declaration.** The exhaustive match in
`crates/runner/src/execute.rs` selects a handler for each decoded opcode. The
adapters in `ops/` choose family flags, assemble arguments and call the
generated fill. The sixteen opcode family definitions own the arithmetic, memory
accesses and witness rows. The runner also handles execution policy, such as
advancing the PC only after a successful syscall.

A second opcode list in the AIR would need the decoder's variants and the same
flag choices. Rust already checks match coverage, and the runner tests exercise
decoding choices against the generated execution. Keep dispatch with the decoder
and use the generated fill as the interface to the AIR.

## Facts still written more than once

These facts have no single declaration. "Fails closed" means that a mismatch
makes honest runs or proofs fail. It does not mean that a test names the cause.

- **Rules on public values.** `check_public_data` and the VM claim circuit state
  the same rules, one on integers and one with constraints. Only the native side
  checks the [padding of the last input word](airs.md#public-values). The host
  can branch and the circuit cannot, so they share no code. A test in
  `vm_public_claim_semantics_circuit.rs` gives both the same changed claims and
  compares the verdicts. It covers the listed cases only: a new rule needs a new
  case. The bound on the cycle count is in `verifier.rs` and is not one of them.
- **Address spaces.** Registers are space 0 and memory is space 1. The numbers
  appear in the VM schema, the access macros, the clock tables and
  `visit_public_terms`. If one place changes the space of a tuple that a run
  emits or consumes, `memory_access` no longer balances and the run fails
  closed.
- **Tree roles.** `crates/air/src/trees.rs` names them. The schema also relies
  on the values of the program, initial and final roles: the program leaves
  write 0, and the memory constraints use 1 and -1 as signs. Another value for
  one of these three constants alone fails closed.
- **COMMIT hash input.** The runner fills the sixteen words that the `commit`
  table declares. They share the domain word and the register numbers, not the
  word order. If one side changes a word, `poseidon2_io` no longer balances and
  a run that executes COMMIT fails closed.
- **Guest ABI.** `guest-lib` does not depend on the AIR crate. It repeats the
  COMMIT identifier and names `a7` and `a0` in assembly. The runner refuses an
  unknown identifier.
- **Table size bounds.** Most recursion tables define their own `MIN_LOG_SIZE`
  and `MAX_LOG_SIZE`, with the same values. The frozen profile fixes the real
  sizes. A bound that is too tight makes the witness builder refuse them.
- **Guest addresses.** `linker.ld` defines them and the runner reads its
  symbols. The table in the README repeats the numbers for readers, unchecked.
- **Proving order.** The native prover and verifier each write the transcript
  prefix, as stage 4 explains. A mismatch gives different challenges and fails
  closed.

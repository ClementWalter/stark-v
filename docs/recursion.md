# Recursive proving

## Terminology and crate boundary

`continuation` and `recursion` solve different problems:

- `continuation` proves every execution segment independently and verifies all
  resulting proofs on the host. It also checks that adjacent public machine
  states match. A run with `n` segments produces `n` proofs, and both proof
  bytes and verification work grow with `n`. This is not recursion.
- `recursion` defines a universal AIR with a segment-leaf branch and a binary
  node branch. Its tree driver repeatedly replaces two child proofs with one
  proof of the same protocol and shape until only the root remains. Only this
  path can produce one constant-size root proof.

The recursion crate has no version suffix. Its root modules are the only active
recursion design.

## Current status

The recursion crate exposes a manifest-bound outer prover and verifier for
segment leaves, canonical empty leaves, and binary parents that verify two
recursion proofs. Its level-ordered tree driver proves finalized VM segments,
adds canonical padding, and returns only one root statement and root proof. The
application root verifier binds that proof to a caller-supplied complete
execution. Every successfully produced canonical root proof encodes through the
frozen 3,479,096-byte proof wire and uses the same profile-owned 4,945-step
verifier plan.

The implemented foundation includes:

- a canonical protocol manifest and fixed-width proof wire;
- one frozen protocol profile without a version suffix, derived from the VM,
  detached Poseidon2, and universal generated AIR programs, with 193 FRI
  queries, 4 KiB public-input and public-output capacities, and an exact
  3,479,096-byte universal proof wire;
- fixed segment trace generation that pads ordinary VM instruction and access
  tables to log size 6, the finalized program, memory, and Merkle tables to log
  size 11, and the detached Poseidon2 table to its independent fixed geometry,
  rejecting a segment instead of changing verifier-owned geometry;
- checked adaptation of one complete in-memory `SegmentProof` into the fixed
  leaf wire, including separate VM and Poseidon2 proof lanes, their joint
  interaction nonce and shared-relation sum, and expansion of deduplicated query
  values, Merkle siblings, and FRI cosets from prover-retained authentication
  data;
- typed complete-execution, job, slot, executed-span, and empty-span statements;
- a fixed verifier control plan shared by the manifest-bound recursion-targeted
  prover, fixed verifier execution, and AIR tables; ordinary segment proving
  retains the public prover's native constituent transcripts;
- canonical transcript recording, payload ownership, digest-state chaining,
  proof-of-work checks, and relation-challenge binding;
- VM public-claim decoding and hashing;
- statement semantics for segment leaves, empty leaves, and binary folds;
- VM AIR composition evaluation generated from the prover component roster and
  independent composition evaluation for the detached DSL-owned Poseidon2 AIR;
- DEEP quotient, trace-Merkle, FRI-Merkle, FRI-fold, last-layer, and query
  position constraints;
- deterministic segment-leaf and canonical empty-leaf witness assembly across
  all 36 universal components, including preprocessing, committed traces,
  interactions, public relation terms, exact global LogUp closure, and direct
  constraint acceptance;
- complete segment-leaf replay of both constituent proofs through VM claim
  semantics, both AIR compositions, the joint relation draw and exact shared-sum
  cancellation, trace and FRI authentication, DEEP quotient evaluation, proofs
  of work, and the last-layer polynomial checks;
- proof-free empty-leaf assembly that binds one checked height-zero padding
  statement and materializes every inactive verifier lane as zero;
- manifest-bound outer preprocessing, proving, and verification for segment,
  empty, and binary witnesses over the complete 36-component roster;
- an AIR self-program for verifying a recursion child;
- checked adaptation of an outer recursion proof into the fixed child wire,
  including raw-query expansion from prover-retained authentication data;
- two independent recursion-child verifier lanes whose transcript, claimed sums,
  composition, openings, DEEP quotient, FRI, and final polynomial checks close
  inside one binary-parent witness;
- a level-ordered tree driver that derives the complete execution job, proves
  executed and canonical empty leaves, reduces adjacent children in bounded
  same-level waves with worker-owned preprocessing, and discards descendants
  after each level;
- shared QM31 multiplication, inversion, linear-operation, and Merkle-path trace
  tables;
- component, malformed-witness, relation-closure, and leaf-binding tests.

The supported parallel profile proves at most two independent tree jobs in an
outer Rayon wave and retains STWO proof-kernel parallelism in the same pool. An
outer-only active-profile binary root was 20.10% slower and used 0.55 GB more
peak RSS, so independent-job parallelism does not replace inner parallelism once
the tree reaches its single root proof.

Segment, empty, and binary witnesses produce recursion proofs that bind the
expected protocol, statement, component claims, interaction claims, and STWO
proof. A real recursion proof can be encoded and verified as either binary
child. Swapped, duplicated, gapped, overlapping, and job-mismatched child pairs
are rejected at the unique fold boundary. The earlier integrated-Poseidon
profile produced and verified roots for runs with 1, 2, 3, 4, and 8 executed
segments. The active split-proof profile has revalidated real one-segment,
binary, and padded roots. These cover the leaf, exact binary, and non-power-of-
two padding boundaries; larger exact powers repeat the binary reduction shape.

`root::verify_recursive_root` accepts a segmentation-free
`CompleteExecutionStatement` and exactly one `RecursionProof`. It requires the
proof statement to be the canonical complete root, compares the expected
protocol, program, initial and final machine states, public input, public
output, and total cycles, then runs the manifest-bound recursion verifier. The
active split-proof profile encodes and verifies actual segment-leaf, binary, and
padded roots. Its fixed wire type and verifier-plan digest are independent of
the executed segment count by construction.

In `roster.rs`, `universal_roster!` orders 36 components for commitments,
interactions, claimed sums and composition. The declaration generates named
`PerComponent<T>` fields, evaluator visits and interaction wiring.
Recursion-local components, Poseidon2 and ordinary VM opcode families use
`define_air_fns!`. The VM schema supplies the range checks and support tables
through `define_air!`.

`crates/recursion/tests/air_dsl_guard.rs` derives the universal owners from the
roster and checks the inner VM inventory separately. It rejects positional
roster access, hand-indexed fixed columns, handwritten `FrameworkEval`
implementations, standalone `define_component_tables!` declarations and wrapper
macros in component sources.

## Application verification

Choose the entry point according to what the application already knows.

- `root::verify_recursive_root` takes the expected `CompleteExecutionStatement`,
  including the exact cycle count.
- `root_execution::verify_recursive_execution` takes a
  `runner::ProgramCommitment` built from the expected ELF, the public
  `IoEntries`, an optional halt-flag opening and one recursive proof. It checks
  the program, initial state and I/O digests. The proof supplies the cycle
  count.
- `continuation::verify_execution` checks an ordered vector of segment proofs
  against a program commitment on the host. It checks adjacent states and
  restricts public input to the first segment and output to the last. Proof
  count and verification work grow with the number of segments.

Both execution APIs return `VerifiedExecution`. Compare the public input with
the expected bytes and check `execution.halt.is_success()` when the guest must
have finished its output routine. Success requires a raised flag in final memory
and a final instruction that loops without changing state. The result also
carries the final COMMIT journal digest.

## Recursive statement

`CompleteExecutionStatement` is the application claim. It binds:

- protocol identity;
- program digest;
- initial and final machine state;
- public input and output digests;
- total cycle count.

`JobContext` adds the prover-internal segment count, derives the unique minimal
binary-tree height, and names the Merkle root of the recursion AIR's fixed
columns. `SpanStatement` binds one exact slot range inside that tree. An
executed span carries its first segment, number of segments, first cycle, number
of cycles, entry and exit state, and optional input/output edge claims. An empty
span has one canonical representation.

A valid binary node has two adjacent children of equal height. They must share
one job, occupy the exact left and right child slots, and agree at their
machine-state boundary. Folding them yields the unique parent span. Padding is
represented by canonical empty leaves, not by omitted children or proof-selected
tree shapes.

### Trusted fixed columns

A proof is only as good as the fixed columns it is verified against. The VM and
Poseidon2 roots are constants of the profile. The recursion AIR cannot hold the
root of its own columns, so every statement names it, and it is checked from the
root down:

1. the native verifier requires the root statement to name the trusted root, and
   the root proof to commit to it;
2. a binary node requires both children to share its job, so they name the same
   root;
3. each child transcript absorbs the root its statement names, and each child
   opening is checked against that same root;
4. so each child is verified against the trusted columns, and steps 2 and 3
   apply to its own children;
5. leaves verify no recursion proof: they only carry the name.

`payload_declaration` states, for every source a transcript absorbs, whether it
is a constant, a statement word, a value fixed by its consumers, or the prover's
choice. The lookup multiplicities derive from it, and a test pins the list of
values a prover may choose.

The caller must build `RecursionPreprocessing` from the trusted profile and
never accept it together with a proof.

## Universal verifier

The proof kind selects one of three branches:

- `SegmentLeaf`: verify one segment artifact containing separate VM and
  Poseidon2 STARK proofs, require their joint transcript and shared-relation
  sums to match, and derive its height-zero statement;
- `BinaryNode`: verify two proofs produced by this recursion AIR and fold their
  statements;
- `EmptyLeaf`: prove the canonical unused slot required to complete the tree.

The protocol manifest fixes PCS parameters and the exact proof shapes for the VM
and recursion lanes. `VerifierControlPlan` derives the mandatory verifier
schedule from that trusted manifest. Proof bytes supply values only; they do not
choose operation counts, transcript phases, Merkle depths, FRI widths, or
relation closures.

In `universal_relations.rs`, `universal_relations!` generates the local relation
types, bundle fields, descriptors and constructors. The VM bundle comes first so
shared components preserve their challenge layout. The same registry fixes the
draw order and the child transcript's challenge count. Recursion-local relations
then connect control, transcript, statement, arithmetic, query, Merkle, DEEP and
FRI tables. Every branch rejects a nonzero global LogUp sum across the complete
roster. The outer proof carries the same component claims and public terms, and
verification recomputes the public relation sum before accepting the STWO proof.

The segment lane and the native VM verifier both call `visit_public_terms` in
`crates/prover/src/public_boundary.rs`. The visitor fixes signs, tuple order and
presence gates. The VM schema supplies relation arities and challenge positions.
The circuit supplies constrained words and masks for padded slots.

The VM and recursion lanes use `AirProgram` in `air_program.rs` to map STWO
samples to mask coordinates, compute circle offsets and evaluate composition
over circuit wires. The VM visitor supplies generated dynamic evaluators for the
VM and detached Poseidon2. The universal visitor replays component expressions
and uses the dynamic evaluator for Poseidon2.

### Verifier circuit lowering

`TrackedBuilder` records each input node with its typed source as it builds the
graph. The input AIR reads those bindings in graph order.
`VerifierCircuit<S, Profile>` compares the profile, bindings, outputs,
operations and constants with the trusted reference and checks every output is
zero before emitting arithmetic rows.

The family entry points keep the typed public API and select the diagnostic for
a profile mismatch or nonzero output. Standalone checks use the common wire sum
for constants and zero outputs. The universal verifier binds those wires for
every circuit through the composition input AIR, so including them in the public
sum would count them twice.

### Circuit input declarations

Inside `define_air_fns!`, the weight of an input lookup declares its fixed mask,
source variant and row coordinates. For example, DEEP exports each answer limb
to FRI through

```text
emit(active * input!(answer_mask,
    PcsDeepInputSource::AnswerWord { query: u32, word: u32 }
    => { source_index: [query, word, 0] }
)) pcs_deep_answer_word(verifier_id, source_index_0, source_index_1, value);
```

The compiler emits the enum and the fixed row for each variant. Only the mask
remains in the felt expression. A named lookup weight can carry the declaration
when its position in the arithmetic graph matters. Declaring a variant or a mask
twice is an error. The composition AIR shares masks between VM and child sources
with `|`. The fixed segment and binary lane flags select their respective proof
kinds. Claimed sums have distinct transcript kinds, so their lookups stay
separate.

`selector!` identifies a locally checked branch choice. The child kind is
checked by the composition circuit against the child statement. `private_input!`
identifies internal witnesses of the statement and claim circuits. The
structural guard lists all such exceptions and all shared masks.
`private_wires.rs` changes private inputs individually and checks the number of
unused wires for each tested statement mode and VM claim shape.

The common four-lane schedule checks the lane order, node identities, source
uniqueness, selector count, use counts, padding and active values. Rust checks
profile-dependent bounds because query counts, fold widths and claim shapes are
available only when building a schedule. The statement and claim tables allow
repeated private witnesses, while composition joins inputs from several graphs
with their constant and zero-output anchors. Their traversal and integer checks
follow those layouts.

### Transcript schedule

The transcript order of a recursion-targeted proof has one typed source, the
`VerifierStep` list that `VerifierControlPlan` builds in `kernel.rs`. Two
consumers run it and one is checked against it:

- `transcript_program.rs` loops over the steps, so the fixed executor and the
  recorded witness cannot hold an order of their own;
- the transcript AIR preprocesses the same steps through the trusted layout;
- `ProfiledPoseidon2M31Channel` pops the next step on every STWO commitment,
  mix, draw, and proof of work. Host code that runs an operation early, late,
  twice, or not at all is rejected, and `finish` rejects a skipped tail.

The host functions in `prover.rs`, `verifier.rs`, `poseidon2_precompile.rs`, and
`recursive_proof.rs` stay sequential code instead of a loop over that list:

- between two transcript operations they run work whose inputs and outputs have
  different types at each phase: committing a tree, grinding, drawing relations,
  then generating the interaction trace under those relations. A generic driver
  would need one callback per phase, which is the same code split into more
  pieces, and it would turn values that ownership guarantees today, such as the
  drawn relations, into optional state;
- STWO owns everything from the composition draw to the query draws inside
  `prove_ex` and `verify`, so a driver could cover only the prefix;
- the VM and Poseidon2 transcripts interleave at the joint interaction seeds, so
  they are two schedules that meet, not one list;
- the ordinary public prover keeps its own transcript. `VmClaimTranscript` is
  the only point where the two claim phases differ.

## Soundness invariants

The finished system must preserve all of these properties:

- The verifier schedule is derived from a trusted manifest and cannot be
  shortened or reordered by proof bytes.
- The lengths and sizes that a proof states equal those of the AIR and the PCS
  configuration. The native verifier checks them with `verify_stark`
  ([airs.md](airs.md#shape-of-a-proof)) before STWO reads the proof.
- Every wire integer and field word has one canonical encoding; inactive
  fixed-capacity slots are all zero.
- The transcript absorbs the protocol, statement, PCS parameters, commitments,
  claims, sampled values, FRI data, and proof-of-work nonces in the same order
  in the manifest-bound prover, fixed verifier executor, and AIR.
- Every VM or recursion AIR constraint contributes to the composition value.
- Every opened value is bound to an authenticated trace or FRI path.
- Every public LogUp term is accumulated, and the global relation sum is zero.
- A segment leaf binds the VM public claim to exactly one height-zero span.
- The claim circuit only keeps the COMMIT count and last COMMIT clock canonical.
  The `journal` relation fixes both: they end the chain of COMMIT rows, whose
  clocks are the execution clocks of the segment.
- A binary node verifies both children, checks adjacency, and exposes only the
  unique folded parent statement.
- Empty leaves can only pad slots beyond the declared segment count.
- The root statement equals the application-supplied complete-execution
  statement.
- Recursive proof shape and root verification work are independent of the number
  of segment leaves supported by the fixed protocol profile.

## Implementation ledger

[`docs/roadmap.md`](roadmap.md) is the single execution ledger. It owns stable
task IDs, dependencies, task status, acceptance gates, and test evidence for the
macro migration and recursive proving pipeline. This document remains the
technical design and soundness specification; it does not maintain a second task
list that can drift from the implementation order.

## Finish-line definition

The project reaches the recursion finish line only when an application can
submit one expected complete-execution statement and one root proof, the root
verifier checks that statement without descendant proofs, and the serialized
proof size is unchanged across the supported segment counts of the frozen
profile. Passing component tests alone is not completion.

# RV32IM AIR architecture

> **Status: current architecture.** This document describes how the active VM
> AIR is organized. Exact columns, constraints, lookup signs, and component
> order are generated from source and must not be duplicated here.

## Source of truth

The RV32IM backend uses M31, LogUp and STWO. Its felt functions share the
`air-syntax` parser with the [binary AIR backend](binary-air-dsl.md). Column
layout, witness generation and relation handling belong to each backend.

The RV32IM definitions are split across these source files.

- `crates/air/src/schema.rs` declares VM relations, preprocessed lookups, COMMIT
  and support tables, and every external felt-generated table through
  `define_air!`.
- `crates/air/src/opcodes/` declares every ordinary RV32IM opcode family through
  `define_air_fns!`; each file owns execution, witness generation, constraints,
  and relations.
- `crates/air/src/poseidon2.rs` declares Poseidon2 through `define_air_fns!`.
- `crates/prover/src/components/mod.rs` fixes the VM constituent roster and
  routes generated opcode components into the VM proof and Poseidon2 into its
  detached proof.
- `crates/runner/src/ops/` holds decode adapters that call generated felt
  functions; it contains no second opcode-semantics implementation.
- `crates/prover/src/public_boundary.rs` defines the ordered public LogUp terms
  for the native verifier and the recursive segment leaf. The VM relation
  declarations supply tuple widths and transcript challenge positions.

When prose and generated source disagree, the generated source is authoritative.
Changes to a relation, table, or constraint must update tests rather than add a
second handwritten specification.

## Supported instruction set

The decoder and AIR support RV32I integer arithmetic, shifts, comparisons,
loads, stores, branches, jumps, upper immediates, and the RV32M multiplication,
division, and remainder instructions. `crates/air/src/instructions.rs` is the
canonical opcode list. Canonical `ecall` dispatches internal syscalls; COMMIT ID
1 has a proof-bound execution row and advances the ordered Poseidon2 journal.

The active execution-table families are:

- base register and immediate ALU;
- register and immediate shifts;
- register and immediate comparisons;
- equality and ordered branches;
- `lui`, `auipc`, `jal`, and `jalr`;
- loads and stores;
- low and high multiplication;
- division and remainder;
- proof-bound COMMIT selector, argument, Poseidon2, and journal transitions;
- program, memory, Merkle, and clock-update support tables in the VM
  constituent, plus the detached Poseidon2 support table.

## Shared relations

Execution tables connect through LogUp relations rather than direct table
ordering:

- `registers_state` chains `(pc, clock)` transitions;
- `memory_access` chains register-file and read-write-memory accesses;
- `program_access` binds executed instructions to committed program words;
- `merkle` binds committed leaves and roots;
- `poseidon2` and `poseidon2_io` bind permutation calls;
- `journal` chains COMMIT digests in authenticated execution-clock order;
- preprocessed range and bitwise relations constrain bounded values.

The verifier mixes public data before relation challenges are drawn. Component
claimed sums plus verifier-owned public terms must add to zero before the STWO
proof is accepted.

`visit_public_terms` owns the tuple contents, signs and optional slots. Only the
claim representation and arithmetic differ between its two callers. `PublicData`
supplies native words and batches the inversions for present terms. The
recursive circuit reads constrained limbs and records every slot at the
verifier's fixed capacity. An inactive slot selects denominator one before
inversion and contributes zero, so the graph is independent of the claim.

## Representation invariants

- Program counters and memory addresses live in M31. Converting a raw `u32`
  requires proving that its canonical value is below the M31 modulus.
- RV32 register and memory values remain four little-endian byte limbs so all
  `u32` bit patterns are representable.
- Register zero is immutable. Writes to `x0` are discarded by the execution
  semantics and constrained accordingly.
- Each memory or register access consumes its previous `(value, timestamp)`
  tuple and emits its next tuple. The timestamp is `4 * clock + slot`, where the
  slot numbers the accesses of one instruction in operand order. Timestamps
  strictly increase along the chain of an address.
- Program memory is read-only and committed separately from read-write memory.
- Padding rows have one constrained inactive representation and contribute no
  unmatched relation entry.
- Poseidon2 calls bind the full input and output atomically through
  `poseidon2_io`; input and output halves cannot be independently permuted.

## Public values

`PublicData::new` collects the segment claim. It returns `RunClaimError` if the
cycle count does not fit in a `u32` or a claimed output word has no recorded
access. `prove_rv32im` propagates this as `ProvingError::PublicData`.

The native verifier calls `check_public_data` in
`crates/prover/src/public_checks.rs` before the transcript starts. The recursive
claim circuit also checks these properties.

- All three roots are present. Every word that enters a tuple directly is below
  the field order. Register and memory values enter as byte limbs.
- `x0` is zero at both ends, and no access is later than the last cycle.
- The input, the output length word and the output data are word-aligned runs in
  this order. An address thus has at most one public term, which keeps one chain
  of accesses per address.
- The final program counter is below 2^30. Together with the program rows, which
  all lie below 2^22, this excludes jumps to a negative address.

The circuit does not check the zero padding of the last input word. An
application that verifies a recursive proof compares the input digest with one
that it computes from the bytes it expects.

## Shape of a proof

A proof states lengths and sizes that the AIR and the PCS configuration already
fix. STWO relies on them without comparing all of them, so each native verifier
calls `verify_stark` in `crates/prover/src/proof_shape.rs`. It compares them and
returns a `ProofShapeError` before STWO reads the proof:

- The configuration is the verifier's, and there is one commitment, one
  decommitment, one list of samples and one list of query values per tree.
- Every tree has the columns of the AIR, with their sizes. This includes the
  interaction columns, and the fixed columns that each lookup table reads.
- Every column has one sample per mask point and one value per query. Queries
  that meet at one position of the fixed tree carry the same value.
- The FRI layers and the last polynomial have the lengths of the folding
  schedule.
- A tree without columns has no decommitment witness.
- Every field word is below the field order. This includes the words of a
  Poseidon2 hash.

## Security profiles

`secure_pcs_config` in `crates/prover/src/security.rs` holds the PCS parameters
of proofs that need security: 193 FRI queries, 16 bits of proof of work, a
blowup of 2, a fold step of 4, a constant last polynomial and no minimum lifting
size. A verifier refuses a proof whose configuration differs from its own.

| Entry point                                            | Configuration                              |
| ------------------------------------------------------ | ------------------------------------------ |
| Recursion profile, all proofs                          | `secure_pcs_config`                        |
| `stark-v-bench recursion`                              | The recursion profile                      |
| SDK `StarkV::new` and `with_config`                    | The caller's; the SDK exports the function |
| `prove_rv32im`, `verify_rv32im`, all of `continuation` | The caller's                               |
| `stark-v-bench prove` and `bench`                      | `PcsConfig::default()`                     |
| Fibonacci benchmark in `crates/prover/benches`         | 70 queries, 24 bits of proof of work       |

`PcsConfig::default()` is STWO's default: 3 queries, 10 bits of proof of work, a
blowup of 2 and a fold step of 1. Use it for tests only. Its times and proof
sizes do not describe a proof with the parameters above.

With `secure_pcs_config`, the proven soundness is 94 bits for a VM segment proof
whose largest table has 2^20 rows, and 91 bits for a recursion proof (2^22
rows), hence 91 bits for a recursive root. The batching of the opened columns
sets the limit; the query phase alone has 96 bits. The figures are for the
unique decoding regime and come from
[soundcalc](https://github.com/ethereum/soundcalc). They cover FRI,
out-of-domain sampling and constraint composition, with LogUp above them by a
crude count. They assume a random-oracle hash and that the Reed-Solomon bounds
hold for STWO's circle FRI with lifted columns.

Only the recursion profile fixes the table sizes. The native verifier accepts
tables up to 2^29 rows, and a native proof loses one bit each time its largest
table doubles: 92 bits at 2^22 rows, 85 at 2^29.

## Limits of the address space

- For `jalr`, the runner requires both the base and the target to be below
  `JUMP_ADDRESS_LIMIT` (2^30). Otherwise it returns `RunError::JumpOutOfRange`.
- Loads and stores require **both the base register and the effective address to
  be below 2^22 bytes (4 MiB)**. In `crates/air/src/opcodes/load_store.rs`,
  `range_check_20` checks the word index of each. A negative offset can bring
  the effective address into range while the base still fails its check.

The guest runner alone reports memory faults. In `crates/runner/src/lib.rs`,
`memory_fault` returns `RunError::MemoryFault` with one of the following
`MemoryFaultKind` values.

- `StoreIntoText` means a store overlaps the read-only code (TEXT) region.
- `NullPage` means a load or store touches the null page below the TEXT origin.
- `OutOfRange` means the base register or the address is at or above 4 MiB.

The AIR has no row for the last kind. It treats the other addresses as ordinary
read-write memory. Instruction fetches use the separately committed program
tree, so a store cannot change what executes.

The first segment's initial memory tree holds the ELF image, including code,
with zeroes outside the image and in the words supplied by the host as public
input. The public input includes its length word. Later segments carry these
words in memory. Only the last segment's final tree zeroes public output words.

The trees open the words of the read-write regions and every accessed word.
Other words contribute to both roots without a row of their own. A guest can
read its own code even if an earlier segment never opened it.

In the program tree, an address without an instruction has zero leaves. No
opcode has the number zero, so no row executes such an address.

## Why access chains cannot close on themselves

LogUp only checks that tuples balance. A set of accesses that consumes its own
emissions also balances, and the values it carries are then unconstrained. The
memory argument rules this out because every row moves strictly forward in time:

- `registers_state` steps the instruction clock by one per row. The verifier
  requires fewer rows than the field order, so those rows cannot form a cycle
  and their clocks are exactly `1..=clock`. It also requires
  `clock <= MAX_SEGMENT_CLOCK`, so every access timestamp is an integer below
  2^28.
- An access links a timestamp `t` to a previous one in `[t - 2^20, t - 1]`. The
  range check has no zero case, so an access cannot consume its own emission.
- A `clock_update` row links `t` to `t + 2^20 - 1` and proves `t < 2^28`.
- A previous timestamp that wrapped below zero would lie within 2^20 of the
  field order. No row and no public term emits one.

Each link therefore increases an integer, and no cycle exists.

## Why the trees hold exactly the committed state

The program, initial memory and final memory trees share the `merkle` relation.
Every claim carries the role of its tree: 0, 1 and -1. Program rows open role 0
only, so an instruction cannot come from a memory tree.

- The only claims without a parent are the three public roots. An enabled
  `merkle` row consumes the claim of its parent and emits each child claim at
  most once. A disabled row emits nothing. By induction from the root, each tree
  has at most one claim per position, so an address is opened at most once per
  tree. In an honest trace every child multiplicity is already 0 or 1.
- A child that no row opens is reported under role 2, with its position and
  digest: added by the initial tree, removed by the final one. These claims
  cancel only when both trees skip the same positions with the same digests. The
  final root therefore equals the initial root everywhere outside the opened
  addresses.
- A memory row either moves its word (multiplicity equal to its role) or only
  opens its leaves (multiplicity 0). The second kind stands for a public input
  word in the initial tree or a public output word in the final tree, and its
  leaves are zero. The initial root of a segment is thus independent of the
  public input.
- The public input words are the length word and the data after it, up to the
  input length. They are public in the first segment only. Later segments
  receive them, like any other memory, through the root that the previous
  segment ends with, so they claim no input word. The rest of the input buffer
  is ordinary memory.
- Initial words are emitted at clock zero, before the first access.

## Single-source requirement

AIR, witness generation, column layout, and interaction-trace registration must
come from the macro DSL. RV32IM components use `define_air!` or
`define_air_fns!`. Handwritten `FrameworkEval` components, standalone
`define_component_tables!` declarations, and wrapper macros that conceal either
pattern are not accepted.

Every AIR currently reachable from the recursion roster is authored directly
through one of the two accepted macros, including the inner VM components. The
owners of the universal components come from `universal_roster!` in
`crates/recursion/src/roster.rs`. The structural guard in
`crates/recursion/tests/air_dsl_guard.rs` checks the VM list and the policy of
every owner in both rosters, and rejects violations. A new component must join
its list and satisfy the same rule.

## Verification expectations

Each opcode family has guest execution and constraint coverage through
`test_bin_e2e!` in `crates/prover/src/components/mod.rs`. The integration tests
in `crates/prover/tests/` exercise real proofs and public-value mutations.
`crates/continuation/tests/execution.rs` checks the complete execution against
the expected program.

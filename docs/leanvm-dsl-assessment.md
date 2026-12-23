# Declaring Ethereum’s leanVM in stark-v

<!-- cspell:ignore leanvm xmss sphincs leanda multilinear sumcheck arithmetization WHIR bytecode deref -->

The compatibility target is
[leanVM at 9c35d83](https://github.com/leanEthereum/leanVM/tree/9c35d8392099d4938c52b251a8bbc575d64e11db).
The acceptance test is to prove the same Ethereum guest with two independent
builds, exchange proofs, and compare the entire bytecode, public input, claims
and proof byte for byte. A proof that verifies locally alone cannot establish
that the guest and the verifier still agree with upstream.

## What the machine proves

The
[VM specification](../leanvm/reference/doc/leanvm/body/02-vm-specification.tex)
uses two binary fields. One limb belongs to
`K = GF(2)[x] / (x^64 + x^4 + x^3 + x + 1)`. Three limbs form a memory word in
`E = K[y] / (y^3 + y + 1)`. Addition is XOR. With generator `g = x`, address `i`
is represented by `g^i`. Advancing the program counter by one multiplies it by
`g`. The two initial memory cells hold the 32 public bytes in their low two
limbs, with both high limbs zero.

The witness fixes memory for the entire execution. Each instruction checks
relations among its cells, including any destination. Each row consumes the
current pair of registers and emits its successor. Rows can therefore be grouped
by instruction, even when execution interleaves many instructions.

| Table in opcode order | Columns | What the row checks                                               |
| --------------------- | ------: | ----------------------------------------------------------------- |
| XOR                   |      15 | The destination holds the limbwise sum of two words.              |
| MUL_NATIVE            |      15 | The destination holds their product reduced using `y^3 = y + 1`.  |
| SET_CONSTANT          |       8 | The addressed cell agrees with the immediate in the program.      |
| DEREF                 |      15 | The target equals a local value, return address or frame pointer. |
| JUMP                  |      14 | A condition selects the next program counter and frame pointer.   |
| KECCAK                |     137 | The memory reads and outputs agree with a Keccak-f permutation.   |

Widths include lookup counts and virtual columns. See the
[instruction tables](../leanvm/reference/doc/leanvm/body/07-instruction-tables.tex)
for the operand layout and formulas.

## Declaring an instruction

The design separates a column’s source for honest witness generation from the
polynomial relations that check it. For example, the JUMP row obtains a
condition `v`, destination `d` and frame `f` from three memory accesses. The
memory tuples include both zero high limbs for each value. The prover supplies
`b = [v != 0]` and `w = inverse(v)`, using zero for the inverse of zero. The
declaration must enforce both equations

```text
b + v*w = 0
v*(b + 1) = 0
```

When `v = 0`, the first equation forces `b = 0`. Otherwise the second forces
`b = 1`. The successor is `(b*d + (b+1)*g*pc, b*f + (b+1)*fp)`. All terms have
degree at most two. An inverse calculation in the witness alone would leave the
branch unchecked.

In the [binary AIR syntax](binary-air-dsl.md), the condition read and the two
constraints appear in the JUMP table as follows.

```text
access(cnt_c) memory(fp * o_c, v_cond, 0, 0);
constrain b + v_cond * w;
constrain v_cond * (b + 1);
```

The `access` statement generates both halves of a lookup from one count column.
The two `constrain` statements share a single tuple. Repeating `emit` and
`consume` for the same read would add a second interaction. The ordering of the
pushes and pulls is part of the proof format.

Each
[bus interaction](../leanvm/reference/doc/leanvm/body/06-bus-interactions.tex)
uses a 16-coordinate tuple with the separator in slot zero. Unused slots are
zero.

| Separator | Interaction | Boundary or matching tuple                                                                   |
| --------- | ----------- | -------------------------------------------------------------------------------------------- |
| 1         | State       | Push `(1,1)` initially and pull `(g^(program_length-1),1)` at the end.                       |
| g         | Memory      | Seed each address with count 1 and its three limbs. Pull the final count and the same limbs. |
| g²        | Bytecode    | Do the same for the public opcode and twelve operand slots.                                  |
| g³        | Constraints | Push the residuals and pull zeros.                                                           |

A read pulls the tuple at count `r` and pushes it at `g*r`. The count product
also checks that executed reads have nonzero counts. The verifier checks the
public program directly. It checks memory against committed columns. The state
boundary ensures a walk from entry to exit, even if the row multiset also
contains closed walks.

### Where KECCAK’s 137 columns live

| Columns | Storage                               | Contents                                                     |
| ------: | ------------------------------------- | ------------------------------------------------------------ |
|      35 | Individual blocks in the stack        | `o_x1`, three fills, 30 memory counts and the bytecode count |
|      39 | Slots in the shared `q_keccak` column | 25 input lanes and 14 columns from `pc` through `o_x0`       |
|      63 | Virtual words                         | 36 output words and 27 input words                           |

The 14 columns at the head of the table use spare slots after the input and
intermediate states. The
[Keccak reduction](../leanvm/reference/doc/leanvm/body/c-keccak-gkr.tex) checks
claims on virtual words against committed data. A zero input row has the
permutation of zero as its output. Setting all virtual outputs to zero would
change the padding correction.

## Why the binary backend emits data

The two proof systems share a
[field-independent front end](../crates/air-syntax/src/lib.rs). It parses
statements and inline functions and supports static loops and index expressions.
Both backends support `map` and `sum` in expressions. `stwo-macros` supplies M31
arithmetic and LogUp. The
[binary backend](../crates/binary-air-macros/src/eval.rs) uses K and E and
balances the bus by grand product. It has no LogUp batching or M31 clock and
access intrinsics. It rejects a coordinate above degree two. A derived
expression never silently becomes a new witness column to meet a degree budget.

The [machine declaration](../leanvm/crates/verifier/src/machine.rs) lives in one
exported `macro_rules! machine`. Two expansions serve different needs.

- `define_binary_air` emits constant data in `verifier::layout::machine`. The
  native verifier already evaluates forms. The upstream
  [prover](../leanvm/reference/crates/prover/lean_vm_core/src/tables.rs)
  converts those forms to coordinates, and the
  [aggregation crate](../leanvm/reference/crates/aggregation/src/claim_pool.rs)
  flattens the coordinates into guest data. These consumers can keep their
  existing evaluators.
- `define_binary_fill` emits code that fills witness columns from the trace,
  decoded instructions and memory. This expansion runs in the prover crate,
  where those types are available.

Column order, tuple order, coordinate order and explicit trailing zeros are part
of the layout contract. Within a coordinate the backend sorts monomials,
combines coefficients and drops zero terms. The upstream prover also filters
zero coefficients before producing guest data. Reordering summands alone
therefore leaves the guest unchanged.

See [how the machine is declared](leanvm-machine.md) for what stays in Rust and
why, including ISA encoding and the public-input opening. The
[instruction guide](leanvm-add-instruction.md) works through a seventh opcode
with two reads that can name the same cell.

## Ethereum conformance and measurement

[One guest](../leanvm/reference/guests/lean_ethereum.py) handles raw signatures,
blob encoding checks and recursive verification. Its compiler iterates until the
assumed bytecode size agrees with the compiled program. The
[statement](../leanvm/reference/doc/leanvm/body/10-ethereum.tex) binds the guest
IV, two signature claim digests, the DA digest and the deferred bytecode claim
into the public input. The final verifier also checks the deferred claim.

The [driver](../leanvm/conformance/src/main.rs) builds deterministic fixtures.
Each leaf checks signatures from distinct test keys or whole 128 KiB blobs. The
`recursion` case reads two XMSS leaves with disjoint keys. The `mixed` case
combines an XMSS leaf and a SPHINCS leaf. A second parent, `mixed-da`, combines
that proof with a LeanDA leaf. The final claims must contain both signature
lists and the child’s blob commitment. Without fresh blobs,
[aggregation](../leanvm/reference/crates/aggregation/src/node.rs) passes on the
first available child commitment under `OutputClaims::All`.

Each proving process checks the sorted claims and blob root against its inputs
and verifies its own aggregate. In paired mode each build also deserializes and
verifies the other build’s artifacts. The coordinator compares the bytes
directly and reports SHA-256 digests for auditing.

| Case        |  Small run |     `--readme` |                   Log inverse rate |
| ----------- | ---------: | -------------: | ---------------------------------: |
| leanXMSS    |          1 |          1,300 |                                  2 |
| leanSPHINCS |          1 |            500 |                                  1 |
| LeanDA      |     1 blob |       32 blobs |                                  1 |
| Recursion   | 2 × 1 XMSS | 2 × 1,300 XMSS | 1 for the parent, 2 for each child |

### Small-case results

Both builds produced identical bytecode, public inputs, claims and proofs in
three runs per side. Each verifier accepted the other build’s proofs. The
compiled guest matched across all 67,108,864 bytes and all 188 substituted
constants.

| Case                                | VM cycles | Proof bytes |
| ----------------------------------- | --------: | ----------: |
| leanXMSS                            |    18,522 |     189,176 |
| leanSPHINCS                         |    22,000 |     272,296 |
| LeanDA                              |   189,651 |     286,544 |
| Second XMSS leaf                    |    18,525 |     190,104 |
| Two XMSS proofs aggregated into one |   330,787 |     292,704 |

These runs establish compatibility for the tested inputs. Timing varied enough
between repetitions that the small cases cannot establish a speed difference.

### Reproduce the comparison

From the repository root, use a fresh output directory for each run. The
reference build uses a separate Cargo workspace in `leanvm/target/reference`
with path dependencies on the pinned checkout. Both drivers use release mode,
native CPU features, thin LTO, one codegen unit, jemalloc and four threads by
default. Keep CPU tiers disabled. Run the measurement alone on the machine. The
baseline workspace copies the driver source. Repeat `build-reference` and
rebuild the candidate after a driver change, including the addition of `guest`
mode.

```sh
RUSTUP_TOOLCHAIN=1.100.1 uv run leanvm/conformance/compare.py build-reference leanvm/reference leanvm/target/reference
cd leanvm
cargo build --release -p leanvm-conformance
cd ..
uv run leanvm/conformance/compare.py guest leanvm/target/guests --candidate leanvm/target/release/leanvm-conformance
```

The source and destination shown for `build-reference` are the defaults. Both
`guest` and `run` default to the reference binary at
`leanvm/target/reference/target/release/leanvm-conformance`. To override it,
pass a reference binary path before the output directory.

The `guest` command compiles the Ethereum guest without proving. Each driver
writes the stacked bytecode and the aggregation crate dumps the substitutions
for the final compilation through `DBG_PLACEHOLDERS`. The JSON report gives
bytecode sizes and SHA-256 digests, the number of constants per build and the
names of any differing constants. A mismatch in either the constants or the
bytecode returns a failing exit status. Inspect the two `constants` files in the
output directory to compare values.

Run the proof comparison separately to check the statement and proof bytes and
verify each proof with the other build.

```sh
uv run leanvm/conformance/compare.py run leanvm/target/small --candidate leanvm/target/release/leanvm-conformance
```

The default small run includes both mixed parents. Select `--case mixed-da` to
run just the three required leaves and the two mixed parents. The `--readme`
benchmark defaults to the upstream cases in the size table. Pass
`--readme --case mixed-da` to scale the mixed tree explicitly.

Omit `--candidate` for reference measurements alone. Use `--case recursion` to
include only the two required leaves and their parent. The `second` row reports
the cost of the second XMSS leaf. Use `--size xmss=64` to change both leaf
sizes. Other overrides are `--size sphincs=8` and `--size da=2`.

The [coordinator](../leanvm/conformance/compare.py) alternates which build runs
first over at least three rounds. Each sample starts a fresh process. Proving
time covers matrix construction, if any, and aggregation, including child
replay. It excludes key generation, signing, guest compilation, child file
reads, proof serialization and final verification. Peak RSS is the process
high-water mark through aggregation, including setup. The parent’s peak excludes
child proving. Proof size counts serialized aggregate bytes separately from
claims. JSON lines include samples, medians, minima and maxima, and ratios of
candidate median to reference median. A ratio above one means the candidate used
more time, memory or bytes for that metric.

## Counting replaced code

Run `uv run leanvm/conformance/source_count.py` from the repository root. It
compares production Rust sources in the verifier and prover core with the pinned
files. It skips unchanged symlinks, blank lines, line comments, test files and
trailing test modules. Identical trimmed lines cancel across files, including
lines moved from one module to another. The report gives removed and added lines
separately, plus their difference. Formatting changes can affect the counts. Use
the counts as a measure of source changes only.

Use `--extra PATH` once per declaration file or reusable macro source directory
to show its size separately. A declaration inside either measured crate is
already included in the candidate total. Generated Rust expansions, upstream
protocol dependencies and the benchmark driver are outside the comparison.

At `3e8a0b9`, the counter found **1,001 removed and 839 added lines** across the
verifier and prover core relative to `9c35d83`, a net reduction of 162. The 330
lines of `machine.rs` are included in the candidate sources. The reusable binary
backend measured 2,530 lines and the shared syntax crate 337 lines. Those two
figures describe the size of the crates and include code shared with other
machines. They do not measure the net change across the whole repository.

```sh
uv run leanvm/conformance/source_count.py --extra leanvm/crates/verifier/src/machine.rs --extra crates/binary-air-macros/src --extra crates/air-syntax/src
```

## Remaining checks

Measure the larger workloads on the same host and inspect any byte mismatch
before interpreting ratios. Keep the ordered layout, adversarial witness tests
and recursive proof exchange in the regression suite.

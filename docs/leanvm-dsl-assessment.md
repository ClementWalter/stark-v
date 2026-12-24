# Declaring Ethereum’s leanVM in stark-v

<!-- cspell:ignore leanvm xmss sphincs leanda multilinear sumcheck arithmetization WHIR bytecode deref -->
<!-- cspell:words mktemp pathlib -->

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

## What the mutation campaign establishes

The [mutation driver](../leanvm/tools/mutate.py) removes one rule at a time in a
scratch copy. It runs the tests assigned to that rule and records how their
verdict changes. The initial campaign covered **408 rules**. The tests caught
404 removals through adversarial cases. Four more broke honest execution only.
No removal in that campaign went undetected. These counts predate the
declaration of program conditions and the second machine’s carrier checks.

| Rules | What changed when the rule was removed                                                            |
| ----: | ------------------------------------------------------------------------------------------------- |
|   400 | A forgery rejected with the rule in place was accepted.                                           |
|     4 | A later check still rejected the altered proof. The test detected a change in the reported error. |
|     4 | Removing a seed or final block for memory or bytecode broke honest execution.                     |

The four error changes were for `protocol.gkr_layer`, `protocol.rows`,
`protocol.memory` and `protocol.high_limb`. These cases show where the verifier
detects a problem. They do not establish that removing the first check alone
would allow an invalid proof.

The merged results contain 397 outcomes from scratch revision `4d08db4` and 11
from scratch revision `4fdd96d`. The latter changed the tests and mutation
driver. The first pass caught 336 of 355 removals. The team corrected the tests
or edits for the other 19, splitting nine of them into 58 finer rules before
rerunning the affected cases. The final count includes each resulting rule once.

### 2026-12-24 · removal results

The [release campaign](roadmap.md#rule-removal-campaign) tested the machine at
`b3c9afd60` and used the corrected driver at `98794d075` for the carrier rerun.
The reports cover each of the **439 rules** in `--list` exactly once. All
records share the same source digest. No removal went undetected.

| Rules | Effect of removal                                                                |
| ----: | -------------------------------------------------------------------------------- |
|   431 | An assigned test accepted a forgery.                                             |
|     4 | An assigned test detected a change in the rejection error.                       |
|     4 | Only honest execution failed, for the memory and bytecode seed and final blocks. |

### Coverage limits

- The compiler rejects duplicate relation separators and accesses without
  counts. The campaign did not remove those checks. The width of the second cell
  of a value slot was reviewed in source only.
- KECCAK has a unique operand shape, so the campaign did not substitute another
  instruction for its opcode. An out-of-bounds memory read has a rejection test
  but no single rule to remove.
- Separate tests exercise padding, announced rate, stack limits and proof
  length. An independent model checks the bit slices of virtual words. These
  checks sit outside the removal count.
- WHIR, ring switching and the Keccak GKR implementation come from the pinned
  reference. The campaign neither audits those protocols nor proves that the
  declared rules together suffice for soundness. Layout comparison and proof
  exchange check agreement with the reference on the tested cases.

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

The 2026-12-24 run at `b3c9afd60` reproduced the cycle and proof sizes below.
The [evidence log](roadmap.md#leanvm-release-checks--2026-12-24) records the
commands.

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
| XMSS and SPHINCS                    |   391,574 |     314,920 |
| Mixed signatures and a LeanDA proof |   450,042 |     328,632 |

These runs establish compatibility for the tested inputs. Timing varied enough
between repetitions that the small cases cannot establish a speed difference.

### Dependency versions

The two builds resolve dependencies from separate lockfiles. Different library
versions could affect timings even if the machine produced the same proof bytes.
Before the final comparison, 26 version pins in
[`leanvm/Cargo.lock`](../leanvm/Cargo.lock) aligned the shared registry
dependencies with the [reference lockfile](../leanvm/reference/Cargo.lock). The
[lockfile test](../leanvm/crates/conformance/tests/lockfile.rs) requires every
reference version and checksum for each shared registry package name to appear
in the candidate lockfile. Additional versions needed by the workspace are
allowed. The test excludes local and Git packages.

### README-size measurements

At scratch revision `2e34065`, each build ran five times per case with four
threads on the same host at the
[reference benchmark sizes](../leanvm/reference/README.md). The bytecode, public
input, claims and proof bytes matched in every case. Each verifier accepted the
other build’s proofs.

The paired columns give the reference first and the declared machine second.
Times are median seconds. Peak RSS is the median process peak in whole MiB,
rounded down. The time ratio divides the candidate median by the reference
median before rounding. The range gives the lowest and highest ratio **within
individual rounds**. Values above one mean the candidate took longer.

| Case                                | VM cycles | Proof bytes |        Time (s) | Time ratio | Round range | Peak RSS (MiB) |
| ----------------------------------- | --------: | ----------: | --------------: | ---------: | ----------: | -------------: |
| 1,300 XMSS                          | 1,101,742 |     256,368 | 13.858 / 13.631 |      0.984 | 0.954–1.016 |  4,606 / 4,608 |
| 500 SPHINCS                         | 2,173,178 |     370,384 | 24.655 / 24.503 |      0.994 | 0.887–1.022 |  7,144 / 7,143 |
| 32 LeanDA blobs                     | 2,568,776 |     348,944 | 11.676 / 11.921 |      1.021 | 0.877–1.041 |  5,688 / 5,689 |
| Second 1,300 XMSS leaf              | 1,101,822 |     258,160 | 13.430 / 13.470 |      1.003 | 0.943–1.031 |  4,608 / 4,606 |
| Two XMSS proofs aggregated into one |   458,796 |     327,528 |   2.110 / 2.247 |      1.065 | 0.942–1.209 |  1,050 / 1,044 |

Every range crosses 1.0. Even the largest median difference, 6.5% longer for
recursion, changed direction between rounds. These measurements show no
difference beyond noise. Five rounds cannot rule out small differences.

#### 2026-12-24 · `b3c9afd60`

The benchmark VM ran Ubuntu 24.04.5 LTS on a 2.20 GHz Intel Xeon with four vCPUs
(two cores, two threads per core) and 16,369,256 KiB of RAM. The benchmark ran
with four threads and five rounds, alternating which build ran first. The table
uses the same units and order as above. Compare ratios within a run because the
two runs used different hosts. The bytecode, public inputs, claims and proofs
matched byte for byte, and both verifiers accepted each other's proofs. All
cycle counts and proof sizes agree with `2e34065`.

| Case                                | VM cycles | Proof bytes |        Time (s) | Time ratio | Round range | Peak RSS (MiB) |
| ----------------------------------- | --------: | ----------: | --------------: | ---------: | ----------: | -------------: |
| 1,300 XMSS                          | 1,101,742 |     256,368 | 12.319 / 12.230 |      0.993 | 0.934–1.033 |  4,610 / 4,606 |
| 500 SPHINCS                         | 2,173,178 |     370,384 | 22.222 / 22.282 |      1.003 | 0.980–1.202 |  7,139 / 7,136 |
| 32 LeanDA blobs                     | 2,568,776 |     348,944 | 10.735 / 11.158 |      1.039 | 0.962–1.632 |  5,689 / 5,687 |
| Second 1,300 XMSS leaf              | 1,101,822 |     258,160 | 12.120 / 12.108 |      0.999 | 0.982–1.028 |  4,610 / 4,609 |
| Two XMSS proofs aggregated into one |   458,796 |     327,528 |   1.942 / 1.954 |      1.006 | 1.001–1.122 |  1,057 / 1,050 |

LeanDA showed the largest difference between medians. Its third round had a
ratio of 1.632. Recursion took longer in all five pairs despite a ratio of
medians of 1.006. The controls below measure variation on the same VM.

### LeanDA control

The [control](../leanvm/tools/ab_times.py) runs the same reference binary under
two names alongside the candidate. Each proves once before measurement. The
three positions rotate between rounds. Dividing the second reference time by the
first gives a measure of variation on this host without changing the program.
The control reports the median of per-round ratios, which can differ from the
ratio of medians above.

With 32 blobs and four threads over ten measured rounds, the first reference run
had a median time of 11.967 seconds.

| Compared with the first reference | Median seconds | Median ratio | Ratio range | Slower rounds |
| --------------------------------- | -------------: | -----------: | ----------: | ------------: |
| Same reference binary             |         12.027 |        0.985 | 0.663–1.041 |       4 of 10 |
| Declared machine                  |         11.918 |        0.991 | 0.637–1.039 |       5 of 10 |

Both minima came from round seven. The first reference run took 19.543 s while
the repeat took 12.950 s and the declared machine took 12.451 s. The median
difference between implementations was smaller than the variation between two
runs of the same executable. This control gives no evidence of a consistent
LeanDA speed advantage for either build.

With stage tracing enabled for ten further rounds, the median whole-proof ratio
was 0.989 (0.672–1.051), again slower in five rounds. An earlier comparison
before the dependency pins had suggested a 3% LeanDA slowdown. The controlled
runs with matching versions did not reproduce it. They cannot distinguish the
effect of dependency versions from run-to-run variation in that earlier
comparison.

#### LeanDA on 2026-12-24 · `b3c9afd60`

The control measured ten rounds at 32 blobs and four threads. The first
reference median was 10.749 s.

| Compared with the first reference | Median seconds | Median ratio | Ratio range | Slower rounds |
| --------------------------------- | -------------: | -----------: | ----------: | ------------: |
| Same reference binary             |         10.742 |        0.999 | 0.610–1.032 |       3 of 10 |
| Declared machine                  |         10.776 |        1.002 | 0.787–1.048 |       6 of 10 |

The control did not reproduce the size of the LeanDA timing difference in the
five-round run. The same binary also varied substantially between runs.

### Recursion control

The recursion over two leaves of 1,300 XMSS signatures was timed the same way
for 20 rounds, by calling the two drivers directly. The repeated reference had a
median ratio of 0.991 (0.830–1.205) and was slower in 8 rounds. The declared
machine had 0.995 (0.818–1.051) and was slower in 7. The 6.5% in the table above
is therefore run-to-run variation.

#### Recursion on 2026-12-24 · `b3c9afd60`

The control used the same reference children for all three builds, with 1,300
XMSS signatures per child. Over 20 rounds the first reference median was 1.948
s.

| Compared with the first reference | Median seconds | Median ratio | Ratio range | Slower rounds |
| --------------------------------- | -------------: | -----------: | ----------: | ------------: |
| Same reference binary             |          1.951 |        0.998 | 0.857–1.063 |       8 of 20 |
| Declared machine                  |          1.944 |        0.997 | 0.859–1.127 |       9 of 20 |

The five-round pattern did not persist. Both controls put the declared machine's
median ratio close to that of two runs of the reference. These measurements show
no consistent slowdown on this VM.

### Reproduce the comparison

From the repository root, use a fresh output directory for each run. The
reference build uses a separate Cargo workspace in `leanvm/target/reference`
with path dependencies on the pinned checkout. Both drivers use release mode,
native CPU features, thin LTO, one codegen unit, jemalloc and four threads by
default. Keep CPU tiers disabled. Run the measurement alone on the machine. The
baseline workspace copies the driver source. Repeat `build-reference` and
rebuild the candidate after any driver change.

```sh
RUSTUP_TOOLCHAIN=1.100.1 uv run leanvm/conformance/compare.py build-reference leanvm/reference leanvm/target/reference
cd leanvm
cargo build --release --locked -p leanvm-conformance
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
uv run leanvm/conformance/compare.py run leanvm/target/readme --candidate leanvm/target/release/leanvm-conformance --readme --repeat 5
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

For the LeanDA control, use the same path for both reference labels.

```sh
uv run leanvm/tools/ab_times.py --case da --size 32 --rounds 10 \
  reference=leanvm/target/reference/target/release/leanvm-conformance \
  again=leanvm/target/reference/target/release/leanvm-conformance \
  ours=leanvm/target/release/leanvm-conformance
```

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

At scratch revision `2e34065`, the counter found **1,016 removed and 852 added
lines** across the verifier and prover core relative to `9c35d83`, a net
reduction of 164. The 330 lines of `machine.rs` are included in the candidate
sources. The reusable binary backend measured 2,530 lines and the shared syntax
crate 337 lines. Those two figures describe the size of the crates and include
code shared with other machines. They do not measure the net change across the
whole repository.

```sh
uv run leanvm/conformance/source_count.py --extra leanvm/crates/verifier/src/machine.rs --extra crates/binary-air-macros/src --extra crates/air-syntax/src
```

## Upstream comparison

The reference stays at `9c35d83`. On 2026-12-24, upstream `main` pointed to
`521e2b25005600713d485a0fa9e89d8db240baec`. In a separate upstream checkout,
`git diff 9c35d83 521e2b25 -- '*.rs'` showed four changes to tracing. LeanDA and
the CPU prover enter spans explicitly so the build can omit the tracing
attribute macro. The other changes affect dependency configuration, tier
generation and lockfiles.
`git diff --exit-code 9c35d83 521e2b25 -- guests crates/aggregation crates/isa`
exited successfully. The guest and instruction encoding have the same sources at
both revisions.

On `950bfc08b`, the comparison built the candidate at the pin and compared it
with a reference built from upstream main. The guest and small proof comparisons
passed. The driver checked the upstream revision in a scratch copy. The
candidate kept its pinned dependencies throughout.

The commands below start in `leanvm/`.

```sh
cargo build --release --locked -p leanvm-conformance
root=$(mktemp -d)
git -C .. archive HEAD | tar -x -C "$root"
git init -q "$root/leanvm/reference"
git -C "$root/leanvm/reference" fetch --quiet --depth=1 https://github.com/leanEthereum/leanVM 521e2b25005600713d485a0fa9e89d8db240baec
git -C "$root/leanvm/reference" checkout --detach FETCH_HEAD
git -C "$root/leanvm/reference" rev-parse HEAD
candidate="$PWD/target/release/leanvm-conformance"
cd "$root/leanvm"
uv run --no-project python -c 'from pathlib import Path; p=Path("conformance/compare.py"); p.write_text(p.read_text().replace("9c35d8392099d4938c52b251a8bbc575d64e11db","521e2b25005600713d485a0fa9e89d8db240baec"))'
uv run --script conformance/compare.py build-reference
uv run --script conformance/compare.py guest target/guest --candidate "$candidate"
uv run --script conformance/compare.py run target/small --candidate "$candidate"
```

### Testing a possible pin update

On 2026-12-24, a scratch run tested **both builds** at `521e2b25` in a scratch
copy of `948d3ed77`. It changed the reference checkout and substituted the full
revision in the two workspace manifests and lockfiles, `conformance/compare.py`
and `crates/conformance/tests/owners.rs`. The repository still pins `9c35d83`.

The following checks passed from the scratch `leanvm/` directory. The guest had
the
[same digest and constants](roadmap.md#lvm-004-guest-against-the-pin--2026-12-24)
as the pinned run. All seven small proofs matched byte for byte and verified in
both directions. The README-size benchmark remains a comparison with the pin.

```sh
cargo test --release --locked -p aggregation --test literals
cargo test --release --locked -p conformance --test owners
cargo test --release --locked -p conformance
cargo test --release --locked --workspace
cargo clippy --release --locked --workspace --all-targets -- -D warnings
(cd two_carriers && cargo test --release --locked --workspace && cargo clippy --release --locked --workspace --all-targets -- -D warnings)
cargo build --release --locked -p leanvm-conformance
uv run --script conformance/compare.py build-reference
uv run --script conformance/compare.py guest target/guest --candidate target/release/leanvm-conformance
uv run --script conformance/compare.py run target/small --candidate target/release/leanvm-conformance
```

## Declaration and compatibility

The [project roadmap](roadmap.md#leanvm-declared-in-the-air-language) tracks
four leanVM entries.

- **LVM-001** records guest equality, sensitivity to changes in the declaration
  and agreement of guest literals in the roadmap’s evidence log.
- **LVM-002** places the DEREF and KECCAK flag restrictions in the declaration.
  The bytecode validator applies the resulting masks to each instruction.
- **LVM-003** generalizes shared storage and virtual word reductions to other
  tables. The test workspace `leanvm/two_carriers` declares a second one.
- **LVM-004** renders the seven identified scalar assignments and four families
  of hashing expressions before the guest compiler runs. The
  [guest layout conventions](leanvm-machine.md#what-the-in-guest-verifier-reads)
  fix the meaning of the arrays on both sides of the proof.

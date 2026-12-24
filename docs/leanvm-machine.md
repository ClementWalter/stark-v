# How leanVM is declared

<!-- cspell:ignore leanvm bytecode keccak deref qkeccak sumcheck multilinear whir zkdsl gkr OWIN IWIN -->

leanVM's tables, columns, bus tuples and constraints are written once, in
[`leanvm/crates/verifier/src/machine.rs`](../leanvm/crates/verifier/src/machine.rs).
Nothing else states them. This page shows how to read that file, what is
computed from it, and which facts still live in Rust and why. The language
itself is described in [binary-air-dsl.md](binary-air-dsl.md), and
[leanvm-add-instruction.md](leanvm-add-instruction.md) walks through a new
table.

## One text, two expansions

`machine.rs` holds a single macro whose body is the declaration. It hands that
text to whichever backend the caller names.

```rust
macro_rules! machine {
    ($backend:path) => { $backend! { bus 16; relation state(pc, fp) = 0; /* .. */ } };
}
```

The verifier crate expands it into constant data, and the prover crate expands
the same text into the code that fills the witness.

```mermaid
flowchart LR
    D[machine.rs] -->|define_binary_air| M[layout::machine: constant data]
    D -->|define_binary_fill| F[lean_vm_core: witness fill]
    M --> L[layout.rs: forms, blocks, placements]
    M --> B[bus.rs: boundary terms]
    M --> K[keccak.rs: word windows]
    L --> V[native verifier]
    L --> P[prover: leaf inputs, table sumcheck]
    L --> G[aggregation: guest constants]
```

The pinned `isa`, `keccak_gkr` and `zkdsl_compiler` crates stay unchanged. The
local `aggregation` crate shares the pinned sources except for the guest loader,
which reads the source rendered at build time.

## Reading the declaration

### The bus

```text
bus 16;
relation state(pc, fp) = 0;
relation memory(address, count, v0, v1, v2) = 1;
relation bytecode(pc, count, opcode, ..) = 2;
constraints = 3;
```

A tuple has 16 slots. Slot 0 is the relation's separator, `g` raised to the
number after `=`. A relation with a `count` field is write-once storage: it is
reached only through `access`, explained below.

### Shared columns and boundaries

Columns no table owns are declared with the number of rows they span, and with
the expression that fills them.

```text
shared {
    mem: [3] over memory = cell.word.to_limbs().map(F64);
    mem_final over memory = ctx.g_at(cell.count);
    bytecode_final over bytecode = ctx.g_at(count);
    q_keccak over keccak * 64;
}
```

`q_keccak` spans 64 runs of the KECCAK table's height. The Keccak reduction
writes it, so it has no source here.

A boundary is a pair of tuples that no table row produces. The three boundaries
start and end the execution, seed and retire every memory cell, and do the same
for every instruction of the program.

```text
boundary one { emit state(1, 1); consume state(last_pc, 1); }
boundary memory {
    emit memory(index, 1, mem[0], mem[1], mem[2]);
    consume memory(index, mem_final, mem[0], mem[1], mem[2]);
}
boundary bytecode {
    emit bytecode(index, 1, program);
    consume bytecode(index, bytecode_final, program);
}
```

`index` is `g^i` on row `i`, `last_pc` is the last instruction's `g` power, and
`program` fills the rest of the tuple with the public program's words.

### A table

JUMP shows every kind of statement a table uses.

```text
table jump = 4 from trace.jump as Op::Jump { oc, od, of } {
    columns {
        pc = ctx.g_at(row.pc);
        fp = ctx.g_at(row.fp);
        o_c = ctx.g_at(oc);
        ..
        v_cond = ctx.limbs(row.fp + oc)[0];
        ..
        cnt_c: count = ctx.g_at(row.rc);
        ..
        w = inverse(v_cond);
        b = F64(u64::from(!v_cond.is_zero()));
    }
    emit state(pick(b, g * pc, v_pc), pick(b, fp, v_fp));
    consume state(pc, fp);
    access(cnt_bc) bytecode(pc, tag, o_c, o_d, o_f, 0, 0);
    access(cnt_c) memory(fp * o_c, v_cond, 0, 0);
    ..
    constrain b + v_cond * w;
    constrain v_cond * (b + 1);
}
```

- **The head** gives the opcode, the trace rows the table is filled from, and a
  pattern that names the instruction's operands.
- **`columns`** lists the columns in their committed order. The right side of
  each is the Rust expression that fills it on an executed row. It decides only
  whether an honest prover succeeds. What the verifier checks comes from the
  statements below.
- **`emit` and `consume`** push and pull a tuple. The `i`-th `emit` and the
  `i`-th `consume` of a table form one pair, and the order of the statements is
  the order of the tuples in the proof.
- **`access(count) relation(..)`** reads or writes a write-once cell. It pulls
  the tuple at `count` and pushes it at `g * count`. A column is a read count
  because an `access` uses it. Each count column serves exactly one `access`.
- **`constrain e;`** requires `e = 0` on every executed row. A table's
  constraints travel as one last tuple, pulled as zeros.

A value a row derives is not a column. JUMP's next program counter, XOR's sum
and MUL's product are written where they are used, as a coordinate of degree at
most 2. A higher degree does not compile.

XOR and MUL_NATIVE share their columns and all tuples but one, so they are one
body with two heads. The body branches on the static `opcode`.

```text
table xor = 0 from trace.xor as Op::Xor { a, b, c }, mul = 1 from trace.mul as Op::Mul { a, b, c } {
    ..
    let vc = if opcode == 1 { ext_mul(va, vb) } else { map(i, 0..3, va[i] + vb[i]) };
    access(cnt_c) memory(fp * o_c, vc[0], vc[1], vc[2]);
}
```

### KECCAK

KECCAK needs three things the other tables do not.

**Columns carried by a shared column.** The 25 input lanes are the first 25
slots of `q_keccak`, and 14 more columns ride the slots the committed states
leave free. Such a column has no block of its own in the commitment.

```text
in q_keccak[QKECCAK_SLOTS..] { pc = ctx.g_at(row.pc); fp = ctx.g_at(row.fp); F = ..; .. }
r#in: [STATE_LANES] in q_keccak[0] = ctx.keccak_input(row_index);
```

**Words.** A `virtual` column is not committed. It is defined as bits of other
columns, or of the permutation's output, and the Keccak reduction proves the
claims made on it.

```text
permute output = keccak_f(r#in);
virtual out: [OUTPUT_WORDS] = |w| if w < STATE_LANES { bits(output[w], 0..64) } else ..;
virtual inw: [INPUT_WORDS] = |v| if v < KECCAK_FLAGS { bits(F, v..v + 1) } else ..;
```

That one definition gives the column's value on an executed row, its value on a
padding row, and the weights the verifier and the guest use in the reduction.

A tuple names a word by the bits it carries. `word(bits(..))` is the column
declared with exactly those bits, or the source column itself for a whole 64-bit
word, and it does not compile if no column carries them. The placed write, for
example, says that a limb holds the value's bytes from `8 * k - o` without
knowing which output word that is.

```text
word(value_window(output, 8 * k - o)) + word(bits(part_b, 0..8 * below)) + ..
```

**Gated accesses.** `access(count, gate)` pushes at
`count * (1 + gate * (g + 1))`. With `gate = 0` the push cancels the pull and no
cell is touched. The cells a KECCAK writes only in some modes use it.

The geometry these tuples follow is declared as constants beside them: which
lane each limb of a state holds in the even and odd layouts (`EVEN_LANES`,
`ODD_LANES`), where the two values sit in the input (`VALUE_AT`, `VALUE_BYTES`),
the flag bits, and how many cells a placed write covers (`PLACED_CELLS`). The
macro exports every `const`, so the executor reads the same numbers.

### Checking the public program

The `program` coordinate in a boundary identifies the relation each table
fetches. Its named fields end at the opcode. The remaining fields carry the
operands. Before accepting a program, the verifier checks its constant slots and
then counts the set bits selected by each `program ones` statement. The compiler
resolves each selection to a slot and a mask.

DEREF admits only the flag pairs `(0, 0)`, `(0, 1)` and `(1, 0)`. KECCAK admits
exactly one write mode, forbids bits above the flag word, and allows value slots
only with an even input. Its odd output bit can coexist with neither a two-cell
write nor a placed write. That leaves only the state mode. The pinned ISA also
checks flag words before encoding them. Its `keccak_flags_are_valid` entry point
reads the same emitted conditions.

### Binding the public input

```text
public_input mem[0..2] = [low, high, zero];
```

The public input consists of two 128-bit words. Each occupies the low two 64-bit
limbs of a memory cell. The third limb must be zero. After the table evaluations
and before the Keccak reduction, the prover and verifier draw the same challenge
`r`. They open each memory limb at `(r, 0, …, 0)`. All address bits except the
low bit are zero, so only cells 0 and 1 contribute.

For corresponding public limbs `a` and `b`, the expected value is
`a + r * (a + b)` in characteristic two. The verifier computes it from the
statement. The prover sends no value for it. The recursive guest appends the
same three values to its claim pool in order, first the low limb, then the
second limb, then zero. The tests in `lean_vm_core/src/cpu/forged.rs` alter each
public limb and try a nonzero top limb in each cell.

## What is computed from it

`define_binary_air` emits the declaration as constant data in
`verifier::layout::machine`. `layout.rs` shapes that data into the interface the
reference's crates import. None of the items below is written by hand.

| Item                                                                              | Computed from                                                                        |
| --------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------ |
| Column names, order, widths, global column numbers                                | the `columns` blocks and `shared`                                                    |
| Push and pull tuples as polynomials of degree at most 2                           | `emit`, `consume`, `access`, `constrain`                                             |
| The count channel's blocks                                                        | the columns marked `count`, in column order                                          |
| The padding row                                                                   | zero in every committed column, so each word is its bits of the permutation of zeros |
| Each table's least height                                                         | `min_log_rows`                                                                       |
| Which columns have a block in the stack, and each column's shared column and slot | the column's kind: committed, slot or virtual                                        |
| Each column's and each bus block's log size, and its source for the guest         | the extent of the shared column, the boundary or the table                           |
| The boundary terms the verifier adds, and the order of the shared columns' claims | the `boundary` blocks                                                                |
| The word windows of the Keccak reduction                                          | the `virtual` columns                                                                |
| `keccak_cell_lanes`, the flag positions, the cell counts                          | the declared constants                                                               |
| The witness of every column                                                       | each column's source, through `define_binary_fill`                                   |

The in-guest verifier gets its data the same way. `aggregation` builds the
guest's constants from `verifier::layout` and from the prover's layout, which is
itself built from `verifier::layout`.

## What stays in Rust and why

| In Rust                                                                                                   | Why it is not declared                                                                                                                                                                                      |
| --------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Field arithmetic, transcript, WHIR, ring switching, the grand product, the table sumcheck, the Keccak GKR | The reference supplies the protocol primitives. The local verifier orders the reductions and maps each opening to its declared position in the stack.                                                       |
| The `Form` type, stacking and placements, `build_layout`                                                  | Generic over the declared data: they hold no fact about a table.                                                                                                                                            |
| The size limits and the version tag `leanvm-v1`                                                           | Parameters of the protocol, not of a table.                                                                                                                                                                 |
| Execution and the trace rows (`cpu/execute.rs`, `cpu/trace.rs`)                                           | They are the machine's semantics. If they disagree with the declaration, an honest run does not balance, and no false proof follows. The declaration's sources name the trace's fields.                     |
| The instruction encoding in `isa`                                                                         | It belongs to the pinned compiler, which stays unmodified. A test compares the encoded bytecode slots and KECCAK's cell addresses with the declared tuples (`leanvm/crates/conformance/tests/encoding.rs`). |
| `placed_cells(o)`                                                                                         | `isa` calls it on flags that no flag word encodes, so it is defined for every `o`. A compile-time check pins it to the declared `PLACED_CELLS` on every placement a flag names.                             |

The verifier checks these properties at compile time in `layout.rs`, `bus.rs`,
`keccak.rs`, `bytecode.rs` and `lib.rs`.

- The declared lane count, `KECCAK_DEPTH` and slot count agree with the Keccak
  permutation in `hash.rs`, and `q_keccak` has a power of two of slots.
- A column rides a shared column over its own table. Its slot must be in bounds
  and belong to that column alone.
- A table that has virtual columns permutes. The 25 columns it permutes are the
  first 25 slots of one shared column, in order, and no other column rides the
  slots of the committed states. That shared column has as many slots as
  `q_keccak`, and the table has KECCAK's least height.
- No boundary runs over a table's rows.
- Every virtual column is a word. Each bit window fits in its source and
  destination. Each permuting table has a whole word for every output lane,
  since the reduction uses the output weights for the committed middle state.
- The stack opens at most `MAX_STACKED_CLAIMS` claims. The bound counts shared
  boundary columns, committed and slotted table columns, one opening per
  permutation, the public limbs and the out-of-domain evaluation.
- The ISA calls `keccak_flags_are_valid` with a single word. Each program
  condition on that table must read only the declared flag operand. The wrapper
  delegates to the same validator used for complete instructions.
- Past the opcode, a coordinate of a table's bytecode tuple is a constant or a
  bare column, so that an operand slot of the program is one column.
- A shared column named in a boundary has that boundary's rows, and the
  program's words appear only in the boundary over the bytecode.
- A virtual column reads either the permutation's output or columns that ride
  the shared column of its table's states. KECCAK's are the output words then
  the input words, as the guest reads them.

## A second table that permutes

The verifier reduces permuting tables in opcode order. One ring switching map
serves all their openings. The prover extends points of different heights with
the bits of each carrier's offset in the stack. For a single carrier the prover
passes its offset directly to the reference opener.

`leanvm/two_carriers` builds the same protocol code against another declaration.
Its SET table permutes the immediate on a separate carrier. The table declares
all output lanes, but its memory tuple takes only the first two, followed by the
low half of the first input lane. The test builds the witness by hand in
`cpu/forged.rs`. The pinned executor implements ordinary SET and supplies states
for KECCAK alone. The
[executor test](../leanvm/two_carriers/crates/lean_vm_core/src/cpu/tests.rs)
gives SET the correct result in memory and checks that witness construction
still refuses the missing second state trace.

## What the in-guest verifier reads

The recursion guest, `leanvm/reference/guests/lean_ethereum.py`, verifies a
proof of the machine inside the machine. The build uses the pinned Python file
as a template. The `aggregation` crate renders machine constants, then
substitutes 188 named constants (`placeholders.rs`) and compiles the result. Of
those constants, 76 describe the machine's layout. All 76 are computed from
`verifier::layout` and from the prover's `layout_of`, which reads
`verifier::layout` too, so they come from the declaration.

| Guest constants                                                                                                                                                                                                                                                                                                               | What they state                                                                             | Declared by                                                                                |
| ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------ |
| `N_TABLES`, `NO_TABLE`, `TABLE_WIDTHS`, `TABLE_COL_BASE`, `N_COL_EVALS`, `TABLE_COLS_CAP`, `FLOORS`                                                                                                                                                                                                                           | the tables, their columns and least heights                                                 | the `table` heads, the `columns` blocks, `min_log_rows`                                    |
| `SIDE_BLOCK_START`, `N_BLOCKS`, `N_BLOCK_GROUPS`, `BLOCK_GROUP_START`, `SIDE_GROUP_START`, `BLOCK_KAPPA_SRC`, `BLOCK_KAPPA_ADJ`, `BLOCK_TABLE`, `BLOCK_SIDE`, `BLOCK_COORD_OFF`, `BLOCK_COORD_COUNT`, `BUS_MIN_MU`                                                                                                            | the blocks of the push, pull and count trees, their owner and log size                      | the boundaries, each table's tuples in statement order, its `count` columns, the extents   |
| `N_COORDS`, `COORD_TYPE`, `COORD_CONST`, `COORD_TERM_OFF`, `COORD_TERM_COUNT`, `COORD_DIFF_OFF`, `COORD_DIFF_COUNT`, `TERM_TYPE`, `TERM_CONST`, `TERM_COL_A`, `TERM_COL_B`, `COORD_PADDING`                                                                                                                                   | every coordinate of every tuple as terms over local columns, and its value on a padding row | the expressions of `emit`, `consume`, `access` and `constrain`, and the words' definitions |
| `N_CLAIMS`, `CLAIM_POINT_BUF`, `CLAIM_COMMITTED_COL`, `CLAIM_KAPPA_SRC`, `CLAIM_KAPPA_ADJ`, `CLAIM_QKECCAK_SLOT_BITS`, `KECCAK_OUT_POOL`, `QKECCAK_COMMITTED_COL`, `COORD_FRESH`, `COORD_FRESH_POS`, `N_FRESH`, `N_BUS_CLAIMS`, `COORD_CLAIM_SLOT`                                                                            | which column each claim is on, and at which point                                           | the shared columns the boundaries name, and each column's kind and slot                    |
| `N_COMMITTED_COLS`, `COL_KAPPA_SRC`, `COL_KAPPA_ADJ`, `N_COL_GROUPS`, `COL_GROUP_START`, `LIG_MIN_LOG_SIZE`, `LIG_N_LOG_SIZES`                                                                                                                                                                                                | the stack: the committed columns and their sizes                                            | each shared column's extent and slots, each column's kind                                  |
| `KECCAK_OUT_WORDS`, `KECCAK_IN_WORDS`, `KECCAK_N_FLAGS`, `KECCAK_FLAG_SLOT`, `KECCAK_SLOTS_USED`, `KECCAK_OWIN_WORD`, `KECCAK_OWIN_LANE`, `KECCAK_OWIN_FROM`, `KECCAK_OWIN_END`, `KECCAK_OWIN_SCALE`, `KECCAK_IWIN_START`, `KECCAK_IWIN_FROM`, `KECCAK_IWIN_END`, `KECCAK_IWIN_SCALE`, `KECCAK_IWIN_WORD`, `KECCAK_IWIN_SLOT` | the output and input words as runs of bits                                                  | the `virtual` columns, the slot of `F`                                                     |
| `KECCAK_DEPTH`, `KECCAK_SEGMENTS`, `KECCAK_SEG_LOG`, `QKECCAK_SLOT_LOG`, `KECCAK_STATE`                                                                                                                                                                                                                                       | the shape of `q_keccak` and the cells of a state                                            | the constants `KECCAK_DEPTH` and `KECCAK_STATE_CELLS`, the slots of `q_keccak`             |
| `LOG2_BYTECODE_COLS`, `BYTECODE_COLS`, `BYTECODE_VARS`, `DEFER_SIZE`                                                                                                                                                                                                                                                          | the program's slots in a bytecode tuple                                                     | `bus 16`, `program` in the bytecode boundary                                               |

The other 112 belong to the proof system (the opening's tables for every stack
size, the Keccak reduction's embedding and round constants, the field's bases),
to the statement, and to the signature and data-availability schemes.

The guest interprets these arrays using the same conventions as the host. For
example, a log size is a source plus an adjustment. Source 0 starts at zero,
source 1 at the log size of memory, and source `2 + t` at the log height of
table `t`. A fixed size can therefore use source 0 and put its whole value in
the adjustment. The push and pull lists start with the boundaries in declaration
order, followed by each table's blocks. The count list has only table blocks.
The guest reads the three lists in push, pull, count order.

The coordinate codes in `aggregation/src/claim_pool.rs` are 0 for a constant, 1
for a column, 2 for a scaled column, 3 for the row index, 4 for a public
coordinate, 5 for a product and 6 for a sum. The guest uses a separate array of
terms for a sum. These numbers specify how the guest decodes the data. The
declaration determines which coordinates occur.

The claim point codes in `aggregation/src/placeholders.rs` select the bus point
(0), the table point (1), the public input (2), a slot of the committed Keccak
states (3) or a virtual Keccak word (4). The public claims follow the table
claims. The Keccak reduction also fixes the size of a pack, so the guest's
`KECCAK_PACK_LOG` is the log of `verifier::keccak::PACK`. These choices belong
to the proof protocol. A table cannot choose its own encoding of a claim point
or its own packing for the same reduction.

`leanvm/crates/aggregation/render.rs` replaces seven decimal assignments in the
template. The build checks that each assignment occurs exactly once and has a
decimal value. The line numbers below refer to the template at `9c35d83`.

| Line | Literal                | Declared as                                              |
| ---: | ---------------------- | -------------------------------------------------------- |
|   91 | `N_GKR_SIDES = 3`      | the push, pull and count trees (`verifier::N_BUS_TREES`) |
|  162 | `N_TUPLE_BITS = 4`     | the log of `bus 16`                                      |
|  163 | `N_TUPLE_SLOTS = 16`   | `bus 16`                                                 |
|  174 | `TABLE_KECCAK = 5`     | `table keccak = 5`                                       |
|  212 | `KECCAK_LANES = 25`    | `STATE_LANES`                                            |
|  213 | `KECCAK_Z_BITS = 6`    | the log of a column's 64 bits                            |
|  214 | `KECCAK_LANE_BITS = 5` | the bits that index `STATE_LANES` lanes                  |

The guest is also a program, and its own hashes call KECCAK. There it spells the
instruction's geometry in four expressions: a streamed value starts at byte
`42 + 20 * i` of cells of 16 bytes, a placed write covers `2 + place // 14`
cells, a block's capacity starts at cell 9, and a stream advances 17 lanes a
block. The renderer derives the expressions from `VALUE_AT`, `VALUE_BYTES`,
`CELL_BYTES`, `PLACED_CELLS`, `KECCAK_READS` and `RATE_LANES`. For placed writes
it finds the first byte offset where the cell count increases and checks the
division against every declared placement.

The renderer checks the number of occurrences of each expression. Tests compare
the entire generated source with the pin, vary the inputs to the renderer and
reject missing or duplicate expressions. This covers the identified literals. An
unrelated expression added elsewhere in the guest would still need review.

Two commands show the dependence, neither of which proves anything.

```sh
uv run leanvm/conformance/compare.py guest leanvm/target/guest-check --candidate leanvm/target/release/leanvm-conformance
uv run leanvm/tools/guest_sensitivity.py
```

The first compiles the guest in the reference's build, the one
`compare.py build-reference` makes, and in ours. It fails unless the bytecode
and all 188 constants are equal. The second swaps two count columns of XOR in
`machine.rs`, lists the constants that change, and restores the file: a
declaration the guest ignored would change none. At scratch revision `22e2729`
the two builds give the same bytecode, and the swap changes one constant,
`TERM_COL_A`, the column each term reads. Swapping two memory accesses instead
(`--edit accesses`) changes `TERM_COL_A` and `TERM_COL_B`.

## Agreement with the reference

The declaration is checked against the pinned reference rather than trusted.
`leanvm/crates/conformance` links the untouched reference beside our build.

- `tests/generated.rs` compares the macro's raw output with the reference's
  tables, and `tests/layout.rs` compares what `layout.rs` makes of it: column
  names, every coordinate of every tuple as a polynomial, the padding rows, the
  placements and the kappa sources.
- `tests/virtual_words.rs` compares the word windows and their values.
- `tests/encoding.rs` compares the bytecode `isa` encodes, and the cells a
  KECCAK reads and writes, with the declared tuples.
- `tests/owners.rs` is the guard against a second definition. It checks that the
  two crates hold only the reference's files plus the ones its `OWNERS` list
  names with a reason each, that `machine.rs` is one forwarding macro, and that
  each backend is invoked once. `leanvm/tools/check_ownership.py` shows it
  failing on a planted duplicate.

The reference's own layout tests run on the declared tables too, including its
independent model of a KECCAK row on every valid flag word (`layout.rs`,
`mod tests`).

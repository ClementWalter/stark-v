# Add an instruction to leanVM

<!-- cspell:ignore leanvm bytecode keccak deref -->

This example uses the [binary AIR language](binary-air-dsl.md) to add a
hypothetical seventh table, `CHECK_EQ`. It checks that two memory words are
equal. It changes the ISA, so it belongs in a separately versioned machine. The
[compatibility target](leanvm-dsl-assessment.md) has six opcodes. Keep its tests
and reference checkout intact.

The code below illustrates the declaration. It assumes a new `Op::CheckEq`
variant and a matching trace row. The pinned compiler already expresses equality
with XOR, so no change to the Ethereum guest is needed to prove an ordinary
equality today.

## 1. Specify the row before choosing columns

Let `a` and `b` be frame-relative offsets. Read the word at `fp + a`, then the
word at `fp + b`. Require equality of all three limbs. Advance the program
counter by one and leave the frame pointer unchanged. Give the instruction
opcode 6, after KECCAK at 5.

Use **one value and two counts**. Both memory tuples carry the same three limbs.
The memory interaction binds each tuple to the word at its own address, so the
two lookups enforce equality without a separate constraint. The executor may
reject unequal values early. Verification still depends on both lookups.

## 2. Declare the table

Insert the following table in the machine body. It uses the existing state,
bytecode and memory relations.

```text
table check_eq = 6 from trace.check_eq as Op::CheckEq { a, b } {
    columns {
        pc = ctx.g_at(row.pc);
        fp = ctx.g_at(row.fp);
        o_a = ctx.g_at(a);
        o_b = ctx.g_at(b);
        value: [3] = ctx.limbs(row.fp + a);
        cnt_a: count = ctx.g_at(row.ra);
        cnt_b: count = ctx.g_at(row.rb);
        cnt_bc: count = ctx.g_at(row.bytecode_read);
    }
    emit state(g * pc, fp);
    consume state(pc, fp);
    access(cnt_bc) bytecode(pc, tag, o_a, o_b, 0, 0, 0);
    access(cnt_a) memory(fp * o_a, value[0], value[1], value[2]);
    access(cnt_b) memory(fp * o_b, value[0], value[1], value[2]);
}
```

The example has ten columns and four pairs of bus tuples. The first lookup is
the fetch. The two memory lookups follow in execution order. Count columns occur
in column order, which can differ from lookup order. Pair each access with its
count by name.

- **Source expressions** read the trace, decoded operands and witness memory.
  The trace uses integer indices. The AIR uses powers of the field generator, so
  `row.fp + a` in the source becomes `fp * o_a` in the tuple.
- **The tag** is `g^6`. The two offsets occupy the first two operand slots. The
  three written zeros follow the five-operand convention of the short reference
  tables. The public program pads the remaining slots with zeros to fill the
  16-coordinate wire tuple.
- **Every access** consumes the tuple at count `r` and emits it at `g*r`. The
  final-count boundaries already cover the new accesses.
- **Padding** for this ordinary table uses the zero row. Check that the
  generated table has log-height floor zero and that its padding correction
  agrees with the verifier for zero, one and three executed rows.

If the offsets alias, the first count might be `1` and the second `g`, so the
final count becomes `g²`. Reusing the first count for both reads breaks the
chain even though both values agree.

## 3. Connect the ISA and trace

Paths below are relative to the upstream source tree unless linked. Make the
changes in the new version’s owned sources. Editing through a symlink would
modify the pinned reference.

| Location                                                         | Required work                                                                                                                                                                                                  |
| ---------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `crates/isa/src/lib.rs` and `program.rs`                         | Add the two-offset variant and encode its tag and operands in the declared order.                                                                                                                              |
| [Bytecode validation](../leanvm/crates/verifier/src/bytecode.rs) | The validator derives the operand shape from the fetch. Test that slots 0–2 are zero, slot 3 holds the tag, slots 4–5 hold offsets and slots 6–15 are zero. No special flag checks are needed for this opcode. |
| `crates/zkdsl_compiler/src`                                      | Teach lowering, operand tracking, assembly and formatting how to use the instruction. A hand-built program can exercise it before lowering changes.                                                            |
| `crates/prover/lean_vm_core/src/cpu/execute.rs`                  | Read each cell once in order, record each count before advancing it, check equality, append the row and advance the program counter.                                                                           |
| `crates/prover/lean_vm_core/src/cpu/trace.rs`                    | Store `pc`, `fp`, `ra`, `rb` and `bytecode_read`. Extend the row and table types, `RowSet` count dispatch and append, `Trace` construction and `row_counts`.                                                   |
| `crates/isa/src/stats.rs`                                        | Append the table name in opcode order. Verify the table count, widths and offsets emitted by the declaration.                                                                                                  |

The trace stores counts as exponents. The source expression `ctx.g_at(row.ra)`
converts the exponent to the field element consumed by the first read. Exercise
segmented execution too, since merging segments adjusts counts.

## 4. Check the proof and the guest

Adding a table changes the announced dimensions even for a program that never
executes it. Rebuild the guest through `aggregation::unified_guest()` so its
size-dependent constants converge. Check the table metadata in
`crates/aggregation/src/placeholders.rs`, the ordered forms used by
`claim_pool.rs` and the guest’s table indices. The renderer takes `TABLE_KECCAK`
from the declaration. Appending the new opcode preserves the pinned guest’s
index of 5.

Use one assertion per test. Parameterize distinct inputs as separate cases.

| Case                                             | Expected observation                                                                 |
| ------------------------------------------------ | ------------------------------------------------------------------------------------ |
| Equal words at distinct addresses                | A proof verifies.                                                                    |
| Two offsets naming one cell                      | The counts advance twice.                                                            |
| Difference in limb 0, 1 or 2                     | Each mismatch is rejected.                                                           |
| Forged second count or altered second address    | Verification rejects the inconsistent witness even if execution checks are bypassed. |
| Nonzero bytecode slot 6                          | Program validation rejects it.                                                       |
| Three executed rows                              | The fourth, padded row contributes no access.                                        |
| Parent verifying a child that uses the new table | The recursive proof verifies under the new version.                                  |

Compare layouts, inputs and proof bytes against an independent implementation of
the **same version**. Continue to run the pinned six-opcode comparison
separately.

## When a simple lookup is insufficient

For a conditional read, `access(count, gate)` changes only the pushed count to
`count * (1 + gate * (g + 1))`. The gate must be affine to keep that coordinate
quadratic. Establish that it is boolean, and that any mode bits summed into it
are mutually exclusive. If they are bits of program operands, add a
[`program ones` condition](binary-air-dsl.md#conditions-on-a-program) after the
columns. If they come from the witness, enforce the restriction on the row. Add
a refusal test for each new condition and a matching removal in
`leanvm/tools/mutate.py`.

In KECCAK the declaration requires exactly one write mode. The first two output
cells always advance their counts. Cell 2 advances under `state + place[7]`,
since only placement at byte 14 extends a 20-byte value beyond two cells. Later
cells advance under `state`.

Both two-cell input value slots always advance their counts. The `val` flag
selects their limb values. With `val = 0` those reads still require zero words.
Moving the flag onto the count would change the machine.

A new virtual column also needs a reduction that verifies its evaluation. For
example, the KECCAK output window starting at byte −6 has six low zero bytes
followed by output bytes 0 and 1. Its placed limb adds the low six bytes of the
preceding partial fill. Declare the bit slices and their positions so the
prover, padding and verifier use the same mapping. A Rust function that only
computes an honest value supplies no such check.

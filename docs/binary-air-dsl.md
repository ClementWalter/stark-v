# Declaring a machine over K and E

`define_binary_air!` compiles a machine declaration for the leanVM proof system:
columns in `K = GF(2^64)`, one bus balanced by a grand product, tuples whose
coordinates have degree at most 2. It shares its statements (`let`, `for`,
`emit`, `consume`, `assert`, `constrain`, `inline fn`) with `define_air_fns!`
through the `air-syntax` crate, which knows no field. `define_binary_fill!`
reads the same declaration and emits the witness fill, in the crate that holds
the prover's types.

## Example

```text
bus 16;
relation state(pc, fp) = 0;
relation memory(address, count, v0, v1, v2) = 1;
relation bytecode(pc, count, opcode, ..) = 2;
constraints = 3;

shared {
    mem: [3] over memory = cell.word.to_limbs().map(F64);
    mem_final over memory = ctx.g_at(cell.count);
    bytecode_final over bytecode = ctx.g_at(count);
    q_keccak over keccak * 64;
}

boundary one { emit state(1, 1); consume state(last_pc, 1); }
boundary memory {
    emit memory(index, 1, mem[0], mem[1], mem[2]);
    consume memory(index, mem_final, mem[0], mem[1], mem[2]);
}
boundary bytecode {
    emit bytecode(index, 1, program);
    consume bytecode(index, bytecode_final, program);
}

table jump = 4 from trace.jump as Op::Jump { oc, od, of } {
    columns {
        pc = ctx.g_at(row.pc);
        fp = ctx.g_at(row.fp);
        o_c = ctx.g_at(oc);
        o_d = ctx.g_at(od);
        o_f = ctx.g_at(of);
        v_cond = ctx.limbs(row.fp + oc)[0];
        v_pc = ctx.limbs(row.fp + od)[0];
        v_fp = ctx.limbs(row.fp + of)[0];
        cnt_c: count = ctx.g_at(row.rc);
        cnt_d: count = ctx.g_at(row.rd);
        cnt_f: count = ctx.g_at(row.rf);
        cnt_bc: count = ctx.g_at(row.bytecode_read);
        w = inverse(v_cond);
        b = F64(u64::from(!v_cond.is_zero()));
    }
    emit state(b * v_pc + (b + 1) * g * pc, b * v_fp + (b + 1) * fp);
    consume state(pc, fp);
    access(cnt_bc) bytecode(pc, tag, o_c, o_d, o_f, 0, 0);
    access(cnt_c) memory(fp * o_c, v_cond, 0, 0);
    access(cnt_d) memory(fp * o_d, v_pc, 0, 0);
    access(cnt_f) memory(fp * o_f, v_fp, 0, 0);
    constrain b + v_cond * w;
    constrain v_cond * (b + 1);
}
```

## Rules

- `bus N;` comes first: a tuple has at most `N` slots, its separator included.
- Relations and the constraints have distinct separators, `g` to the declared
  power. Tables are declared in opcode order.
- A name has one meaning where it is visible: an index, a `let`, a parameter or
  a column cannot reuse the name of another, or of a constant. A `let` cannot
  rebind a name either, unlike in `define_air_fns!`.
- `+` is the field's addition. Literals are `0` and `1`; other constants are
  written with the generator `g`: `g`, `g ** 3`. `tag` is `g ** opcode`.
- `opcode` is a static integer. One body can declare several tables:
  `table xor = 0 from .. as .., mul = 1 from .. as .. { .. }`, with
  `if opcode == 1 { .. } else { .. }`.
- `emit` pushes a tuple and `consume` pulls one. The `i`-th push and the `i`-th
  pull of a table must name the same relation. Statement order is flush order.
- `access(count) r(key, values..)` reads or writes a write-once cell. It pulls
  the tuple at `count` and pushes it at `g * count`. `access(count, gate)`
  pushes at `count * (1 + gate * (g + 1))`, which cancels the pull when `gate`
  is 0. The macro cannot tell that a gate is 0 or 1: other rules of the machine
  must. `count` lands in the relation's second field, which has that name. A
  relation without a `count` field is uncounted.
- Every `count` column belongs to exactly one `access`, and every `access` names
  a `count` column. The count channel is that list of columns.
- A table's `constrain e;` and `assert a == b;` statements make one last tuple,
  under the constraint separator, pulled as zeros. A constraint that is always
  zero is a compile error.
- A boundary reads the shared columns over its own extent, with one slot a row.
- Every committed column is read by a tuple or by a virtual word.
- Every coordinate is a polynomial of degree at most 2 in the table's columns. A
  higher degree is a compile error.

## Conditions on a program

Write program conditions immediately after the table's `columns` block, before
the first row statement. For example, DEREF uses two one-bit operands to select
at most one mode.

```text
program ones(f_pc[1..64], f_fp[1..64]) in 0..=0;
program ones(f_pc[0], f_fp[0]) in 0..=1;
```

The verifier counts the selected one bits of each instruction when it admits the
program. The bounds on the total are inclusive. Bit zero is the low bit. `a[i]`
selects one bit and `a[i..j]` selects bits from `i` up to but excluding `j`.
Indices can use declared integer constants.

The boundary carrying `program` identifies the relation. The table must fetch it
exactly once. Each selected name must be a scalar column occurring once as a
bare operand after the relation's named fields. The compiler rejects empty or
overlapping selections, bits outside a 64-bit word, reversed or impossible
bounds and conditions that accept every word. Separate conditions may use the
same bit. All must hold.

## Public input

```text
public_input mem[0..2] = [low, high, zero];
```

The two public words occupy cells 0 and 1 of the shared memory array `mem`. Each
word supplies its low and high 64-bit limbs. The last limb must be zero. The
prover and verifier read the column numbers, limb sources and cell addresses
from the declaration. They open all three columns at the same challenge on the
address bit that differs between the two cells.

The recursive guest fixes this opening. A second binding, a different cell range
or limb order, or an array without three single-slot memory columns is a compile
error.

## Columns

| Form                            | Meaning                                   |
| ------------------------------- | ----------------------------------------- |
| `name = e;`                     | committed, filled by the Rust expression  |
| `name: [N] = e;`                | `N` columns, `e` gives `[F64; N]`         |
| `name: count = e;`              | a read count                              |
| `name: [N] count = e;`          | `N` read counts                           |
| `name in q_keccak[s] = e;`      | carried by slot `s` of the shared column  |
| `name: [N] in q_keccak[s] = e;` | slots `s..s + N`                          |
| `in q_keccak[s..] { .. }`       | columns in consecutive slots, to the last |
| `name;`                         | written outside the table's fill          |
| `name = inverse(c);`            | `1 / c`, or 0; batched over a run of rows |
| `virtual name = bits(..);`      | not committed, a word of other bits       |
| `virtual name: [N] = \|k\| ..;` | `N` words                                 |

The carrier extends over the riding table. A table may ride several carriers,
and the emitted kind names the one: `Kind::Slot { carrier, slot }`. An extent
that names a table is emitted as `Extent::Table(opcode)`.

A column written `name;` lies in a slot that something else fills, and
`permute`, `inverse` and `bits` cannot read it.

A fill expression sees `ctx`, `row`, `row_index`, the bindings of the `as`
pattern, and the columns above it by name, except inverses and virtual words. A
column hides an instruction field of the same name, so rename the field in the
pattern: `Op::Deref { o1: a1, .. }`. The pattern cannot be a bare name: write
`op @ Op::Keccak { .. }`.

`permute output = keccak_f(in_lane);` permutes 25 columns. `keccak_f` is the
only permutation: the proof system reduces no other. A virtual word is a sum of
`bits(source, from..to) << at`, whose source is a column or `output[l]`. Its
fill and its padding value come from that expression. `<<` binds looser than
`+`, so parenthesize it: `bits(..) + (bits(..) << 48)`. The table's body can
name `output` too, inside `word(..)`.

The leanVM verifier requires a whole virtual word for each output lane of every
permuting table. For example,
`virtual out: [STATE_LANES] = |w| bits(output[w], 0..64);` covers the state. Two
partial words cannot stand in for one whole lane. A table may also declare
narrower projections. Each window must fit in both its source and destination,
and each input word must read slots of the carrier that holds this table's
states.

In a coordinate, `word(..)` names the column that carries exactly these bits: a
virtual word, or the source itself for `0..64`. A word no column carries is a
compile error, and no bits at all give 0.

## Static language

`if`, integer arithmetic, comparisons, `&&`, `||`, `min`, `max`,
`sum(i, a..b, e)`, `map(i, a..b, e)`, arrays and `inline fn` are evaluated at
expansion. An `inline fn` takes columns, arrays or integers. A static branch is
one expression, and only the branch taken is evaluated. `for` bounds are integer
literals, and an empty or reversed range runs nothing. What an iteration binds
ends with it. `const NAME = ..;` declares an integer or an array and is exported
as `pub const`.

Integers are 64-bit, and an overflow is a compile error. `/` and `%` are
Euclidean, so they differ from Rust's on negative numbers. Integers add before
they become field elements: `x + (1 + 1)` is an error, `x + 1 + 1` is `x`.

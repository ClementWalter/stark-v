//! The generated witness fill, run on a machine small enough to check by hand:
//! the prover's types are stubs, and a run holds four rows.

use binary_air_macros::define_binary_fill;
use rstest::{fixture, rstest};

const RUN: usize = 4;
const HEIGHT: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct F64(u64);

type ColumnOut = Vec<F64>;

struct Filled;

#[derive(Clone, Copy)]
enum Op {
    Pick { at: u32 },
    Hash { mask: u64 },
}

struct Row {
    pc: u32,
    count: u32,
}

struct Rows(Vec<Row>);

impl Rows {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn get(&self, i: usize) -> &Row {
        &self.0[i]
    }
}

struct Trace {
    pick: Rows,
    hash: Rows,
}

struct Cell {
    word: [u64; 3],
    count: u32,
}

struct FillCtx<'a> {
    trace: &'a Trace,
    prog: &'a [Op],
    cells: &'a [Cell],
}

impl FillCtx<'_> {
    /// A stand-in for `g^i` that tells the exponents apart.
    fn g_at(&self, i: u32) -> F64 {
        F64(100 + u64::from(i))
    }

    fn limbs(&self, cell: u32) -> [F64; 3] {
        self.cells[cell as usize].word.map(F64)
    }

    fn input(&self, row: usize) -> [F64; 25] {
        std::array::from_fn(|lane| F64(((row as u64) << 32) + lane as u64))
    }

    fn runs<const N: usize>(
        &self,
        out: &mut [ColumnOut],
        n_rows: usize,
        fill: impl Fn(usize, usize, &mut [[F64; RUN]; N]),
    ) -> Filled {
        for start in (0..HEIGHT).step_by(RUN) {
            let mut run = [[F64(7777); RUN]; N];
            if start < n_rows {
                fill(start, RUN.min(n_rows - start), &mut run);
            }
            for (column, values) in out.iter_mut().zip(run) {
                column.extend(values);
            }
        }
        Filled
    }
}

/// A stand-in for the field's batched inverse.
fn inverse_run(input: &[F64], output: &mut [F64]) {
    for (output, input) in output.iter_mut().zip(input) {
        *output = F64(!input.0);
    }
}

/// A stand-in for the batched permutation: it reverses the lanes.
fn keccak_f_run(states: &mut [[u64; 25]]) {
    for state in states {
        state.reverse();
    }
}

define_binary_fill! {
    bus 16;
    relation state(pc) = 0;
    relation memory(address, count, v0, v1, v2) = 1;
    constraints = 3;

    shared {
        mem: [3] over memory = cell.word.map(F64);
        mem_final over memory = ctx.g_at(cell.count);
        states over hash * 32;
    }

    boundary memory {
        emit memory(index, 1, mem[0], mem[1], mem[2]);
        consume memory(index, mem_final, mem[0], mem[1], mem[2]);
    }

    table pick = 0 from trace.pick as Op::Pick { at } {
        columns {
            pc = ctx.g_at(row.pc);
            v: [3] = ctx.limbs(at);
            cnt: count = ctx.g_at(row.count);
            low = F64(v[0].0 + 1);
            w = inverse(low);
        }
        emit state(g * pc);
        consume state(pc);
        access(cnt) memory(pc, v[0], v[1], v[2]);
        constrain low * w;
    }

    table hash = 1 from trace.hash as Op::Hash { mask } {
        columns {
            pc = ctx.g_at(row.pc);
            FLAGS = F64(mask);
            lane: [25] in states[0] = ctx.input(row_index);
            permute output = keccak_f(lane);
            virtual bit = bits(FLAGS, 2..3);
            virtual mixed = bits(output[0], 32..64) + (bits(output[24], 0..8) << 32);
        }
        emit state(g * pc);
        consume state(pc);
        constrain bit * mixed;
        constrain FLAGS + sum(l, 0..25, lane[l]);
    }
}

/// Every column of table `table`, its height eight rows.
struct Columns(Vec<Vec<F64>>);

#[fixture]
fn columns(#[default(0)] table: usize, #[default(1)] width: usize) -> Columns {
    let rows = |pc: u32, n: u32| Rows((0..n).map(|count| Row { pc, count }).collect());
    let trace = Trace {
        pick: rows(0, 5),
        hash: rows(1, 6),
    };
    let cell = |word, count| Cell { word, count };
    let ctx = FillCtx {
        trace: &trace,
        prog: &[Op::Pick { at: 1 }, Op::Hash { mask: 0b100 }],
        cells: &[cell([0; 3], 0), cell([20, 21, 22], 3)],
    };
    let mut out = vec![Vec::new(); width];
    let Filled = fill(table, &ctx, &mut out);
    Columns(out)
}

#[rstest]
#[case::scalar(0, F64(100))]
#[case::second_of_an_array(2, F64(21))]
#[case::count(4, F64(104))]
#[case::from_a_column_above(5, F64(21))]
#[case::inverse(6, F64(!21))]
fn a_picks_last_row_holds(
    #[with(0, 7)] columns: Columns,
    #[case] column: usize,
    #[case] expected: F64,
) {
    assert_eq!(columns.0[column][4], expected);
}

#[rstest]
fn a_row_past_the_trace_keeps_its_padding(
    #[with(0, 7)] columns: Columns,
    #[values(0, 1, 2, 3, 4, 5, 6)] column: usize,
) {
    assert_eq!(columns.0[column][5], F64(7777));
}

#[rstest]
#[case::flags(1, F64(0b100))]
#[case::lane_of_its_row(4, F64((5 << 32) + 2))]
#[case::bit(27, F64(1))]
#[case::word_of_the_permuted_state(28, F64(5))]
fn the_last_row_of_a_hash_holds(
    #[with(1, 29)] columns: Columns,
    #[case] column: usize,
    #[case] expected: F64,
) {
    assert_eq!(columns.0[column][5], expected);
}

#[test]
fn a_memory_row_follows_the_shared_columns() {
    let trace = Trace {
        pick: Rows(Vec::new()),
        hash: Rows(Vec::new()),
    };
    let ctx = FillCtx {
        trace: &trace,
        prog: &[],
        cells: &[],
    };
    let cell = Cell {
        word: [1, 2, 3],
        count: 4,
    };
    assert_eq!(memory_row(&ctx, &cell), [F64(1), F64(2), F64(3), F64(104)]);
}

#[test]
fn the_memory_columns_are_the_first_shared_ones() {
    assert_eq!(MEMORY_COLUMNS, [0, 1, 2, 3]);
}

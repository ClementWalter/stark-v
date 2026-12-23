//! What a declared witness fill runs on: the trace, memory and program its column sources read, and the one pass that
//! gathers a table's rows in runs and streams them to its columns' windows.
//!
//! Adapted from leanVM's `crates/prover/lean_vm_core/src/tables.rs` at commit 9c35d83.
//! Copyright (c) 2026 leanEthereum (its LICENSE-MIT).
//! Copyright 2026 Succinct Labs, Benedikt Bunz, and William Wang (its LICENSE-APACHE).

use crate::cpu::{Cell, Memory, Op, Trace};
use primitives::field::F64;
use primitives::hash::STATE_LANES;
use std::mem::MaybeUninit;

/// Rows a fill gathers before streaming them out: whole cache lines of each column.
pub(crate) const RUN: usize = 32;

/// Where one column's values go: its window in the stacked witness, a buffer of its own if the column is virtual, or
/// nothing if `q_keccak` already holds it.
pub(crate) type ColumnOut<'a> = &'a mut [MaybeUninit<F64>];

/// Proof that every window of a set of columns was written, which only the passes below give: the stack is allocated
/// uninitialized.
#[must_use]
pub(crate) struct Filled(());

/// What a table's column sources read, and where its rows go.
pub(crate) struct FillCtx<'a> {
    pub(crate) trace: &'a Trace,
    pub(crate) mem: &'a Memory,
    /// `g^0..`, past every cell and count of the run.
    pub(crate) gpow: &'a [F64],
    pub(crate) prog: &'a [Op],
    /// The `KECCAK` rows' input lanes, lane `l` of row `j` at `l·2^tau + j`: the committed states' first slots.
    pub(crate) keccak_inputs: &'a [F64],
    /// The table's height `2^tau`, the length of its windows.
    pub(crate) height: usize,
    /// The row held past the trace's.
    pub(crate) padding: Vec<F64>,
}

impl FillCtx<'_> {
    /// `g^i`, from `gpow` or computed past it: a `DEREF`'s `o2` can exceed every cell the run used.
    #[inline(always)]
    pub(crate) fn g_at(&self, i: u32) -> F64 {
        self.gpow.get(i as usize).copied().unwrap_or_else(|| F64(isa::g_pow(i)))
    }

    /// The three `K`-lanes of the word in memory cell `cell` of the final image: write-once, so what every access to
    /// it saw.
    #[inline(always)]
    pub(crate) fn limbs(&self, cell: u32) -> [F64; 3] {
        self.mem.word(cell as usize).to_limbs().map(F64)
    }

    /// The input lanes of `KECCAK` row `j`.
    #[inline(always)]
    pub(crate) fn keccak_input(&self, j: usize) -> [F64; STATE_LANES] {
        std::array::from_fn(|lane| self.keccak_inputs[lane * self.height + j])
    }

    /// Write `N` columns in one pass, so a row, its instruction and the words it names are read once:
    /// `fill(start, len, run)` writes rows `start..start + len` of column `c` to `run[c][..len]`, for the first
    /// `n_rows` rows, and each column holds its padding value from there on. A column with no window is not written.
    pub(crate) fn runs<const N: usize>(
        &self,
        out: &mut [ColumnOut],
        n_rows: usize,
        fill: impl Fn(usize, usize, &mut [[F64; RUN]; N]) + Sync,
    ) -> Filled {
        write_runs(out, self.height, n_rows, &self.padding, fill)
    }
}

/// [`FillCtx::runs`] on windows of `height` rows.
fn write_runs<const N: usize>(
    out: &mut [ColumnOut],
    height: usize,
    n_rows: usize,
    padding: &[F64],
    fill: impl Fn(usize, usize, &mut [[F64; RUN]; N]) + Sync,
) -> Filled {
    assert_eq!(out.len(), N, "a fill writes every column of its table");
    assert_eq!(padding.len(), N, "a padding row has a value per column");
    assert!(n_rows <= height, "a table's rows fit its cube");
    let windows: [Option<parallel::SendPtr<F64>>; N] = std::array::from_fn(|c| {
        (!out[c].is_empty()).then(|| {
            assert_eq!(out[c].len(), height, "column {c} has the wrong window length");
            parallel::SendPtr(out[c].as_mut_ptr().cast::<F64>())
        })
    });
    let padding: [[F64; RUN]; N] = std::array::from_fn(|c| [padding[c]; RUN]);
    // The stack is read by a later pass, so its lines need not be fetched.
    parallel::for_each_chunk(height.div_ceil(RUN), |first, end| {
        // SAFETY: the region drops at the end of this scope, before anything else accesses what it copies.
        let stream = unsafe { primitives::stream::Stream::new() };
        for block in first..end {
            let start = block * RUN;
            let len = RUN.min(height - start);
            let mut run = padding;
            if start < n_rows {
                fill(start, len.min(n_rows - start), &mut run);
            }
            for (window, column) in windows.iter().zip(&run) {
                if let Some(window) = window {
                    // SAFETY: block `block` writes rows `start..start + len` of each window, in bounds and disjoint
                    // from every other block's, and the dispatch blocks until every write is finished.
                    unsafe { stream.copy_uninit(window.add(start), &column[..len]) };
                }
            }
        }
    });
    Filled(())
}

/// `output[i] = 1 / input[i]`, or zero where that is zero, by one Montgomery inversion.
#[inline(always)]
pub(crate) fn inverse_run(input: &[F64], output: &mut [F64]) {
    assert_eq!(input.len(), output.len(), "an inverse per value");
    // Each slot first holds the product of the nonzero values before it.
    let mut product = F64::ONE;
    for (inverse, &value) in output.iter_mut().zip(input) {
        *inverse = product;
        if !value.is_zero() {
            product *= value;
        }
    }
    let mut suffix = product.inv();
    for (inverse, &value) in output.iter_mut().zip(input).rev() {
        if value.is_zero() {
            *inverse = F64::ZERO;
        } else {
            *inverse *= suffix;
            suffix *= value;
        }
    }
}

/// Permute a run's states together.
pub(crate) fn keccak_f_run(states: &mut [[u64; STATE_LANES]]) {
    primitives::hash::keccak_f_many(states);
}

/// Write `N` columns over the whole memory image in one pass, cell `i`'s values being `row(cell i)`.
pub(crate) fn write_memory_columns<const N: usize>(
    mem: &Memory,
    out: [ColumnOut; N],
    row: impl Fn(&Cell) -> [F64; N] + Sync,
) -> Filled {
    /// Cells streamed out at a time, a cache line of each column.
    const LINE: usize = 8;
    /// Cells per task.
    const BLOCK: usize = 1 << 10;
    let cells = mem.len();
    let page_log = Memory::page_log();
    let columns = out.map(|window| {
        assert_eq!(window.len(), cells, "a memory column spans the image");
        parallel::SendPtr(window.as_mut_ptr().cast::<F64>())
    });
    let values =
        |page: Option<&[Cell]>, i: usize| row(page.map_or(&Cell::UNWRITTEN, |page| &page[i & ((1 << page_log) - 1)]));
    if cells < BLOCK {
        let page = mem.page(0);
        for i in 0..cells {
            for (column, value) in columns.iter().zip(values(page, i)) {
                // SAFETY: `i` is below `cells`, every column's length.
                unsafe { column.add(i).write(value) };
            }
        }
        return Filled(());
    }
    parallel::for_each_chunk(cells / BLOCK, |first, end| {
        // SAFETY: the region drops at the end of this scope, before anything else accesses what it copies.
        let stream = unsafe { primitives::stream::Stream::new() };
        for block in first..end {
            let at = block * BLOCK;
            let page = mem.page(at >> page_log);
            for line in (at..at + BLOCK).step_by(LINE) {
                let mut lines = [[F64::ZERO; LINE]; N];
                for j in 0..LINE {
                    for (column, value) in lines.iter_mut().zip(values(page, line + j)) {
                        column[j] = value;
                    }
                }
                for (column, values) in columns.iter().zip(&lines) {
                    // SAFETY: block `block` owns its `BLOCK` cells of every column, in bounds as `cells` is a whole
                    // number of blocks.
                    unsafe { stream.copy_uninit(column.add(line), values) };
                }
            }
        }
    });
    Filled(())
}

/// Write a column over the bytecode, instruction `pc`'s value being `row(its execution count)`.
pub(crate) fn write_bytecode_column(counts: &[u32], out: ColumnOut, row: impl Fn(u32) -> F64 + Sync) -> Filled {
    assert_eq!(out.len(), counts.len(), "a bytecode column spans the program");
    parallel::fill(out, |pc| MaybeUninit::new(row(counts[pc])));
    Filled(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case::no_value(&[])]
    #[case::one_value(&[7])]
    #[case::all_zero(&[0, 0, 0])]
    #[case::zero_first(&[0, 5, 9])]
    #[case::zero_last(&[5, 9, 0])]
    #[case::zero_between(&[3, 0, 0x9e37_79b9_7f4a_7c15])]
    #[case::whole_run(&[11; RUN])]
    fn inverse_run_inverts_each_value(#[case] values: &[u64]) {
        let input: Vec<F64> = values.iter().copied().map(F64).collect();
        let mut output = vec![F64(0xdead); input.len()];
        inverse_run(&input, &mut output);
        let expected: Vec<F64> = input.iter().map(|value| value.inv()).collect();
        assert_eq!(output, expected);
    }

    /// Two columns of `height` rows, `n_rows` of them real: row `j` of column `c` holds `1000·c + j`, a padding row
    /// `9000 + c`.
    fn written(height: usize, n_rows: usize) -> [Vec<F64>; 2] {
        let mut columns = [(); 2].map(|()| primitives::uninit_vec::<F64>(height));
        let mut windows = columns.each_mut().map(|column| &mut column[..]);
        let padding = [F64(9000), F64(9001)];
        let _filled = write_runs::<2>(&mut windows, height, n_rows, &padding, |start, len, run| {
            for j in 0..len {
                let row = (start + j) as u64;
                (run[0][j], run[1][j]) = (F64(row), F64(1000 + row));
            }
        });
        // SAFETY: `write_runs` wrote every row of both windows.
        columns.map(|column| unsafe { primitives::assume_init_vec(column) })
    }

    #[rstest]
    #[case::one_row(1, 1)]
    #[case::below_a_run(8, 5)]
    #[case::no_row(64, 0)]
    #[case::partial_run(128, 45)]
    #[case::whole_runs(128, 128)]
    fn runs_write_rows_then_padding(#[case] height: usize, #[case] n_rows: usize) {
        let expected = [0u64, 1].map(|c| -> Vec<F64> {
            (0..height as u64)
                .map(|j| F64(if j < n_rows as u64 { 1000 * c + j } else { 9000 + c }))
                .collect()
        });
        assert_eq!(written(height, n_rows), expected);
    }

    #[test]
    fn runs_skip_a_column_held_elsewhere() {
        let mut column = primitives::uninit_vec::<F64>(4);
        let mut windows: [ColumnOut; 2] = [&mut [], &mut column];
        let _filled = write_runs::<2>(&mut windows, 4, 4, &[F64::ZERO; 2], |_, len, run| {
            run[1][..len].fill(F64(2));
        });
        // SAFETY: `write_runs` wrote every row of the second window.
        assert_eq!(unsafe { primitives::assume_init_vec(column) }, [F64(2); 4]);
    }

    #[test]
    #[should_panic(expected = "a fill writes every column of its table")]
    fn runs_refuse_a_missing_window() {
        let mut column = primitives::uninit_vec::<F64>(4);
        let _filled = write_runs::<2>(&mut [&mut column[..]], 4, 0, &[F64::ZERO; 2], |_, _, _| {});
    }

    #[test]
    fn bytecode_column_follows_the_counts() {
        let mut column = primitives::uninit_vec::<F64>(3);
        let _filled = write_bytecode_column(&[4, 0, 2], &mut column, |count| F64(u64::from(count) + 1));
        // SAFETY: `write_bytecode_column` wrote every row.
        assert_eq!(unsafe { primitives::assume_init_vec(column) }, [F64(5), F64(1), F64(3)]);
    }
}

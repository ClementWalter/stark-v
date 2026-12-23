//! The public bus layout: the flush/count blocks the verifier reconstructs from the program + announced
//! sizes and public input. Plus the prover-side witness build. Boundaries, flushes, counts and column sources are the
//! declaration's (`tables`).
//!
//! Adapted from leanVM's `crates/prover/lean_vm_core/src/cpu/layout.rs` at commit 9c35d83.
//! Copyright (c) 2026 leanEthereum (its LICENSE-MIT).
//! Copyright 2026 Succinct Labs, Benedikt Bunz, and William Wang (its LICENSE-APACHE).

use super::*;
use crate::tables::ColumnOut;
pub use crate::witness::StackShape;
use std::mem::{MaybeUninit, take};
use verifier::Placement;
use verifier::layout::machine::{BOUNDARIES, Boundary, Coordinate, Extent};
use verifier::layout::{OP_KECCAK, stacked_placements, table_log_heights};

// The program is public: it rides the bytecode blocks as `Coord::Public`, and only its execution counts are committed.
/// The Keccak reduction's committed states `q_keccak`, `2^(SLOT_LOG + τ)` words for `2^τ` steps: the one copy of the
/// `KECCAK` input lanes, whose columns are virtual ([`keccak_column`]).
pub use verifier::layout::QKECCAK;

/// Offset a table's local flush coordinates to global column indices.
fn offset_coords(base: usize, coords: Vec<Coord>) -> Vec<Coord> {
    coords.into_iter().map(|c| offset_coord(base, c)).collect()
}

fn offset_coord(base: usize, c: Coord) -> Coord {
    match c {
        Coord::Col(i) => Coord::Col(base + i),
        Coord::Scaled(i, k) => Coord::Scaled(base + i, k),
        Coord::Prod(i, j, k) => Coord::Prod(base + i, base + j, k),
        Coord::Sum(cs) => Coord::Sum(offset_coords(base, cs)),
        other => other,
    }
}

/// The public proof structure: everything the verifier reconstructs from the
/// program, the announced sizes, and the public input, with no witness values. The
/// flush blocks reference columns by INDEX (see [`crate::leaf::Coord`]), so they
/// are pure public structure.
pub struct Layout {
    pub push: Vec<Block>,
    pub pull: Vec<Block>,
    /// Count channel: read-count columns whose product must be nonzero (§sec:memchan).
    pub count: Vec<Block>,
    /// Each column's placement in the stacked witness, `None` for a column with no block of its own
    /// ([`keccak_column`]); from the columns' log sizes alone, so reconstructable by the verifier.
    pub placements: Vec<Option<Placement>>,
    /// The stacked witness's shape: its announced `2^mu` size, plus how many lane
    /// blocks of it the prover actually commits (see [`StackShape`]).
    pub shape: StackShape,
    pub taus: [usize; tables::N_TABLES],
    /// Rows per table the program executed, at most `2^taus[t]`: the rest are padding
    /// rows (§sec:e2e-pad).
    pub rows: [usize; tables::N_TABLES],
    /// The row each table's padding rows hold.
    pub(crate) padding: Vec<Vec<F64>>,
}

/// The prover's witness: the stacked multilinear `q`, which holds every committed
/// column at its placed offset, plus the public [`Layout`] (and the sizes needed to
/// announce it).
pub(crate) struct Witness {
    pub(crate) q: Vec<F64>,
    /// The virtual columns, which the bus reads but nothing commits, each with its global index.
    pub(crate) virt: Vec<(usize, Vec<F64>)>,
    pub(crate) layout: Layout,
    pub(crate) log_mem: usize,
    /// What the Keccak reduction needs beside `q`, which holds the states it rebuilds its witness from.
    pub(crate) keccak_reduction: crate::keccak::Reduction,
}

impl Witness {
    /// One read-only view per column, in global column order: the window into the
    /// stack for a committed column or a KECCAK input lane (its slot of `q_keccak`),
    /// the private buffer for a virtual column.
    pub(crate) fn columns(&self) -> Vec<&[F64]> {
        let (q_keccak, _) = self.layout.window(QKECCAK);
        let steps = 1 << self.layout.taus[OP_KECCAK];
        let mut cols: Vec<&[F64]> = self
            .layout
            .placements
            .iter()
            .enumerate()
            .map(|(i, p)| match (keccak_column(i), p) {
                (Some(KeccakColumn::Slot(slot)), _) => &self.q[q_keccak + slot * steps..][..steps],
                (_, None) => &[][..],
                (_, Some(p)) => &self.q[p.index as usize..][..1 << p.variables],
            })
            .collect();
        for (column, values) in &self.virt {
            cols[*column] = values;
        }
        cols
    }

    /// Committed data before the zero-pad to `2^m`: the real witness size.
    pub(crate) fn committed_size(&self) -> usize {
        self.layout
            .placements
            .iter()
            .flatten()
            .map(|p| 1usize << p.variables)
            .sum()
    }
}

impl Layout {
    /// Where the stacked column `col` sits: its first word and its log size.
    pub(crate) fn window(&self, col: usize) -> (usize, usize) {
        let p = self.placements[col].expect("the stack holds the column");
        (p.index as usize, p.variables)
    }
}

/// Build the public [`Layout`] of a run of a `2^log_bytecode`-instruction program with `2^log_mem` cells of memory,
/// `rows` rows in each table. The flush blocks reference columns only by INDEX and the
/// program only through its public columns ([`Coord::Public`]), so this needs no committed witness: both prover and
/// verifier reconstruct exactly the same structure.
pub fn layout_of(log_bytecode: usize, log_mem: usize, rows: [usize; tables::N_TABLES]) -> Layout {
    let heights = table_log_heights(&rows.map(|rows| rows as u64));
    let taus: [usize; tables::N_TABLES] = std::array::from_fn(|t| heights[t]);
    debug_assert_eq!(
        taus[OP_KECCAK],
        crate::keccak::n_steps_log(rows[OP_KECCAK]),
        "the KECCAK table is the Keccak reduction's batch"
    );
    let bytecode_size = 1 << log_bytecode;

    let mut push: Vec<Block> = Vec::new();
    let mut pull: Vec<Block> = Vec::new();

    // The framework's blocks, owned by no table, every row of which is real: public but for the shared columns.
    for Boundary {
        extent,
        push: pushed,
        pull: pulled,
    } in BOUNDARIES
    {
        let kappa = match extent {
            Extent::One => 0,
            Extent::Memory => log_mem,
            Extent::Bytecode => log_bytecode,
            Extent::Keccak => unreachable!("no boundary spans the KECCAK rows"),
        };
        let coord = |c: &Coordinate| match *c {
            Coordinate::Constant(value) => Coord::Const(F64(value)),
            Coordinate::Index => Coord::Index,
            Coordinate::LastPc => Coord::Const(g_pow(bytecode_size - 1)),
            Coordinate::Shared(column) => Coord::Col(column),
            Coordinate::Program(slot) => Coord::Public(slot),
        };
        push.push(Block::full(kappa, pushed.iter().map(coord).collect()));
        pull.push(Block::full(kappa, pulled.iter().map(coord).collect()));
    }

    // Per-table blocks, in local columns, offset to the table's global ones.
    let mut count_blocks: Vec<Block> = Vec::new();
    let declared = verifier::layout::tables();
    for (t, table) in declared.iter().enumerate() {
        let table_block = |coords: Vec<Coord>| Block {
            kappa: taus[t],
            rows: rows[t],
            coords: offset_coords(GLOBAL_COLUMN_BASES[t], coords),
        };
        let [table_push, table_pull, table_count] = tables::blocks(table);
        push.extend(table_push.into_iter().map(table_block));
        pull.extend(table_pull.into_iter().map(table_block));
        count_blocks.extend(table_count.into_iter().map(table_block));
    }

    let (placements, mu, n_lanes) = stacked_placements(log_mem, log_bytecode, &taus);
    let shape = StackShape { mu, n_lanes };
    Layout {
        push,
        pull,
        count: count_blocks,
        placements,
        shape,
        taus,
        rows,
        padding: declared.iter().map(tables::padding).collect(),
    }
}

/// `keccak_blocks` holds the lanes of `exec`'s `KECCAK` steps.
pub(crate) fn build(program: &Program, exec: &Execution, l: Layout, keccak_blocks: crate::keccak::Blocks) -> Witness {
    assert!(exec.mem.len().is_power_of_two());
    // The trace was emitted in the same walk as the memory image (no re-walk).
    let tr = &exec.trace;
    let cells = exec.mem.len();
    let bytecode_size = program.prog.len();
    let log_mem = crate::log2_strict_usize(cells);

    // g^0..g^{span-1}, so a pc/frame/offset/count fill is a lookup: a frame base or a frame
    // offset is below the cells the run used (a DEREF's `o2` need not be, `FillCtx::g_at`).
    let steps = 1 << l.taus[OP_KECCAK];
    let span = exec.mem_used.max(bytecode_size).max(tr.counts);
    let gpow = primitives::field::g_powers(span);

    // `l`, the public layout (flush/count blocks, placements, boundary, taus), is a pure
    // function of the program, the announced sizes and the public input, so the prover
    // and the verifier share it; it fixes each table's height `2^tau`, which lets every
    // column be allocated at its final length in one pass.

    // The stacked witness is written exactly ONCE: allocate it, carve one window
    // per committed column, and have every fill write its column straight into
    // place. Copying columns in afterwards would move the whole witness a second
    // time for no gain: nothing folds the K-columns
    // in place, so the stack can be their only home.
    //
    // `split_stack` zeroes the pad tail and hands out windows tiling the rest. Each fill takes its windows and gives
    // the `Filled` only a complete write returns, and no window may be left at the end.
    let mut q = witness::alloc_stack(l.shape);
    // A virtual column is neither in the stack nor in `q_keccak`, so its values need storage of their own: it carries
    // data for the bus. Every other column `q_keccak` carries is filled through the slot window handed out below.
    let mut virt: Vec<(usize, Vec<MaybeUninit<F64>>)> = (0..N_COLUMNS)
        .filter(|&column| keccak_column(column).is_some_and(KeccakColumn::is_virtual))
        .map(|column| (column, primitives::uninit_vec::<F64>(steps)))
        .collect();
    let mut windows = witness::split_stack(&mut q, &l.placements);
    for (column, values) in &mut virt {
        windows[*column] = &mut values[..];
    }
    // q_keccak's window is the committed states and then the spare slots, a slot per KECCAK column riding them: hand
    // each its slot, so its fill writes it where it lives and the stack never holds it twice.
    let (states, spare) = take(&mut windows[QKECCAK]).split_at_mut(crate::keccak::SLOTS * steps);
    let mut spare: Vec<ColumnOut> = spare.chunks_exact_mut(steps).collect();
    for column in 0..N_COLUMNS {
        if let Some(KeccakColumn::Slot(slot)) = keccak_column(column)
            && let Some(k) = slot.checked_sub(crate::keccak::SLOTS)
        {
            windows[column] = take(&mut spare[k]);
        }
    }
    assert!(
        spare.iter().all(|slot| slot.is_empty()),
        "a column rides every spare slot"
    );
    // The committed states q_keccak, ALWAYS in this same stack: built from the executed KECCAK rows in the table's
    // order, first, since the KECCAK table's fill reads its input lanes there.
    let keccak_reduction = crate::stage!("Build q_keccak", || { keccak_blocks.place(tr.keccak.len(), states) });
    // SAFETY: `place` wrote every word of the states' window.
    let keccak_inputs: &[F64] = unsafe { states.assume_init_ref() };

    let ctx = |height: usize, padding: Vec<F64>| FillCtx {
        trace: tr,
        mem: &exec.mem,
        gpow: &gpow,
        prog: &program.prog,
        keccak_inputs,
        height,
        padding,
    };
    crate::stage!("Fill columns", || {
        for (t, padding) in l.padding.iter().enumerate() {
            let columns = &mut windows[GLOBAL_COLUMN_BASES[t]..][..TABLE_WIDTHS[t]];
            let tables::Filled { .. } = tables::fill(t, &ctx(1 << l.taus[t], padding.clone()), columns);
            columns.fill_with(Default::default);
        }
        // The shared columns: the memory image's, in one pass, then the bytecode's.
        let shared = ctx(cells, Vec::new());
        let columns = tables::MEMORY_COLUMNS.map(|column| take(&mut windows[column]));
        let tables::Filled { .. } =
            tables::write_memory_columns(&exec.mem, columns, |cell| tables::memory_row(&shared, cell));
        let [column] = tables::BYTECODE_COLUMNS.map(|column| take(&mut windows[column]));
        let tables::Filled { .. } = tables::write_bytecode_column(&tr.bytecode_count, column, |count| {
            let [value] = tables::bytecode_row(&shared, count);
            value
        });
    });
    assert!(
        windows.iter().all(|window| window.is_empty()),
        "a column was left unfilled"
    );

    // (`execute` already asserts the run halts at the sentinel (pc, fp) =
    // (g^{B-1}, 0), exactly the boundary the public layout derives.)
    drop(windows); // release the borrow of `q` and of the virtual columns' buffers
    // SAFETY: the windows tile `q` past the zeroed tail, and the virtual columns' buffers are windows too: a complete
    // write was made of every window, as checked above, and `place` wrote `q_keccak`'s states.
    let (q, virt) = unsafe {
        (
            primitives::assume_init_vec(q),
            (virt.into_iter())
                .map(|(column, values)| (column, primitives::assume_init_vec(values)))
                .collect(),
        )
    };
    Witness {
        q,
        virt,
        layout: l,
        log_mem,
        keccak_reduction,
    }
}

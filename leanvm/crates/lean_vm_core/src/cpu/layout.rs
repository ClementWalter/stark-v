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
use std::ops::Range;
use verifier::Placement;
use verifier::layout::machine::{BOUNDARIES, Boundary, Coordinate, Extent, SHARED};
use verifier::layout::{Reduction, reductions, stacked_placements, table_log_heights};

// The program is public: it rides the bytecode blocks as `Coord::Public`, and only its execution counts are committed.
/// The `KECCAK` table's committed states, `2^(SLOT_LOG + τ)` words for `2^τ` steps: the one copy of its input lanes.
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
    /// ([`column_kind`]); from the columns' log sizes alone, so reconstructable by the verifier.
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
    /// What each Keccak reduction ([`Layout::reductions`]) needs beside `q`, which holds the states it rebuilds its
    /// witness from.
    pub(crate) keccak_reductions: Vec<crate::keccak::Reduction>,
}

impl Witness {
    /// One read-only view per column, in global column order: the window into the
    /// stack for a committed column or one riding a slot of a shared column,
    /// the private buffer for a virtual column.
    pub(crate) fn columns(&self) -> Vec<&[F64]> {
        let mut cols: Vec<&[F64]> = (0..N_COLUMNS)
            .map(|column| self.layout.values_at(column).map_or(&[][..], |at| &self.q[at]))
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

/// The table whose column the global column `column` is, which is not a shared one.
fn owner_of(column: usize) -> usize {
    let owner = GLOBAL_COLUMN_BASES.iter().rposition(|&base| base <= column);
    owner.expect("a table has the column")
}

impl Layout {
    /// Where the stacked column `col` sits: its first word and its log size.
    pub(crate) fn window(&self, col: usize) -> (usize, usize) {
        let p = self.placements[col].expect("the stack holds the column");
        (p.index as usize, p.variables)
    }

    /// The stack's words that are column `column`'s values, `None` for a virtual column.
    pub(crate) fn values_at(&self, column: usize) -> Option<Range<usize>> {
        let (start, len) = match column_kind(column) {
            Kind::Virtual => return None,
            Kind::Committed => {
                let (offset, variables) = self.window(column);
                (offset, 1 << variables)
            }
            Kind::Slot { carrier, slot } => {
                let rows = 1 << self.taus[owner_of(column)];
                (self.window(carrier).0 + slot * rows, rows)
            }
        };
        Some(start..start + len)
    }

    /// The Keccak reductions of the proof, in the order it makes them.
    pub(crate) fn reductions(&self) -> Vec<Reduction> {
        reductions(&self.taus)
    }
}

/// Build the public [`Layout`] of a run of a `2^log_bytecode`-instruction program with `2^log_mem` cells of memory,
/// `rows` rows in each table. The flush blocks reference columns only by INDEX and the
/// program only through its public columns ([`Coord::Public`]), so this needs no committed witness: both prover and
/// verifier reconstruct exactly the same structure.
pub fn layout_of(log_bytecode: usize, log_mem: usize, rows: [usize; tables::N_TABLES]) -> Layout {
    let heights = table_log_heights(&rows.map(|rows| rows as u64));
    let taus: [usize; tables::N_TABLES] = std::array::from_fn(|t| heights[t]);
    debug_assert!(
        (reductions(&taus).iter()).all(|r| taus[r.table] == crate::keccak::n_steps_log(rows[r.table])),
        "a table that permutes is its Keccak reduction's batch"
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
            Extent::Table(_) => unreachable!("no boundary spans a table's rows"),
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

/// `blocks` holds the lanes `exec`'s steps permute, a table at a time in the reductions' order.
pub(crate) fn build(program: &Program, exec: &Execution, l: Layout, blocks: Vec<crate::keccak::Blocks>) -> Witness {
    assert!(exec.mem.len().is_power_of_two());
    // The trace was emitted in the same walk as the memory image (no re-walk).
    let tr = &exec.trace;
    let cells = exec.mem.len();
    let bytecode_size = program.prog.len();
    let log_mem = crate::log2_strict_usize(cells);

    // g^0..g^{span-1}, so a pc/frame/offset/count fill is a lookup: a frame base or a frame
    // offset is below the cells the run used (a DEREF's `o2` need not be, `FillCtx::g_at`).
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
    // A virtual column is not in the stack, so its values need storage of their own: it carries data for the bus.
    let mut virt: Vec<(usize, Vec<MaybeUninit<F64>>)> = (0..N_COLUMNS)
        .filter(|&column| column_kind(column) == Kind::Virtual)
        .map(|column| (column, primitives::uninit_vec::<F64>(1 << l.taus[owner_of(column)])))
        .collect();
    let mut windows = witness::split_stack(&mut q, &l.placements);
    for (column, values) in &mut virt {
        windows[*column] = &mut values[..];
    }
    // The states a table permutes are its carrier's first slots, built from the executed rows in the table's order,
    // first, since the table's fill reads its input lanes there.
    let reductions = l.reductions();
    assert_eq!(
        blocks.len(),
        reductions.len(),
        "a run gives the states of every table that permutes"
    );
    let mut states: [&[F64]; tables::N_TABLES] = [&[]; tables::N_TABLES];
    let mut keccak_reductions = Vec::with_capacity(reductions.len());
    for (reduction, blocks) in reductions.iter().zip(blocks) {
        let table = reduction.table;
        let window = take(&mut windows[reduction.carrier]);
        let (committed, rest) = window.split_at_mut(crate::keccak::SLOTS << l.taus[table]);
        keccak_reductions.push(crate::stage!("Build states", || {
            blocks.place(tr.row_counts()[table], committed)
        }));
        // SAFETY: `place` wrote every word of the states' window.
        states[table] = unsafe { committed.assume_init_ref() };
        windows[reduction.carrier] = rest;
    }
    // What is left of a carrier's window is a slot per column riding it: hand each its slot, so its fill writes it where
    // it lives and the stack never holds it twice.
    for (carrier, shared) in SHARED.iter().enumerate() {
        let Extent::Table(table) = shared.extent else { continue };
        let holds_states = reductions.iter().any(|reduction| reduction.carrier == carrier);
        let first = if holds_states { crate::keccak::SLOTS } else { 0 };
        let window = take(&mut windows[carrier]);
        let mut slots: Vec<ColumnOut> = window.chunks_exact_mut(1 << l.taus[table]).collect();
        for column in (0..TABLE_WIDTHS[table]).map(|local| GLOBAL_COLUMN_BASES[table] + local) {
            if let Kind::Slot { carrier: ridden, slot } = column_kind(column)
                && ridden == carrier
                && let Some(k) = slot.checked_sub(first)
            {
                windows[column] = take(&mut slots[k]);
            }
        }
        // A slot no column rides is zero.
        slots
            .into_iter()
            .for_each(|slot| slot.fill(MaybeUninit::new(F64::ZERO)));
    }

    let ctx = |height: usize, states, padding: Vec<F64>| FillCtx {
        trace: tr,
        mem: &exec.mem,
        gpow: &gpow,
        prog: &program.prog,
        states,
        height,
        padding,
    };
    crate::stage!("Fill columns", || {
        for (t, padding) in l.padding.iter().enumerate() {
            let columns = &mut windows[GLOBAL_COLUMN_BASES[t]..][..TABLE_WIDTHS[t]];
            let tables::Filled { .. } = tables::fill(t, &ctx(1 << l.taus[t], states[t], padding.clone()), columns);
            columns.fill_with(Default::default);
        }
        // The shared columns: the memory image's, in one pass, then the bytecode's.
        let shared = ctx(cells, &[], Vec::new());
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
    // write was made of every window, as checked above, `place` wrote each carrier's states, and the slots nothing
    // rides were zeroed.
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
        keccak_reductions,
    }
}

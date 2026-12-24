//! The machine's tables and bus tuples as the protocol reads them, and where every committed column sits in the stack.
//!
//! No column, tuple or word is stated here: `machine` is the declaration (`machine.rs`), compiled to constant data,
//! and this module shapes it into the forms, blocks, sizes and placements the verifier and the prover share.
//!
//! The protocol code is leanVM's `crates/verifier/src/layout.rs` at commit 9c35d83.
//! Copyright (c) 2026 leanEthereum (its LICENSE-MIT).
//! Copyright 2026 Succinct Labs, Benedikt Bunz, and William Wang (its LICENSE-APACHE).

use crate::bytecode::Bytecode;
use crate::field::E;
use crate::hash::{ROUNDS, STATE_LANES, keccak_f};
use crate::keccak::{KeccakShape, VALUE_BYTES, Window, word_of};
use crate::multilinear::{Placement, log2_ceil, log2_strict, stack_offsets};
use crate::whir::INITIAL_FOLDING_FACTOR;
use crate::{VerifierError, require};
use std::collections::BTreeMap;
use std::ops::Add;

#[path = "machine.rs"]
mod declaration;

/// The declaration, compiled: the tables' columns, tuples and words, the shared columns, the boundaries and the
/// declared constants.
pub mod machine {
    crate::machine!(binary_air_macros::define_binary_air);
}

use machine::{Extent, Kind};

/// The bus communicates tuples of `2^BUS_BITS` field elements.
pub const BUS_BITS: usize = machine::BUS_WIDTH.trailing_zeros() as usize;
const _: () = assert!(machine::BUS_WIDTH == 1 << BUS_BITS);

/// A polynomial of degree at most 2 in a table's columns.
#[derive(Clone, Debug, Default)]
pub struct Form {
    terms: BTreeMap<Vec<usize>, E>, // monomial -> coefficient; [] is 1, [i] is x_i, [i, j] is x_i*x_j
}

impl Form {
    fn term(monomial: Vec<usize>, coefficient: E) -> Self {
        Self {
            terms: BTreeMap::from([(monomial, coefficient)]),
        }
    }

    /// A declared form, its coefficients in `K`.
    fn declared(form: machine::Form) -> Self {
        Self {
            terms: (form.iter())
                .map(|term| (term.monomial.to_vec(), E::new(term.coefficient, 0, 0)))
                .collect(),
        }
    }

    pub fn add_scaled(&mut self, other: &Form, weight: E) {
        for (monomial, &coefficient) in &other.terms {
            *self.terms.entry(monomial.clone()).or_default() += weight * coefficient;
        }
    }

    /// Its monomials and their coefficients.
    pub fn terms(&self) -> impl Iterator<Item = (&[usize], E)> {
        self.terms.iter().map(|(monomial, &c)| (&monomial[..], c))
    }

    pub fn evaluate(&self, column: &[E]) -> E {
        self.terms
            .iter()
            .map(|(monomial, &c)| monomial.iter().fold(c, |acc, &index| acc * column[index]))
            .sum()
    }
}

impl Add for Form {
    type Output = Form;
    fn add(mut self, other: Form) -> Form {
        self.add_scaled(&other, E::ONE);
        self
    }
}

/// One block of a bus side, always owned by a table. The blocks no table owns are the boundaries', on `BusLayout`.
#[derive(Clone, Debug)]
pub struct BusBlock {
    pub log_rows: usize,        // the owner's height: the block spans 2^log_rows rows
    pub rows: u64,              // ...of which the first `rows` flush, the rest being padding rows, whose leaves are 1
    pub coordinates: Vec<Form>, // the tuple flushed, over the owner's OWN local column indices; stays symbolic until its table sumcheck
    pub owner: usize,           // whose block it is, by opcode
}

/// The proof system's version, leading the Fiat-Shamir IV's preimage so that no two versions share a
/// transcript. Its length is fixed and Keccak's padding binds the preimage's, so the bytecode that
/// follows needs no length field of its own. Nothing derives it from the constants below. It stays
/// `leanvm-v1` until leanVM ships on Ethereum. Mirrored in `formal/Spec/Verifier/Lib.lean`.
pub const TAG: &[u8] = b"leanvm-v1";

// The columns no instruction table owns. They come first in the global column numbering, the tables after.
pub const NUM_GLOBAL_COLUMNS: usize = machine::N_SHARED;
pub const MEMORY_0: usize = machine::PUBLIC_LIMBS[0].0;
pub const MEMORY_1: usize = machine::PUBLIC_LIMBS[1].0;
pub const MEMORY_2: usize = machine::PUBLIC_LIMBS[2].0;
// The executor fills the shared memory image the guest opens.
const _: () = assert!(MEMORY_0 == machine::shared::MEM);

/// The two public cells differ in the address bit sampled by the transcript.
pub const PUBLIC_AXIS: usize = (machine::PUBLIC_CELLS[0] ^ machine::PUBLIC_CELLS[1]).trailing_zeros() as usize;

/// Each claim opens a column on the line between the corresponding public limbs.
pub fn public_input_lines(words: [[u64; 2]; 2]) -> [(usize, [u64; 2]); 3] {
    machine::PUBLIC_LIMBS.map(|(column, source)| {
        let line = words.map(|word| source.map_or(0, |index| word[index]));
        (column, line)
    })
}

pub const MEMORY_FINAL_COUNTERS: usize = machine::shared::MEM_FINAL;
pub const BYTECODE_FINAL_COUNTERS: usize = machine::shared::BYTECODE_FINAL;
pub const QKECCAK: usize = machine::shared::Q_KECCAK;
// A memory word is an element of E, three limbs of K.
const _: () = assert!(machine::shared::MEM_LEN == 3);

pub const K_BITS: usize = 64;

// The Keccak reduction commits a step's state every KECCAK_DEPTH rounds but the output, a lane per
// slot of q_keccak and a word per step: lane l of the state after KECCAK_DEPTH * m rounds is slot 25 m + l.
pub const KECCAK_DEPTH: usize = machine::KECCAK_DEPTH as usize;
/// The reduction is sized for at least one block of steps: the KECCAK table's least log height.
pub const KECCAK_MIN_STEPS_LOG: usize = TABLE_LOG_FLOORS[OP_KECCAK];

/// Every size a proof announces or commits is at most `2^30`: a table's rows, the memory, the bytecode and the stack.
pub const MAX_TABLE_LOG: usize = 30;
/// The least memory a proof announces, as a log: the public input's two cells.
pub const MIN_LOG_MEMORY: usize = 1;
pub const MAX_LOG_MEMORY: usize = 30;
/// The largest bytecode, as a log of its instructions.
pub const MAX_LOG_BYTECODE: usize = 30;
/// The PCS's least stack, as a log.
pub const MIN_STACKED_LOG: usize = 16;
pub const MAX_STACKED_LOG: usize = 30;

pub struct Layout<'a> {
    pub log_memory: usize,
    pub log_bytecode: usize,
    pub bytecode: &'a Bytecode,
    pub tables: Vec<Table>,
    pub push: Vec<BusBlock>,
    pub pull: Vec<BusBlock>,
    pub count: Vec<BusBlock>,
    /// Where each column sits, `None` for a word, which nothing commits.
    pub placements: Vec<Option<Placement>>,
    pub stack_log: usize,
    /// The level-0 lanes the commitment encodes ([`committed_lanes`]).
    pub stack_lanes: usize,
    pub table_log_heights: Vec<usize>,
    pub reductions: Vec<Reduction>,
}

pub fn gpow(index: u64) -> E {
    E::GEN.pow(index)
}

pub fn constant(value: E) -> Form {
    Form::term(vec![], value)
}

/// The VM state's domain separator, the first coordinate of its bus tuples (§sec:arith).
pub const SEP_STATE: E = E::new(machine::separator::STATE, 0, 0);
/// Memory's domain separator, the first coordinate of its bus tuples (§sec:arith).
pub const SEP_MEM: E = E::new(machine::separator::MEMORY, 0, 0);
/// Bytecode's domain separator, the first coordinate of its bus tuples (§sec:arith).
pub const SEP_BYTECODE: E = E::new(machine::separator::BYTECODE, 0, 0);
/// The constraints' domain separator (§sec:m3).
pub const SEP_CONSTRAINT: E = E::new(machine::separator::CONSTRAINTS, 0, 0);

/// A table's bus tuples: the `i`-th pushed and the `i`-th pulled are one flush.
#[derive(Clone, Debug, Default)]
pub struct Flushes {
    push: Vec<Vec<Form>>,
    pull: Vec<Vec<Form>>,
}

impl Flushes {
    /// The pushed tuples, each a coordinate list, in the order of `pull`'s.
    pub fn push(&self) -> &[Vec<Form>] {
        &self.push
    }

    pub fn pull(&self) -> &[Vec<Form>] {
        &self.pull
    }
}

/// One instruction's table: its columns and its bus flushes.
pub struct Table {
    pub opcode: usize, // also its index in the table list, so g^opcode is its bytecode tag
    pub columns: Vec<String>,
    pub padding: Vec<E>, // the row a padding row holds
    pub flushes: Flushes,
}

impl Table {
    pub fn width(&self) -> usize {
        self.columns.len()
    }

    /// Its read counts' local columns, each a block of the count channel.
    pub fn count_columns(&self) -> impl Iterator<Item = usize> + use<> {
        let columns = machine::TABLES[self.opcode].columns;
        (0..columns.len()).filter(move |&local| columns[local].count)
    }
}

/// A declared table as the protocol reads it.
fn table(declared: &machine::Table) -> Table {
    let tuple = |tuple: &machine::Tuple| -> Vec<Form> { tuple.iter().map(|&form| Form::declared(form)).collect() };
    let side = |tuples: &[machine::Tuple]| -> Vec<Vec<Form>> { tuples.iter().map(tuple).collect() };
    Table {
        opcode: declared.opcode,
        columns: (declared.columns.iter())
            .map(|column| column.name.to_string())
            .collect(),
        padding: padding(declared),
        flushes: Flushes {
            push: side(declared.push),
            pull: side(declared.pull),
        },
    }
}

/// The row a padding row holds. Its committed columns are zero, so each of its words holds its bits of the
/// permutation of zeros.
fn padding(declared: &machine::Table) -> Vec<E> {
    let mut row = vec![E::ZERO; declared.columns.len()];
    if declared.words.is_empty() {
        return row;
    }
    let mut output = [0; STATE_LANES];
    keccak_f(&mut output);
    for word in declared.words {
        let of_output = |window: &machine::Window| match window.source {
            machine::Source::Output(lane) => Some(Window {
                slot: lane,
                from: window.from,
                len: window.len,
                to: window.to,
            }),
            machine::Source::Column(_) => None,
        };
        let windows: Vec<Window> = word.windows.iter().filter_map(of_output).collect();
        row[word.column] = E::new(word_of(&windows, |lane| output[lane]), 0, 0);
    }
    row
}

pub fn tables() -> Vec<Table> {
    machine::TABLES.iter().map(table).collect()
}

pub const OP_XOR: usize = machine::xor::OPCODE;
pub const OP_MUL: usize = machine::mul::OPCODE;
pub const OP_SET: usize = machine::set::OPCODE;
pub const OP_DEREF: usize = machine::deref::OPCODE;
pub const OP_JUMP: usize = machine::jump::OPCODE;
pub const OP_KECCAK: usize = machine::keccak::OPCODE;
pub const N_TABLES: usize = machine::N_TABLES;

pub const TABLE_WIDTHS: [usize; N_TABLES] = {
    let mut widths = [0; N_TABLES];
    let mut table = 0;
    while table < N_TABLES {
        widths[table] = machine::TABLES[table].columns.len();
        table += 1;
    }
    widths
};
pub const GLOBAL_COLUMN_BASES: [usize; N_TABLES] = {
    let mut bases = [NUM_GLOBAL_COLUMNS; N_TABLES];
    let mut table = 1;
    while table < N_TABLES {
        bases[table] = bases[table - 1] + TABLE_WIDTHS[table - 1];
        table += 1;
    }
    bases
};

/// Every column, the shared ones then each table's, at `GLOBAL_COLUMN_BASES`.
pub const N_COLUMNS: usize = GLOBAL_COLUMN_BASES[N_TABLES - 1] + TABLE_WIDTHS[N_TABLES - 1];

/// Each table's least log height: 0, but the Keccak reduction's block of steps for KECCAK.
pub const TABLE_LOG_FLOORS: [usize; N_TABLES] = {
    let mut floors = [0; N_TABLES];
    let mut table = 0;
    while table < N_TABLES {
        floors[table] = machine::TABLES[table].min_log_rows;
        table += 1;
    }
    floors
};

/// The message cells a `KECCAK` reads: a block's nine.
pub const KECCAK_READS: usize = machine::KECCAK_READS as usize;
/// The capacity cells a `KECCAK` reads, lanes 17..25 two to a cell.
pub const KECCAK_CAP_CELLS: usize = machine::KECCAK_CAP_CELLS as usize;
/// The cells a state takes in memory, which a `KECCAK` under `state` writes: its rate in a layout, then its capacity.
pub const KECCAK_STATE_CELLS: usize = machine::KECCAK_STATE_CELLS as usize;
/// The cells of a `KECCAK`'s two value slots, two each.
pub const KECCAK_SLOT_CELLS: usize = machine::KECCAK_SLOT_CELLS as usize;
/// The cells a `KECCAK` reads: a state's, then the value slots'.
pub const KECCAK_READ_CELLS: usize = machine::KECCAK_READ_CELLS as usize;
/// `KECCAK`'s flags, bit `k` of its flag word `F`: the message cells' layout, the written state's, the value slots
/// read, then the write mode, exactly one: the state, its first two cells (`two`), or one of the eight placed writes,
/// `place = 2c` at `KECCAK_FLAG_PLACE + c`.
pub const KECCAK_FLAG_IN_ODD: usize = machine::KECCAK_FLAG_IN_ODD as usize;
pub const KECCAK_FLAG_OUT_ODD: usize = machine::KECCAK_FLAG_OUT_ODD as usize;
/// The value slots `o_x0` and `o_x1` give the input bytes from `keccak::VALUE_AT`.
pub const KECCAK_FLAG_VAL: usize = machine::KECCAK_FLAG_VAL as usize;
pub const KECCAK_FLAG_STATE: usize = machine::KECCAK_FLAG_STATE as usize;
pub const KECCAK_FLAG_TWO: usize = machine::KECCAK_FLAG_TWO as usize;
pub const KECCAK_FLAG_PLACE: usize = machine::KECCAK_FLAG_PLACE as usize;
pub const KECCAK_FLAGS: usize = machine::KECCAK_FLAGS as usize;
/// The columns of the flag word and of a placed write's partial fills.
pub const KECCAK_FLAG_COL: usize = machine::keccak::F;
pub const KECCAK_PART_B_COL: usize = machine::keccak::PART_B;
pub const KECCAK_PART_A_COL: usize = machine::keccak::PART_A;
/// The columns of the read limb with no lane and of a placed write's whole limbs below and past its value.
pub const KECCAK_FILL_COL: usize = machine::keccak::FILL;
pub const KECCAK_FILL_B_COL: usize = machine::keccak::FILL_B;
pub const KECCAK_FILL_A_COL: usize = machine::keccak::FILL_A;
/// The first input lane, output word, input word and read count.
pub const KECCAK_IN: usize = machine::keccak::IN;
pub const KECCAK_OUT: usize = machine::keccak::OUT;
pub const KECCAK_INW: usize = machine::keccak::INW;
pub const KECCAK_CNT: usize = machine::keccak::CNT;
/// Read counts: the cells read (the message cells, the capacity cells, the value slots'), then a state's cells written.
pub const KECCAK_COUNTS: usize = machine::keccak::CNT_LEN;

/// The lanes each of a state's thirteen cells holds, `(lo, hi)`, `None` marking a limb that holds no lane: the rate in
/// the even layout or the odd one, then the capacity. A `KECCAK` reads its message cells and its capacity cells as
/// such a state's, and writes one under `state`.
pub const fn keccak_cell_lanes(odd: bool) -> [(Option<usize>, Option<usize>); KECCAK_STATE_CELLS] {
    const fn lane(declared: i64) -> Option<usize> {
        if declared < 0 { None } else { Some(declared as usize) }
    }
    let limbs = if odd { machine::ODD_LANES } else { machine::EVEN_LANES };
    let mut lanes = [(None, None); KECCAK_STATE_CELLS];
    let mut cell = 0;
    while cell < KECCAK_STATE_CELLS {
        lanes[cell] = (lane(limbs[2 * cell]), lane(limbs[2 * cell + 1]));
        cell += 1;
    }
    lanes
}

/// The cells a placed write at byte `o` writes: those holding its bytes `o..o + VALUE_BYTES`. Defined for every `o`,
/// since callers hold flags no word encodes.
pub const fn placed_cells(o: usize) -> usize {
    (o + VALUE_BYTES).div_ceil(machine::CELL_BYTES as usize)
}
// On every placement a flag names, it is the count the declaration gates the written cells with.
const _: () = {
    let mut place = 0;
    while place < machine::PLACED_CELLS.len() {
        assert!(placed_cells(2 * place) == machine::PLACED_CELLS[place] as usize);
        place += 1;
    }
};

/// Slots of `q_keccak` the committed states occupy, and the ones they leave over.
pub const QKECCAK_SLOTS: usize = machine::QKECCAK_SLOTS as usize;
pub const QKECCAK_SPARE: usize = machine::SHARED[QKECCAK].slots - QKECCAK_SLOTS;
// The declared slots are the Keccak reduction's: a state every KECCAK_DEPTH rounds, in a power of two of slots, a
// run of steps each.
const _: () = {
    assert!(machine::STATE_LANES as usize == STATE_LANES);
    assert!(QKECCAK_SLOTS == STATE_LANES * (ROUNDS / KECCAK_DEPTH));
    assert!(machine::SHARED[QKECCAK].slots == 1 << log2_ceil(QKECCAK_SLOTS as u64));
};

/// A table whose words the Keccak reduction proves, and the shared column that commits the states it permutes.
#[derive(Clone, Copy, Debug)]
pub struct Reduction {
    pub table: usize, // by opcode
    pub carrier: usize,
    pub shape: KeccakShape,
}

/// The shared column that commits the states table `table` permutes, if it permutes any: the one its first lane rides.
pub(crate) const fn state_carrier(table: usize) -> Option<usize> {
    let machine::Table { columns, permuted, .. } = machine::TABLES[table];
    let Some(first) = permuted else { return None };
    match columns[first].kind {
        Kind::Slot { carrier, .. } => Some(carrier),
        _ => panic!("a permuted lane rides a shared column"),
    }
}

// Each boundary column opens at most once. Public limbs and the OOD point open separately.
const _: () = {
    let mut claims = machine::PUBLIC_LIMBS.len() + 1;
    let mut shared = 0;
    while shared < machine::N_SHARED {
        if !matches!(machine::SHARED[shared].extent, Extent::Table(_)) {
            claims += 1;
        }
        shared += 1;
    }
    let mut table = 0;
    while table < N_TABLES {
        let machine::Table { columns, words, .. } = machine::TABLES[table];
        // A single ring opening covers all the table's words.
        if state_carrier(table).is_some() {
            claims += 1;
        }
        let mut local = 0;
        while local < columns.len() {
            // Each slot has a single writer and the height of the table that fills it.
            if let Kind::Slot { carrier, slot } = columns[local].kind {
                assert!(matches!(machine::SHARED[carrier].extent, Extent::Table(owner) if owner == table));
                assert!(slot < machine::SHARED[carrier].slots);
                let mut prior = 0;
                while prior < local {
                    if let Kind::Slot {
                        carrier: other,
                        slot: index,
                    } = columns[prior].kind
                    {
                        assert!(other != carrier || index != slot);
                    }
                    prior += 1;
                }
            }
            if matches!(columns[local].kind, Kind::Virtual) {
                assert!(state_carrier(table).is_some());
                let mut w = 0;
                while w < words.len() && words[w].column != local {
                    w += 1;
                }
                assert!(w < words.len());
            } else {
                claims += 1;
            }
            local += 1;
        }
        table += 1;
    }
    assert!(claims <= crate::MAX_STACKED_CLAIMS);
};
// What the Keccak reduction proves words against is the first state its carrier commits, lane `l` in slot `l`, whatever
// the declaration names. Its other states are the prover's, so no column rides them. It is sized for one shape.
const _: () = {
    let mut table = 0;
    while table < N_TABLES {
        let machine::Table { columns, permuted, .. } = machine::TABLES[table];
        if let (Some(states), Some(first)) = (state_carrier(table), permuted) {
            assert!(machine::SHARED[states].slots == machine::SHARED[QKECCAK].slots);
            assert!(TABLE_LOG_FLOORS[table] == KECCAK_MIN_STEPS_LOG);
            let mut local = 0;
            while local < columns.len() {
                let is_lane = first <= local && local < first + STATE_LANES;
                match columns[local].kind {
                    Kind::Slot { carrier, slot } if carrier == states => {
                        assert!(if is_lane {
                            slot == local - first
                        } else {
                            slot >= QKECCAK_SLOTS
                        });
                    }
                    _ => assert!(!is_lane),
                }
                local += 1;
            }
        } else {
            // Nothing else ties a word to what it is made of.
            assert!(machine::TABLES[table].words.is_empty());
        }
        table += 1;
    }
};
// The reference's crates read KECCAK's lanes and its carrier by these names.
const _: () = {
    assert!(matches!(machine::TABLES[OP_KECCAK].permuted, Some(KECCAK_IN)));
    assert!(matches!(state_carrier(OP_KECCAK), Some(QKECCAK)));
};

/// The Keccak reductions of a proof whose tables have these log heights, in the tables' order.
pub fn reductions(table_log_heights: &[usize]) -> Vec<Reduction> {
    let reduction = |(table, &log_steps): (usize, &usize)| {
        let shape = KeccakShape {
            log_steps,
            depth: KECCAK_DEPTH,
        };
        state_carrier(table).map(|carrier| Reduction { table, carrier, shape })
    };
    table_log_heights.iter().enumerate().filter_map(reduction).collect()
}

/// Where the values of the global column `column` live: a block of its own in the stack, a slot of a shared column's
/// block, or nowhere, a Keccak reduction taking on its claims.
pub fn column_kind(column: usize) -> Kind {
    let owner = GLOBAL_COLUMN_BASES.iter().rposition(|&base| base <= column);
    owner.map_or(Kind::Committed, |table| {
        machine::TABLES[table].columns[column - GLOBAL_COLUMN_BASES[table]].kind
    })
}

/// The slot of `q_keccak` the global column `column` IS, if it is one: an input lane (slot = lane), or one of the
/// KECCAK table's own columns riding a slot past the committed states.
pub fn qkeccak_slot(column: usize) -> Option<usize> {
    match keccak_column(column)? {
        KeccakColumn::Slot(slot) => Some(slot),
        KeccakColumn::Virtual => None,
    }
}

/// A KECCAK column with no block of its own in the stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeccakColumn {
    /// A column whose words are `q_keccak`'s slot `s`, so a claim on it is a claim on that slot.
    Slot(usize),
    /// An output word or an input word, whose claims the Keccak reduction takes on.
    Virtual,
}

impl KeccakColumn {
    pub fn is_virtual(self) -> bool {
        self == Self::Virtual
    }
}

/// [`column_kind`] for the reference's crates, which know the KECCAK table's columns only.
pub fn keccak_column(column: usize) -> Option<KeccakColumn> {
    if !(GLOBAL_COLUMN_BASES[OP_KECCAK]..GLOBAL_COLUMN_BASES[OP_KECCAK] + TABLE_WIDTHS[OP_KECCAK]).contains(&column) {
        return None;
    }
    match column_kind(column) {
        Kind::Slot { slot, .. } => Some(KeccakColumn::Slot(slot)),
        Kind::Virtual => Some(KeccakColumn::Virtual),
        Kind::Committed => None,
    }
}

/// A table's height is the least power of two holding its rows, floored at its minimum.
pub fn table_log_heights(table_rows: &[u64]) -> Vec<usize> {
    table_rows
        .iter()
        .zip(TABLE_LOG_FLOORS)
        .map(|(&rows, floor)| log2_ceil(rows).max(floor))
        .collect()
}

fn table_bus_blocks(tables: &[Table], table_log_heights: &[usize], table_rows: &[u64]) -> [Vec<BusBlock>; 3] {
    let mut push = Vec::new();
    let mut pull = Vec::new();
    let mut count = Vec::new();
    for ((table, &height), &rows) in tables.iter().zip(table_log_heights).zip(table_rows) {
        let block = |coordinates: &Vec<Form>| BusBlock {
            log_rows: height,
            rows,
            coordinates: coordinates.clone(),
            owner: table.opcode,
        };
        push.extend(table.flushes.push.iter().map(block));
        pull.extend(table.flushes.pull.iter().map(block));
        count.extend(
            table
                .count_columns()
                .map(|local| block(&vec![Form::term(vec![local], E::ONE)])),
        );
    }
    [push, pull, count]
}

/// An extent's log size as a kappa source `(source, adj)`, the size being `value(source) + adj`: source 0 is the
/// constant 0, source 1 is `log_memory`, and source `2 + t` is table `t`'s log height.
fn extent_source(extent: Extent, log_bytecode: usize) -> (usize, usize) {
    match extent {
        Extent::One => (0, 0),
        Extent::Memory => (1, 0),
        Extent::Bytecode => (0, log_bytecode),
        Extent::Table(table) => (2 + table, 0),
    }
}

// A block whose source is a table's height is that table's (`cpu::block_owners`), so no boundary has one.
const _: () = {
    let mut boundary = 0;
    while boundary < machine::BOUNDARIES.len() {
        assert!(!matches!(machine::BOUNDARIES[boundary].extent, Extent::Table(_)));
        boundary += 1;
    }
};

/// The values the kappa sources read: the constant 0, `log_memory`, then each table's log height.
fn source_values(log_memory: usize, table_log_heights: &[usize]) -> Vec<usize> {
    [&[0, log_memory], table_log_heights].concat()
}

/// Each boundary's log size, in the boundaries' order: the blocks no table owns, which lead the push and pull trees.
pub(crate) fn boundary_log_rows(log_memory: usize, log_bytecode: usize, table_log_heights: &[usize]) -> Vec<usize> {
    let values = source_values(log_memory, table_log_heights);
    (machine::BOUNDARIES.iter())
        .map(|boundary| {
            let (source, adj) = extent_source(boundary.extent, log_bytecode);
            values[source] + adj
        })
        .collect()
}

/// A shared column's kappa source: its extent's, and the log of the slots it holds.
fn shared_source(column: usize, log_bytecode: usize) -> (usize, usize) {
    let shared = &machine::SHARED[column];
    let (source, adj) = extent_source(shared.extent, log_bytecode);
    (source, adj + log2_ceil(shared.slots as u64))
}

/// Every column's log size, in global order: the shared columns', then each table's block.
fn column_kappas(log_memory: usize, log_bytecode: usize, table_log_heights: &[usize]) -> Vec<usize> {
    let values = source_values(log_memory, table_log_heights);
    let mut kappas: Vec<usize> = (0..NUM_GLOBAL_COLUMNS)
        .map(|column| {
            let (source, adj) = shared_source(column, log_bytecode);
            values[source] + adj
        })
        .collect();
    for table in 0..N_TABLES {
        kappas.extend(std::iter::repeat_n(table_log_heights[table], TABLE_WIDTHS[table]));
    }
    kappas
}

/// Whether the global column `column` has a block of its own in the stack. One riding a shared column is 2^height words
/// of that column's block, and a word is not committed at all, nothing ever opening it.
fn is_stacked(column: usize) -> bool {
    column_kind(column) == Kind::Committed
}

/// The columns with a block of their own in the stack, out of `columns`.
fn stacked_blocks(columns: usize) -> Vec<usize> {
    (0..columns).filter(|&column| is_stacked(column)).collect()
}

/// The stack of columns of these log sizes: each stacked column's offset, its log size, floored at the PCS minimum,
/// and the lanes its commitment encodes.
fn stack(kappas: &[usize]) -> (BTreeMap<usize, u64>, usize, usize) {
    let blocks = stacked_blocks(kappas.len());
    let block_kappas: Vec<usize> = blocks.iter().map(|&column| kappas[column]).collect();
    let (block_offsets, total_log) = stack_offsets(&block_kappas);
    let stack_log = MIN_STACKED_LOG.max(total_log);
    let placed = block_kappas.iter().map(|&kappa| 1 << kappa).sum();
    (
        blocks.into_iter().zip(block_offsets).collect(),
        stack_log,
        committed_lanes(placed, stack_log),
    )
}

/// The level-0 lanes a commitment to the first `placed` words of a `2^stack_log`-word stack encodes: lane `l` holds
/// words `l 2^(stack_log - INITIAL_FOLDING_FACTOR)` on, and the lanes past the placed words are zero.
pub fn committed_lanes(placed: u64, stack_log: usize) -> usize {
    placed.div_ceil(1 << (stack_log - INITIAL_FOLDING_FACTOR)) as usize
}

/// Each column's place in the stack at the announced sizes, `None` for a column with no block of its own
/// ([`column_kind`]), with the stack's log size and the lanes its commitment encodes: `build_layout`'s stack.
pub fn stacked_placements(
    log_memory: usize,
    log_bytecode: usize,
    table_log_heights: &[usize],
) -> (Vec<Option<Placement>>, usize, usize) {
    let kappas = column_kappas(log_memory, log_bytecode, table_log_heights);
    let (offsets, stack_log, lanes) = stack(&kappas);
    let placements = (kappas.iter().enumerate())
        .map(|(column, &variables)| offsets.get(&column).map(|&index| Placement { variables, index }))
        .collect();
    (placements, stack_log, lanes)
}

/// Each column's log size as a source and an offset, for the recursion guest's in-circuit certification of the
/// stack's size: `Some((source, adj))` is `kappa = value(source) + adj`, where source 0 is the constant 0 (the
/// bytecode's count column takes `adj = log_bytecode`), source 1 is `log_memory`, and source `2 + t` is table `t`'s
/// log height. `None` marks a column with no block of its own ([`column_kind`]). It evaluates to `column_kappas` on
/// the stacked columns (`column_kappa_sources_are_the_stack`).
pub fn column_kappa_sources(log_bytecode: usize) -> Vec<Option<(usize, usize)>> {
    let shared = (0..NUM_GLOBAL_COLUMNS).map(|column| shared_source(column, log_bytecode));
    let tables = (0..N_TABLES).flat_map(|table| std::iter::repeat_n((2 + table, 0), TABLE_WIDTHS[table]));
    (shared.chain(tables).enumerate())
        .map(|(column, source)| is_stacked(column).then_some(source))
        .collect()
}

/// The bus blocks' kappa sources, as [`column_kappa_sources`] numbers them, flattened in side order (push, pull,
/// count), the boundaries' blocks then each table's: for the recursion guest's in-circuit pin of every hinted block
/// kappa.
pub fn block_kappa_sources(log_bytecode: usize) -> Vec<(usize, usize)> {
    let mut push: Vec<(usize, usize)> = (machine::BOUNDARIES.iter())
        .map(|boundary| extent_source(boundary.extent, log_bytecode))
        .collect();
    let mut pull = push.clone();
    let mut count = Vec::new();
    for table in &machine::TABLES {
        let source = (2 + table.opcode, 0);
        let counts = table.columns.iter().filter(|column| column.count).count();
        push.extend(std::iter::repeat_n(source, table.push.len()));
        pull.extend(std::iter::repeat_n(source, table.pull.len()));
        count.extend(std::iter::repeat_n(source, counts));
    }
    [push, pull, count].concat()
}

/// The stack of the smallest execution of a bytecode of `2^log_bytecode` instructions: the least memory, every table at
/// its floor. A recursion guest, whose children are proofs of its own bytecode, need open no smaller one.
pub fn min_execution_stacked_log(log_bytecode: usize) -> usize {
    stack(&column_kappas(MIN_LOG_MEMORY, log_bytecode, &TABLE_LOG_FLOORS)).1
}

pub fn build_layout<'a>(
    bytecode: &'a Bytecode,
    log_memory: u64,
    table_rows: &[u64],
) -> Result<Layout<'a>, VerifierError> {
    let log_bytecode = log2_strict(bytecode.len() as u64)?;
    require(
        (MIN_LOG_MEMORY as u64..=MAX_LOG_MEMORY as u64).contains(&log_memory)
            && table_rows.iter().all(|&rows| rows <= 1 << MAX_TABLE_LOG)
            && (BUS_BITS..=MAX_LOG_BYTECODE + BUS_BITS).contains(&log_bytecode),
        VerifierError::AnnouncedTableSizes,
    )?;
    let log_bytecode = log_bytecode - BUS_BITS;
    let log_memory = log_memory as usize;
    let table_log_heights = table_log_heights(table_rows);

    let tables = tables();
    let [push, pull, count] = table_bus_blocks(&tables, &table_log_heights, table_rows);

    let reductions = reductions(&table_log_heights);
    let kappas = column_kappas(log_memory, log_bytecode, &table_log_heights);
    let (offsets, stack_log, stack_lanes) = stack(&kappas);
    let placement = |(column, &kappa): (usize, &usize)| {
        let index = match column_kind(column) {
            Kind::Committed => offsets[&column],
            Kind::Slot { carrier, slot } => offsets[&carrier] + ((slot as u64) << kappa),
            Kind::Virtual => return None,
        };
        Some(Placement {
            variables: kappa,
            index,
        })
    };
    let placements = kappas.iter().enumerate().map(placement).collect();
    Ok(Layout {
        log_memory,
        log_bytecode,
        bytecode,
        tables,
        push,
        pull,
        count,
        placements,
        stack_log,
        stack_lanes,
        table_log_heights,
        reductions,
    })
}

#[cfg(test)]
#[path = "../tests/support/keccak_model.rs"]
mod keccak_model;

#[cfg(test)]
mod tests {
    //! Layout tests adapted from leanVM's crates/verifier/src/layout.rs at 9c35d83 (MIT OR Apache-2.0).
    //! Copyright (c) 2026 leanEthereum (LICENSE-MIT).
    //! Copyright 2026 Succinct Labs, Benedikt Bunz, and William Wang (LICENSE-APACHE).

    use super::keccak_model::{Flags, Rng, cell_lanes, le, message_limb, placed_cells, slot_cells, writes};
    use super::*;
    use crate::bus::bus_block_sizes;
    use crate::field::K;
    use machine::jump::{B, V_COND, W};
    use rstest::rstest;

    const NONZERO: E = E::new(0x9e37_79b9_7f4a_7c15, 0, 0);
    const MIXED: [u64; N_TABLES] = [1 << 20, 3, 40, 1 << 12, 700, 1 << 11];

    #[test]
    fn jump_constraints_have_the_constraint_separator() {
        let flushes = &tables()[OP_JUMP].flushes;
        let push = &flushes.push().last().unwrap()[0];
        let pull = &flushes.pull().last().unwrap()[0];
        assert_eq!(
            (push.evaluate(&[]), pull.evaluate(&[])),
            (SEP_CONSTRAINT, SEP_CONSTRAINT)
        );
    }

    #[rstest]
    #[case::zero(E::ZERO)]
    #[case::nonzero(NONZERO)]
    fn jump_constraints_pin_the_indicator(
        #[case] cond: E,
        #[values(E::ZERO, NONZERO.inv(), E::GEN)] inverse: E,
        #[values(E::ZERO, E::ONE, E::GEN)] indicator: E,
    ) {
        let flushes = &tables()[OP_JUMP].flushes;
        let mut row = vec![E::ZERO; TABLE_WIDTHS[OP_JUMP]];
        (row[V_COND], row[W], row[B]) = (cond, inverse, indicator);
        let honest = if cond == E::ZERO {
            indicator == E::ZERO
        } else {
            indicator == E::ONE && inverse == cond.inv()
        };
        let vanishes = |side: &[Vec<Form>]| side.last().unwrap()[1..].iter().all(|f| f.evaluate(&row) == E::ZERO);
        assert_eq!((vanishes(flushes.push()), vanishes(flushes.pull())), (honest, true));
    }

    #[test]
    fn slot_zero_is_a_separator() {
        let mut failures = Vec::new();
        for table in tables() {
            for (index, (push, pull)) in table.flushes.push().iter().zip(table.flushes.pull()).enumerate() {
                let constant = |form: &Form| form.terms.keys().all(Vec::is_empty);
                if !constant(&push[0]) || !constant(&pull[0]) || push[0].evaluate(&[]) != pull[0].evaluate(&[]) {
                    failures.push((table.opcode, index));
                }
            }
        }
        assert!(failures.is_empty(), "invalid separators at {failures:?}");
    }

    #[rstest]
    #[case::floor(MIN_LOG_MEMORY, 0, TABLE_LOG_FLOORS.to_vec())]
    #[case::mixed(21, 9, table_log_heights(&MIXED))]
    #[case::limits(MAX_LOG_MEMORY, MAX_LOG_BYTECODE, table_log_heights(&[1 << MAX_TABLE_LOG; N_TABLES]))]
    fn column_kappa_sources_are_the_stack(
        #[case] log_memory: usize,
        #[case] log_bytecode: usize,
        #[case] heights: Vec<usize>,
    ) {
        let values = [&[0, log_memory], &heights[..]].concat();
        let (placements, _, _) = stacked_placements(log_memory, log_bytecode, &heights);
        let sources = column_kappa_sources(log_bytecode);
        let actual: Vec<_> = placements.iter().map(|p| p.map(|p| p.variables)).collect();
        let expected: Vec<_> = sources.iter().map(|s| s.map(|(i, adj)| values[i] + adj)).collect();
        let skipped: Vec<_> = placements.iter().map(Option::is_none).collect();
        let special: Vec<_> = (0..N_COLUMNS).map(|i| !is_stacked(i)).collect();
        assert_eq!((actual, skipped), (expected, special));
    }

    #[rstest]
    #[case::floor(MIN_LOG_MEMORY, 0, TABLE_LOG_FLOORS.to_vec())]
    #[case::mixed(21, 9, table_log_heights(&MIXED))]
    #[case::limits(MAX_LOG_MEMORY, MAX_LOG_BYTECODE, table_log_heights(&[1 << MAX_TABLE_LOG; N_TABLES]))]
    fn stacked_columns_tile_the_smallest_stack(
        #[case] log_memory: usize,
        #[case] log_bytecode: usize,
        #[case] heights: Vec<usize>,
    ) {
        let (placements, stack_log, lanes) = stacked_placements(log_memory, log_bytecode, &heights);
        let mut stacked: Vec<_> = placements.into_iter().flatten().collect();
        stacked.sort_by_key(|p| p.index);
        let mut placed = 0;
        let mut expected = Vec::new();
        for p in &stacked {
            expected.push(placed);
            placed += 1u64 << p.variables;
        }
        let offsets: Vec<_> = stacked.iter().map(|p| p.index).collect();
        let log = MIN_STACKED_LOG.max(log2_ceil(placed));
        assert_eq!(
            (offsets, stack_log, lanes),
            (expected, log, committed_lanes(placed, log))
        );
    }

    #[rstest]
    #[case::full(1 << 21, 21)]
    #[case::over((1 << 21) + 1, 22)]
    #[case::under((1 << 21) - 1, 21)]
    #[case::sparse(12, MIN_STACKED_LOG)]
    #[case::single(1, MIN_STACKED_LOG)]
    fn committed_lanes_are_the_fewest_holding_the_placed_words(#[case] placed: u64, #[case] stack_log: usize) {
        let lanes = committed_lanes(placed, stack_log);
        let lane = 1u64 << (stack_log - INITIAL_FOLDING_FACTOR);
        assert!(
            (1..=1 << INITIAL_FOLDING_FACTOR).contains(&lanes)
                && lanes as u64 * lane >= placed
                && (lanes as u64 - 1) * lane < placed
        );
    }

    #[test]
    fn block_kappa_sources_follow_the_bus_blocks() {
        let (log_memory, log_bytecode) = (21, 9);
        let heights = table_log_heights(&MIXED);
        let values = [&[0, log_memory], &heights[..]].concat();
        let framework = boundary_log_rows(log_memory, log_bytecode, &heights);
        let [push, pull, count] = table_bus_blocks(&tables(), &heights, &MIXED);
        let expected: Vec<usize> = [&push, &pull]
            .into_iter()
            .flat_map(|side| framework.iter().copied().chain(side.iter().map(|block| block.log_rows)))
            .chain(count.iter().map(|block| block.log_rows))
            .collect();
        let sources = block_kappa_sources(log_bytecode);
        let actual: Vec<usize> = sources.iter().map(|&(source, adj)| values[source] + adj).collect();
        assert_eq!(actual, expected);
    }

    #[rstest]
    #[case::layout(0)]
    #[case::push(1)]
    #[case::pull(2)]
    #[case::count(3)]
    fn stack_offsets_fit_at_size_limits(#[case] side: usize) {
        let tables = tables();
        let rows = [1u64 << MAX_TABLE_LOG; N_TABLES];
        let heights = table_log_heights(&rows);
        let kappas = column_kappas(MAX_LOG_MEMORY, MAX_LOG_BYTECODE, &heights);
        let framework = boundary_log_rows(MAX_LOG_MEMORY, MAX_LOG_BYTECODE, &heights);
        let [push, pull, count] = table_bus_blocks(&tables, &heights, &rows);
        let sizes = [
            stacked_blocks(kappas.len()).into_iter().map(|i| kappas[i]).collect(),
            bus_block_sizes(&framework, &push),
            bus_block_sizes(&framework, &pull),
            bus_block_sizes(&[], &count),
        ];
        let blocks = &sizes[side];
        let total = blocks.iter().try_fold(0u64, |sum, &exp| {
            sum.checked_add(1u64.checked_shl(u32::try_from(exp).ok()?)?)
        });
        assert!(blocks.len() >= 2 && total.is_some());
    }

    fn valid_words() -> Vec<u64> {
        (0..1u64 << KECCAK_FLAGS)
            .filter(|&w| crate::keccak_flags_are_valid(w))
            .collect()
    }

    #[test]
    fn keccak_flag_validity_is_the_models() {
        let high = [1u64 << 20, 1 << 40, 1 << 63];
        let failures: Vec<_> = (0..1u64 << 16)
            .chain(high.iter().flat_map(|&h| [h, h | 1, h | 1 << KECCAK_FLAG_VAL]))
            .filter(|&word| crate::keccak_flags_are_valid(word) != Flags::valid(word))
            .collect();
        assert!(failures.is_empty(), "flag validity differs for {failures:#x?}");
    }

    /// A KECCAK row as the description has it, and what it reads and writes.
    struct Row {
        cols: Vec<E>,
        /// The memory accesses, `(address, value)`.
        accesses: Vec<(E, [E; 3])>,
    }

    fn head(t: &Table, name: &str) -> usize {
        t.columns
            .iter()
            .position(|column| column == name)
            .expect("KECCAK column")
    }

    /// The input lanes and the input words of a row of flag word `word`.
    fn set_input(cols: &mut [E], a: &[u64; 25], word: u64, parts: [u64; 2]) {
        for (l, &lane) in a.iter().enumerate() {
            cols[KECCAK_IN + l] = E::from(K(lane));
        }
        for (v, x) in crate::keccak::input_words(a, word, parts[0], parts[1])
            .into_iter()
            .enumerate()
        {
            cols[KECCAK_INW + v] = E::from(K(x));
        }
    }

    /// A random row of flag word `word`, every count `g^7`.
    fn row(rng: &mut Rng, word: u64, t: &Table) -> Row {
        let fl = Flags::of(word);
        let a: [u64; 25] = std::array::from_fn(|_| rng.next());
        let fill = rng.next();
        // A placed write's other bytes: whole limbs below and past the value, and partial ones.
        let [fill_b, fill_a, part_b, part_a] = std::array::from_fn(|_| if fl.place.is_some() { rng.next() } else { 0 });
        let fp = 1000;
        let addr = |offset: u64| gpow(fp + offset);
        let mut cols = vec![E::ZERO; t.width()];
        for (name, v) in [("pc", gpow(5)), ("fp", gpow(fp)), ("F", E::from(K(word)))] {
            cols[head(t, name)] = v;
        }
        let named = [
            ("part_b", part_b),
            ("part_a", part_a),
            ("fill_b", fill_b),
            ("fill_a", fill_a),
            ("fill", fill),
        ];
        for (name, v) in named {
            cols[head(t, name)] = E::from(K(v));
        }
        for c in 0..4 {
            cols[head(t, &format!("o_m{c}"))] = gpow(10 + c as u64);
        }
        let operands = [
            ("o_tail", 20),
            ("o_b8", 30),
            ("o_cap", 40),
            ("o_out", 50),
            ("o_x0", 60),
            ("o_x1", 70),
        ];
        for (name, offset) in operands {
            cols[head(t, name)] = gpow(offset);
        }
        set_input(&mut cols, &a, word, [part_b, part_a]);
        let mut h = a;
        crate::hash::keccak_f(&mut h);
        for (w, x) in crate::keccak::output_words(&h).into_iter().enumerate() {
            cols[KECCAK_OUT + w] = E::from(K(x));
        }
        for i in t.count_columns() {
            cols[i] = gpow(7);
        }

        let cell = |[lo, hi]: [u64; 2]| [E::from(K(lo)), E::from(K(hi)), E::ZERO];
        let mut accesses = Vec::new();
        let cell_addr = |c: usize| match c {
            0..4 => addr(10 + c as u64),
            4..8 => addr(20 + c as u64 - 4),
            _ => addr(30),
        };
        for c in 0..KECCAK_READS {
            let limb = |lane| message_limb(fl, &a, lane, fill);
            let (lo, hi) = cell_lanes(fl.odd, c);
            accesses.push((cell_addr(c), cell([limb(lo), limb(hi)])));
        }
        for k in 0..4 {
            accesses.push((addr(40 + k as u64), cell([a[17 + 2 * k], a[18 + 2 * k]])));
        }
        for (k, value) in slot_cells(fl, &a).into_iter().enumerate() {
            accesses.push((addr(60 + 10 * (k as u64 / 2) + k as u64 % 2), cell(value)));
        }
        // Reconstruct the bytes on either side of the placed value.
        let prior = fl.place.map_or([0; 6], |o| {
            let (pb, pa) = (part_b.to_le_bytes(), part_a.to_le_bytes());
            std::array::from_fn(|k| {
                let (from, to) = (8 * k, 8 * k + 8);
                if k >= 2 * placed_cells(o) {
                    0
                } else if to <= o {
                    fill_b
                } else if from >= o + 20 {
                    fill_a
                } else {
                    let mut bytes = [0u8; 8];
                    for (j, byte) in bytes.iter_mut().enumerate() {
                        if from + j < o {
                            *byte = pb[j];
                        } else if from + j >= o + 20 {
                            *byte = pa[j];
                        }
                    }
                    le(&bytes)
                }
            })
        });
        for (k, v) in writes(fl, &h, prior) {
            accesses.push((addr(50 + k), cell(v)));
        }
        Row { cols, accesses }
    }

    /// Active memory pairs differ in the count coordinate.
    fn accesses(t: &Table, cols: &[E]) -> Vec<(E, [E; 3])> {
        let eval = |forms: &[Form]| forms.iter().map(|f| f.evaluate(cols)).collect::<Vec<E>>();
        let pairs = t
            .flushes
            .push
            .iter()
            .zip(&t.flushes.pull)
            .map(|(p, q)| (eval(p), eval(q)));
        pairs
            .filter(|(p, q)| p[0] == SEP_MEM && p != q)
            .map(|(p, _)| (p[1], [p[3], p[4], p[5]]))
            .collect()
    }

    #[test]
    fn keccak_rows_make_the_models_accesses() {
        let t = &tables()[OP_KECCAK];
        let mut rng = Rng(0xdead_beef_1234_5678);
        let key = |x: &(E, [E; 3])| (x.0.c0, x.0.c1, x.0.c2);
        let mut failures = Vec::new();
        for word in valid_words() {
            for sample in 0..4 {
                let mut row = row(&mut rng, word, t);
                let mut got = accesses(t, &row.cols);
                got.sort_by_key(key);
                row.accesses.sort_by_key(key);
                if got != row.accesses {
                    failures.push((word, sample));
                }
            }
        }
        assert!(failures.is_empty(), "access mismatch at (word, sample) {failures:#x?}");
    }

    /// The first input bit whose effect on the reads depends on earlier bits.
    fn dependent_bit(t: &Table, row: Row, word: u64) -> Option<(usize, usize)> {
        let parts = [row.cols[head(t, "part_b")].c0, row.cols[head(t, "part_a")].c0];
        let a: [u64; 25] = std::array::from_fn(|l| row.cols[KECCAK_IN + l].c0);
        // The cells read: the thirteen and the value slots' four.
        let reads = |cols: &[E]| -> Vec<u64> {
            let eval = |forms: &[Form]| forms.iter().map(|f| f.evaluate(cols)).collect::<Vec<E>>();
            let pairs = t.flushes.push.iter().zip(&t.flushes.pull).map(|(p, _)| eval(p));
            let memory = pairs.filter(|p| p[0] == SEP_MEM).take(KECCAK_READ_CELLS);
            memory
                .flat_map(|p| [p[3], p[4]])
                .flat_map(|e| [e.c0, e.c1, e.c2])
                .collect()
        };
        let base = reads(&row.cols);
        let mut cols = row.cols;
        // A row-reduced basis of the bit flips' effects, `(pivot, vector)`.
        let mut basis: Vec<(usize, Vec<u64>)> = Vec::new();
        for l in 0..25 {
            for b in 0..64 {
                let mut flipped = a;
                flipped[l] ^= 1 << b;
                set_input(&mut cols, &flipped, word, parts);
                let mut v: Vec<u64> = reads(&cols).iter().zip(&base).map(|(x, y)| x ^ y).collect();
                let has = |v: &[u64], bit: usize| v[bit / 64] >> (bit % 64) & 1 == 1;
                for (pivot, row) in &basis {
                    if has(&v, *pivot) {
                        v.iter_mut().zip(row).for_each(|(x, y)| *x ^= y);
                    }
                }
                let Some(i) = v.iter().position(|&x| x != 0) else {
                    return Some((l, b));
                };
                let pivot = 64 * i + v[i].trailing_zeros() as usize;
                for (_, row) in &mut basis {
                    if has(row, pivot) {
                        row.iter_mut().zip(&v).for_each(|(x, y)| *x ^= y);
                    }
                }
                basis.push((pivot, v));
            }
        }
        None
    }

    #[test]
    fn keccak_reads_pin_every_input_bit() {
        let t = &tables()[OP_KECCAK];
        let mut words = valid_words();
        // Output mode and placement leave the reads unchanged.
        let writes =
            1u64 << KECCAK_FLAG_OUT_ODD | 1 << KECCAK_FLAG_STATE | 1 << KECCAK_FLAG_TWO | 0xff << KECCAK_FLAG_PLACE;
        words.sort_by_key(|w| w & !writes);
        words.dedup_by_key(|w| *w & !writes);
        let mut rng = Rng(0x0bad_cafe_f00d_1234);
        let failures: Vec<_> = words
            .into_iter()
            .filter_map(|word| dependent_bit(t, row(&mut rng, word, t), word).map(|(lane, bit)| (word, lane, bit)))
            .collect();
        assert!(failures.is_empty(), "dependent (word, lane, bit) {failures:#x?}");
    }
}

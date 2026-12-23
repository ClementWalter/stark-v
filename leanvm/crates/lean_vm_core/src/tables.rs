//! The declared instruction tables as the prover uses them: their flushes as bus coordinates, their padding rows and
//! read counts, the framework's boundary blocks, and the witness fill. Every one of them comes from the declaration in
//! `verifier::layout`; column indices are *local* to a table, and `cpu` offsets them to global witness columns.
//!
//! Adapted from leanVM's `crates/prover/lean_vm_core/src/tables.rs` at commit 9c35d83.
//! Copyright (c) 2026 leanEthereum (its LICENSE-MIT).
//! Copyright 2026 Succinct Labs, Benedikt Bunz, and William Wang (its LICENSE-APACHE).

use crate::cpu::{Cell, Op, from_scalar};
use crate::leaf::Coord::{self, Col, Const, Prod, Scaled};
use fill::{RUN, inverse_run, keccak_f_run};
use primitives::field::F64;
use verifier::layout::{Form, OP_KECCAK, TABLE_LOG_FLOORS, TABLE_WIDTHS, Table};

mod fill;

pub(crate) use fill::{ColumnOut, FillCtx, Filled, write_bytecode_column, write_memory_columns};

// `fill` gives a table's columns, `memory_row` and `bytecode_row` the shared ones.
verifier::machine!(binary_air_macros::define_binary_fill);

/// The instruction tables, in opcode order: the order of `row_counts` and `taus` throughout `cpu`.
pub const N_TABLES: usize = verifier::layout::N_TABLES;

// The KECCAK table's least height is the Keccak reduction's block of steps.
const _: () = assert!(crate::keccak::MIN_STEPS == 1 << TABLE_LOG_FLOORS[OP_KECCAK]);

/// The fewest columns a step of the run takes, which bounds the steps a stack can hold.
pub(crate) const MIN_COMMITTED_COLUMNS: usize = {
    let mut min = TABLE_WIDTHS[0];
    let mut table = 1;
    while table < N_TABLES {
        if TABLE_WIDTHS[table] < min {
            min = TABLE_WIDTHS[table];
        }
        table += 1;
    }
    min
};

/// Tuples of a table or a boundary, one per bus block.
pub(crate) type Tuples = Vec<Vec<Coord>>;

/// A table's push, pull and count tuples in local columns, in the order of the bus trees.
pub(crate) fn blocks(table: &Table) -> [Tuples; verifier::N_BUS_TREES] {
    let coords = |tuples: &[Vec<Form>]| tuples.iter().map(|tuple| tuple.iter().map(coord).collect()).collect();
    [
        coords(table.flushes.push()),
        coords(table.flushes.pull()),
        table.count_columns().map(|column| vec![Col(column)]).collect(),
    ]
}

/// The row a table's padding rows hold.
pub(crate) fn padding(table: &Table) -> Vec<F64> {
    table.padding.iter().map(|&value| in_k(value)).collect()
}

/// A declared constant, which lies in `K`.
fn in_k(value: verifier::E) -> F64 {
    assert!(value.c1 == 0 && value.c2 == 0, "a declared constant lies in K");
    F64(value.c0)
}

/// A form of degree at most two with coefficients in `K` as a coordinate.
fn coord(form: &Form) -> Coord {
    let mut terms: Vec<Coord> = (form.terms())
        .filter(|&(_, c)| c != verifier::E::ZERO)
        .map(|(monomial, c)| {
            let c = in_k(c);
            match *monomial {
                [] => Const(c),
                [i] if c == F64::ONE => Col(i),
                [i] => Scaled(i, c),
                [i, j] => Prod(i, j, c),
                _ => unreachable!("a flush's coordinate has degree at most 2"),
            }
        })
        .collect();
    if terms.len() == 1 {
        terms.pop().unwrap()
    } else {
        Coord::Sum(terms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{Rng, SeedableRng, rngs::StdRng};
    use rstest::rstest;
    use verifier::layout::{BusBlock, build_layout};
    use verifier::{Bytecode, E, K};

    /// The verifier's push, pull and count blocks of the smallest run of a one-instruction program.
    fn verifier_blocks() -> [Vec<BusBlock>; 3] {
        // One `XOR` in the sixteen words of the least stacked bytecode, its opcode in slot 3.
        let mut stacked = [0u64; 1 << verifier::layout::BUS_BITS];
        stacked[3] = verifier::layout::gpow(verifier::layout::OP_XOR as u64).c0;
        let bytecode = Bytecode::new(&stacked).expect("a one-instruction program");
        let layout = build_layout(&bytecode, 1, &[1; N_TABLES]).expect("the least sizes are valid");
        [layout.push, layout.pull, layout.count]
    }

    /// A row's value in every coordinate of a table's blocks on one side, ours then the verifier's.
    fn values(table: usize, side: usize, row: &[F64]) -> [Vec<Vec<E>>; 2] {
        let ours = &blocks(&verifier::layout::tables()[table])[side];
        let theirs = &verifier_blocks()[side];
        let lift = |value: F64| E::from(K(value.0));
        let lifted: Vec<E> = row.iter().copied().map(lift).collect();
        [
            (ours.iter())
                .map(|tuple| tuple.iter().map(|c| lift(c.value(&|i| row[i]))).collect())
                .collect(),
            (theirs.iter().filter(|block| block.owner == table))
                .map(|block| block.coordinates.iter().map(|form| form.evaluate(&lifted)).collect())
                .collect(),
        ]
    }

    /// Forms of degree two with coefficients in `K` that agree on a random row are equal but for a `2 / 2^64` chance
    /// per coordinate.
    #[rstest]
    fn blocks_are_the_verifiers(
        #[values(0, 1, 2, 3, 4, 5)] table: usize,
        #[values(0, 1, 2)] side: usize,
        #[values(1, 2, 3)] seed: u64,
    ) {
        let mut rng = StdRng::seed_from_u64(seed);
        let row: Vec<F64> = (0..TABLE_WIDTHS[table]).map(|_| rng.random()).collect();
        let [ours, theirs] = values(table, side, &row);
        assert_eq!(ours, theirs);
    }
}

//! Proofs of a run where two tables permute, each on a shared column of its own and of its own height, honest and forged:
//! every forgery is false on `SET`'s column alone, and the check that owns the broken rule rejects it.

use super::*;

mod proof;

use primitives::hash::{STATE_LANES, keccak_f};
use proof::{LOG_INV_RATE, Statement, prove_from, verdict, witness};
use rstest::rstest;
use soundness::fixtures::TWO;
use soundness::keccak::{Step, op};
use soundness::{Machine, exit, g};
use std::sync::LazyLock;
use verifier::E;
use verifier::VerifierError::{self, *};
use verifier::layout::machine::{keccak, set, shared};
use verifier::layout::{OP_KECCAK, OP_SET, table_log_heights};

/// `SET` rows, past the least height a permuting table has.
const SETS: usize = 600;
/// The cell every `SET` writes.
const CELL: usize = 90;
/// A slot of `SET`'s carrier the declaration leaves empty.
const EMPTY_SLOT: usize = 62;
const IMMEDIATE: E = E::new(0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210, 0x0f1e_2d3c_4b5a_6978);

/// `SETS` times the same `SET`, a `KECCAK` that writes two cells, then the exit.
fn run() -> Machine {
    let mut ops = vec![
        Op::Set {
            o: CELL as u32,
            k: IMMEDIATE,
        };
        SETS
    ];
    ops.push(op(TWO));
    ops.resize(1024, exit());
    let mut machine = Machine::new(&ops);
    let mut input = [0; STATE_LANES];
    input[..3].copy_from_slice(&[IMMEDIATE.c0, IMMEDIATE.c1, IMMEDIATE.c2]);
    let mut output = input;
    keccak_f(&mut output);
    let low = input[0] & 0xffff_ffff;
    machine.memory[CELL] = E::new(output[0], output[1], low);
    let word = |value| E::new(value, 0, 0);
    for pc in 0..SETS {
        let mut row = vec![E::ZERO; TABLE_WIDTHS[OP_SET]];
        (row[set::PC], row[set::FP], row[set::O]) = (g(pc), E::ONE, g(CELL));
        row[set::LANES..][..STATE_LANES].copy_from_slice(&input.map(word));
        row[set::OUT..][..STATE_LANES].copy_from_slice(&output.map(word));
        row[set::LOW] = word(low);
        machine.rows[OP_SET].push(row);
    }
    machine.visit_keccak(SETS, &Step::new(TWO));
    machine.visit(SETS + 1, 0);
    machine.count_reads();
    machine
}

/// The honest run, as every test reads it.
static HONEST: LazyLock<Machine> = LazyLock::new(run);

#[test]
fn an_honest_run_is_accepted() {
    assert_eq!(verdict(&HONEST), None);
}

/// The premise of every test here: both tables have rows, at different heights.
#[test]
fn the_permuting_tables_differ_in_height() {
    let rows = HONEST.announced_rows();
    let heights = table_log_heights(&rows);
    assert_eq!(
        [OP_SET, OP_KECCAK].map(|table| (rows[table], heights[table])),
        [(SETS as u64, 10), (1, 9)]
    );
}

/// The altered word also changes the cell when the memory tuple reads it.
fn false_word(column: usize, limb: E) -> Machine {
    let mut machine = HONEST.clone();
    for row in &mut machine.rows[OP_SET] {
        row[column] += E::ONE;
    }
    machine.memory[CELL] += limb;
    machine
}

#[rstest]
fn an_output_word_that_is_not_the_permutations_is_rejected(
    #[values(
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24
    )]
    word: usize,
) {
    let limb = match word {
        0 => E::ONE,
        1 => E::new(0, 1, 0),
        _ => E::ZERO,
    };
    assert_eq!(verdict(&false_word(set::OUT + word, limb)), Some(KeccakProduct));
}

#[test]
fn an_input_word_that_is_not_the_lanes_is_rejected() {
    assert_eq!(verdict(&false_word(set::LOW, E::new(0, 0, 1))), Some(KeccakOpening));
}

/// `KECCAK`'s reduction is the second: these words are in no cell its row reads or writes.
#[rstest]
#[case::output(keccak::OUT + 4, KeccakProduct)]
#[case::input(keccak::INW + keccak::INW_LEN - 1, KeccakOpening)]
fn a_word_of_the_other_table_is_rejected(#[case] column: usize, #[case] error: VerifierError) {
    let mut machine = HONEST.clone();
    machine.rows[OP_KECCAK][0][column] += E::ONE;
    assert_eq!(verdict(&machine), Some(error));
}

/// The verdict on the honest run whose stack holds another first value than `SET`'s column `column`, as the tables and
/// the bus read it.
fn off_the_stack(column: usize) -> Option<VerifierError> {
    let statement = Statement::of(&HONEST);
    let mut w = witness(&HONEST, |_| {});
    let column = GLOBAL_COLUMN_BASES[OP_SET] + column;
    let at = w.layout.values_at(column).expect("the column rides a slot");
    w.virt.push((column, w.q[at.clone()].to_vec()));
    w.q[at.start] += F64::ONE;
    statement.verdict(&prove_from(&statement.program, &statement, w))
}

/// A claim on a column that rides a slot is one on that slot of its own shared column.
#[rstest]
#[case::first_spare(set::PC)]
#[case::last_spare(set::O)]
fn a_slot_that_is_not_its_column_is_rejected(#[case] column: usize) {
    assert_eq!(off_the_stack(column), Some(WhirTerminal));
}

/// The state after half the rounds, which nothing but the reduction reads.
#[rstest]
#[case::first_lane(25)]
#[case::last_lane(49)]
fn a_state_off_the_permutation_is_rejected(#[case] slot: usize) {
    let statement = Statement::of(&HONEST);
    let mut w = witness(&HONEST, |_| {});
    let (start, _) = w.layout.window(shared::Q_SET);
    w.q[start + (slot << w.layout.taus[OP_SET])] += F64::ONE;
    let proof = prove_from(&statement.program, &statement, w);
    assert_eq!(statement.verdict(&proof), Some(KeccakProduct));
}

/// A proof that commits the honest stack, reduces the one `reduced` makes of it, then opens what `alter` makes of the
/// ring-switched claims: its statement, its bytes and those claims.
fn opening(
    reduced: impl FnOnce(&mut Witness),
    alter: impl FnOnce(&mut pcs::RingSwitchOpen, &Layout),
) -> (Statement, Vec<u8>, pcs::RingSwitchOpen) {
    let statement = Statement::of(&HONEST);
    let mut w = witness(&HONEST, |_| {});
    let honest = w.q.clone();
    let mut ps = statement.transcript();
    announce_public(&mut ps, w.log_mem, w.layout.rows, LOG_INV_RATE);
    let committed = pcs::commit(&mut ps, &honest, w.layout.shape, LOG_INV_RATE);
    reduced(&mut w);
    let (points, mut ring) = prove_claims(&mut ps, &statement.program, &mut w, statement.public_input);
    alter(&mut ring, &w.layout);
    pcs::open(&mut ps, committed, honest, &points, &ring).expect("a nonce is found");
    (statement, ps.into_proof(), ring)
}

/// The premise of the tests below: these proofs are the prover's.
#[test]
fn an_unaltered_opening_is_accepted() {
    let (statement, proof, _) = opening(|_| {}, |_, _| {});
    assert_eq!(statement.verdict(&proof), None);
}

/// Only the reduction's opening reads a slot no column rides.
#[test]
fn slices_off_the_commitment_are_rejected() {
    let forge = |w: &mut Witness| {
        let (start, _) = w.layout.window(shared::Q_SET);
        w.q[start + (EMPTY_SLOT << w.layout.taus[OP_SET])] += F64::ONE;
    };
    let (statement, proof, _) = opening(forge, |_, _| {});
    assert_eq!(statement.verdict(&proof), Some(WhirTerminal));
}

/// The bits past an opening's own point select its carrier.
#[rstest]
#[case::set(0, shared::Q_SET, shared::Q_KECCAK)]
#[case::keccak(1, shared::Q_KECCAK, shared::Q_SET)]
fn an_opening_of_the_other_carrier_is_rejected(#[case] reduction: usize, #[case] own: usize, #[case] other: usize) {
    let retarget = |ring: &mut pcs::RingSwitchOpen, layout: &Layout| {
        let ((_, variables), (offset, _)) = (layout.window(own), layout.window(other));
        let point = &mut ring.claims[reduction].suffix_point;
        for (bit, coordinate) in point.iter_mut().enumerate().skip(variables) {
            *coordinate = F192::new((offset >> bit & 1) as u64, 0, 0);
        }
    };
    let (statement, proof, _) = opening(|_| {}, retarget);
    assert_eq!(statement.verdict(&proof), Some(WhirTerminal));
}

/// The honest proof, and where each reduction's slices start in it.
static PROOF: LazyLock<(Statement, Vec<u8>, [usize; 2])> = LazyLock::new(|| {
    let (statement, proof, ring) = opening(|_| {}, |_, _| {});
    let at = [0, 1].map(|reduction| {
        let slices = ring.claims[reduction]
            .s_hat_v
            .as_ref()
            .expect("the reduction sends them");
        let sent: Vec<u8> = slices.iter().flat_map(|slice| to_scalar(slice).to_bytes()).collect();
        let found = proof.windows(SLICES).position(|bytes| bytes == sent);
        found.expect("the slices are in the proof")
    });
    (statement, proof, at)
});

/// The bytes of a proof's scalar, and of a reduction's slices.
const SCALAR: usize = 24;
const SLICES: usize = 64 * SCALAR;

/// A reduction binds its slices before the ring switch reads them.
#[rstest]
#[case::set(0)]
#[case::keccak(1)]
fn an_altered_slice_is_rejected(#[case] reduction: usize, #[values(0, 63)] slice: usize) {
    let (statement, proof, at) = &*PROOF;
    let mut proof = proof.clone();
    proof[at[reduction] + slice * SCALAR] ^= 1;
    assert_eq!(statement.verdict(&proof), Some(KeccakOpening));
}

#[test]
fn exchanged_slices_are_rejected() {
    let (statement, proof, [first, second]) = &*PROOF;
    let mut proof = proof.clone();
    let (head, tail) = proof.split_at_mut(*second);
    head[*first..][..SLICES].swap_with_slice(&mut tail[..SLICES]);
    assert_eq!(statement.verdict(&proof), Some(KeccakOpening));
}

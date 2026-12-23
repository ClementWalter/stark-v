//! The honest runs break no rule. Every forgery below is one change away from one of them.

use isa::DerefMode::{Cell, Fp, Pc};
use isa::{KeccakFlags, Op};
use rstest::rstest;
use soundness::fixtures::{
    JUMP, MUL, NO_FLAGS, SET, STATE, TWO, XOR, deref, keccak_run, last_jump, lone_jump, placed, run,
};
use soundness::{Machine, exit, g};
use std::collections::BTreeSet;
use verifier::E;

#[rstest]
#[case::xor(XOR)]
#[case::mul(MUL)]
#[case::set(SET)]
#[case::deref_cell(deref(Cell))]
#[case::deref_pc(deref(Pc))]
#[case::deref_fp(deref(Fp))]
#[case::jump_not_taken(JUMP)]
fn a_step_is_accepted(#[case] op: Op) {
    assert_eq!(run(op).violations(), BTreeSet::new());
}

/// A cell a gated-off write does not reach holds an arbitrary word, so these also pin the gates off.
#[rstest]
#[case::state(STATE)]
#[case::state_from_odd(KeccakFlags { in_odd: true, ..STATE })]
#[case::state_to_odd(KeccakFlags { out_odd: true, ..STATE })]
#[case::state_with_values(KeccakFlags { val: true, ..STATE })]
#[case::two(TWO)]
#[case::two_from_odd(KeccakFlags { in_odd: true, ..TWO })]
#[case::two_with_values(KeccakFlags { val: true, ..TWO })]
#[case::place_0(placed(0))]
#[case::place_2(placed(2))]
#[case::place_4(placed(4))]
#[case::place_6(placed(6))]
#[case::place_8(placed(8))]
#[case::place_10(placed(10))]
#[case::place_12(placed(12))]
#[case::place_14(placed(14))]
#[case::place_with_values(KeccakFlags { val: true, ..placed(6) })]
fn a_keccak_is_accepted(#[case] flags: KeccakFlags) {
    assert_eq!(keccak_run(flags).violations(), BTreeSet::new());
}

#[test]
fn a_taken_jump_is_accepted() {
    assert_eq!(last_jump([g(9), g(1), E::ONE]).violations(), BTreeSet::new());
}

#[test]
fn a_lone_jump_is_accepted() {
    assert_eq!(lone_jump().violations(), BTreeSet::new());
}

#[test]
fn a_jump_into_another_frame_is_accepted() {
    let mut machine = Machine::new(&[JUMP, exit(), exit(), exit()]);
    (machine.memory[10], machine.memory[11], machine.memory[12]) = (g(9), g(2), g(5));
    machine.set_exit(5);
    machine.visit(0, 0);
    machine.visit(2, 5);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::new());
}

/// `NO_FLAGS` is a base for the fixtures' flags: a `KECCAK` with no write mode is no instruction.
#[test]
fn no_write_mode_is_no_instruction() {
    assert_eq!(NO_FLAGS.word(), None);
}

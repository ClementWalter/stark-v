//! The walk from the first state to the last: every row pulls its state and pushes the successor its instruction
//! defines.

use isa::DerefMode::Cell;
use isa::Op;
use rstest::rstest;
use soundness::Violation::State;
use soundness::fixtures::{JUMP, MUL, SET, STATE, XOR, deref, last_jump, program};
use soundness::keccak::{self, Step};
use soundness::{Machine, exit, g};
use std::collections::BTreeSet;
use verifier::E;

/// A row whose reads all hold, at a state the walk never reaches.
#[rstest]
#[case::xor(XOR)]
#[case::mul(MUL)]
#[case::set(SET)]
#[case::deref(deref(Cell))]
fn a_step_outside_the_walk_is_rejected(#[case] op: Op) {
    // The walk is the exit at pc 0 alone, and `op` sits at pc 1.
    let mut machine = Machine::new(&[exit(), op, exit(), exit()]);
    machine.memory = program(op).memory;
    machine.visit(0, 0);
    machine.visit(1, 0);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([State]));
}

#[test]
fn a_jump_outside_the_walk_is_rejected() {
    let mut machine = Machine::new(&[SET, exit()]);
    machine.memory[10] = E::new(5, 6, 7);
    machine.set_exit(5);
    machine.visit(0, 0);
    machine.visit(1, 5);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([State]));
}

#[test]
fn a_keccak_outside_the_walk_is_rejected() {
    let mut machine = Machine::new(&[exit(), keccak::op(STATE), exit(), exit()]);
    machine.visit(0, 0);
    machine.visit_keccak(1, &Step::new(STATE));
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([State]));
}

#[rstest]
#[case::xor(XOR)]
#[case::mul(MUL)]
#[case::set(SET)]
#[case::deref(deref(Cell))]
fn a_step_that_skips_an_instruction_is_rejected(#[case] op: Op) {
    let mut machine = program(op);
    machine.visit(0, 0);
    machine.visit(2, 0);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([State]));
}

#[test]
fn a_keccak_that_skips_an_instruction_is_rejected() {
    let mut machine = Machine::new(&[keccak::op(STATE), exit(), exit(), exit()]);
    machine.visit_keccak(0, &Step::new(STATE));
    machine.visit(2, 0);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([State]));
}

#[rstest]
#[case::xor(XOR)]
#[case::mul(MUL)]
#[case::set(SET)]
#[case::deref(deref(Cell))]
fn a_step_that_changes_the_frame_is_rejected(#[case] op: Op) {
    let mut machine = program(op);
    machine.set_exit(1);
    machine.visit(0, 0);
    machine.visit(1, 1);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([State]));
}

#[test]
fn a_keccak_that_changes_the_frame_is_rejected() {
    let mut machine = Machine::new(&[keccak::op(STATE), exit(), exit(), exit()]);
    machine.set_exit(1);
    machine.visit_keccak(0, &Step::new(STATE));
    machine.visit(1, 1);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([State]));
}

/// The run ends at pc 1 in frame 0, where the jump does not lead.
#[rstest]
#[case::to_the_next_pc([g(9), g(0), E::ONE])]
#[case::to_the_same_frame([g(9), g(1), g(5)])]
fn a_taken_jump_that_falls_through_is_rejected(#[case] cells: [E; 3]) {
    assert_eq!(last_jump(cells).violations(), BTreeSet::from([State]));
}

/// A jump on zero names the end as its destination, and the run stops there.
#[test]
fn a_jump_on_zero_that_moves_the_pc_is_rejected() {
    let mut machine = Machine::new(&[JUMP, exit(), exit(), exit()]);
    (machine.memory[10], machine.memory[11], machine.memory[12]) = (E::ZERO, g(3), E::ONE);
    machine.visit(0, 0);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([State]));
}

/// A jump on zero in frame 5 names frame 0, and the run ends there.
#[test]
fn a_jump_on_zero_that_moves_the_frame_is_rejected() {
    let mut machine = Machine::new(&[SET, exit(), JUMP, exit()]);
    machine.memory[10] = E::new(5, 6, 7);
    (machine.memory[101], machine.memory[102]) = (g(2), g(5));
    (machine.memory[15], machine.memory[16], machine.memory[17]) = (E::ZERO, g(0), E::ONE);
    machine.visit(0, 0);
    machine.visit(1, 0);
    machine.visit(2, 5);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([State]));
}

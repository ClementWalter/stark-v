//! `JUMP`'s two equations, which make its indicator `b` tell whether the condition is zero.

use soundness::Violation::Constraint;
use soundness::fixtures::JUMP;
use soundness::{Machine, exit, g};
use std::collections::BTreeSet;
use verifier::E;
use verifier::layout::OP_JUMP;

/// Breaks `b + cond * w = 0` alone: with a zero condition the other equation holds whatever `b` is.
#[test]
fn a_jump_taken_on_zero_is_rejected() {
    let mut machine = Machine::new(&[JUMP, exit(), exit(), exit()]);
    (machine.memory[10], machine.memory[11], machine.memory[12]) = (E::ZERO, g(3), E::ONE);
    machine.visit(0, 0);
    machine.set(OP_JUMP, "b", E::ONE);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([Constraint]));
}

/// Breaks `cond * (b + 1) = 0` alone: `w = 0` satisfies the other equation.
#[test]
fn a_jump_not_taken_on_a_nonzero_condition_is_rejected() {
    let mut machine = Machine::new(&[JUMP, exit()]);
    (machine.memory[10], machine.memory[11], machine.memory[12]) = (g(9), g(0), g(5));
    machine.visit(0, 0);
    machine.set(OP_JUMP, "b", E::ZERO);
    machine.set(OP_JUMP, "w", E::ZERO);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([Constraint]));
}

/// An indicator outside `{0, 1}` mixes both successors. `w = b / cond` satisfies the first equation.
#[test]
fn an_indicator_that_is_no_bit_is_rejected() {
    let mut machine = Machine::new(&[JUMP, exit()]);
    // b * v + (b + 1) * u = u at v = u, for both registers: the successor does not depend on b.
    (machine.memory[10], machine.memory[11], machine.memory[12]) = (g(9), g(1), E::ONE);
    machine.visit(0, 0);
    machine.set(OP_JUMP, "b", g(4));
    machine.set(OP_JUMP, "w", g(4) * g(9).inv());
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([Constraint]));
}

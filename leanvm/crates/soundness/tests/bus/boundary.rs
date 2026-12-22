//! The first and last state, and how many rows a table announces.

use isa::DerefMode::Cell;
use isa::Op;
use rstest::rstest;
use soundness::Violation::{Memory, State, ZeroCount};
use soundness::fixtures::{JUMP, MUL, SET, STATE, XOR, deref, keccak_run, last_jump, program, run};
use soundness::{Machine, exit, g};
use std::collections::BTreeSet;
use verifier::E;
use verifier::layout::{OP_DEREF, OP_JUMP, OP_KECCAK, OP_MUL, OP_SET, OP_XOR};

#[test]
fn a_run_from_the_second_instruction_is_rejected() {
    let mut machine = program(SET);
    machine.visit(1, 0);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([State]));
}

#[test]
fn a_run_from_another_frame_is_rejected() {
    let mut machine = Machine::new(&[exit(), exit()]);
    machine.set_exit(1);
    machine.visit(0, 1);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([State]));
}

#[test]
fn a_run_that_stops_before_the_last_instruction_is_rejected() {
    let mut machine = program(SET);
    machine.visit(0, 0);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([State]));
}

#[test]
fn a_run_that_ends_in_another_frame_is_rejected() {
    assert_eq!(last_jump([g(9), g(1), g(1)]).violations(), BTreeSet::from([State]));
}

/// The memory has 128 cells.
#[test]
fn a_write_past_the_memory_is_rejected() {
    let mut machine = Machine::new(&[
        Op::Set {
            o: 128,
            k: E::new(5, 6, 7),
        },
        exit(),
        exit(),
        exit(),
    ]);
    machine.visit(0, 0);
    machine.visit(1, 0);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([Memory]));
}

/// The last executed row, announced as a padding row, flushes nothing.
#[test]
fn an_executed_row_announced_as_padding_is_rejected() {
    let mut machine = run(XOR);
    machine.announced[OP_XOR] = Some(0);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([State]));
}

/// A padding row announced as executed cancels on the bus, all its counts being zero.
#[rstest]
#[case::xor(run(XOR), OP_XOR)]
#[case::mul(run(MUL), OP_MUL)]
#[case::set(run(SET), OP_SET)]
#[case::deref(run(deref(Cell)), OP_DEREF)]
#[case::jump(run(JUMP), OP_JUMP)]
#[case::keccak(keccak_run(STATE), OP_KECCAK)]
fn a_padding_row_announced_as_executed_is_rejected(#[case] mut machine: Machine, #[case] table: usize) {
    machine.announced[table] = Some(machine.rows[table].len() + 1);
    assert_eq!(machine.violations(), BTreeSet::from([ZeroCount]));
}

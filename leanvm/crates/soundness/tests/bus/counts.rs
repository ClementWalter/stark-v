//! A read at count zero pulls and pushes the same tuple, so it cancels whatever it claims: only the product of the
//! counts rejects it. One case per count column.

use isa::DerefMode::Cell;
use rstest::rstest;
use soundness::Machine;
use soundness::Violation::ZeroCount;
use soundness::fixtures::{JUMP, MUL, SET, STATE, XOR, deref, keccak_run, run};
use soundness::forgeries::false_read;
use soundness::keccak::{read_address, write_address};
use std::collections::BTreeSet;
use verifier::E;
use verifier::layout::{OP_DEREF, OP_JUMP, OP_KECCAK, OP_MUL, OP_SET, OP_XOR};

#[rstest]
#[case::xor_cnt_a(run(XOR), OP_XOR, "cnt_a", 10)]
#[case::xor_cnt_b(run(XOR), OP_XOR, "cnt_b", 11)]
#[case::xor_cnt_c(run(XOR), OP_XOR, "cnt_c", 12)]
#[case::mul_cnt_a(run(MUL), OP_MUL, "cnt_a", 10)]
#[case::mul_cnt_b(run(MUL), OP_MUL, "cnt_b", 11)]
#[case::mul_cnt_c(run(MUL), OP_MUL, "cnt_c", 12)]
#[case::set_cnt(run(SET), OP_SET, "cnt", 10)]
#[case::deref_cnt_ptr(run(deref(Cell)), OP_DEREF, "cnt_ptr", 10)]
#[case::deref_cnt_target(run(deref(Cell)), OP_DEREF, "cnt_target", 22)]
#[case::deref_cnt_local(run(deref(Cell)), OP_DEREF, "cnt_local", 11)]
#[case::jump_cnt_c(run(JUMP), OP_JUMP, "cnt_c", 10)]
#[case::jump_cnt_d(run(JUMP), OP_JUMP, "cnt_d", 11)]
#[case::jump_cnt_f(run(JUMP), OP_JUMP, "cnt_f", 12)]
fn a_false_read_at_count_zero_is_rejected(
    #[case] machine: Machine,
    #[case] table: usize,
    #[case] count: &str,
    #[case] cell: usize,
) {
    assert_eq!(
        false_read(machine, table, count, cell).violations(),
        BTreeSet::from([ZeroCount])
    );
}

#[rstest]
fn a_false_keccak_read_at_count_zero_is_rejected(
    #[values(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16)] cell: usize,
) {
    let violations = false_read(keccak_run(STATE), OP_KECCAK, &format!("cnt_{cell}"), read_address(cell)).violations();
    assert_eq!(violations, BTreeSet::from([ZeroCount]));
}

/// The writes' counts follow the seventeen reads'.
#[rstest]
fn a_false_keccak_write_at_count_zero_is_rejected(#[values(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12)] cell: usize) {
    let count = format!("cnt_{}", 17 + cell);
    let violations = false_read(keccak_run(STATE), OP_KECCAK, &count, write_address(cell)).violations();
    assert_eq!(violations, BTreeSet::from([ZeroCount]));
}

/// The row executes an instruction the program does not hold at its pc.
#[rstest]
#[case::xor(run(XOR), OP_XOR)]
#[case::mul(run(MUL), OP_MUL)]
#[case::set(run(SET), OP_SET)]
#[case::deref(run(deref(Cell)), OP_DEREF)]
#[case::jump(run(JUMP), OP_JUMP)]
#[case::keccak(keccak_run(STATE), OP_KECCAK)]
fn a_false_fetch_at_count_zero_is_rejected(#[case] mut machine: Machine, #[case] table: usize) {
    let stated = if table == OP_SET { XOR } else { SET };
    machine.state_instruction(0, stated);
    machine.count_reads();
    machine.set(table, "cnt_bc", E::ZERO);
    assert_eq!(machine.violations(), BTreeSet::from([ZeroCount]));
}

//! The rows execute the stated program: at each pc its instruction, operand by operand.

use isa::DerefMode::{Cell, Fp, Pc};
use isa::Op;
use rstest::rstest;
use soundness::Violation::Bytecode;
use soundness::fixtures::{JUMP, MUL, SET, STATE, TWO, XOR, deref, keccak_run, lone_jump, run, run_as};
use soundness::{Machine, g};
use std::collections::BTreeSet;
use verifier::E;

/// The rows execute one instruction where the program states another.
#[rstest]
#[case::xor(XOR, SET)]
#[case::mul(MUL, SET)]
#[case::set(SET, JUMP)]
#[case::deref(deref(Cell), JUMP)]
#[case::jump(JUMP, SET)]
fn a_row_of_another_instruction_is_rejected(#[case] executed: Op, #[case] stated: Op) {
    let mut machine = run(executed);
    machine.state_instruction(0, stated);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([Bytecode]));
}

#[test]
fn a_keccak_where_the_program_has_none_is_rejected() {
    let mut machine = keccak_run(STATE);
    machine.state_instruction(0, SET);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([Bytecode]));
}

/// The two instructions have the same operand slots, so only the opcode tells them apart.
#[rstest]
#[case::xor_for_mul(XOR, MUL)]
#[case::mul_for_xor(MUL, XOR)]
#[case::jump_for_xor(JUMP, XOR)]
#[case::set_for_deref(Op::Set { o: 10, k: E::new(1 << 2, 1 << 11, 0) }, deref(Cell))]
#[case::deref_for_set(deref(Cell), Op::Set { o: 10, k: E::new(1 << 2, 1 << 11, 0) })]
fn a_row_of_another_opcode_is_rejected(#[case] executed: Op, #[case] stated: Op) {
    assert_eq!(run_as(executed, stated).violations(), BTreeSet::from([Bytecode]));
}

/// The program's slot repeats another of its slots, where the row's operand differs from it.
#[rstest]
#[case::xor_a(run(XOR), 4, 5)]
#[case::xor_b(run(XOR), 5, 6)]
#[case::xor_c(run(XOR), 6, 5)]
#[case::mul_a(run(MUL), 4, 5)]
#[case::mul_b(run(MUL), 5, 6)]
#[case::mul_c(run(MUL), 6, 5)]
#[case::set_o(run(SET), 4, 5)]
#[case::set_k0(run(SET), 5, 6)]
#[case::set_k1(run(SET), 6, 7)]
#[case::set_k2(run(SET), 7, 6)]
#[case::deref_o1(run(deref(Cell)), 4, 5)]
#[case::deref_o2(run(deref(Cell)), 5, 6)]
#[case::deref_o3(run(deref(Cell)), 6, 5)]
#[case::deref_f_pc(run(deref(Pc)), 7, 8)]
#[case::deref_f_fp(run(deref(Fp)), 8, 7)]
#[case::jump_oc(lone_jump(), 4, 5)]
#[case::jump_od(lone_jump(), 5, 6)]
#[case::jump_of(lone_jump(), 6, 5)]
fn a_row_with_another_operand_is_rejected(#[case] mut machine: Machine, #[case] slot: usize, #[case] source: usize) {
    machine.state_slot(0, slot, source);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([Bytecode]));
}

/// As above for `KECCAK`'s ten offsets, then its flags: `g^3`, the last offset, is the flag word `state`, and the row
/// executes `two`.
#[rstest]
#[case::m0(4, 5)]
#[case::m1(5, 6)]
#[case::m2(6, 7)]
#[case::m3(7, 8)]
#[case::tail(8, 9)]
#[case::b8(9, 10)]
#[case::cap(10, 11)]
#[case::out(11, 12)]
#[case::x0(12, 13)]
#[case::x1(13, 12)]
#[case::flags(14, 13)]
fn a_keccak_with_another_operand_is_rejected(#[case] slot: usize, #[case] source: usize) {
    let mut machine = keccak_run(TWO);
    machine.state_slot(0, slot, source);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([Bytecode]));
}

/// The premise of the `flags` case above.
#[test]
fn the_last_keccak_offset_is_the_state_flag_word() {
    assert_eq!(Some(g(3).c0), STATE.word());
}

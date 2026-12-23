//! The verifier takes no bytecode that is not a program. The tables rely on it: a `KECCAK` write gated by two flags at
//! once would be a read whose count does not advance by `g`.

use rstest::rstest;
use verifier::layout::{BUS_BITS, OP_DEREF, OP_JUMP, OP_KECCAK, OP_MUL, OP_SET, OP_XOR};
use verifier::{Bytecode, VerifierError};

const SLOTS: usize = 1 << BUS_BITS;
const OPCODE: usize = 3;
const FLAGS: usize = 14;

/// The one-instruction bytecode of `opcode` whose slot `slot` holds `word`, its other operands zero.
fn instruction(opcode: usize, slot: usize, word: u64) -> [u64; SLOTS] {
    let mut slots = [0; SLOTS];
    slots[OPCODE] = 1 << opcode;
    if opcode == OP_KECCAK {
        slots[FLAGS] = 1 << 3;
    }
    slots[slot] = word;
    slots
}

fn refusal(stacked: &[u64]) -> Option<VerifierError> {
    Bytecode::new(stacked).err()
}

#[rstest]
#[case::xor(instruction(OP_XOR, 6, 5))]
#[case::mul(instruction(OP_MUL, 6, 5))]
#[case::set(instruction(OP_SET, 7, 5))]
#[case::deref_pc(instruction(OP_DEREF, 7, 1))]
#[case::deref_fp(instruction(OP_DEREF, 8, 1))]
#[case::jump(instruction(OP_JUMP, 6, 5))]
#[case::keccak(instruction(OP_KECCAK, 13, 5))]
fn a_program_is_accepted(#[case] stacked: [u64; SLOTS]) {
    assert_eq!(refusal(&stacked), None);
}

#[rstest]
#[case::no_write_mode(0)]
#[case::state_and_two(0b11 << 3)]
#[case::state_and_a_placed_write(1 << 3 | 1 << 5)]
#[case::two_and_a_placed_write(1 << 4 | 1 << 12)]
#[case::two_placed_writes(1 << 5 | 1 << 12)]
#[case::odd_output_of_two(1 << 1 | 1 << 4)]
#[case::odd_output_of_a_placed_write(1 << 1 | 1 << 5)]
#[case::values_in_the_odd_layout(1 | 1 << 2 | 1 << 3)]
#[case::first_bit_past_the_flags(1 << 13)]
#[case::last_bit(1 << 63)]
#[case::state_and_a_bit_past_the_flags(1 << 3 | 1 << 13)]
fn keccak_flags_no_mode_has_are_refused(#[case] word: u64) {
    assert_eq!(
        refusal(&instruction(OP_KECCAK, FLAGS, word)),
        Some(VerifierError::BytecodeShape)
    );
}

#[test]
fn a_deref_of_two_modes_is_refused() {
    let mut stacked = instruction(OP_DEREF, 7, 1);
    stacked[8] = 1;
    assert_eq!(refusal(&stacked), Some(VerifierError::BytecodeShape));
}

#[rstest]
#[case::deref_flag_that_is_no_bit(instruction(OP_DEREF, 7, 2))]
#[case::deref_fp_flag_that_is_no_bit(instruction(OP_DEREF, 8, 1 << 63))]
#[case::separator(instruction(OP_XOR, 0, 1))]
#[case::address(instruction(OP_XOR, 1, 1))]
#[case::count(instruction(OP_XOR, 2, 1))]
#[case::no_opcode(instruction(OP_XOR, OPCODE, 0))]
#[case::two_opcodes(instruction(OP_XOR, OPCODE, 0b11))]
#[case::opcode_past_the_tables(instruction(OP_XOR, OPCODE, 1 << 6))]
#[case::xor_unused_slot(instruction(OP_XOR, 7, 1))]
#[case::mul_unused_slot(instruction(OP_MUL, 7, 1))]
#[case::set_unused_slot(instruction(OP_SET, 8, 1))]
#[case::deref_unused_slot(instruction(OP_DEREF, 9, 1))]
#[case::jump_unused_slot(instruction(OP_JUMP, 7, 1))]
#[case::keccak_unused_slot(instruction(OP_KECCAK, 15, 1))]
fn a_slot_no_instruction_fills_so_is_refused(#[case] stacked: [u64; SLOTS]) {
    assert_eq!(refusal(&stacked), Some(VerifierError::BytecodeShape));
}

/// Three instructions: the length is no power of two.
#[test]
fn a_length_that_is_no_power_of_two_is_refused() {
    let mut stacked = [0; 3 * SLOTS];
    stacked[3 * OPCODE..3 * OPCODE + 3].fill(1);
    assert_eq!(refusal(&stacked), Some(VerifierError::BytecodeShape));
}

//! Forgeries whose bus balances, so a proof of them can be made: false reads at count zero, and `KECCAK` words that
//! are not the permutation's.

use crate::Machine;
use crate::fixtures::{STATE, TWO, keccak_run, placed};
use crate::keccak::op;
use isa::KeccakFlags;
use verifier::E;
use verifier::layout::OP_KECCAK;

/// Cell `cell` holds another word than the first row of `table` read, and that read's count `count` is zero.
pub fn false_read(mut machine: Machine, table: usize, count: &str, cell: usize) -> Machine {
    machine.memory[cell] += E::ONE;
    machine.count_reads();
    machine.set(table, count, E::ZERO);
    machine
}

/// Output word `word` with the bits of `mask` flipped, in a write mode that sends it to no cell: a write at byte 14
/// leaves out lanes 0 to 5, `two` every lane from 4 on, and only placed writes use the value's windows.
pub fn false_output_word(word: usize, mask: u64) -> Machine {
    let flags = match word {
        0..4 => placed(14),
        4..25 => TWO,
        _ => STATE,
    };
    let mut machine = keccak_run(flags);
    let held = machine.columns()[output_column(word)][0];
    machine.set_output_word(word, held ^ mask);
    machine
}

/// Input word `word` with the bits of `mask` flipped, for the flag `two` or a word past the flags: under `state` no cell
/// depends on any of them.
pub fn false_input_word(word: usize, mask: u64) -> Machine {
    let mut machine = keccak_run(STATE);
    let held = machine.columns()[input_column(word)][0];
    machine.set_input_word(word, held ^ mask);
    machine
}

/// Flag `flag` set in the row and in the cells it reads and writes, where the program's flag word has it clear. The
/// flag `two`, which gates nothing, is set over a run of `state`.
pub fn false_flag(flag: usize) -> Machine {
    let (executed, stated) = match flag {
        0 => (KeccakFlags { in_odd: true, ..STATE }, STATE),
        1 => (KeccakFlags { out_odd: true, ..STATE }, STATE),
        2 => (KeccakFlags { val: true, ..STATE }, STATE),
        3 => (STATE, TWO),
        4 => (STATE, STATE),
        _ => (placed(2 * (flag as u8 - 5)), TWO),
    };
    let word = stated.word().expect("the flags of a program");
    let mut machine = keccak_run(executed);
    machine.state_instruction(0, op(stated));
    machine.set(OP_KECCAK, "F", E::new(word, 0, 0));
    for bit in 0..13 {
        machine.set_input_word(bit, if bit == flag { 1 } else { word >> bit & 1 });
    }
    machine.count_reads();
    machine
}

fn output_column(word: usize) -> usize {
    verifier::layout::GLOBAL_COLUMN_BASES[OP_KECCAK] + verifier::layout::KECCAK_OUT + word
}

fn input_column(word: usize) -> usize {
    verifier::layout::GLOBAL_COLUMN_BASES[OP_KECCAK] + verifier::layout::KECCAK_INW + word
}

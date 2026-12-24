//! A zero word is no instruction, so no proof steps over one.

use prover::PublicData;
use prover::e2e::{patchable_guest_elf, with_instruction};
use prover::program_binding::{ProgramBindingError, check_execution};
use runner::{ProgramCommitment, RunError, load_elf, run};

/// `add x0, x0, x0`: opcode zero with every operand zero in the program table
/// would be the row of an absent word.
const ADD_X0: u32 = 0x0000_0033;
const MAX_CYCLES: u64 = 1_000_000;

/// The guest with `word` as its second instruction, and the address of `word`.
fn guest_with(word: u32) -> (Vec<u8>, u32) {
    let elf = patchable_guest_elf();
    let pc = load_elf(&elf).expect("guest ELF loads").entry + 4;
    (with_instruction(&elf, pc, word), pc)
}

#[test]
fn the_machine_stops_at_a_zero_word() {
    let (elf, zero_pc) = guest_with(0);
    let result = run(&elf, MAX_CYCLES);
    assert!(matches!(result, Err(RunError::InvalidInstruction { pc }) if pc == zero_pc));
}

/// Both programs have the same words except for the zero one.
#[test]
fn an_execution_of_an_addition_does_not_pass_for_one_of_a_zero_word() {
    let run = run(&guest_with(ADD_X0).0, MAX_CYCLES).expect("guest halts");
    let data = PublicData::new(&run).expect("run has public data");
    let program = ProgramCommitment::from_elf(&guest_with(0).0).expect("guest ELF is a program");
    assert_eq!(
        check_execution(&program, &[data], run.halt_flag.as_ref()),
        Err(ProgramBindingError::ProgramRoot)
    );
}

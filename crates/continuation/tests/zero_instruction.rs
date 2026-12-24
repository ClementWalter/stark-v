//! A proven run of one program is refused for a program that differs only by
//! a zero word, which is no instruction.

use continuation::{ContinuationError, prove_segments, verify_execution};
use prover::e2e::{patchable_guest_elf, with_instruction};
use prover::program_binding::{ProgramBindingError, VerifiedExecution};
use prover::{PcsConfig, preprocess};
use runner::{ProgramCommitment, load_elf, run};

/// `add x0, x0, x0`
const ADD_X0: u32 = 0x0000_0033;

/// The guest with `word` as its second instruction.
fn guest_with(word: u32) -> Vec<u8> {
    let elf = patchable_guest_elf();
    let pc = load_elf(&elf).expect("guest ELF loads").entry + 4;
    with_instruction(&elf, pc, word)
}

/// Proves the guest that adds, and verifies the proof for the guest that has
/// `word` in place of the addition.
fn verify_the_addition_for(word: u32) -> Result<VerifiedExecution, ContinuationError> {
    let config = PcsConfig::default();
    let preprocessing = preprocess(config);
    let run = run(&guest_with(ADD_X0), 1_000_000).expect("guest halts");
    let halt_flag = run.halt_flag.clone();
    let proofs = prove_segments(vec![run], config, &preprocessing).expect("segment proves");
    let program = ProgramCommitment::from_elf(&guest_with(word)).expect("guest ELF is a program");
    verify_execution(proofs, halt_flag.as_ref(), &program, config, &preprocessing)
}

#[test]
fn a_proof_of_an_addition_is_refused_for_a_zero_word() {
    let result = verify_the_addition_for(0);
    assert!(
        matches!(
            result,
            Err(ContinuationError::Program(ProgramBindingError::ProgramRoot))
        ),
        "{result:?}"
    );
}

#[test]
fn a_proof_of_an_addition_is_accepted_for_its_program() {
    let result = verify_the_addition_for(ADD_X0);
    assert!(result.is_ok(), "{result:?}");
}

//! The verifier applies the public data checks to the claim of a proof.

use air::JUMP_ADDRESS_LIMIT;
use air::trace::MAX_SEGMENT_CLOCK;
use prover::e2e::{ensure_guest_built, guest_bin_dir};
use prover::errors::VerificationError;
use prover::public_checks::PublicDataError;
use prover::public_data::PublicData;
use prover::{PcsConfig, ProvingError, RunClaimError, preprocess, prove_rv32im, verify_rv32im};
use rstest::rstest;
use stwo::core::fields::m31::P as M31_MODULUS;

/// Verdict on an honest proof whose public data changes after proving.
fn verdict_after(change: fn(&mut PublicData)) -> Result<(), VerificationError> {
    ensure_guest_built();
    let elf = std::fs::read(guest_bin_dir().join("input_len_echo")).expect("guest ELF is built");
    let run = runner::run_with_input(&elf, &[7, 1], 1_000_000).expect("guest halts");
    let config = PcsConfig::default();
    let preprocessing = preprocess(config);
    let mut proof = prove_rv32im(run, config, &preprocessing).expect("segment proves");
    change(&mut proof.vm.public_data);
    verify_rv32im(proof, config, &preprocessing)
}

#[rstest]
#[case::non_canonical_pc(|data: &mut PublicData| data.initial_pc += M31_MODULUS)]
#[case::final_pc(|data: &mut PublicData| data.final_pc = JUMP_ADDRESS_LIMIT)]
#[case::x0(|data: &mut PublicData| data.final_regs[0] = 1)]
#[case::missing_root(|data: &mut PublicData| data.program_root = None)]
#[case::late_access(|data: &mut PublicData| data.reg_last_clock[1] = M31_MODULUS - 1)]
#[case::io_layout(|data: &mut PublicData| data.io_entries.output_data_addr += 4)]
#[case::input_length(|data: &mut PublicData| data.io_entries.input_len = 1)]
#[case::output_length(|data: &mut PublicData| data.io_entries.output_len += 4)]
fn the_verifier_checks_public_data(#[case] change: fn(&mut PublicData)) {
    assert!(matches!(
        verdict_after(change),
        Err(VerificationError::PublicData(_))
    ));
}

#[test]
fn the_verifier_bounds_the_segment_clock() {
    let verdict = verdict_after(|data| data.clock = MAX_SEGMENT_CLOCK + 1);
    assert!(matches!(
        verdict,
        Err(VerificationError::SegmentTooLong { .. })
    ));
}

/// Every word of the run is honest. Only the claimed length differs.
#[test]
fn a_proof_for_a_shorter_input_than_its_length_word_is_rejected() {
    ensure_guest_built();
    let elf = std::fs::read(guest_bin_dir().join("input_len_echo")).expect("guest ELF is built");
    let mut run = runner::run_with_input(&elf, &[7, 1], 1_000_000).expect("guest halts");
    run.input.pop();
    let config = PcsConfig::default();
    let preprocessing = preprocess(config);
    let proof = prove_rv32im(run, config, &preprocessing).expect("segment proves");
    assert!(matches!(
        verify_rv32im(proof, config, &preprocessing),
        Err(VerificationError::PublicData(
            PublicDataError::MalformedInput
        ))
    ));
}

/// Run of a guest that claims one more output word than it wrote.
fn unwritten_output() -> (runner::RunResult, u32) {
    ensure_guest_built();
    let elf = std::fs::read(guest_bin_dir().join("input_len_echo")).expect("guest ELF is built");
    let mut run = runner::run_with_input(&elf, &[7, 1], 1_000_000).expect("guest halts");
    let addr = run.output_data_addr + run.output_len.next_multiple_of(4);
    run.output_len += 4;
    run.output_words.push(runner::IoWord { addr, value: 0 });
    (run, addr)
}

#[test]
fn a_run_with_an_unwritten_output_word_is_refused() {
    let (run, addr) = unwritten_output();
    let config = PcsConfig::default();
    let error = prove_rv32im(run, config, &preprocess(config)).err();
    assert!(matches!(
        error,
        Some(ProvingError::PublicData(RunClaimError::UntouchedOutput { addr: refused })) if refused == addr
    ));
}

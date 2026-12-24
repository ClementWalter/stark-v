//! Binding of a recursive root to one program, its public I/O and its ending.
//!
//! A root proves its own statement. An application that knows the ELF and the
//! exchanged input and output learns the rest here: that the statement starts
//! at the program's initial state and ends in one of its halt states.

use air::digest::{Digest8, IoDigest, M31Word, MemoryDigest, ProgramDigest};
use prover::program_binding::{
    ProgramBindingError, VerifiedExecution, check_final_state, check_input, check_output,
};
use prover::public_data::IoEntries;
use runner::poseidon2::Poseidon2Digest;
use runner::{ProgramCommitment, WordOpening};
use thiserror::Error;

use crate::profile::FrozenProtocolProfile;
use crate::recursive_proof::{RecursionPreprocessing, RecursionProof};
use crate::root::{CompleteExecutionField, RootVerificationError, verify_recursive_root};
use crate::statement::{CompleteExecutionStatement, MachineState, RootStatement, StatementError};
use crate::vm_public_claim::{VmPublicClaimError, public_input_digest, public_output_digest};

/// A root that is not one whole execution of the expected program.
#[derive(Debug, Error)]
pub enum RootExecutionError {
    #[error(transparent)]
    Root(#[from] RootVerificationError),
    #[error(transparent)]
    Program(#[from] ProgramBindingError),
    #[error(transparent)]
    PublicIo(#[from] VmPublicClaimError),
    #[error(transparent)]
    Statement(#[from] StatementError),
    #[error("the program commitment holds a non-canonical digest")]
    NonCanonicalDigest,
}

/// Verifies that a root proves one whole execution of `program` with `io`.
///
/// `io` may come from the prover: the root binds it by its digests. The caller
/// compares the input in it with the input it expects, and refuses a panic
/// from the returned halt state.
///
/// The statement's `total_cycles` is reported by the proof, not bound here.
pub fn verify_recursive_execution(
    profile: &FrozenProtocolProfile,
    preprocessing: &RecursionPreprocessing,
    program: &ProgramCommitment,
    io: &IoEntries,
    halt_flag: Option<&WordOpening>,
    proof: RecursionProof,
) -> Result<VerifiedExecution, RootExecutionError> {
    let root = RootStatement::new(proof.statement).map_err(RootVerificationError::InvalidRoot)?;
    let execution = *root.complete_execution();
    // Checks the proof against the profile; the statement is bound below.
    verify_recursive_root(profile, preprocessing, &execution, proof)?;
    check_root_execution(profile, program, io, halt_flag, &execution)
}

/// Checks the statement of an accepted root against the expected program.
fn check_root_execution(
    profile: &FrozenProtocolProfile,
    program: &ProgramCommitment,
    io: &IoEntries,
    halt_flag: Option<&WordOpening>,
    execution: &CompleteExecutionStatement,
) -> Result<VerifiedExecution, RootExecutionError> {
    check_input(program, io)?;
    check_output(program, io)?;
    let initial_state = MachineState::new(
        program.initial_pc,
        program.initial_regs,
        MemoryDigest::from(digest(program.initial_rw_root)?),
        IoDigest::from(digest(program.initial_public_io_state)?),
    )?;
    let shape = profile.public_claim_shape();
    let bound_fields = [
        (
            execution.protocol() == profile.manifest().protocol_id(),
            CompleteExecutionField::Protocol,
        ),
        (
            execution.program() == ProgramDigest::from(digest(program.program_root)?),
            CompleteExecutionField::Program,
        ),
        (
            execution.initial_state() == initial_state,
            CompleteExecutionField::InitialState,
        ),
        (
            execution.public_input() == public_input_digest(io, shape)?,
            CompleteExecutionField::PublicInput,
        ),
        (
            execution.public_output() == public_output_digest(io, shape)?,
            CompleteExecutionField::PublicOutput,
        ),
    ];
    if let Some((_, field)) = bound_fields.into_iter().find(|(holds, _)| !holds) {
        return Err(RootVerificationError::ExpectedExecutionMismatch(field).into());
    }
    let final_state = execution.final_state();
    let final_rw_root = final_state
        .rw_memory()
        .digest()
        .words()
        .map(M31Word::as_u32);
    let halt = check_final_state(
        program,
        final_state.pc(),
        final_state.registers(),
        Some(&final_rw_root),
        halt_flag,
    )?;
    Ok(VerifiedExecution {
        halt,
        final_public_io_state: final_state
            .public_io_state()
            .digest()
            .words()
            .map(M31Word::as_u32),
    })
}

fn digest(words: Poseidon2Digest) -> Result<Digest8, RootExecutionError> {
    Digest8::try_from(words).map_err(|_| RootExecutionError::NonCanonicalDigest)
}

#[cfg(test)]
mod tests {
    use air::digest::{ProtocolId, RecursionPreprocessedRoot};
    use prover::PublicData;
    use prover::e2e::{ensure_guest_built, guest_bin_dir, patchable_guest_elf, with_instruction};
    use prover::program_binding::HaltState;
    use rstest::{fixture, rstest};
    use runner::{RunResult, run_with_input};

    use super::*;
    use crate::profile::frozen_protocol_profile;
    use crate::tree::execution_job;

    /// What an application holds when it receives a root.
    struct Received {
        profile: FrozenProtocolProfile,
        program: ProgramCommitment,
        io: IoEntries,
        halt_flag: Option<WordOpening>,
        execution: CompleteExecutionStatement,
    }

    impl Received {
        fn check(&self) -> Result<VerifiedExecution, String> {
            check_root_execution(
                &self.profile,
                &self.program,
                &self.io,
                self.halt_flag.as_ref(),
                &self.execution,
            )
            .map_err(|error| error.to_string())
        }
    }

    fn guest_elf(name: &str) -> Vec<u8> {
        ensure_guest_built();
        std::fs::read(guest_bin_dir().join(name)).expect("guest ELF is built")
    }

    fn fib(input: u8) -> RunResult {
        run_with_input(&guest_elf("fib_input"), &[input, 0, 0, 0], 10_000_000).expect("guest halts")
    }

    /// The statement the tree prover would claim for an honest run.
    #[fixture]
    fn honest() -> Received {
        let run = fib(5);
        let data = PublicData::new(&run).expect("run has public data");
        let profile = frozen_protocol_profile().expect("frozen profile is valid");
        let job = execution_job(
            &profile,
            std::slice::from_ref(&data),
            run.cycles,
            1,
            RecursionPreprocessedRoot::default(),
        )
        .expect("an honest run has a statement");
        Received {
            execution: *job.complete(),
            program: ProgramCommitment::from_elf(&guest_elf("fib_input"))
                .expect("guest ELF is a program"),
            io: data.io_entries,
            halt_flag: run.halt_flag,
            profile,
        }
    }

    #[rstest]
    fn an_honest_root_statement_is_accepted(honest: Received) {
        assert_eq!(
            honest.check(),
            Ok(VerifiedExecution {
                halt: HaltState {
                    flag_raised: true,
                    self_loop: true
                },
                final_public_io_state: fib(5).final_public_io_state,
            })
        );
    }

    #[rstest]
    #[case::program(
        |received: &mut Received| received.program.program_root[0] ^= 1,
        "root program does not match the expected execution"
    )]
    #[case::initial_memory(
        |received: &mut Received| received.program.initial_rw_root[0] ^= 1,
        "root initial machine state does not match the expected execution"
    )]
    #[case::initial_pc(
        |received: &mut Received| received.program.initial_pc += 4,
        "root initial machine state does not match the expected execution"
    )]
    #[case::input(
        |received: &mut Received| received.io.input_words[1] = 6,
        "root public input does not match the expected execution"
    )]
    #[case::no_input_length_word(
        |received: &mut Received| {
            received.io.input_len = 0;
            received.io.input_words.clear();
        },
        "public input words do not encode the claimed input length"
    )]
    #[case::input_padding(
        |received: &mut Received| {
            received.io.input_len = 3;
            received.io.input_words = vec![3, 1 << 24];
        },
        "public input words do not encode the claimed input length"
    )]
    #[case::output(
        |received: &mut Received| received.io.output_words[1].value ^= 1,
        "root public output does not match the expected execution"
    )]
    #[case::output_shape(
        |received: &mut Received| received.io.output_words.clear(),
        "public output words do not encode the claimed output length"
    )]
    #[case::non_canonical_root(
        |received: &mut Received| received.program.program_root[0] = u32::MAX,
        "the program commitment holds a non-canonical digest"
    )]
    fn a_root_of_another_execution_is_rejected(
        mut honest: Received,
        #[case] change: fn(&mut Received),
        #[case] expected: &str,
    ) {
        change(&mut honest);
        assert_eq!(honest.check(), Err(expected.to_owned()));
    }

    #[rstest]
    fn a_root_of_another_protocol_is_rejected(mut honest: Received) {
        let actual = honest.execution;
        honest.execution = CompleteExecutionStatement::new(
            ProtocolId::from(crate::test_fixtures::digest(50)),
            actual.program(),
            actual.initial_state(),
            actual.final_state(),
            actual.public_input(),
            actual.public_output(),
            actual.total_cycles(),
        )
        .expect("the protocol does not change the run");
        assert_eq!(
            honest.check(),
            Err("root protocol does not match the expected execution".to_owned())
        );
    }

    /// A root whose statement commits to the received public words themselves.
    fn root_over_public_words(change: fn(&mut IoEntries)) -> Received {
        let elf = guest_elf("input_len_echo");
        let run = run_with_input(&elf, &[7; 5], 10_000_000).expect("guest halts");
        let mut data = PublicData::new(&run).expect("run has public data");
        change(&mut data.io_entries);
        let profile = frozen_protocol_profile().expect("frozen profile is valid");
        let job = execution_job(
            &profile,
            std::slice::from_ref(&data),
            run.cycles,
            1,
            RecursionPreprocessedRoot::default(),
        )
        .expect("the claim has a statement");
        Received {
            execution: *job.complete(),
            program: ProgramCommitment::from_elf(&elf).expect("guest ELF is a program"),
            io: data.io_entries,
            halt_flag: run.halt_flag,
            profile,
        }
    }

    #[test]
    fn a_root_over_honest_public_words_is_accepted() {
        assert!(root_over_public_words(|_| ()).check().is_ok());
    }

    #[rstest]
    #[case::nonzero_padding(|io: &mut IoEntries| io.input_words[2] |= 1 << 8)]
    #[case::another_length_word(|io: &mut IoEntries| io.input_words[0] = 6)]
    #[case::no_length_word(|io: &mut IoEntries| {
        io.input_len = 0;
        io.input_words.clear();
    })]
    fn a_root_over_malformed_input_words_is_rejected(#[case] change: fn(&mut IoEntries)) {
        assert_eq!(
            root_over_public_words(change)
                .check()
                .map(|execution| execution.halt),
            Err("public input words do not encode the claimed input length".to_owned())
        );
    }

    #[rstest]
    #[case::another_length_word(|io: &mut IoEntries| io.output_words[0].value += 4)]
    #[case::no_data_word(|io: &mut IoEntries| io.output_words.truncate(1))]
    #[case::moved_data_word(|io: &mut IoEntries| io.output_words[1].addr += 4)]
    fn a_root_over_malformed_output_words_is_rejected(#[case] change: fn(&mut IoEntries)) {
        assert_eq!(
            root_over_public_words(change)
                .check()
                .map(|execution| execution.halt),
            Err("public output words do not encode the claimed output length".to_owned())
        );
    }

    /// Checks the root of one guest against another, which differ in their
    /// second instruction. It writes no register that a later one reads.
    fn check_across([proven, expected]: [u32; 2]) -> Result<HaltState, String> {
        let elf = patchable_guest_elf();
        let pc = runner::load_elf(&elf).expect("guest ELF loads").entry + 4;
        let elf_with = |word| with_instruction(&elf, pc, word);
        let run = run_with_input(&elf_with(proven), &[], 10_000_000).expect("guest halts");
        let data = PublicData::new(&run).expect("run has public data");
        let profile = frozen_protocol_profile().expect("frozen profile is valid");
        let job = execution_job(
            &profile,
            std::slice::from_ref(&data),
            run.cycles,
            1,
            RecursionPreprocessedRoot::default(),
        )
        .expect("an honest run has a statement");
        let received = Received {
            execution: *job.complete(),
            program: ProgramCommitment::from_elf(&elf_with(expected))
                .expect("guest ELF is a program"),
            io: data.io_entries,
            halt_flag: run.halt_flag,
            profile,
        };
        received.check().map(|execution| execution.halt)
    }

    /// `add x0, x0, x0`
    const ADD_X0: u32 = 0x0000_0033;
    /// `slli x0, x0, 0` and a word that differs in a bit the decoder ignores.
    const SHIFTS: [u32; 2] = [0x0000_1013, 0x0200_1013];

    #[rstest]
    #[case::zero_word(
        [ADD_X0, 0],
        "root program does not match the expected execution"
    )]
    #[case::code_bytes(
        SHIFTS,
        "root initial machine state does not match the expected execution"
    )]
    fn a_root_binds_the_code_of_its_elf(#[case] words: [u32; 2], #[case] expected: &str) {
        assert_eq!(check_across(words), Err(expected.to_owned()));
    }

    #[rstest]
    #[case::addition(ADD_X0)]
    #[case::shift(SHIFTS[1])]
    fn a_root_is_accepted_for_its_own_elf(#[case] word: u32) {
        assert!(check_across([word; 2]).is_ok());
    }

    #[rstest]
    fn an_opening_of_another_memory_does_not_raise_the_flag(mut honest: Received) {
        honest.halt_flag = fib(6).halt_flag;
        assert_eq!(
            honest.check().map(|execution| execution.halt),
            Ok(HaltState {
                flag_raised: false,
                self_loop: true
            })
        );
    }
}

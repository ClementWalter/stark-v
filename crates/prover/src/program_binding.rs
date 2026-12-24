//! Binding of a segment's public data to the program the verifier expects.
//!
//! A segment proof shows that *some* program ran between two public states.
//! These checks tie the first state, the last state, and the host-visible
//! words to one ELF.

use runner::poseidon2::Poseidon2Digest;
use runner::{ProgramCommitment, WordOpening};
use thiserror::Error;

use crate::public_data::{IoEntries, PublicData};

/// A public field that disagrees with the expected program.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum ProgramBindingError {
    #[error("program root differs from the expected program")]
    ProgramRoot,
    #[error("initial read-write memory differs from the expected program")]
    InitialMemory,
    #[error("initial program counter differs from the expected entry point")]
    InitialPc,
    #[error("initial registers differ from the expected program")]
    InitialRegisters,
    #[error("initial journal state is not empty")]
    InitialPublicIoState,
    #[error("public input is not at the program's input buffer")]
    InputAddress,
    #[error("public input words do not encode the claimed input length")]
    InputShape,
    #[error("public output is not at the program's output buffer")]
    OutputAddress,
    #[error("public output words do not encode the claimed output length")]
    OutputShape,
    #[error("an execution has at least one segment")]
    NoSegment,
    #[error("segment {segment} claims public input after the first segment")]
    LateInput { segment: usize },
    #[error("segment {segment} claims public output before the last segment")]
    EarlyOutput { segment: usize },
    #[error("the final state is not a halt state of the expected program")]
    NotHalted,
}

/// How an execution ended.
///
/// `flag_raised` shows that the final memory holds a nonzero halt flag, not
/// that the prover stopped right after the store. `self_loop` shows that the
/// final state can never change. With both, the final state is unique.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HaltState {
    pub flag_raised: bool,
    pub self_loop: bool,
}

impl HaltState {
    /// Whether the program ended through its output routine. A guest panic is
    /// a self-loop that leaves the flag down.
    pub const fn is_success(self) -> bool {
        self.flag_raised && self.self_loop
    }
}

/// What a verified execution shows beyond its public input and output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerifiedExecution {
    pub halt: HaltState,
    /// Journal digest after the last cycle, which binds every COMMIT.
    pub final_public_io_state: Poseidon2Digest,
}

/// Checks that ordered segment claims are one whole execution of `program`.
///
/// The claims must come from accepted proofs and already agree at adjacent
/// boundaries. `halt_flag` is untrusted and opened against the last claim.
pub fn check_execution(
    program: &ProgramCommitment,
    segments: &[PublicData],
    halt_flag: Option<&WordOpening>,
) -> Result<HaltState, ProgramBindingError> {
    let (Some(first), Some(last)) = (segments.first(), segments.last()) else {
        return Err(ProgramBindingError::NoSegment);
    };
    check_entry(program, first)?;
    for (segment, data) in segments.iter().enumerate() {
        let io = &data.io_entries;
        let has_input = io.input_len != 0 || !io.input_words.is_empty();
        let has_output = io.output_len != 0 || !io.output_words.is_empty();
        ensure(
            segment == 0 || !has_input,
            ProgramBindingError::LateInput { segment },
        )?;
        ensure(
            segment + 1 == segments.len() || !has_output,
            ProgramBindingError::EarlyOutput { segment },
        )?;
    }
    check_output(program, &last.io_entries)?;
    check_halt(program, last, halt_flag)
}

/// Checks that the last segment ends in a halt state of `program`.
pub fn check_halt(
    program: &ProgramCommitment,
    last: &PublicData,
    halt_flag: Option<&WordOpening>,
) -> Result<HaltState, ProgramBindingError> {
    let final_rw_root = last.final_rw_root.as_ref();
    check_final_state(
        program,
        last.final_pc,
        &last.final_regs,
        final_rw_root,
        halt_flag,
    )
}

/// Checks that an accepted final machine state is a halt state of `program`.
///
/// Only `halt_flag` is untrusted: it is opened in `final_rw_root` at the
/// address the ELF gives. The self-loop is judged on the final registers and
/// the ELF's own instruction.
pub fn check_final_state(
    program: &ProgramCommitment,
    final_pc: u32,
    final_regs: &[u32; 32],
    final_rw_root: Option<&Poseidon2Digest>,
    halt_flag: Option<&WordOpening>,
) -> Result<HaltState, ProgramBindingError> {
    let halt = HaltState {
        flag_raised: final_rw_root
            .zip(halt_flag)
            .is_some_and(|(root, opening)| program.halt_flag_is_raised(root, opening)),
        self_loop: program.is_self_loop(final_pc, final_regs),
    };
    ensure(
        halt.flag_raised || halt.self_loop,
        ProgramBindingError::NotHalted,
    )?;
    Ok(halt)
}

/// Checks that a segment starts where every execution of `program` starts.
pub fn check_entry(
    program: &ProgramCommitment,
    public_data: &PublicData,
) -> Result<(), ProgramBindingError> {
    use ProgramBindingError::*;

    ensure(
        public_data.program_root == Some(program.program_root),
        ProgramRoot,
    )?;
    ensure(
        public_data.initial_rw_root == Some(program.initial_rw_root),
        InitialMemory,
    )?;
    ensure(public_data.initial_pc == program.initial_pc, InitialPc)?;
    ensure(
        public_data.initial_regs == program.initial_regs,
        InitialRegisters,
    )?;
    ensure(
        public_data.initial_public_io_state == program.initial_public_io_state,
        InitialPublicIoState,
    )?;
    check_input(program, &public_data.io_entries)
}

/// Checks that the public output is exactly the program's output buffer.
pub fn check_output(
    program: &ProgramCommitment,
    io: &IoEntries,
) -> Result<(), ProgramBindingError> {
    use ProgramBindingError::*;

    let layout = &program.io;
    ensure(
        io.output_len_addr == layout.output_len_addr
            && io.output_data_addr == layout.output_data_addr,
        OutputAddress,
    )?;
    let capacity = layout
        .output_end_addr
        .saturating_sub(layout.output_data_addr);
    ensure(io.output_len <= capacity, OutputShape)?;
    let Some((length, data)) = io.output_words.split_first() else {
        return Err(OutputShape);
    };
    ensure(
        length.addr == layout.output_len_addr && length.value == io.output_len,
        OutputShape,
    )?;
    let first = air::word_base(layout.output_data_addr);
    let end = layout.output_data_addr + io.output_len;
    let expected = (first..end)
        .step_by(air::WORD_BYTES as usize)
        .filter(|_| io.output_len != 0);
    ensure(data.iter().map(|word| word.addr).eq(expected), OutputShape)
}

/// Checks that the first segment claims its input length word and its input, at
/// the program's input buffer.
pub fn check_input(program: &ProgramCommitment, io: &IoEntries) -> Result<(), ProgramBindingError> {
    use ProgramBindingError::*;

    let layout = &program.io;
    ensure(io.input_len_addr == layout.input_len_addr, InputAddress)?;
    let capacity = layout
        .input_end
        .saturating_sub(layout.input_len_addr + air::WORD_BYTES);
    // Without a length word, the guest would read a length nobody claimed.
    ensure(
        !io.input_words.is_empty() && io.input_is_canonical() && io.input_len <= capacity,
        InputShape,
    )
}

fn ensure(holds: bool, error: ProgramBindingError) -> Result<(), ProgramBindingError> {
    holds.then_some(()).ok_or(error)
}

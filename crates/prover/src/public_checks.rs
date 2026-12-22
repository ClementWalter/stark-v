//! Checks on public values that no constraint covers.
//!
//! Public words enter the LogUp relations reduced modulo the field order, so
//! each one must be its own residue. The IO words add one emission or one
//! consumption at their address, so no address may appear twice.

use air::JUMP_ADDRESS_LIMIT;
use air::trace::ACCESS_SLOTS;
use stwo::core::fields::m31::P as M31_MODULUS;
use thiserror::Error;

use crate::public_data::{IoEntries, PublicData};

const WORD_BYTES: u32 = 4;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PublicDataError {
    #[error("Public {field} {value} is not a canonical field element.")]
    NonCanonical { field: &'static str, value: u32 },
    #[error("Public final program counter 0x{pc:08x} is out of the address range.")]
    FinalPcOutOfRange { pc: u32 },
    #[error("Public register x0 is not zero.")]
    NonzeroX0,
    #[error("A commitment root is missing.")]
    MissingRoot,
    #[error("A public value is accessed after the last cycle.")]
    LateAccess,
    #[error("The output does not directly follow its word-aligned length word, after the input.")]
    IoLayout,
    #[error("The public input words do not encode the claimed input length.")]
    MalformedInput,
    #[error("The public output words do not encode the claimed output length.")]
    MalformedOutput,
}

/// Every check the recursive claim circuit makes on the same words.
pub fn check_public_data(data: &PublicData) -> Result<(), PublicDataError> {
    check_canonical(data)?;
    // The field places a jump to a negative address at this bound or above. No
    // program row is there either, so only the last jump can go there.
    if data.final_pc >= JUMP_ADDRESS_LIMIT {
        return Err(PublicDataError::FinalPcOutOfRange { pc: data.final_pc });
    }
    if data.initial_regs[0] != 0 || data.final_regs[0] != 0 {
        return Err(PublicDataError::NonzeroX0);
    }
    let io = &data.io_entries;
    let output_clocks = io.output_words.iter().map(|word| word.clock);
    if data
        .reg_last_clock
        .into_iter()
        .chain(output_clocks)
        .any(|timestamp| timestamp / ACCESS_SLOTS > data.clock)
    {
        return Err(PublicDataError::LateAccess);
    }
    check_io_layout(io)?;
    if !io.input_is_canonical() {
        return Err(PublicDataError::MalformedInput);
    }
    check_output_words(io)
}

fn check_canonical(data: &PublicData) -> Result<(), PublicDataError> {
    let roots = [data.program_root, data.initial_rw_root, data.final_rw_root];
    let [Some(program), Some(initial_rw), Some(final_rw)] = roots else {
        return Err(PublicDataError::MissingRoot);
    };
    let words = |field: &'static str, values: &[u32]| match values
        .iter()
        .find(|&&value| value >= M31_MODULUS)
    {
        Some(&value) => Err(PublicDataError::NonCanonical { field, value }),
        None => Ok(()),
    };
    words("initial program counter", &[data.initial_pc])?;
    words("final program counter", &[data.final_pc])?;
    words("cycle count", &[data.clock])?;
    words("journal count", &[data.journal_count])?;
    words("journal timestamp", &[data.journal_last_clock])?;
    words("register timestamp", &data.reg_last_clock)?;
    words("program root", &program)?;
    words("initial memory root", &initial_rw)?;
    words("final memory root", &final_rw)?;
    words("initial journal", &data.initial_public_io_state)?;
    words("final journal", &data.final_public_io_state)?;
    for word in &data.io_entries.output_words {
        words("output timestamp", &[word.clock])?;
    }
    Ok(())
}

/// The input, the output length word and the output data are three runs of
/// words in this order, below the address limit.
fn check_io_layout(io: &IoEntries) -> Result<(), PublicDataError> {
    let input_bytes = io.input_words.len() as u64 * u64::from(WORD_BYTES);
    let ordered = u64::from(io.input_len_addr) + input_bytes <= u64::from(io.output_len_addr);
    let aligned = [io.input_len_addr, io.output_len_addr]
        .iter()
        .all(|address| address.is_multiple_of(WORD_BYTES));
    let in_range = io.output_len_addr < JUMP_ADDRESS_LIMIT;
    if ordered && aligned && in_range && io.output_data_addr == io.output_len_addr + WORD_BYTES {
        Ok(())
    } else {
        Err(PublicDataError::IoLayout)
    }
}

/// The length word, then the data. A segment before the last one claims no
/// word and no length.
fn check_output_words(io: &IoEntries) -> Result<(), PublicDataError> {
    let count = match io.output_words.first() {
        Some(length) if length.value == io.output_len => {
            1 + u64::from(io.output_len.div_ceil(WORD_BYTES))
        }
        None if io.output_len == 0 => 0,
        _ => return Err(PublicDataError::MalformedOutput),
    };
    let contiguous = (io.output_len_addr..)
        .step_by(WORD_BYTES as usize)
        .zip(&io.output_words)
        .all(|(address, word)| word.addr == address);
    if io.output_words.len() as u64 == count && contiguous {
        Ok(())
    } else {
        Err(PublicDataError::MalformedOutput)
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::public_data::OutputWord;

    /// Claim of a run with one input byte and one output byte.
    fn claim() -> PublicData {
        PublicData {
            initial_pc: 0x400,
            final_pc: 0x404,
            clock: 9,
            initial_regs: [0; 32],
            final_regs: [0; 32],
            initial_public_io_state: [0; 8],
            final_public_io_state: [0; 8],
            journal_count: 0,
            journal_last_clock: 0,
            reg_last_clock: [0; 32],
            program_root: Some([1; 8]),
            initial_rw_root: Some([2; 8]),
            final_rw_root: Some([3; 8]),
            io_entries: IoEntries {
                input_len_addr: 0x1000,
                input_len: 1,
                input_words: vec![1, 7],
                output_len: 1,
                output_len_addr: 0x1008,
                output_data_addr: 0x100c,
                output_words: [(0x1008, 1), (0x100c, 7)]
                    .map(|(addr, value)| OutputWord {
                        addr,
                        value,
                        clock: 36,
                    })
                    .to_vec(),
            },
        }
    }

    fn check_after(change: fn(&mut PublicData)) -> Result<(), PublicDataError> {
        let mut data = claim();
        change(&mut data);
        check_public_data(&data)
    }

    fn drop_input_and_output(data: &mut PublicData) {
        let io = &mut data.io_entries;
        (io.input_len, io.output_len) = (0, 0);
        io.input_words.clear();
        io.output_words.clear();
    }

    #[rstest]
    #[case::first_and_last_segment(|_: &mut PublicData| ())]
    #[case::middle_segment(drop_input_and_output)]
    #[case::final_pc_below_the_limit(|data: &mut PublicData| data.final_pc = JUMP_ADDRESS_LIMIT - 1)]
    #[case::access_in_the_last_cycle(|data: &mut PublicData| data.reg_last_clock[1] = 9 * ACCESS_SLOTS + 2)]
    fn an_honest_claim_is_accepted(#[case] change: fn(&mut PublicData)) {
        assert_eq!(check_after(change), Ok(()));
    }

    #[rstest]
    #[case::initial_pc(|data: &mut PublicData| data.initial_pc += M31_MODULUS)]
    #[case::final_pc(|data: &mut PublicData| data.final_pc += M31_MODULUS)]
    #[case::clock(|data: &mut PublicData| data.clock += M31_MODULUS)]
    #[case::journal_count(|data: &mut PublicData| data.journal_count += M31_MODULUS)]
    #[case::journal_timestamp(|data: &mut PublicData| data.journal_last_clock += M31_MODULUS)]
    #[case::register_timestamp(|data: &mut PublicData| data.reg_last_clock[5] += M31_MODULUS)]
    #[case::program_root(|data: &mut PublicData| data.program_root = Some([M31_MODULUS; 8]))]
    #[case::initial_root(|data: &mut PublicData| data.initial_rw_root = Some([M31_MODULUS; 8]))]
    #[case::final_root(|data: &mut PublicData| data.final_rw_root = Some([M31_MODULUS; 8]))]
    #[case::initial_journal(|data: &mut PublicData| data.initial_public_io_state[7] = M31_MODULUS)]
    #[case::final_journal(|data: &mut PublicData| data.final_public_io_state[7] = M31_MODULUS)]
    #[case::output_timestamp(|data: &mut PublicData| data.io_entries.output_words[1].clock += M31_MODULUS)]
    fn an_alias_of_a_field_element_is_rejected(#[case] change: fn(&mut PublicData)) {
        assert!(matches!(
            check_after(change),
            Err(PublicDataError::NonCanonical { .. })
        ));
    }

    #[rstest]
    #[case::first_address_past_the_limit(|data: &mut PublicData| data.final_pc = JUMP_ADDRESS_LIMIT)]
    #[case::negative_target_in_the_field(|data: &mut PublicData| data.final_pc = M31_MODULUS - 4)]
    fn a_final_pc_past_the_limit_is_rejected(#[case] change: fn(&mut PublicData)) {
        assert!(matches!(
            check_after(change),
            Err(PublicDataError::FinalPcOutOfRange { .. })
        ));
    }

    #[test]
    fn an_input_length_other_than_the_length_word_is_rejected() {
        assert_eq!(
            check_after(|data| data.io_entries.input_len = 2),
            Err(PublicDataError::MalformedInput)
        );
    }

    #[rstest]
    #[case::initial(|data: &mut PublicData| data.initial_regs[0] = 1)]
    #[case::at_exit(|data: &mut PublicData| data.final_regs[0] = 1)]
    fn a_nonzero_x0_is_rejected(#[case] change: fn(&mut PublicData)) {
        assert_eq!(check_after(change), Err(PublicDataError::NonzeroX0));
    }

    #[rstest]
    #[case::program(|data: &mut PublicData| data.program_root = None)]
    #[case::initial_memory(|data: &mut PublicData| data.initial_rw_root = None)]
    #[case::final_memory(|data: &mut PublicData| data.final_rw_root = None)]
    fn a_missing_root_is_rejected(#[case] change: fn(&mut PublicData)) {
        assert_eq!(check_after(change), Err(PublicDataError::MissingRoot));
    }

    #[rstest]
    #[case::register(|data: &mut PublicData| data.reg_last_clock[1] = 10 * ACCESS_SLOTS)]
    #[case::output(|data: &mut PublicData| data.io_entries.output_words[0].clock = 10 * ACCESS_SLOTS)]
    fn an_access_after_the_last_cycle_is_rejected(#[case] change: fn(&mut PublicData)) {
        assert_eq!(check_after(change), Err(PublicDataError::LateAccess));
    }

    #[rstest]
    #[case::input_overlaps_the_output_length(|data: &mut PublicData| data.io_entries.input_len_addr += 4)]
    #[case::input_after_the_output(|data: &mut PublicData| data.io_entries.input_len_addr = 0x2000)]
    #[case::misaligned_input(|data: &mut PublicData| data.io_entries.input_len_addr -= 2)]
    #[case::misaligned_output(|data: &mut PublicData| {
        data.io_entries.output_len_addr += 2;
        data.io_entries.output_data_addr += 2;
    })]
    #[case::gap_before_the_output_data(|data: &mut PublicData| data.io_entries.output_data_addr += 4)]
    #[case::output_past_the_address_limit(|data: &mut PublicData| {
        data.io_entries.output_len_addr = JUMP_ADDRESS_LIMIT;
        data.io_entries.output_data_addr = JUMP_ADDRESS_LIMIT + 4;
    })]
    fn another_io_layout_is_rejected(#[case] change: fn(&mut PublicData)) {
        assert_eq!(check_after(change), Err(PublicDataError::IoLayout));
    }

    #[rstest]
    #[case::length_word_disagrees(|data: &mut PublicData| data.io_entries.output_words[0].value = 2)]
    #[case::missing_data_word(|data: &mut PublicData| data.io_entries.output_words.truncate(1))]
    #[case::length_without_words(|data: &mut PublicData| data.io_entries.output_words.clear())]
    #[case::repeated_address(|data: &mut PublicData| data.io_entries.output_words[1].addr -= 4)]
    #[case::aliased_address(|data: &mut PublicData| data.io_entries.output_words[1].addr += M31_MODULUS)]
    fn malformed_output_words_are_rejected(#[case] change: fn(&mut PublicData)) {
        assert_eq!(check_after(change), Err(PublicDataError::MalformedOutput));
    }
}

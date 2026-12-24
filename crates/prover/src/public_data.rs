//! Public data for RV32IM proofs.
//!
//! Captures public execution state and provides LogUp compensation entries.

use serde::{Deserialize, Serialize};

use num_traits::One;
use stwo::core::channel::Channel;
use stwo::core::fields::FieldExpOps;
use stwo::core::fields::m31::M31;
use stwo::core::fields::qm31::QM31;
use stwo_constraint_framework::Relation;
use thiserror::Error;

use air::poseidon2::Poseidon2Digest;

use crate::public_boundary::{
    BoundaryClaim, RootClaim, Scalar, Sign, Tuple, Word, input_offset, visit_public_terms,
};
use crate::relations::Relations;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputWord {
    pub addr: u32,
    pub value: u32,
    pub clock: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IoEntries {
    /// Input length word address. The data starts at the next word.
    pub input_len_addr: u32,
    /// Input length in bytes.
    pub input_len: u32,
    /// Input words (length word + data words, little-endian, contiguous).
    /// Empty after the first segment, where they are ordinary carried memory.
    pub input_words: Vec<u32>,
    /// Output length in bytes.
    pub output_len: u32,
    /// Output length word address.
    pub output_len_addr: u32,
    /// Output data start address.
    pub output_data_addr: u32,
    /// Output words (length word + data words).
    pub output_words: Vec<OutputWord>,
}

impl IoEntries {
    /// Whether the input words encode `input_len` bytes in the one way the
    /// runner writes them: the length word, then the data with zero padding.
    /// A segment after the first one claims no word and no length.
    pub fn input_is_canonical(&self) -> bool {
        let Some((&length, data)) = self.input_words.split_first() else {
            return self.input_len == 0;
        };
        // Number of bytes used in the last word.
        let tail = length % air::WORD_BYTES;
        let padding = match data.last() {
            Some(last) if tail != 0 => last >> (8 * tail),
            _ => 0,
        };
        length == self.input_len
            && data.len() == length.div_ceil(air::WORD_BYTES) as usize
            && padding == 0
    }
}

/// Public data required to verify an RV32IM proof.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicData {
    /// Entry PC at start of execution.
    pub initial_pc: u32,
    /// PC at end of execution (next instruction after last).
    pub final_pc: u32,
    /// Total number of executed cycles (last instruction clock).
    pub clock: u32,
    /// Register values at start (x0..x31).
    pub initial_regs: [u32; 32],
    /// Register values at end (x0..x31).
    pub final_regs: [u32; 32],
    /// Proof-bound journal digest at segment entry.
    pub initial_public_io_state: Poseidon2Digest,
    /// Proof-bound journal digest at segment exit.
    pub final_public_io_state: Poseidon2Digest,
    /// Number of journal transitions in this segment.
    pub journal_count: u32,
    /// Execution clock of the segment's last journal transition, or zero.
    pub journal_last_clock: u32,
    /// Last access clock per register (0 if never accessed).
    pub reg_last_clock: [u32; 32],
    /// Program tree root (if program table is non-empty).
    pub program_root: Option<Poseidon2Digest>,
    /// RW initial memory tree root (if memory table is non-empty).
    pub initial_rw_root: Option<Poseidon2Digest>,
    /// RW final memory tree root (if memory table is non-empty).
    pub final_rw_root: Option<Poseidon2Digest>,
    /// Input/output related data.
    pub io_entries: IoEntries,
}

/// A run whose public values cannot be claimed.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum RunClaimError {
    #[error("{cycles} cycles do not fit the public cycle count")]
    CycleCount { cycles: u64 },
    #[error("the guest claims an output word at 0x{addr:08x} that it never accessed")]
    UntouchedOutput { addr: u32 },
}

impl PublicData {
    /// Collects the public values of a run. A guest that claims more output than
    /// it wrote has none: the proof takes each output word from its last access.
    pub fn new(run_result: &runner::RunResult) -> Result<Self, RunClaimError> {
        let tracer = &run_result.tracer;

        let clock = u32::try_from(run_result.cycles).map_err(|_| RunClaimError::CycleCount {
            cycles: run_result.cycles,
        })?;
        let output_data_end = run_result
            .output_data_addr
            .wrapping_add(run_result.output_len);
        let output_len_word_addr = air::word_base(run_result.output_len_addr);
        let mut output_words = Vec::new();
        for word in &run_result.output_words {
            if let Some(&clock) = tracer.mem_clock.get(&word.addr) {
                output_words.push(OutputWord {
                    addr: word.addr,
                    value: word.value,
                    clock,
                });
                continue;
            }
            if word.addr == output_len_word_addr
                || (word.addr >= run_result.output_data_addr && word.addr < output_data_end)
            {
                return Err(RunClaimError::UntouchedOutput { addr: word.addr });
            }
        }
        let io_entries = IoEntries {
            input_len_addr: run_result.input_len_addr,
            input_len: run_result.input.len() as u32,
            input_words: run_result.input_words.clone(),
            output_len: run_result.output_len,
            output_len_addr: run_result.output_len_addr,
            output_data_addr: run_result.output_data_addr,
            output_words,
        };

        Ok(Self {
            initial_pc: run_result.initial_pc,
            final_pc: run_result.final_pc,
            clock,
            initial_regs: run_result.initial_regs,
            final_regs: run_result.final_regs,
            initial_public_io_state: run_result.initial_public_io_state,
            final_public_io_state: run_result.final_public_io_state,
            journal_count: run_result.journal_count,
            journal_last_clock: run_result.journal_last_clock,
            reg_last_clock: tracer.reg_clock,
            program_root: Some(run_result.roots.program),
            initial_rw_root: Some(run_result.roots.initial_rw),
            final_rw_root: Some(run_result.roots.final_rw),
            io_entries,
        })
    }

    /// Mix public data into the channel transcript.
    pub fn mix_into(&self, channel: &mut impl Channel) {
        channel.mix_u32s(&[self.initial_pc, self.final_pc, self.clock]);
        channel.mix_u32s(&self.initial_regs);
        channel.mix_u32s(&self.final_regs);
        channel.mix_u32s(&self.initial_public_io_state);
        channel.mix_u32s(&self.final_public_io_state);
        channel.mix_u32s(&[self.journal_count, self.journal_last_clock]);
        channel.mix_u32s(&self.reg_last_clock);

        let root_flags = [
            self.program_root.is_some() as u32,
            self.initial_rw_root.is_some() as u32,
            self.final_rw_root.is_some() as u32,
        ];
        channel.mix_u32s(&root_flags);
        for root in [self.program_root, self.initial_rw_root, self.final_rw_root] {
            channel.mix_u32s(&root.unwrap_or([0; 8]));
        }

        channel.mix_u32s(&[
            self.io_entries.input_len_addr,
            self.io_entries.input_len,
            self.io_entries.output_len_addr,
            self.io_entries.output_data_addr,
            self.io_entries.output_len,
            self.io_entries.output_words.len() as u32,
        ]);
        channel.mix_u32s(&self.io_entries.input_words);
        for word in &self.io_entries.output_words {
            channel.mix_u32s(&[word.addr, word.value, word.clock]);
        }
    }

    /// Number of LogUp terms the public data adds, over all relations.
    pub fn term_count(&self) -> u64 {
        // The number of terms does not depend on the relation challenges.
        self.signed_denominators(&Relations::dummy()).len() as u64
    }

    /// LogUp sum contribution from public data.
    pub fn logup_sum(&self, relations: &Relations) -> QM31 {
        QM31::batch_inverse(&self.signed_denominators(relations))
            .iter()
            .sum()
    }

    /// One denominator per public term, negated for a consumed tuple.
    fn signed_denominators(&self, relations: &Relations) -> Vec<QM31> {
        let mut denominators = Vec::new();
        let Ok(()) = visit_public_terms(self, |sign, _, tuple| {
            let denominator: QM31 = match tuple {
                Tuple::Registers(values) => relations.registers_state.combine(&values),
                Tuple::Memory(values) => relations.memory_access.combine(&values),
                Tuple::Merkle(values) => relations.merkle.combine(&values),
                Tuple::Journal(values) => relations.journal.combine(&values),
            };
            denominators.push(match sign {
                Sign::Positive => denominator,
                Sign::Negative => -denominator,
            });
            Ok(())
        });
        denominators
    }
}

impl BoundaryClaim for PublicData {
    type Value = M31;
    type Error = core::convert::Infallible;

    fn scalar(&self, field: Scalar) -> M31 {
        M31::from(match field {
            Scalar::InitialPc => self.initial_pc,
            Scalar::FinalPc => self.final_pc,
            Scalar::Clock => {
                assert!(
                    self.clock < u32::MAX,
                    "clock overflow when computing final clock"
                );
                self.clock
            }
            Scalar::JournalCount => self.journal_count,
            Scalar::JournalLastClock => self.journal_last_clock,
            Scalar::RegisterClock(reg) => self.reg_last_clock[reg],
            Scalar::OutputAddress(i) => self.io_entries.output_words[i].addr,
            Scalar::OutputClock(i) => self.io_entries.output_words[i].clock,
        })
    }

    fn bytes(&self, word: Word) -> Result<[M31; 4], Self::Error> {
        let value = match word {
            Word::InitialRegister(reg) => self.initial_regs[reg],
            Word::FinalRegister(reg) => self.final_regs[reg],
            Word::Input(i) => self.io_entries.input_words[i],
            Word::Output(i) => self.io_entries.output_words[i].value,
        };
        Ok(value.to_le_bytes().map(|b| M31::from(u32::from(b))))
    }

    fn initial_journal(&self) -> [M31; 8] {
        self.initial_public_io_state.map(M31::from)
    }

    fn final_journal(&self) -> [M31; 8] {
        self.final_public_io_state.map(M31::from)
    }

    fn roots(&self) -> [Option<RootClaim<M31>>; 3] {
        [self.program_root, self.initial_rw_root, self.final_rw_root]
            .map(|root| root.map(|words| (M31::one(), words.map(M31::from))))
    }

    fn inputs(&self) -> impl Iterator<Item = (M31, M31)> {
        (0..self.io_entries.input_words.len()).map(|i| {
            let offset = input_offset(i as u32);
            (
                M31::one(),
                M31::from(self.io_entries.input_len_addr.wrapping_add(offset)),
            )
        })
    }

    fn outputs(&self) -> impl Iterator<Item = M31> {
        self.io_entries.output_words.iter().map(|_| M31::one())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::relations::Relations;
    use air::trees::{FINAL_MEMORY_ROLE, INITIAL_MEMORY_ROLE};
    use num_traits::Zero;
    use rstest::rstest;
    use runner::{IoWord, RunResult, Tracer};
    use stwo::core::channel::Blake2sChannel;

    fn empty_public_data() -> PublicData {
        PublicData {
            initial_pc: 0,
            final_pc: 0,
            clock: 0,
            initial_regs: [0; 32],
            final_regs: [0; 32],
            initial_public_io_state: [0; 8],
            final_public_io_state: [0; 8],
            journal_count: 0,
            journal_last_clock: 0,
            reg_last_clock: [0; 32],
            program_root: None,
            initial_rw_root: None,
            final_rw_root: None,
            io_entries: IoEntries {
                input_len_addr: 0,
                input_len: 0,
                input_words: vec![],
                output_len: 0,
                output_len_addr: 0,
                output_data_addr: 0,
                output_words: vec![],
            },
        }
    }

    #[test]
    fn native_claim_transcript_follows_the_commitment_order() {
        use crate::components::{COMPONENT_COUNT, Claim, ClaimedSum};
        use crate::poseidon2_channel::Poseidon2M31Channel;
        use crate::prover::{NativeVmClaimTranscript, bind_vm_interaction, bind_vm_main};

        let public = empty_public_data();
        let claim = Claim::from_component_log_sizes([8; COMPONENT_COUNT]);
        let interaction = crate::InteractionClaim {
            claimed_sum: ClaimedSum::from_component_values([QM31::zero(); COMPONENT_COUNT]),
            shared_relation_sum: QM31::zero(),
            log_sizes: vec![8],
        };
        // Distinct markers make the order observable without building trees.
        let mut expected = Poseidon2M31Channel::default();
        public.mix_into(&mut expected);
        expected.mix_u64(1);
        expected.mix_u64(2);
        claim.mix_into(&mut expected);
        interaction.mix_into(&mut expected);
        expected.mix_u64(3);

        let mut actual = Poseidon2M31Channel::default();
        bind_vm_main(
            &NativeVmClaimTranscript,
            &mut actual,
            &public,
            &claim,
            &mut (),
            |(), channel| channel.mix_u64(1),
            |(), channel| channel.mix_u64(2),
        )
        .expect("native claim encoding is infallible");
        bind_vm_interaction(
            &NativeVmClaimTranscript,
            &mut actual,
            &interaction,
            |channel| {
                channel.mix_u64(3);
            },
        )
        .expect("native interaction encoding is infallible");
        assert_eq!(actual.digest(), expected.digest());
    }

    fn output_clock_run_result(with_output_len_clock: bool) -> RunResult {
        let mut tracer = Tracer::default();
        if with_output_len_clock {
            tracer.mem_clock.insert(0x1004, 3);
        }
        tracer.mem_clock.insert(0x1008, 4);

        RunResult {
            cycles: 1,
            initial_pc: 0,
            final_pc: 0,
            initial_regs: [0; 32],
            final_regs: [0; 32],
            initial_public_io_state: [0; 8],
            final_public_io_state: [0; 8],
            journal_count: 0,
            journal_last_clock: 0,
            output: Some(vec![1, 2, 3, 4]),
            input: vec![],
            input_len_addr: 0,
            input_words: vec![0],
            output_len: 4,
            output_len_addr: 0x1004,
            output_data_addr: 0x1008,
            output_end_addr: 0x1010,
            output_words: vec![
                IoWord {
                    addr: 0x1004,
                    value: 4,
                },
                IoWord {
                    addr: 0x1008,
                    value: u32::from_le_bytes([1, 2, 3, 4]),
                },
            ],
            roots: Default::default(),
            halt_flag: None,
            tracer,
        }
    }

    fn input_claim(input_len: u32, input_words: &[u32]) -> IoEntries {
        IoEntries {
            input_len,
            input_words: input_words.to_vec(),
            ..empty_public_data().io_entries
        }
    }

    #[rstest]
    #[case::later_segment(0, &[])]
    #[case::empty_input(0, &[0])]
    #[case::whole_words(8, &[8, 1, u32::MAX])]
    #[case::padded_word(5, &[5, 1, 0xff])]
    fn canonical_input_is_accepted(#[case] input_len: u32, #[case] input_words: &[u32]) {
        assert!(input_claim(input_len, input_words).input_is_canonical());
    }

    #[rstest]
    #[case::length_without_words(4, &[])]
    #[case::length_word_disagrees(4, &[3, 1])]
    #[case::missing_data_word(5, &[5, 1])]
    #[case::extra_data_word(4, &[4, 1, 2])]
    #[case::nonzero_padding(5, &[5, 1, 0x1ff])]
    fn non_canonical_input_is_rejected(#[case] input_len: u32, #[case] input_words: &[u32]) {
        assert!(!input_claim(input_len, input_words).input_is_canonical());
    }

    #[test]
    fn every_public_register_and_state_end_is_one_term() {
        // Two ends of the state, two of the journal, two per register.
        assert_eq!(empty_public_data().term_count(), 4 + 2 * 32);
    }

    #[test]
    fn logup_sum_constrains_registers_state_even_at_clock_zero() {
        let relations = Relations::dummy();
        let mut data = empty_public_data();

        data.initial_pc = 7;
        data.final_pc = 8;
        let non_zero = data.logup_sum(&relations);
        assert_ne!(non_zero, QM31::zero());

        data.final_pc = data.initial_pc;
        let zero = data.logup_sum(&relations);
        assert_eq!(zero, QM31::zero());
    }

    #[test]
    fn logup_sum_constrains_never_accessed_registers_at_clock_zero() {
        let relations = Relations::dummy();
        let mut data = empty_public_data();

        data.initial_pc = 1;
        data.final_pc = 1;
        data.initial_regs[31] = 11;
        data.final_regs[31] = 12;
        let non_zero = data.logup_sum(&relations);
        assert_ne!(non_zero, QM31::zero());

        data.final_regs[31] = data.initial_regs[31];
        let zero = data.logup_sum(&relations);
        assert_eq!(zero, QM31::zero());
    }

    #[test]
    fn an_output_word_the_guest_never_accessed_is_refused() {
        assert_eq!(
            PublicData::new(&output_clock_run_result(false)),
            Err(RunClaimError::UntouchedOutput { addr: 0x1004 })
        );
    }

    #[test]
    fn a_cycle_count_past_the_public_word_is_refused() {
        let mut run_result = output_clock_run_result(true);
        run_result.cycles = 1 << 32;
        assert_eq!(
            PublicData::new(&run_result),
            Err(RunClaimError::CycleCount { cycles: 1 << 32 })
        );
    }

    #[test]
    fn new_accepts_output_len_word_clock_when_present() {
        let run_result = output_clock_run_result(true);
        let public_data = PublicData::new(&run_result).expect("every output word has a clock");
        assert_eq!(
            (
                public_data.io_entries.output_words.len(),
                public_data.io_entries.output_words[0].addr,
                public_data.io_entries.output_words[0].clock,
            ),
            (2, 0x1004, 3),
        );
    }

    #[test]
    fn transcript_binds_the_last_program_root_word() {
        let mut left = empty_public_data();
        left.program_root = Some([0; 8]);
        let mut right = left.clone();
        right.program_root.as_mut().expect("root is present")[7] = 1;

        let mut left_channel = Blake2sChannel::default();
        left.mix_into(&mut left_channel);
        let mut right_channel = Blake2sChannel::default();
        right.mix_into(&mut right_channel);

        assert_ne!(left_channel.digest(), right_channel.digest());
    }

    #[test]
    fn logup_binds_the_last_program_root_word() {
        let relations = Relations::dummy();
        let mut left = empty_public_data();
        left.program_root = Some([0; 8]);
        let mut right = left.clone();
        right.program_root.as_mut().expect("root is present")[7] = 1;

        assert_ne!(left.logup_sum(&relations), right.logup_sum(&relations));
    }

    #[test]
    fn a_missing_root_does_not_shift_the_roles_of_the_others() {
        let mut claim = empty_public_data();
        claim.initial_rw_root = Some([0; 8]);
        claim.final_rw_root = Some([0; 8]);
        let mut roles = Vec::new();
        let Ok(()) = visit_public_terms(&claim, |_, _, tuple| {
            if let Tuple::Merkle(values) = tuple {
                roles.push(values[10].0);
            }
            Ok(())
        });
        assert_eq!(roles, [INITIAL_MEMORY_ROLE, FINAL_MEMORY_ROLE]);
    }
}

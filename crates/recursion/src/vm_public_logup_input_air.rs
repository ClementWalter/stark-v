//! AIR ownership for VM public-LogUp arithmetic circuit inputs.
//!
//! Verifier preprocessing assigns every circuit input to one transcript-bound
//! claim word, range-checked claim byte, relation-challenge word, claimed-sum
//! limb, or the public segment selector. Each source is consumed once and each
//! circuit wire is emitted with its exact static use count.

use core::fmt;
use std::collections::HashSet;

use air::digest::M31Word;
use prover::public_boundary::PUBLIC_CHALLENGES;
use stwo::core::ColumnVec;
use stwo::core::fields::m31::BaseField;
use stwo::prover::backend::simd::SimdBackend;
use stwo::prover::poly::BitReversedOrder;
use stwo::prover::poly::circle::CircleEvaluation;
use stwo_constraint_framework::preprocessed_columns::PreProcessedColumnId;

use crate::circuit::use_counts_for_outputs;
use crate::fixed_columns::{MAX_LOG_SIZE, MIN_LOG_SIZE};
use crate::protocol::SECURE_WORD_COUNT;
use crate::recorder::Op;

use super::control_air::SEGMENT_VERIFIER_ID;
use super::fixed_columns::fixed_columns;
use super::relation_challenge_air::VM_PUBLIC_LOGUP_CHALLENGE_SCOPE;
use super::transcript_payload_air::VerifierInputKind;
use super::vm_public_claim::{VmPublicClaimWordKind, canonical_vm_public_claim_word_kinds};
use super::vm_public_claim_input_air::VM_PUBLIC_LOGUP_SCOPE;
use super::vm_public_logup_circuit::VmPublicLogupCircuit;
use super::wire::ProofKind;
use crate::verifier_circuit::InputSource;

const CHALLENGE_WORDS: u32 = crate::air_relation_parameters::RELATION_CHALLENGE_WORD_COUNT as u32;

/// One circuit input node and the typed source it must be bound to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CircuitInputRow {
    fixed: VmPublicLogupInputFixedRow,
    source: VmPublicLogupInputSource,
}

/// Verifier-owned input-node layout for one fixed public-LogUp circuit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VmPublicLogupInputPreprocessed {
    log_size: u32,
    rows: Vec<CircuitInputRow>,
}

impl VmPublicLogupInputPreprocessed {
    pub fn new(
        reference: &VmPublicLogupCircuit,
        circuit_id: u32,
    ) -> Result<Self, VmPublicLogupInputError> {
        M31Word::try_from(circuit_id)
            .map_err(|_| VmPublicLogupInputError::CircuitIdNotCanonical { circuit_id })?;
        let arena = reference.circuit().arena();
        let uses = use_counts_for_outputs(&arena, reference.circuit().outputs());
        let claim_kinds = canonical_vm_public_claim_word_kinds(reference.shape());
        let mut sources = HashSet::with_capacity(reference.input_bindings().len());
        let mut selector_count = 0_usize;
        let mut rows = Vec::with_capacity(reference.input_bindings().len());
        for binding in reference.input_bindings() {
            if !sources.insert(binding.source) {
                return Err(VmPublicLogupInputError::DuplicateInputSource {
                    source: binding.source,
                });
            }
            let node_id = usize::try_from(binding.node_id).map_err(|_| {
                VmPublicLogupInputError::NodeIdDoesNotFitUsize {
                    node_id: binding.node_id,
                }
            })?;
            let node = arena
                .nodes
                .get(node_id)
                .ok_or(VmPublicLogupInputError::NodeMissing {
                    node_id: binding.node_id,
                })?;
            if node.op != Op::Input {
                return Err(VmPublicLogupInputError::BindingTargetsNonInput {
                    node_id: binding.node_id,
                });
            }
            let use_count = uses[node_id];
            M31Word::try_from(use_count).map_err(|_| {
                VmPublicLogupInputError::UseCountNotCanonical {
                    node_id: binding.node_id,
                    use_count,
                }
            })?;
            validate_source(
                binding.source,
                &claim_kinds,
                reference.claimed_sum_count(),
                &mut selector_count,
            )?;
            let fixed = VmPublicLogupInputFixedRow {
                row_mask: 1,
                circuit_id,
                node_id: binding.node_id,
                use_count,
                ..binding.source.source_row()
            };
            rows.push(CircuitInputRow {
                fixed,
                source: binding.source,
            });
        }
        if selector_count != 1 {
            return Err(VmPublicLogupInputError::SelectorCountMismatch {
                actual: selector_count,
            });
        }
        let expected_inputs = expected_input_count(&claim_kinds, reference.claimed_sum_count())?;
        if rows.len() != expected_inputs {
            return Err(VmPublicLogupInputError::InputCountMismatch {
                expected: expected_inputs,
                actual: rows.len(),
            });
        }
        drop(arena);
        let padded_rows = rows
            .len()
            .checked_next_power_of_two()
            .ok_or(VmPublicLogupInputError::RowCountOverflow)?
            .max(1 << MIN_LOG_SIZE);
        let log_size = padded_rows.ilog2();
        if log_size > MAX_LOG_SIZE {
            return Err(VmPublicLogupInputError::LogSizeOutOfRange { log_size });
        }
        Ok(Self { log_size, rows })
    }

    pub const fn log_size(&self) -> u32 {
        self.log_size
    }

    pub fn input_count(&self) -> usize {
        self.rows.len()
    }

    pub fn column_ids() -> Vec<PreProcessedColumnId> {
        preprocessed_column_ids()
    }

    pub fn gen_columns(
        &self,
    ) -> ColumnVec<CircleEvaluation<SimdBackend, BaseField, BitReversedOrder>> {
        fixed_columns(self.rows.iter().map(|row| row.fixed), self.log_size)
    }
}

fn validate_source(
    source: VmPublicLogupInputSource,
    claim_kinds: &[VmPublicClaimWordKind],
    claimed_sum_count: u32,
    selector_count: &mut usize,
) -> Result<(), VmPublicLogupInputError> {
    match source {
        VmPublicLogupInputSource::ClaimWord { index } => {
            require_claim_index(claim_kinds, index)?;
            Ok(())
        }
        VmPublicLogupInputSource::ClaimByte {
            word_index,
            byte_index,
        } => {
            let index = require_claim_index(claim_kinds, word_index)?;
            if claim_kinds[index] != VmPublicClaimWordKind::U16 {
                return Err(VmPublicLogupInputError::ByteSourceIsNotU16 { word_index });
            }
            if byte_index >= 2 {
                return Err(VmPublicLogupInputError::ByteIndexOutOfRange { byte_index });
            }
            Ok(())
        }
        VmPublicLogupInputSource::RelationChallengeWord {
            challenge,
            word_index,
        } => {
            if !PUBLIC_CHALLENGES.contains(&challenge) {
                return Err(VmPublicLogupInputError::UnexpectedChallenge { challenge });
            }
            if word_index >= CHALLENGE_WORDS {
                return Err(VmPublicLogupInputError::ChallengeWordOutOfRange { word_index });
            }
            Ok(())
        }
        VmPublicLogupInputSource::ClaimedSumWord {
            item_index,
            limb_index,
        } => {
            if item_index >= claimed_sum_count {
                return Err(VmPublicLogupInputError::ClaimedSumIndexOutOfRange { item_index });
            }
            if limb_index >= SECURE_WORD_COUNT as u32 {
                return Err(VmPublicLogupInputError::ClaimedSumLimbOutOfRange { limb_index });
            }
            Ok(())
        }
        VmPublicLogupInputSource::SharedRelationSumWord { limb_index } => {
            if limb_index >= SECURE_WORD_COUNT as u32 {
                return Err(VmPublicLogupInputError::ClaimedSumLimbOutOfRange { limb_index });
            }
            Ok(())
        }
        VmPublicLogupInputSource::SegmentSelector => {
            *selector_count = selector_count
                .checked_add(1)
                .ok_or(VmPublicLogupInputError::RowCountOverflow)?;
            Ok(())
        }
    }
}

fn require_claim_index(
    claim_kinds: &[VmPublicClaimWordKind],
    index: u32,
) -> Result<usize, VmPublicLogupInputError> {
    let index = usize::try_from(index)
        .map_err(|_| VmPublicLogupInputError::ClaimIndexDoesNotFitUsize { index })?;
    if index >= claim_kinds.len() {
        return Err(VmPublicLogupInputError::ClaimIndexOutOfRange {
            index,
            claim_word_count: claim_kinds.len(),
        });
    }
    Ok(index)
}

fn expected_input_count(
    claim_kinds: &[VmPublicClaimWordKind],
    claimed_sum_count: u32,
) -> Result<usize, VmPublicLogupInputError> {
    let byte_inputs = claim_kinds
        .iter()
        .filter(|kind| **kind == VmPublicClaimWordKind::U16)
        .count()
        .checked_mul(2)
        .ok_or(VmPublicLogupInputError::RowCountOverflow)?;
    let claimed_sum_inputs = usize::try_from(claimed_sum_count)
        .ok()
        .and_then(|count| count.checked_mul(SECURE_WORD_COUNT))
        .ok_or(VmPublicLogupInputError::RowCountOverflow)?;
    claim_kinds
        .len()
        .checked_add(byte_inputs)
        .and_then(|count| count.checked_add(PUBLIC_CHALLENGES.len() * CHALLENGE_WORDS as usize))
        .and_then(|count| count.checked_add(claimed_sum_inputs))
        .and_then(|count| count.checked_add(SECURE_WORD_COUNT))
        .and_then(|count| count.checked_add(1))
        .ok_or(VmPublicLogupInputError::RowCountOverflow)
}

stwo_macros::define_air_fns! {
    max_degree: 3,
    embedded: [],
    embedded_component: true,
    embedded_enabler_boolean: false,
    embedded_relations: crate::universal_relations::UniversalRelations,
    logup_batch: 2,
    embedded_preprocessed: {
        row_mask: "recursion_vm_public_logup_input_row_mask",
        claim_word_mask: "recursion_vm_public_logup_input_claim_word_mask",
        claim_byte_mask: "recursion_vm_public_logup_input_claim_byte_mask",
        challenge_mask: "recursion_vm_public_logup_input_challenge_mask",
        claimed_sum_mask: "recursion_vm_public_logup_input_claimed_sum_mask",
        selector_mask: "recursion_vm_public_logup_input_selector_mask",
        circuit_id: "recursion_vm_public_logup_input_circuit_id",
        node_id: "recursion_vm_public_logup_input_node_id",
        use_count: "recursion_vm_public_logup_input_use_count",
        source_index: ["recursion_vm_public_logup_input_source_index_{}"; 2],
        shared_relation_sum_mask: "recursion_vm_public_logup_input_shared_relation_sum_mask",
    },
    embedded_proof_kind: crate::wire::ProofKind,
    embedded_params: {
        segment_active: u32::from(proof_kind == ProofKind::SegmentLeaf),
        claim_scope: VM_PUBLIC_LOGUP_SCOPE,
        verifier_id: SEGMENT_VERIFIER_ID,
        challenge_scope: VM_PUBLIC_LOGUP_CHALLENGE_SCOPE,
        claimed_sum_kind: VerifierInputKind::ClaimedSum.as_u32(),
        shared_relation_sum_kind: VerifierInputKind::SharedRelationSum.as_u32(),
    },

    relation vm_public_claim_word(3);
    relation vm_public_claim_byte(3);
    relation relation_challenge_word(5);
    relation verifier_input_word(5);
    relation wire(6);

    fn vm_public_logup_input(
        value,
        row_mask, claim_word_mask, claim_byte_mask, challenge_mask,
        claimed_sum_mask, selector_mask, circuit_id, node_id, use_count,
        source_index_0, source_index_1, shared_relation_sum_mask,
        segment_active, claim_scope, verifier_id, challenge_scope, claimed_sum_kind,
        shared_relation_sum_kind,
    ) {
        let witness_mask = row_mask - selector_mask;

        constrain enabler - row_mask;
        constrain witness_mask * (1 - segment_active) * value;
        constrain selector!(selector_mask, VmPublicLogupInputSource::SegmentSelector) * (value - segment_active);

        consume(segment_active * input!(claim_word_mask,
            VmPublicLogupInputSource::ClaimWord { index: u32 }
            => { source_index: [index, 0] }
        )) vm_public_claim_word(
            claim_scope, source_index_0, value,
        );
        consume(segment_active * input!(claim_byte_mask,
            VmPublicLogupInputSource::ClaimByte { word_index: u32, byte_index: u32 }
            => { source_index: [word_index, byte_index] }
        )) vm_public_claim_byte(
            source_index_0, source_index_1, value,
        );
        consume(segment_active * input!(challenge_mask,
            VmPublicLogupInputSource::RelationChallengeWord { challenge: u32, word_index: u32 }
            => { source_index: [challenge, word_index] }
        )) relation_challenge_word(
            verifier_id, challenge_scope, source_index_0, source_index_1, value,
        );
        consume(segment_active * input!(claimed_sum_mask,
            VmPublicLogupInputSource::ClaimedSumWord { item_index: u32, limb_index: u32 }
            => { source_index: [item_index, limb_index] }
        )) verifier_input_word(
            verifier_id, claimed_sum_kind, source_index_0, source_index_1, value,
        );
        consume(segment_active * input!(shared_relation_sum_mask,
            VmPublicLogupInputSource::SharedRelationSumWord { limb_index: u32 }
            => { source_index: [0, limb_index] }
        )) verifier_input_word(
            verifier_id, shared_relation_sum_kind, source_index_0, source_index_1, value,
        );
        emit(segment_active * row_mask * use_count) wire(
            circuit_id, node_id, value, 0, 0, 0,
        );

        return value;
    }
}

pub use component::air::{Component, Eval};

/// Materializes input values after proving that witness structure is canonical.
pub fn push_vm_public_logup_inputs(
    table: &mut VmPublicLogupInputTable,
    preprocessed: &VmPublicLogupInputPreprocessed,
    reference: &VmPublicLogupCircuit,
    witness: &VmPublicLogupCircuit,
    proof_kind: ProofKind,
) -> Result<(), VmPublicLogupInputError> {
    if reference.shape() != witness.shape()
        || reference.claimed_sum_count() != witness.claimed_sum_count()
        || reference.input_bindings() != witness.input_bindings()
    {
        return Err(VmPublicLogupInputError::InputLayoutMismatch);
    }
    if witness.input_bindings().len() != preprocessed.rows.len() {
        return Err(VmPublicLogupInputError::InputCountMismatch {
            expected: preprocessed.rows.len(),
            actual: witness.input_bindings().len(),
        });
    }
    let arena = witness.circuit().arena();
    let active = proof_kind == ProofKind::SegmentLeaf;
    for (row, binding) in preprocessed.rows.iter().zip(witness.input_bindings()) {
        if row.fixed.node_id != binding.node_id || row.source != binding.source {
            return Err(VmPublicLogupInputError::InputCoordinateMismatch {
                node_id: binding.node_id,
            });
        }
        let node_id = usize::try_from(binding.node_id).map_err(|_| {
            VmPublicLogupInputError::NodeIdDoesNotFitUsize {
                node_id: binding.node_id,
            }
        })?;
        let node = arena
            .nodes
            .get(node_id)
            .ok_or(VmPublicLogupInputError::NodeMissing {
                node_id: binding.node_id,
            })?;
        if node.op != Op::Input {
            return Err(VmPublicLogupInputError::BindingTargetsNonInput {
                node_id: binding.node_id,
            });
        }
        let limbs = node.value.to_m31_array();
        if limbs[1..].iter().any(|limb| limb.0 != 0) {
            return Err(VmPublicLogupInputError::InputIsNotBaseField {
                node_id: binding.node_id,
            });
        }
        let expected = if binding.source == VmPublicLogupInputSource::SegmentSelector {
            u32::from(active)
        } else if active {
            limbs[0].0
        } else {
            0
        };
        if limbs[0].0 != expected {
            return Err(VmPublicLogupInputError::InactiveInputIsNonZero {
                node_id: binding.node_id,
            });
        }
        table.activate(VmPublicLogupInputActivation { value: expected });
    }
    Ok(())
}

/// Invalid public-LogUp input layout or witness value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VmPublicLogupInputError {
    CircuitIdNotCanonical {
        circuit_id: u32,
    },
    RowCountOverflow,
    LogSizeOutOfRange {
        log_size: u32,
    },
    NodeIdDoesNotFitUsize {
        node_id: u32,
    },
    NodeMissing {
        node_id: u32,
    },
    BindingTargetsNonInput {
        node_id: u32,
    },
    UseCountNotCanonical {
        node_id: u32,
        use_count: u32,
    },
    DuplicateInputSource {
        source: VmPublicLogupInputSource,
    },
    ClaimIndexDoesNotFitUsize {
        index: u32,
    },
    ClaimIndexOutOfRange {
        index: usize,
        claim_word_count: usize,
    },
    ByteSourceIsNotU16 {
        word_index: u32,
    },
    ByteIndexOutOfRange {
        byte_index: u32,
    },
    UnexpectedChallenge {
        challenge: u32,
    },
    ChallengeWordOutOfRange {
        word_index: u32,
    },
    ClaimedSumIndexOutOfRange {
        item_index: u32,
    },
    ClaimedSumLimbOutOfRange {
        limb_index: u32,
    },
    SelectorCountMismatch {
        actual: usize,
    },
    InputCountMismatch {
        expected: usize,
        actual: usize,
    },
    InputLayoutMismatch,
    InputCoordinateMismatch {
        node_id: u32,
    },
    InputIsNotBaseField {
        node_id: u32,
    },
    InactiveInputIsNonZero {
        node_id: u32,
    },
}

impl fmt::Display for VmPublicLogupInputError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for VmPublicLogupInputError {}

#[cfg(test)]
mod tests {
    use crate::universal_relations::UniversalRelations;
    use num_traits::Zero;
    use prover::poseidon2_channel::Poseidon2M31Channel;
    use prover::relations::Relations;
    use rstest::rstest;
    use stwo::core::fields::qm31::SecureField;
    use stwo::core::pcs::TreeVec;
    use stwo::core::poly::circle::CanonicCoset;
    use stwo_constraint_framework::{FrameworkEval, assert_constraints_on_polys};

    use super::*;
    use crate::vm_public_claim::{canonical_vm_public_claim_words, tests as claim_tests};
    use crate::vm_public_logup_circuit::{
        VmPublicLogupChallengeWords, VmPublicLogupWitness, build_vm_public_logup_circuit,
        build_vm_public_logup_reference,
    };

    const CIRCUIT_ID: u32 = 37;

    fn circuits(kind: ProofKind) -> (VmPublicLogupCircuit, VmPublicLogupCircuit) {
        let shape = claim_tests::shape();
        let reference =
            build_vm_public_logup_reference(shape, 1).expect("fixture reference is representable");
        let active = kind == ProofKind::SegmentLeaf;
        let claim = if active {
            canonical_vm_public_claim_words(&claim_tests::public_data(), shape)
                .expect("fixture claim is canonical")
        } else {
            vec![M31Word::ZERO; shape.claim_word_count()]
        };
        let mut channel = Poseidon2M31Channel::default();
        let relations = Relations::draw(&mut channel);
        let challenges = if active {
            VmPublicLogupChallengeWords::from_relations(&relations)
        } else {
            VmPublicLogupChallengeWords::new(
                [M31Word::ZERO; CHALLENGE_WORDS as usize],
                [M31Word::ZERO; CHALLENGE_WORDS as usize],
                [M31Word::ZERO; CHALLENGE_WORDS as usize],
                [M31Word::ZERO; CHALLENGE_WORDS as usize],
            )
        };
        let claimed_sums = if active {
            vec![-claim_tests::public_data().logup_sum(&relations)]
        } else {
            vec![SecureField::zero()]
        };
        let witness = build_vm_public_logup_circuit(
            shape,
            1,
            VmPublicLogupWitness {
                segment_selector: active,
                claim_words: &claim,
                relation_challenges: challenges,
                claimed_sums: &claimed_sums,
                shared_relation_sum: SecureField::zero(),
            },
        )
        .expect("fixture circuit has safe selected denominators");
        (reference, witness)
    }

    fn assert_constraints(kind: ProofKind) {
        let (reference, witness) = circuits(kind);
        let preprocessing = VmPublicLogupInputPreprocessed::new(&reference, CIRCUIT_ID)
            .expect("fixture input layout is canonical");
        let mut table = VmPublicLogupInputTable::new();
        push_vm_public_logup_inputs(&mut table, &preprocessing, &reference, &witness, kind)
            .expect("fixture input values match their mode");
        let relations = UniversalRelations::dummy();
        let preprocessed = preprocessing.gen_columns();
        let trace = table.into_witness();
        let (interaction, claimed_sum) =
            gen_interaction_trace(&trace, &preprocessed, kind, &relations);
        let traces = TreeVec::new(vec![preprocessed, trace, interaction]);
        let trace_polys = traces.map_cols(|column| column.interpolate());
        let eval = eval(preprocessing.log_size(), kind, &relations);
        assert_constraints_on_polys(
            &trace_polys,
            CanonicCoset::new(preprocessing.log_size()),
            |row| {
                eval.evaluate(row);
            },
            claimed_sum,
        );
    }

    #[rstest]
    #[case::segment(ProofKind::SegmentLeaf)]
    #[case::binary(ProofKind::BinaryNode)]
    #[case::empty(ProofKind::EmptyLeaf)]
    fn every_universal_mode_satisfies_public_logup_input_constraints(#[case] kind: ProofKind) {
        assert_constraints(kind);
    }

    #[rstest]
    fn preprocessing_covers_every_circuit_input_exactly_once() {
        let (reference, _) = circuits(ProofKind::SegmentLeaf);
        let preprocessing = VmPublicLogupInputPreprocessed::new(&reference, CIRCUIT_ID)
            .expect("fixture input layout is canonical");
        assert_eq!(
            preprocessing.input_count(),
            reference.input_bindings().len()
        );
    }
}

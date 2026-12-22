//! Lowering and public anchors for the VM public-LogUp circuit.
//!
//! Shared multiplication, inverse, and linear-operation tables own arithmetic
//! rows and bind their fixed graph through preprocessing. Verifier anchors fix
//! constants and the zero global-sum output, while the dedicated input AIR owns
//! every input node.

use crate::circuit::CircuitTraces;
use crate::relations::RecursionRelations;
pub use crate::verifier_circuit::LoweringError as VmPublicLogupLoweringError;
use crate::vm_public_logup_circuit::VmPublicLogupCircuit;
use stwo::core::fields::qm31::SecureField;

/// Lowers one structurally validated zero-sum circuit into shared traces.
pub fn lower_vm_public_logup_circuit(
    traces: &mut CircuitTraces,
    circuit_id: u32,
    reference: &VmPublicLogupCircuit,
    witness: &VmPublicLogupCircuit,
) -> Result<(), VmPublicLogupLoweringError> {
    reference.lower(
        traces,
        circuit_id,
        witness,
        if reference.shape() != witness.shape() {
            VmPublicLogupLoweringError::ShapeMismatch
        } else {
            VmPublicLogupLoweringError::CountMismatch
        },
        VmPublicLogupLoweringError::NonzeroGlobalSum,
    )
}

/// Verifier contribution for constants and the zero output.
pub fn public_vm_public_logup_terms(
    circuit_id: u32,
    reference: &VmPublicLogupCircuit,
    relations: &RecursionRelations,
) -> Result<SecureField, VmPublicLogupLoweringError> {
    reference.public_terms(circuit_id, &relations.wire)
}

#[cfg(test)]
mod tests {
    use num_traits::Zero;
    use prover::poseidon2_channel::Poseidon2M31Channel;
    use prover::relations::Relations;
    use rstest::rstest;
    use stwo::core::fields::FieldExpOps;
    use stwo::core::fields::m31::M31;
    use stwo_constraint_framework::Relation;

    use super::*;
    use crate::control_air::SEGMENT_VERIFIER_ID;
    use crate::relation_challenge_air::{
        RelationChallengeRelations, VM_PUBLIC_LOGUP_CHALLENGE_SCOPE,
    };
    use crate::transcript_payload_air::{VerifierInputKind, VerifierInputRelations};
    use crate::vm_public_claim::{canonical_vm_public_claim_words, tests as claim_tests};
    use crate::vm_public_claim_input_air::{VM_PUBLIC_LOGUP_SCOPE, VmPublicClaimInputRelations};
    use crate::vm_public_logup_circuit::{
        VmPublicLogupChallengeWords, VmPublicLogupInputSource, VmPublicLogupWitness,
        build_vm_public_logup_circuit, build_vm_public_logup_reference,
    };
    use crate::vm_public_logup_input_air::{
        VmPublicLogupInputPreprocessed, VmPublicLogupInputTable,
        gen_interaction_trace as gen_input_interaction_trace, push_vm_public_logup_inputs,
    };
    use crate::wire::ProofKind;
    use crate::{linear_ops, qm31_inv, qm31_mul};

    const CIRCUIT_ID: u32 = 41;

    fn circuits(claimed_sum_delta: SecureField) -> (VmPublicLogupCircuit, VmPublicLogupCircuit) {
        let shape = claim_tests::shape();
        let reference =
            build_vm_public_logup_reference(shape, 1).expect("fixture reference is representable");
        let claim = canonical_vm_public_claim_words(&claim_tests::public_data(), shape)
            .expect("fixture claim is canonical");
        let mut channel = Poseidon2M31Channel::default();
        let vm_relations = Relations::draw(&mut channel);
        let claimed_sum = -claim_tests::public_data().logup_sum(&vm_relations) + claimed_sum_delta;
        let witness = build_vm_public_logup_circuit(
            shape,
            1,
            VmPublicLogupWitness {
                segment_selector: true,
                claim_words: &claim,
                relation_challenges: VmPublicLogupChallengeWords::from_relations(&vm_relations),
                claimed_sums: &[claimed_sum],
                shared_relation_sum: SecureField::zero(),
            },
        )
        .expect("fixture selected denominators are nonzero");
        (reference, witness)
    }

    fn circuit_relation_sum(mut channel: Poseidon2M31Channel) -> SecureField {
        let (reference, witness) = circuits(SecureField::zero());
        let circuit_relations = RecursionRelations::draw(&mut channel);
        let claim_relations = VmPublicClaimInputRelations::draw(&mut channel);
        let challenge_relations = RelationChallengeRelations::draw(&mut channel);
        let verifier_input_relations = VerifierInputRelations::draw(&mut channel);
        let input_preprocessing = VmPublicLogupInputPreprocessed::new(&reference, CIRCUIT_ID)
            .expect("reference input ownership is canonical");
        let mut input_table = VmPublicLogupInputTable::new();
        push_vm_public_logup_inputs(
            &mut input_table,
            &input_preprocessing,
            &reference,
            &witness,
            ProofKind::SegmentLeaf,
        )
        .expect("fixture public LogUp inputs materialize");
        let (_, input_sum) = gen_input_interaction_trace(
            &input_table.into_witness(),
            &input_preprocessing.gen_columns(),
            ProofKind::SegmentLeaf,
            &claim_relations,
            &challenge_relations,
            &verifier_input_relations,
            &circuit_relations,
        );

        let source_sum = input_source_terms(
            &witness,
            &claim_relations,
            &challenge_relations,
            &verifier_input_relations,
        );
        let mut traces = CircuitTraces::default();
        lower_vm_public_logup_circuit(&mut traces, CIRCUIT_ID, &reference, &witness)
            .expect("valid public LogUp circuit lowers");
        let traces = traces
            .into_air_traces()
            .expect("lowered public LogUp schedules fit their traces");
        let (_, mul_sum) = qm31_mul::gen_interaction_trace(
            &traces.qm31_mul,
            &traces.qm31_mul_preprocessed,
            ProofKind::SegmentLeaf,
            &circuit_relations,
        );
        let (_, inv_sum) = qm31_inv::gen_interaction_trace(
            &traces.qm31_inv,
            &traces.qm31_inv_preprocessed,
            ProofKind::SegmentLeaf,
            &circuit_relations,
        );
        let (_, linear_sum) = linear_ops::gen_interaction_trace(
            &traces.linear_ops,
            &traces.linear_ops_preprocessed,
            ProofKind::SegmentLeaf,
            &circuit_relations,
        );
        let public_sum = public_vm_public_logup_terms(CIRCUIT_ID, &reference, &circuit_relations)
            .expect("reference has a zero global output");
        input_sum + source_sum + mul_sum + inv_sum + linear_sum + public_sum
    }

    fn input_source_terms(
        circuit: &VmPublicLogupCircuit,
        claim_relations: &VmPublicClaimInputRelations,
        challenge_relations: &RelationChallengeRelations,
        verifier_input_relations: &VerifierInputRelations,
    ) -> SecureField {
        let arena = circuit.circuit().arena();
        circuit
            .input_bindings()
            .iter()
            .filter_map(|binding| {
                let value = arena.nodes[binding.node_id as usize].value.to_m31_array()[0];
                let denominator: SecureField = match binding.source {
                    VmPublicLogupInputSource::ClaimWord { index } => claim_relations
                        .claim_word
                        .combine(&[M31::from(VM_PUBLIC_LOGUP_SCOPE), M31::from(index), value]),
                    VmPublicLogupInputSource::ClaimByte {
                        word_index,
                        byte_index,
                    } => claim_relations.claim_byte.combine(&[
                        M31::from(word_index),
                        M31::from(byte_index),
                        value,
                    ]),
                    VmPublicLogupInputSource::RelationChallengeWord {
                        challenge,
                        word_index,
                    } => challenge_relations.word.combine(&[
                        M31::from(SEGMENT_VERIFIER_ID),
                        M31::from(VM_PUBLIC_LOGUP_CHALLENGE_SCOPE),
                        M31::from(challenge),
                        M31::from(word_index),
                        value,
                    ]),
                    VmPublicLogupInputSource::ClaimedSumWord {
                        item_index,
                        limb_index,
                    } => verifier_input_relations.input_word.combine(&[
                        M31::from(SEGMENT_VERIFIER_ID),
                        M31::from(VerifierInputKind::ClaimedSum.as_u32()),
                        M31::from(item_index),
                        M31::from(limb_index),
                        value,
                    ]),
                    VmPublicLogupInputSource::SharedRelationSumWord { limb_index } => {
                        verifier_input_relations.input_word.combine(&[
                            M31::from(SEGMENT_VERIFIER_ID),
                            M31::from(VerifierInputKind::SharedRelationSum.as_u32()),
                            M31::zero(),
                            M31::from(limb_index),
                            value,
                        ])
                    }
                    VmPublicLogupInputSource::SegmentSelector => return None,
                };
                Some(denominator.inverse())
            })
            .fold(SecureField::zero(), |sum, term| sum + term)
    }

    #[rstest]
    fn lowered_public_logup_relations_close_exactly() {
        assert_eq!(
            circuit_relation_sum(Poseidon2M31Channel::default()),
            SecureField::zero()
        );
    }

    #[rstest]
    fn public_logup_closure_is_challenge_independent() {
        use stwo::core::channel::Channel;

        let baseline = circuit_relation_sum(Poseidon2M31Channel::default());
        let mut changed = Poseidon2M31Channel::default();
        changed.mix_u32s(&[1]);
        assert_eq!(circuit_relation_sum(changed), baseline);
    }

    #[rstest]
    fn lowering_rejects_a_nonzero_global_sum() {
        let (reference, witness) = circuits(SecureField::from(M31::from(1)));
        assert_eq!(
            lower_vm_public_logup_circuit(
                &mut CircuitTraces::default(),
                CIRCUIT_ID,
                &reference,
                &witness,
            ),
            Err(VmPublicLogupLoweringError::NonzeroGlobalSum)
        );
    }
}

//! Lowering and public anchors for fixed PCS DEEP circuits.
//!
//! Shared arithmetic tables own every operation reachable from the designated
//! zero constraints and preprocessing fixes their graph. The input AIR
//! supplies tracked nodes, while verifier anchors fix constants and every zero
//! output.

use crate::circuit::CircuitTraces;
use crate::pcs_deep_circuit::PcsDeepCircuit;
use crate::relations::RecursionRelations;
pub use crate::verifier_circuit::LoweringError as PcsDeepLoweringError;
use stwo::core::fields::qm31::SecureField;

/// Lowers one structurally checked DEEP circuit into shared arithmetic traces.
pub fn lower_pcs_deep_circuit(
    traces: &mut CircuitTraces,
    circuit_id: u32,
    reference: &PcsDeepCircuit,
    witness: &PcsDeepCircuit,
) -> Result<(), PcsDeepLoweringError> {
    reference.lower(
        traces,
        circuit_id,
        witness,
        PcsDeepLoweringError::ProfileMismatch,
        PcsDeepLoweringError::NonzeroConstraintOutput,
    )
}

/// Verifier contribution for constants and zero outputs.
pub fn public_pcs_deep_terms(
    circuit_id: u32,
    reference: &PcsDeepCircuit,
    relations: &RecursionRelations,
) -> Result<SecureField, PcsDeepLoweringError> {
    reference.public_terms(circuit_id, &relations.wire)
}

#[cfg(test)]
mod tests {
    use air::digest::M31Word;
    use num_traits::One;
    use num_traits::Zero;
    use prover::poseidon2_channel::Poseidon2M31Channel;
    use stwo::core::circle::CirclePointIndex;
    use stwo::core::fields::FieldExpOps;
    use stwo::core::fields::m31::BaseField;
    use stwo::core::fields::m31::M31;
    use stwo_constraint_framework::Relation;

    use super::*;
    use crate::control_air::{
        LEFT_RECURSION_VERIFIER_ID, POSEIDON2_VERIFIER_ID, RIGHT_RECURSION_VERIFIER_ID,
        SEGMENT_VERIFIER_ID,
    };
    use crate::pcs_deep_circuit::{
        PcsDeepInputSource, PcsDeepProfile, PcsDeepWitness, build_pcs_deep_circuit,
        build_pcs_deep_reference,
    };
    use crate::pcs_deep_input_air::{
        PcsDeepCircuitLane, PcsDeepInputPreprocessed, PcsDeepInputTable, PcsDeepRelations,
        gen_interaction_trace as gen_input_interaction_trace, push_pcs_deep_inputs,
    };
    use crate::query_position_air::{QueryPositionKind, QueryPositionRelations};
    use crate::trace_merkle_air::TraceMerkleRelations;
    use crate::transcript_payload_air::{VerifierInputKind, VerifierInputRelations};
    use crate::verifier_randomness_air::{VerifierRandomnessKind, VerifierRandomnessRelations};
    use crate::wire::ProofKind;
    use crate::{linear_ops, qm31_inv, qm31_mul};

    const CIRCUIT_IDS: [u32; 4] = [201, 202, 203, 204];

    struct CircuitSet {
        segment: PcsDeepCircuit,
        poseidon2: PcsDeepCircuit,
        left: PcsDeepCircuit,
        right: PcsDeepCircuit,
    }

    impl CircuitSet {
        fn lanes(&self) -> [PcsDeepCircuitLane<'_>; 4] {
            [
                PcsDeepCircuitLane {
                    verifier_id: SEGMENT_VERIFIER_ID,
                    circuit_id: CIRCUIT_IDS[0],
                    circuit: &self.segment,
                },
                PcsDeepCircuitLane {
                    verifier_id: POSEIDON2_VERIFIER_ID,
                    circuit_id: CIRCUIT_IDS[1],
                    circuit: &self.poseidon2,
                },
                PcsDeepCircuitLane {
                    verifier_id: LEFT_RECURSION_VERIFIER_ID,
                    circuit_id: CIRCUIT_IDS[2],
                    circuit: &self.left,
                },
                PcsDeepCircuitLane {
                    verifier_id: RIGHT_RECURSION_VERIFIER_ID,
                    circuit_id: CIRCUIT_IDS[3],
                    circuit: &self.right,
                },
            ]
        }
    }

    fn profile() -> PcsDeepProfile {
        PcsDeepProfile::new(
            vec![vec![4]],
            vec![vec![vec![CirclePointIndex::zero()]]],
            5,
            1,
        )
        .expect("fixture DEEP profile is valid")
    }

    fn reference_set(profile: &PcsDeepProfile) -> CircuitSet {
        CircuitSet {
            segment: build_pcs_deep_reference(profile).expect("segment reference is valid"),
            poseidon2: build_pcs_deep_reference(profile).expect("Poseidon2 reference is valid"),
            left: build_pcs_deep_reference(profile).expect("left reference is valid"),
            right: build_pcs_deep_reference(profile).expect("right reference is valid"),
        }
    }

    fn active_circuit(profile: &PcsDeepProfile, answer_delta: SecureField) -> PcsDeepCircuit {
        let sampled = [SecureField::zero()];
        let queried = [BaseField::zero()];
        let queries = [M31Word::from(3_u16)];
        let answers = [answer_delta];
        build_pcs_deep_circuit(
            profile,
            PcsDeepWitness {
                active: true,
                sampled_values: &sampled,
                queried_values: &queried,
                oods_seed: [17_u32, 29, 43, 71]
                    .map(|word| M31Word::try_from(word).expect("fixture word is canonical")),
                deep_randomness: [
                    M31Word::from(1_u16),
                    M31Word::ZERO,
                    M31Word::ZERO,
                    M31Word::ZERO,
                ],
                raw_queries: &queries,
                answers: &answers,
            },
        )
        .expect("fixture circuit denominators are nonzero")
    }

    fn segment_witness_set(profile: &PcsDeepProfile, answer_delta: SecureField) -> CircuitSet {
        CircuitSet {
            segment: active_circuit(profile, answer_delta),
            poseidon2: active_circuit(profile, SecureField::zero()),
            left: build_pcs_deep_reference(profile).expect("left reference is valid"),
            right: build_pcs_deep_reference(profile).expect("right reference is valid"),
        }
    }

    #[test]
    fn lowering_rejects_a_changed_first_fri_answer() {
        let profile = profile();
        let reference = build_pcs_deep_reference(&profile).expect("reference is valid");
        let witness = active_circuit(&profile, SecureField::one());
        assert_eq!(
            lower_pcs_deep_circuit(
                &mut CircuitTraces::default(),
                CIRCUIT_IDS[0],
                &reference,
                &witness,
            ),
            Err(PcsDeepLoweringError::NonzeroConstraintOutput)
        );
    }

    #[test]
    fn lowered_deep_relations_close_exactly() {
        let profile = profile();
        let references = reference_set(&profile);
        let witnesses = segment_witness_set(&profile, SecureField::zero());
        let preprocessing = PcsDeepInputPreprocessed::new(references.lanes())
            .expect("references own every circuit input");
        let mut input_table = PcsDeepInputTable::new();
        push_pcs_deep_inputs(
            &mut input_table,
            &preprocessing,
            references.lanes(),
            witnesses.lanes(),
            ProofKind::SegmentLeaf,
        )
        .expect("segment witness matches the universal input layout");

        let mut channel = Poseidon2M31Channel::default();
        let verifier_input_relations = VerifierInputRelations::draw(&mut channel);
        let trace_relations = TraceMerkleRelations::draw(&mut channel);
        let randomness_relations = VerifierRandomnessRelations::draw(&mut channel);
        let query_relations = QueryPositionRelations::draw(&mut channel);
        let deep_relations = PcsDeepRelations::draw(&mut channel);
        let circuit_relations = RecursionRelations::draw(&mut channel);
        let (_, input_sum) = gen_input_interaction_trace(
            &input_table.into_witness(),
            &preprocessing.gen_columns(),
            ProofKind::SegmentLeaf,
            &verifier_input_relations,
            &trace_relations,
            &randomness_relations,
            &query_relations,
            &deep_relations,
            &circuit_relations,
        );
        let semantic_sum = semantic_source_terms(
            SEGMENT_VERIFIER_ID,
            &witnesses.segment,
            &verifier_input_relations,
            &trace_relations,
            &randomness_relations,
            &query_relations,
            &deep_relations,
        ) + semantic_source_terms(
            crate::control_air::POSEIDON2_VERIFIER_ID,
            &witnesses.poseidon2,
            &verifier_input_relations,
            &trace_relations,
            &randomness_relations,
            &query_relations,
            &deep_relations,
        );

        let mut traces = CircuitTraces::default();
        lower_pcs_deep_circuit(
            &mut traces,
            CIRCUIT_IDS[0],
            &references.segment,
            &witnesses.segment,
        )
        .expect("valid segment DEEP circuit lowers");
        lower_pcs_deep_circuit(
            &mut traces,
            CIRCUIT_IDS[1],
            &references.poseidon2,
            &witnesses.poseidon2,
        )
        .expect("valid Poseidon2 DEEP circuit lowers");
        let traces = traces
            .into_air_traces()
            .expect("lowered PCS DEEP schedules fit their traces");
        let (_, mul_sum) = qm31_mul::gen_interaction_trace(
            &traces.qm31_mul,
            &traces.qm31_mul_preprocessed,
            ProofKind::SegmentLeaf,
            &circuit_relations,
        );
        let (_, inverse_sum) = qm31_inv::gen_interaction_trace(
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
        let public_sum =
            public_pcs_deep_terms(CIRCUIT_IDS[0], &references.segment, &circuit_relations)
                .expect("segment reference outputs are zero")
                + public_pcs_deep_terms(CIRCUIT_IDS[1], &references.poseidon2, &circuit_relations)
                    .expect("Poseidon2 reference outputs are zero");
        assert!(
            (input_sum + semantic_sum + mul_sum + inverse_sum + linear_sum + public_sum).is_zero()
        );
    }

    fn semantic_source_terms(
        verifier_id: u32,
        circuit: &PcsDeepCircuit,
        verifier_input_relations: &VerifierInputRelations,
        trace_relations: &TraceMerkleRelations,
        randomness_relations: &VerifierRandomnessRelations,
        query_relations: &QueryPositionRelations,
        deep_relations: &PcsDeepRelations,
    ) -> SecureField {
        let arena = circuit.circuit().arena();
        circuit
            .input_bindings()
            .iter()
            .fold(SecureField::zero(), |sum, binding| {
                let value = arena.nodes[binding.node_id as usize].value.to_m31_array()[0];
                let term = match binding.source {
                    PcsDeepInputSource::ActiveSelector => return sum,
                    PcsDeepInputSource::SampledValueWord { sample, word } => inverse_term(
                        &verifier_input_relations.input_word,
                        &[
                            M31::from(verifier_id),
                            M31::from(VerifierInputKind::SampledValue.as_u32()),
                            M31::from(sample),
                            M31::from(word),
                            value,
                        ],
                    ),
                    PcsDeepInputSource::QueriedValue {
                        tree,
                        column,
                        query,
                    } => inverse_term(
                        &trace_relations.value,
                        &[
                            M31::from(verifier_id),
                            M31::from(tree),
                            M31::from(column),
                            M31::from(query),
                            value,
                        ],
                    ),
                    PcsDeepInputSource::OodsSeedWord { word } => inverse_term(
                        &randomness_relations.word,
                        &[
                            M31::from(verifier_id),
                            M31::from(VerifierRandomnessKind::OodsPoint.as_u32()),
                            M31::from(0),
                            M31::from(word),
                            value,
                        ],
                    ),
                    PcsDeepInputSource::DeepRandomnessWord { word } => inverse_term(
                        &randomness_relations.word,
                        &[
                            M31::from(verifier_id),
                            M31::from(VerifierRandomnessKind::DeepRandomness.as_u32()),
                            M31::from(0),
                            M31::from(word),
                            value,
                        ],
                    ),
                    PcsDeepInputSource::QueryBit { query, bit } => inverse_term(
                        &query_relations.bit_value,
                        &[
                            M31::from(verifier_id),
                            M31::from(query),
                            M31::from(bit),
                            value,
                        ],
                    ),
                    PcsDeepInputSource::QueryPosition { query } => inverse_term(
                        &query_relations.position,
                        &[
                            M31::from(verifier_id),
                            M31::from(QueryPositionKind::Deep.as_u32()),
                            M31::from(0),
                            M31::from(query),
                            value,
                            M31::from(0),
                        ],
                    ),
                    PcsDeepInputSource::AnswerWord { query, word } => -inverse_term(
                        &deep_relations.answer_word,
                        &[
                            M31::from(verifier_id),
                            M31::from(query),
                            M31::from(word),
                            value,
                        ],
                    ),
                };
                sum + term
            })
    }

    fn inverse_term<R: Relation<M31, SecureField>>(relation: &R, values: &[M31]) -> SecureField {
        let denominator: SecureField = relation.combine(values);
        denominator.inverse()
    }
}

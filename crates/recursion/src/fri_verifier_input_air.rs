//! AIR ownership for fixed FRI-verifier circuit inputs.
//!
//! Trusted preprocessing assigns every tracked base-field input node to one
//! verifier lane and semantic source. Active lanes consume the DEEP answer,
//! authenticated FRI words, transcript alphas and coefficients, canonical
//! query bits, and routed positions. Every input then emits its exact circuit
//! wire multiplicity into the shared arithmetic relations.

use stwo::core::ColumnVec;
use stwo::core::fields::m31::BaseField;
use stwo::prover::backend::simd::SimdBackend;
use stwo::prover::poly::BitReversedOrder;
use stwo::prover::poly::circle::CircleEvaluation;
use stwo_constraint_framework::preprocessed_columns::PreProcessedColumnId;

use super::control_air::{POSEIDON2_VERIFIER_ID, SEGMENT_VERIFIER_ID};
use super::fixed_columns::fixed_columns;
use super::fri_verifier_circuit::{FriVerifierCircuit, FriVerifierProfile};
use super::protocol::{M31_BITS, SECURE_WORD_COUNT};
use super::query_position_air::QueryPositionKind;
use super::transcript_payload_air::VerifierInputKind;
use super::verifier_randomness_air::VerifierRandomnessKind;
use super::wire::ProofKind;
use crate::input_lanes::{self, InputRow, LaneSource, validate_index};
use crate::verifier_circuit::InputSource;

/// Scalar fields exported by the trusted FRI route adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum FriVerifierRouteField {
    Position = 1,
    Offset = 2,
}

impl FriVerifierRouteField {
    pub const fn as_u32(self) -> u32 {
        self as u32
    }
}

pub type FriVerifierCircuitLane<'a> = input_lanes::Lane<'a, FriVerifierCircuit>;
pub type FriVerifierInputError = input_lanes::InputError<FriVerifierInputSource>;

/// Verifier-owned input-node layout for both segment lanes and two child lanes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FriVerifierInputPreprocessed {
    log_size: u32,
    rows: Vec<InputRow<FriVerifierInputSource>>,
}

impl FriVerifierInputPreprocessed {
    pub fn new(lanes: [FriVerifierCircuitLane<'_>; 4]) -> Result<Self, FriVerifierInputError> {
        let (log_size, rows) = input_lanes::preprocess(lanes)?;
        Ok(Self { log_size, rows })
    }

    pub const fn log_size(&self) -> u32 {
        self.log_size
    }

    pub fn row_count(&self) -> usize {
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

impl LaneSource<FriVerifierProfile> for FriVerifierInputSource {
    const SELECTOR: Self = Self::ActiveSelector;

    fn validate(self, profile: &FriVerifierProfile) -> Result<(), FriVerifierInputError> {
        match self {
            Self::ActiveSelector => Ok(()),
            Self::DeepAnswerWord { query, word } => {
                validate_index("query", query, profile.query_count())?;
                validate_index("secure word", word, SECURE_WORD_COUNT)?;
                Ok(())
            }
            Self::AuthenticatedValueWord {
                layer,
                query,
                offset,
                word,
            } => {
                let layer_index = validate_index("FRI layer", layer, profile.layer_count())?;
                validate_index("query", query, profile.query_count())?;
                validate_index("FRI offset", offset, profile.fold_widths()[layer_index])?;
                validate_index("secure word", word, SECURE_WORD_COUNT)?;
                Ok(())
            }
            Self::FriAlphaWord { layer, word } => {
                validate_index("FRI layer", layer, profile.layer_count())?;
                validate_index("secure word", word, SECURE_WORD_COUNT)?;
                Ok(())
            }
            Self::QueryBit { query, bit } => {
                validate_index("query", query, profile.query_count())?;
                validate_index("query bit", bit, M31_BITS)?;
                Ok(())
            }
            Self::FriPosition { layer, query } | Self::FriOffset { layer, query } => {
                validate_index("FRI layer", layer, profile.layer_count())?;
                validate_index("query", query, profile.query_count())?;
                Ok(())
            }
            Self::LastLayerPosition { query } => {
                validate_index("query", query, profile.query_count())?;
                Ok(())
            }
            Self::LastLayerCoefficientWord { coefficient, word } => {
                validate_index(
                    "last-layer coefficient",
                    coefficient,
                    profile.last_layer_coefficient_count(),
                )?;
                validate_index("secure word", word, SECURE_WORD_COUNT)?;
                Ok(())
            }
        }
    }

    fn expected(profile: &FriVerifierProfile) -> Result<usize, FriVerifierInputError> {
        let secure = |count: usize| {
            count
                .checked_mul(SECURE_WORD_COUNT)
                .ok_or(FriVerifierInputError::RowCountOverflow)
        };
        let authenticated = profile
            .fold_widths()
            .iter()
            .try_fold(0_usize, |sum, width| {
                profile
                    .query_count()
                    .checked_mul(*width)
                    .and_then(|count| count.checked_mul(SECURE_WORD_COUNT))
                    .and_then(|count| sum.checked_add(count))
                    .ok_or(FriVerifierInputError::RowCountOverflow)
            })?;
        1_usize
            .checked_add(secure(profile.query_count())?)
            .and_then(|count| count.checked_add(authenticated))
            .and_then(|count| {
                secure(profile.layer_count())
                    .ok()
                    .and_then(|v| count.checked_add(v))
            })
            .and_then(|count| {
                profile
                    .query_count()
                    .checked_mul(M31_BITS)
                    .and_then(|v| count.checked_add(v))
            })
            .and_then(|count| {
                profile
                    .layer_count()
                    .checked_mul(profile.query_count())
                    .and_then(|v| v.checked_mul(2))
                    .and_then(|v| count.checked_add(v))
            })
            .and_then(|count| count.checked_add(profile.query_count()))
            .and_then(|count| {
                secure(profile.last_layer_coefficient_count())
                    .ok()
                    .and_then(|v| count.checked_add(v))
            })
            .ok_or(FriVerifierInputError::RowCountOverflow)
    }

    fn fixed(self, verifier_id: u32, circuit_id: u32, node_id: u32, use_count: u32) -> Self::Row {
        let segment_mask = u32::from(matches!(
            verifier_id,
            SEGMENT_VERIFIER_ID | POSEIDON2_VERIFIER_ID
        ));
        FriVerifierInputFixedRow {
            row_mask: 1,
            segment_mask,
            binary_mask: 1 - segment_mask,
            verifier_id,
            circuit_id,
            node_id,
            use_count,
            ..self.source_row()
        }
    }
}

stwo_macros::define_air_fns! {
    max_degree: 3,
    embedded: [],
    embedded_component: true,
    embedded_enabler_boolean: false,
    embedded_relations: crate::universal_relations::UniversalRelations,
    logup_batch: 2,
    embedded_preprocessed: {
        row_mask: "recursion_fri_verifier_input_row_mask",
        segment_mask: "recursion_fri_verifier_input_segment_mask",
        binary_mask: "recursion_fri_verifier_input_binary_mask",
        deep_answer_mask: "recursion_fri_verifier_input_deep_answer_mask",
        authenticated_value_mask: "recursion_fri_verifier_input_authenticated_value_mask",
        alpha_mask: "recursion_fri_verifier_input_alpha_mask",
        query_bit_mask: "recursion_fri_verifier_input_query_bit_mask",
        fri_position_mask: "recursion_fri_verifier_input_fri_position_mask",
        fri_offset_mask: "recursion_fri_verifier_input_fri_offset_mask",
        last_position_mask: "recursion_fri_verifier_input_last_position_mask",
        coefficient_mask: "recursion_fri_verifier_input_coefficient_mask",
        selector_mask: "recursion_fri_verifier_input_selector_mask",
        verifier_id: "recursion_fri_verifier_input_verifier_id",
        circuit_id: "recursion_fri_verifier_input_circuit_id",
        node_id: "recursion_fri_verifier_input_node_id",
        use_count: "recursion_fri_verifier_input_use_count",
        source_index: ["recursion_fri_verifier_input_source_index_{}"; 4],
    },
    embedded_proof_kind: crate::wire::ProofKind,
    embedded_params: {
        segment_active: u32::from(proof_kind == ProofKind::SegmentLeaf),
        binary_active: u32::from(proof_kind == ProofKind::BinaryNode),
        fri_alpha_kind: VerifierRandomnessKind::FriAlpha.as_u32(),
        fri_fold_kind: QueryPositionKind::FriFold.as_u32(),
        last_layer_kind: QueryPositionKind::LastLayer.as_u32(),
        position_field: FriVerifierRouteField::Position.as_u32(),
        offset_field: FriVerifierRouteField::Offset.as_u32(),
        coefficient_kind: VerifierInputKind::LastLayerCoefficient.as_u32(),
    },

    relation verifier_input_word(5);
    relation verifier_randomness_word(5);
    relation query_bit_value(4);
    relation pcs_deep_answer_word(4);
    relation fri_merkle_value_word(6);
    relation fri_verifier_route_word(6);
    relation wire(6);

    fn fri_verifier_input(
        value,
        row_mask, segment_mask, binary_mask, deep_answer_mask,
        authenticated_value_mask, alpha_mask, query_bit_mask, fri_position_mask,
        fri_offset_mask, last_position_mask, coefficient_mask, selector_mask,
        verifier_id, circuit_id, node_id, use_count,
        source_index_0, source_index_1, source_index_2, source_index_3,
        segment_active, binary_active, fri_alpha_kind, fri_fold_kind,
        last_layer_kind, position_field, offset_field, coefficient_kind,
    ) {
        let active = segment_mask * segment_active + binary_mask * binary_active;
        let witness_mask = row_mask - selector_mask;

        constrain enabler - row_mask;
        constrain witness_mask * (1 - active) * value;
        constrain selector!(selector_mask, FriVerifierInputSource::ActiveSelector) * (value - active);

        consume(active * input!(deep_answer_mask,
            FriVerifierInputSource::DeepAnswerWord { query: u32, word: u32 }
            => { source_index: [query, word, 0, 0] }
        )) pcs_deep_answer_word(
            verifier_id, source_index_0, source_index_1, value,
        );
        consume(active * input!(authenticated_value_mask,
            FriVerifierInputSource::AuthenticatedValueWord { layer: u32, query: u32, offset: u32, word: u32 }
            => { source_index: [layer, query, offset, word] }
        )) fri_merkle_value_word(
            verifier_id, source_index_0, source_index_1,
            source_index_2, source_index_3, value,
        );
        consume(active * input!(alpha_mask,
            FriVerifierInputSource::FriAlphaWord { layer: u32, word: u32 }
            => { source_index: [layer, word, 0, 0] }
        )) verifier_randomness_word(
            verifier_id, fri_alpha_kind, source_index_0, source_index_1, value,
        );
        consume(active * input!(query_bit_mask,
            FriVerifierInputSource::QueryBit { query: u32, bit: u32 }
            => { source_index: [query, bit, 0, 0] }
        )) query_bit_value(
            verifier_id, source_index_0, source_index_1, value,
        );
        consume(active * input!(fri_position_mask,
            FriVerifierInputSource::FriPosition { layer: u32, query: u32 }
            => { source_index: [layer, query, 0, 0] }
        )) fri_verifier_route_word(
            verifier_id, fri_fold_kind, source_index_0, source_index_1,
            position_field, value,
        );
        consume(active * input!(fri_offset_mask,
            FriVerifierInputSource::FriOffset { layer: u32, query: u32 }
            => { source_index: [layer, query, 0, 0] }
        )) fri_verifier_route_word(
            verifier_id, fri_fold_kind, source_index_0, source_index_1,
            offset_field, value,
        );
        consume(active * input!(last_position_mask,
            FriVerifierInputSource::LastLayerPosition { query: u32 }
            => { source_index: [query, 0, 0, 0] }
        )) fri_verifier_route_word(
            verifier_id, last_layer_kind, 0, source_index_0, position_field, value,
        );
        consume(active * input!(coefficient_mask,
            FriVerifierInputSource::LastLayerCoefficientWord { coefficient: u32, word: u32 }
            => { source_index: [coefficient, word, 0, 0] }
        )) verifier_input_word(
            verifier_id, coefficient_kind, source_index_0, source_index_1, value,
        );
        emit(active * use_count) wire(circuit_id, node_id, value, 0, 0, 0);

        return value;
    }
}

pub use component::air::{Component, Eval};

/// Materializes every lane after checking fixed circuit and mode assignments.
pub fn push_fri_verifier_inputs(
    table: &mut FriVerifierInputTable,
    preprocessed: &FriVerifierInputPreprocessed,
    references: [FriVerifierCircuitLane<'_>; 4],
    witnesses: [FriVerifierCircuitLane<'_>; 4],
    proof_kind: ProofKind,
) -> Result<(), FriVerifierInputError> {
    input_lanes::push_inputs(
        &preprocessed.rows,
        references,
        witnesses,
        proof_kind,
        |value| table.activate(FriVerifierInputActivation { value }),
    )
}

#[cfg(test)]
mod tests {
    use crate::universal_relations::UniversalRelations;
    use num_traits::Zero;
    use rstest::rstest;
    use stwo::core::fields::qm31::SecureField;
    use stwo::core::pcs::TreeVec;
    use stwo_constraint_framework::{FrameworkEval, assert_constraints_on_polys};

    use stwo::core::poly::circle::CanonicCoset;

    use super::*;
    use crate::control_air::{LEFT_RECURSION_VERIFIER_ID, RIGHT_RECURSION_VERIFIER_ID};
    use crate::fri_verifier_circuit::{
        FriVerifierProfile, FriVerifierWitness, build_fri_verifier_circuit,
        build_fri_verifier_reference,
    };
    use air::digest::M31Word;

    const CIRCUIT_IDS: [u32; 4] = [301, 302, 303, 304];

    struct CircuitSet {
        segment: FriVerifierCircuit,
        poseidon2: FriVerifierCircuit,
        left: FriVerifierCircuit,
        right: FriVerifierCircuit,
    }

    impl CircuitSet {
        fn lanes(&self) -> [FriVerifierCircuitLane<'_>; 4] {
            [
                FriVerifierCircuitLane {
                    verifier_id: SEGMENT_VERIFIER_ID,
                    circuit_id: CIRCUIT_IDS[0],
                    circuit: &self.segment,
                },
                FriVerifierCircuitLane {
                    verifier_id: POSEIDON2_VERIFIER_ID,
                    circuit_id: CIRCUIT_IDS[1],
                    circuit: &self.poseidon2,
                },
                FriVerifierCircuitLane {
                    verifier_id: LEFT_RECURSION_VERIFIER_ID,
                    circuit_id: CIRCUIT_IDS[2],
                    circuit: &self.left,
                },
                FriVerifierCircuitLane {
                    verifier_id: RIGHT_RECURSION_VERIFIER_ID,
                    circuit_id: CIRCUIT_IDS[3],
                    circuit: &self.right,
                },
            ]
        }
    }

    fn profile() -> FriVerifierProfile {
        FriVerifierProfile::new(4, 1, 1, vec![4], 1).expect("fixture FRI profile is valid")
    }

    fn inactive_set(profile: &FriVerifierProfile) -> CircuitSet {
        CircuitSet {
            segment: build_fri_verifier_reference(profile).expect("segment reference is valid"),
            poseidon2: build_fri_verifier_reference(profile).expect("Poseidon2 reference is valid"),
            left: build_fri_verifier_reference(profile).expect("left reference is valid"),
            right: build_fri_verifier_reference(profile).expect("right reference is valid"),
        }
    }

    /// The all-zero assignment satisfies every fold identity, so it doubles
    /// as a valid active witness with the same arena as the reference.
    fn active_circuit(profile: &FriVerifierProfile) -> FriVerifierCircuit {
        let deep_answers = vec![SecureField::zero(); profile.query_count()];
        let authenticated_values = profile
            .fold_widths()
            .iter()
            .map(|width| vec![SecureField::zero(); profile.query_count() * width])
            .collect::<Vec<_>>();
        let fri_alphas = vec![SecureField::zero(); profile.layer_count()];
        let raw_queries = vec![M31Word::ZERO; profile.query_count()];
        let fri_positions = profile
            .fold_widths()
            .iter()
            .map(|_| vec![M31Word::ZERO; profile.query_count()])
            .collect::<Vec<_>>();
        let fri_offsets = fri_positions.clone();
        let last_layer_positions = vec![M31Word::ZERO; profile.query_count()];
        let last_layer_coefficients =
            vec![SecureField::zero(); profile.last_layer_coefficient_count()];
        build_fri_verifier_circuit(
            profile,
            FriVerifierWitness {
                active: true,
                deep_answers: &deep_answers,
                authenticated_values: &authenticated_values,
                fri_alphas: &fri_alphas,
                raw_queries: &raw_queries,
                fri_positions: &fri_positions,
                fri_offsets: &fri_offsets,
                last_layer_positions: &last_layer_positions,
                last_layer_coefficients: &last_layer_coefficients,
            },
        )
        .expect("zero assignment defines a valid active circuit")
    }

    fn witness_set(profile: &FriVerifierProfile, kind: ProofKind) -> CircuitSet {
        CircuitSet {
            segment: if kind == ProofKind::SegmentLeaf {
                active_circuit(profile)
            } else {
                build_fri_verifier_reference(profile).expect("segment reference is valid")
            },
            poseidon2: if kind == ProofKind::SegmentLeaf {
                active_circuit(profile)
            } else {
                build_fri_verifier_reference(profile).expect("Poseidon2 reference is valid")
            },
            left: if kind == ProofKind::BinaryNode {
                active_circuit(profile)
            } else {
                build_fri_verifier_reference(profile).expect("left reference is valid")
            },
            right: if kind == ProofKind::BinaryNode {
                active_circuit(profile)
            } else {
                build_fri_verifier_reference(profile).expect("right reference is valid")
            },
        }
    }

    fn assert_constraints(kind: ProofKind) {
        let profile = profile();
        let references = inactive_set(&profile);
        let witnesses = witness_set(&profile, kind);
        let preprocessing = FriVerifierInputPreprocessed::new(references.lanes())
            .expect("fixture references own every input");
        let mut table = FriVerifierInputTable::new();
        push_fri_verifier_inputs(
            &mut table,
            &preprocessing,
            references.lanes(),
            witnesses.lanes(),
            kind,
        )
        .expect("fixture mode assignment is valid");
        let trace = table.into_witness();
        let preprocessed = preprocessing.gen_columns();
        let relations = UniversalRelations::dummy();
        let (interaction, claimed_sum) =
            gen_interaction_trace(&trace, &preprocessed, kind, &relations);
        let traces = TreeVec::new(vec![preprocessed, trace, interaction]);
        let polys = traces.map_cols(|column| column.interpolate());
        let eval = eval(preprocessing.log_size(), kind, &relations);
        assert_constraints_on_polys(
            &polys,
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
    fn every_universal_mode_satisfies_fri_input_constraints(#[case] kind: ProofKind) {
        assert_constraints(kind);
    }

    #[test]
    fn preprocessing_owns_every_tracked_input_once() {
        let profile = profile();
        let references = inactive_set(&profile);
        let preprocessing = FriVerifierInputPreprocessed::new(references.lanes())
            .expect("fixture references own every input");
        assert_eq!(
            preprocessing.row_count(),
            references
                .lanes()
                .iter()
                .map(|lane| lane.circuit.input_bindings().len())
                .sum()
        );
    }

    #[test]
    fn active_segment_inputs_cannot_be_reused_in_empty_mode() {
        let profile = profile();
        let references = inactive_set(&profile);
        let mut witnesses = inactive_set(&profile);
        witnesses.segment = active_circuit(&profile);
        let preprocessing = FriVerifierInputPreprocessed::new(references.lanes())
            .expect("fixture references own every input");
        let result = push_fri_verifier_inputs(
            &mut FriVerifierInputTable::new(),
            &preprocessing,
            references.lanes(),
            witnesses.lanes(),
            ProofKind::EmptyLeaf,
        );
        assert!(matches!(
            result,
            Err(FriVerifierInputError::InactiveInputIsNonZero {
                verifier_id: SEGMENT_VERIFIER_ID,
                ..
            })
        ));
    }

    #[test]
    fn authenticated_value_sources_are_typed_by_full_subset_coordinates() {
        let profile = profile();
        let references = inactive_set(&profile);
        let preprocessing = FriVerifierInputPreprocessed::new(references.lanes())
            .expect("fixture references own every input");
        let expected_per_lane: usize = profile
            .fold_widths()
            .iter()
            .map(|width| profile.query_count() * width * SECURE_WORD_COUNT)
            .sum();
        assert_eq!(
            preprocessing
                .rows
                .iter()
                .filter(|row| matches!(
                    row.source,
                    FriVerifierInputSource::AuthenticatedValueWord { .. }
                ))
                .count(),
            references.lanes().len() * expected_per_lane
        );
    }
}

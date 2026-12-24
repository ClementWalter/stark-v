//! AIR ownership for fixed PCS DEEP-circuit inputs and outputs.
//!
//! Trusted preprocessing assigns each tracked base-field node to one exact
//! verifier lane and semantic source. Active lanes consume transcript samples,
//! authenticated trace values, typed randomness, canonical query bits, and the
//! routed DEEP position. The claimed DEEP answer is exported word by word for
//! the first FRI fold, while every node emits its exact circuit-wire use count.

use stwo::core::ColumnVec;
use stwo::core::fields::m31::BaseField;
use stwo::prover::backend::simd::SimdBackend;
use stwo::prover::poly::BitReversedOrder;
use stwo::prover::poly::circle::CircleEvaluation;
use stwo_constraint_framework::preprocessed_columns::PreProcessedColumnId;

use super::control_air::{POSEIDON2_VERIFIER_ID, SEGMENT_VERIFIER_ID};
use super::fixed_columns::fixed_columns;
use super::pcs_deep_circuit::{PcsDeepCircuit, PcsDeepProfile};
use super::protocol::{M31_BITS, SECURE_WORD_COUNT};
use super::query_position_air::QueryPositionKind;
use super::transcript_payload_air::VerifierInputKind;
use super::verifier_randomness_air::VerifierRandomnessKind;
use super::wire::ProofKind;
use crate::input_lanes::{self, InputRow, LaneSource, validate_index};
use crate::verifier_circuit::InputSource;

pub type PcsDeepCircuitLane<'a> = input_lanes::Lane<'a, PcsDeepCircuit>;
pub type PcsDeepInputError = input_lanes::InputError<PcsDeepInputSource>;

/// Verifier-owned input-node layout for both segment lanes and two child lanes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PcsDeepInputPreprocessed {
    log_size: u32,
    rows: Vec<InputRow<PcsDeepInputSource>>,
}

impl PcsDeepInputPreprocessed {
    pub fn new(lanes: [PcsDeepCircuitLane<'_>; 4]) -> Result<Self, PcsDeepInputError> {
        let (log_size, rows) = input_lanes::preprocess(lanes)?;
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

impl LaneSource<PcsDeepProfile> for PcsDeepInputSource {
    const SELECTOR: Self = Self::ActiveSelector;

    fn validate(self, profile: &PcsDeepProfile) -> Result<(), PcsDeepInputError> {
        let word = |i| validate_index("secure word", i, SECURE_WORD_COUNT).map(|_| ());
        let query_id = |i| validate_index("query", i, profile.query_count()).map(|_| ());
        match self {
            Self::ActiveSelector => Ok(()),
            Self::SampledValueWord { sample, word: limb } => {
                validate_index("sample", sample, profile.sample_count())?;
                word(limb)
            }
            Self::QueriedValue {
                tree,
                column,
                query,
            } => {
                let tree = validate_index("tree", tree, profile.column_log_sizes().len())?;
                validate_index("column", column, profile.column_log_sizes()[tree].len())?;
                query_id(query)
            }
            Self::OodsSeedWord { word: limb } | Self::DeepRandomnessWord { word: limb } => {
                word(limb)
            }
            Self::QueryBit { query, bit } => {
                query_id(query)?;
                validate_index("query bit", bit, M31_BITS).map(|_| ())
            }
            Self::QueryPosition { query } => query_id(query),
            Self::AnswerWord { query, word: limb } => {
                query_id(query)?;
                word(limb)
            }
        }
    }

    fn expected(profile: &PcsDeepProfile) -> Result<usize, PcsDeepInputError> {
        let overflow = PcsDeepInputError::RowCountOverflow;
        let per_query = profile
            .column_count()
            .checked_add(M31_BITS + 1 + SECURE_WORD_COUNT)
            .ok_or(overflow.clone())?;
        let samples = profile
            .sample_count()
            .checked_mul(SECURE_WORD_COUNT)
            .ok_or(overflow.clone())?;
        profile
            .query_count()
            .checked_mul(per_query)
            .and_then(|n| n.checked_add(samples))
            .and_then(|n| n.checked_add(2 * SECURE_WORD_COUNT + 1))
            .ok_or(overflow)
    }

    fn fixed(self, verifier_id: u32, circuit_id: u32, node_id: u32, use_count: u32) -> Self::Row {
        let segment_mask = u32::from(matches!(
            verifier_id,
            SEGMENT_VERIFIER_ID | POSEIDON2_VERIFIER_ID
        ));
        PcsDeepInputFixedRow {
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
        row_mask: "recursion_pcs_deep_input_row_mask",
        segment_mask: "recursion_pcs_deep_input_segment_mask",
        binary_mask: "recursion_pcs_deep_input_binary_mask",
        sampled_value_mask: "recursion_pcs_deep_input_sampled_value_mask",
        queried_value_mask: "recursion_pcs_deep_input_queried_value_mask",
        oods_seed_mask: "recursion_pcs_deep_input_oods_seed_mask",
        deep_randomness_mask: "recursion_pcs_deep_input_deep_randomness_mask",
        query_bit_mask: "recursion_pcs_deep_input_query_bit_mask",
        query_position_mask: "recursion_pcs_deep_input_query_position_mask",
        answer_mask: "recursion_pcs_deep_input_answer_mask",
        selector_mask: "recursion_pcs_deep_input_selector_mask",
        verifier_id: "recursion_pcs_deep_input_verifier_id",
        circuit_id: "recursion_pcs_deep_input_circuit_id",
        node_id: "recursion_pcs_deep_input_node_id",
        use_count: "recursion_pcs_deep_input_use_count",
        source_index: ["recursion_pcs_deep_input_source_index_{}"; 3],
    },
    embedded_proof_kind: crate::wire::ProofKind,
    embedded_params: {
        segment_active: u32::from(proof_kind == ProofKind::SegmentLeaf),
        binary_active: u32::from(proof_kind == ProofKind::BinaryNode),
        sampled_value_kind: VerifierInputKind::SampledValue.as_u32(),
        oods_point_kind: VerifierRandomnessKind::OodsPoint.as_u32(),
        deep_randomness_kind: VerifierRandomnessKind::DeepRandomness.as_u32(),
        deep_position_kind: QueryPositionKind::Deep.as_u32(),
    },

    relation verifier_input_word(5);
    relation trace_query_value(5);
    relation verifier_randomness_word(5);
    relation query_bit_value(4);
    relation query_position(6);
    relation pcs_deep_answer_word(4);
    relation wire(6);

    fn pcs_deep_input(
        value,
        row_mask, segment_mask, binary_mask, sampled_value_mask, queried_value_mask,
        oods_seed_mask, deep_randomness_mask, query_bit_mask, query_position_mask,
        answer_mask, selector_mask, verifier_id, circuit_id, node_id, use_count,
        source_index_0, source_index_1, source_index_2,
        segment_active, binary_active, sampled_value_kind, oods_point_kind,
        deep_randomness_kind, deep_position_kind,
    ) {
        let active = segment_mask * segment_active + binary_mask * binary_active;
        let witness_mask = row_mask - selector_mask;

        constrain enabler - row_mask;
        constrain witness_mask * (1 - active) * value;
        constrain selector!(selector_mask, PcsDeepInputSource::ActiveSelector) * (value - active);

        consume(active * input!(sampled_value_mask,
            PcsDeepInputSource::SampledValueWord { sample: u32, word: u32 }
            => { source_index: [sample, word, 0] }
        )) verifier_input_word(
            verifier_id, sampled_value_kind, source_index_0, source_index_1, value,
        );
        consume(active * input!(queried_value_mask,
            PcsDeepInputSource::QueriedValue { tree: u32, column: u32, query: u32 }
            => { source_index: [tree, column, query] }
        )) trace_query_value(
            verifier_id, source_index_0, source_index_1, source_index_2, value,
        );
        consume(active * input!(oods_seed_mask,
            PcsDeepInputSource::OodsSeedWord { word: u32 }
            => { source_index: [0, word, 0] }
        )) verifier_randomness_word(
            verifier_id, oods_point_kind, source_index_0, source_index_1, value,
        );
        consume(active * input!(deep_randomness_mask,
            PcsDeepInputSource::DeepRandomnessWord { word: u32 }
            => { source_index: [0, word, 0] }
        )) verifier_randomness_word(
            verifier_id, deep_randomness_kind, source_index_0, source_index_1, value,
        );
        consume(active * input!(query_bit_mask,
            PcsDeepInputSource::QueryBit { query: u32, bit: u32 }
            => { source_index: [query, bit, 0] }
        )) query_bit_value(
            verifier_id, source_index_0, source_index_1, value,
        );
        consume(active * input!(query_position_mask,
            PcsDeepInputSource::QueryPosition { query: u32 }
            => { source_index: [query, 0, 0] }
        )) query_position(
            verifier_id, deep_position_kind, 0, source_index_0, value, 0,
        );
        emit(active * input!(answer_mask,
            PcsDeepInputSource::AnswerWord { query: u32, word: u32 }
            => { source_index: [query, word, 0] }
        )) pcs_deep_answer_word(
            verifier_id, source_index_0, source_index_1, value,
        );
        emit(active * use_count) wire(circuit_id, node_id, value, 0, 0, 0);

        return value;
    }
}

pub use component::air::{Component, Eval};

/// Materializes every lane after checking fixed circuit and mode assignments.
pub fn push_pcs_deep_inputs(
    table: &mut PcsDeepInputTable,
    preprocessed: &PcsDeepInputPreprocessed,
    references: [PcsDeepCircuitLane<'_>; 4],
    witnesses: [PcsDeepCircuitLane<'_>; 4],
    proof_kind: ProofKind,
) -> Result<(), PcsDeepInputError> {
    input_lanes::push_inputs(
        &preprocessed.rows,
        references,
        witnesses,
        proof_kind,
        |value| table.activate(PcsDeepInputActivation { value }),
    )
}

#[cfg(test)]
mod tests {
    use crate::universal_relations::UniversalRelations;
    use num_traits::Zero;
    use rstest::rstest;
    use stwo::core::circle::CirclePointIndex;
    use stwo::core::fields::qm31::SecureField;
    use stwo::core::pcs::TreeVec;
    use stwo_constraint_framework::{FrameworkEval, assert_constraints_on_polys};

    use stwo::core::poly::circle::CanonicCoset;

    use super::*;
    use crate::control_air::{LEFT_RECURSION_VERIFIER_ID, RIGHT_RECURSION_VERIFIER_ID};
    use crate::pcs_deep_circuit::{
        PcsDeepProfile, PcsDeepWitness, build_pcs_deep_circuit, build_pcs_deep_reference,
    };
    use air::digest::M31Word;

    const CIRCUIT_IDS: [u32; 4] = [101, 102, 103, 104];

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

    fn inactive_set(profile: &PcsDeepProfile) -> CircuitSet {
        CircuitSet {
            segment: build_pcs_deep_reference(profile).expect("segment reference is valid"),
            poseidon2: build_pcs_deep_reference(profile).expect("Poseidon2 reference is valid"),
            left: build_pcs_deep_reference(profile).expect("left reference is valid"),
            right: build_pcs_deep_reference(profile).expect("right reference is valid"),
        }
    }

    fn active_circuit(profile: &PcsDeepProfile) -> PcsDeepCircuit {
        let sampled = [SecureField::zero()];
        let queried = [BaseField::zero()];
        let queries = [M31Word::from(3_u16)];
        let answers = [SecureField::zero()];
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
        .expect("zero quotient defines a valid active circuit")
    }

    fn witness_set(profile: &PcsDeepProfile, kind: ProofKind) -> CircuitSet {
        CircuitSet {
            segment: if kind == ProofKind::SegmentLeaf {
                active_circuit(profile)
            } else {
                build_pcs_deep_reference(profile).expect("segment reference is valid")
            },
            poseidon2: if kind == ProofKind::SegmentLeaf {
                active_circuit(profile)
            } else {
                build_pcs_deep_reference(profile).expect("Poseidon2 reference is valid")
            },
            left: if kind == ProofKind::BinaryNode {
                active_circuit(profile)
            } else {
                build_pcs_deep_reference(profile).expect("left reference is valid")
            },
            right: if kind == ProofKind::BinaryNode {
                active_circuit(profile)
            } else {
                build_pcs_deep_reference(profile).expect("right reference is valid")
            },
        }
    }

    fn assert_constraints(kind: ProofKind) {
        let profile = profile();
        let references = inactive_set(&profile);
        let witnesses = witness_set(&profile, kind);
        let preprocessing = PcsDeepInputPreprocessed::new(references.lanes())
            .expect("fixture references own every input");
        let mut table = PcsDeepInputTable::new();
        push_pcs_deep_inputs(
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
    fn every_universal_mode_satisfies_deep_input_constraints(#[case] kind: ProofKind) {
        assert_constraints(kind);
    }

    #[test]
    fn preprocessing_owns_every_tracked_input_once() {
        let profile = profile();
        let references = inactive_set(&profile);
        let preprocessing = PcsDeepInputPreprocessed::new(references.lanes())
            .expect("fixture references own every input");
        assert_eq!(
            preprocessing.input_count(),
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
        let preprocessing = PcsDeepInputPreprocessed::new(references.lanes())
            .expect("fixture references own every input");
        let result = push_pcs_deep_inputs(
            &mut PcsDeepInputTable::new(),
            &preprocessing,
            references.lanes(),
            witnesses.lanes(),
            ProofKind::EmptyLeaf,
        );
        assert!(matches!(
            result,
            Err(PcsDeepInputError::InactiveInputIsNonZero {
                verifier_id: SEGMENT_VERIFIER_ID,
                ..
            })
        ));
    }

    #[rstest]
    #[case::mask(|row: &mut PcsDeepInputFixedRow| row.answer_mask = 0)]
    #[case::coordinate(|row: &mut PcsDeepInputFixedRow| row.source_index[0] += 1)]
    #[case::wire_uses(|row: &mut PcsDeepInputFixedRow| row.use_count += 1)]
    fn witness_checks_the_declared_source_row(#[case] change: fn(&mut PcsDeepInputFixedRow)) {
        let references = inactive_set(&profile());
        let mut schedule = PcsDeepInputPreprocessed::new(references.lanes()).unwrap();
        let answer = schedule
            .rows
            .iter_mut()
            .find(|row| matches!(row.source, PcsDeepInputSource::AnswerWord { .. }))
            .expect("DEEP exports an answer");
        let node_id = answer.fixed.node_id;
        change(&mut answer.fixed);
        assert_eq!(
            push_pcs_deep_inputs(
                &mut PcsDeepInputTable::new(),
                &schedule,
                references.lanes(),
                references.lanes(),
                ProofKind::EmptyLeaf,
            ),
            Err(PcsDeepInputError::PreprocessedCoordinateMismatch {
                verifier_id: SEGMENT_VERIFIER_ID,
                node_id,
            })
        );
    }

    #[test]
    fn answer_word_sources_are_typed_by_query_and_limb() {
        let profile = profile();
        let references = inactive_set(&profile);
        let preprocessing = PcsDeepInputPreprocessed::new(references.lanes())
            .expect("fixture references own every input");
        assert_eq!(
            preprocessing
                .rows
                .iter()
                .filter(|row| matches!(row.source, PcsDeepInputSource::AnswerWord { .. }))
                .count(),
            references.lanes().len() * SECURE_WORD_COUNT
        );
    }
}

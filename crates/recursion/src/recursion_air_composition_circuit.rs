//! Fixed recursion AIR composition circuit for child-proof verification.
//!
//! One graph evaluates all three universal proof-kind programs over shared
//! child inputs. Statement-bound one-hot selectors activate exactly one
//! equality, keeping the operation schedule independent of the child kind.

use core::fmt;

use air::digest::M31Word;
use num_traits::{One, Zero};
use stwo::core::fields::FieldExpOps;
use stwo::core::fields::m31::BaseField;
use stwo::core::fields::qm31::SecureField;

use crate::air_program::AirProgramError;
use crate::air_relation_parameters::{
    AirRelationParameterError, RELATION_CHALLENGE_WORD_COUNT, RelationChallengeCircuit,
    bind_relation_parameters,
};
use crate::oods_circuit::{OodsCircuitError, oods_point_from_seed};
use crate::protocol::{CanonicalTag, SECURE_WORD_COUNT};
use crate::recorder::Rec;
use crate::recursion_air_program::RecursionAirProgram;
use crate::roster::{UNIVERSAL_COMPONENT_COUNT, UniversalComponentLogSizes};
use crate::statement::{SPAN_STATEMENT_CANONICAL_WORDS, canonical_layout};
use crate::statement_input_air::{PARENT_STATEMENT_SCOPE, STATEMENT_WORD, statement_word_tuple};
use crate::universal_relations::{UNIVERSAL_RELATION_COUNT, UniversalRelations};
use crate::verifier_circuit::{InputBinding, VerifierCircuit};
use crate::wire::ProofKind;

/// Verifier relation that owns one recursion-composition input word.
pub use crate::vm_air_composition_input_air::RecursionAirCompositionInputSource;

/// Circuit node and the verifier source that supplies it.
pub type RecursionAirCompositionInputBinding = InputBinding<RecursionAirCompositionInputSource>;

/// Fixed child-composition circuit and its verifier-owned inputs.
pub type RecursionAirCompositionCircuit = VerifierCircuit<RecursionAirCompositionInputSource>;

/// Values for one recursion child AIR-composition check.
pub struct RecursionAirCompositionWitness<'a> {
    pub parent_binary_selector: bool,
    pub child_kind: ProofKind,
    pub statement_words: &'a [M31Word; SPAN_STATEMENT_CANONICAL_WORDS],
    pub sampled_values: &'a [SecureField],
    pub claimed_sums: &'a [SecureField],
    pub relation_challenges: &'a [[M31Word; RELATION_CHALLENGE_WORD_COUNT]],
    pub composition_randomness: [M31Word; SECURE_WORD_COUNT],
    pub oods_point: [M31Word; SECURE_WORD_COUNT],
}

type TrackedBuilder = crate::verifier_circuit::TrackedBuilder<RecursionAirCompositionInputSource>;

/// Builds the inactive fixed graph used to derive preprocessing and schedules.
pub fn build_recursion_air_composition_reference(
    component_log_sizes: UniversalComponentLogSizes,
    preprocessed_ids: &[stwo_constraint_framework::preprocessed_columns::PreProcessedColumnId],
) -> Result<RecursionAirCompositionCircuit, RecursionAirCompositionCircuitError> {
    let programs = build_programs(component_log_sizes, preprocessed_ids)?;
    let sampled_values = vec![SecureField::zero(); programs[0].sample_coordinates().len()];
    let claimed_sums = vec![SecureField::zero(); UNIVERSAL_COMPONENT_COUNT];
    let relation_challenges =
        vec![[M31Word::ZERO; RELATION_CHALLENGE_WORD_COUNT]; UNIVERSAL_RELATION_COUNT];
    build_with_programs(
        &programs,
        RecursionAirCompositionWitness {
            parent_binary_selector: false,
            child_kind: ProofKind::EmptyLeaf,
            statement_words: &[M31Word::ZERO; SPAN_STATEMENT_CANONICAL_WORDS],
            sampled_values: &sampled_values,
            claimed_sums: &claimed_sums,
            relation_challenges: &relation_challenges,
            composition_randomness: [M31Word::ZERO; SECURE_WORD_COUNT],
            oods_point: [M31Word::ZERO; SECURE_WORD_COUNT],
        },
    )
}

/// Builds one active child-composition circuit from proof and transcript data.
pub fn build_recursion_air_composition_circuit(
    component_log_sizes: UniversalComponentLogSizes,
    preprocessed_ids: &[stwo_constraint_framework::preprocessed_columns::PreProcessedColumnId],
    witness: RecursionAirCompositionWitness<'_>,
) -> Result<RecursionAirCompositionCircuit, RecursionAirCompositionCircuitError> {
    let programs = build_programs(component_log_sizes, preprocessed_ids)?;
    build_with_programs(&programs, witness)
}

fn build_programs(
    component_log_sizes: UniversalComponentLogSizes,
    preprocessed_ids: &[stwo_constraint_framework::preprocessed_columns::PreProcessedColumnId],
) -> Result<[RecursionAirProgram; 3], RecursionAirCompositionCircuitError> {
    Ok([
        RecursionAirProgram::new_with_kind(
            component_log_sizes,
            preprocessed_ids,
            ProofKind::SegmentLeaf,
        )?,
        RecursionAirProgram::new_with_kind(
            component_log_sizes,
            preprocessed_ids,
            ProofKind::BinaryNode,
        )?,
        RecursionAirProgram::new_with_kind(
            component_log_sizes,
            preprocessed_ids,
            ProofKind::EmptyLeaf,
        )?,
    ])
}

fn build_with_programs(
    programs: &[RecursionAirProgram; 3],
    witness: RecursionAirCompositionWitness<'_>,
) -> Result<RecursionAirCompositionCircuit, RecursionAirCompositionCircuitError> {
    let sample_count = programs[0].sample_coordinates().len();
    if programs
        .iter()
        .any(|program| program.sample_coordinates().len() != sample_count)
    {
        return Err(RecursionAirCompositionCircuitError::ProgramGeometryMismatch);
    }
    if witness.sampled_values.len() != sample_count {
        return Err(
            RecursionAirCompositionCircuitError::SampledValueCountMismatch {
                expected: sample_count,
                actual: witness.sampled_values.len(),
            },
        );
    }
    if witness.claimed_sums.len() != UNIVERSAL_COMPONENT_COUNT {
        return Err(
            RecursionAirCompositionCircuitError::ClaimedSumCountMismatch {
                expected: UNIVERSAL_COMPONENT_COUNT,
                actual: witness.claimed_sums.len(),
            },
        );
    }
    if witness.relation_challenges.len() != UNIVERSAL_RELATION_COUNT {
        return Err(
            RecursionAirCompositionCircuitError::RelationChallengeCountMismatch {
                expected: UNIVERSAL_RELATION_COUNT,
                actual: witness.relation_challenges.len(),
            },
        );
    }

    let mut builder = TrackedBuilder::new(());
    let active = builder.input(
        RecursionAirCompositionInputSource::ParentBinarySelector,
        M31Word::from(u16::from(witness.parent_binary_selector)),
    );
    let selectors = [
        ProofKind::SegmentLeaf,
        ProofKind::BinaryNode,
        ProofKind::EmptyLeaf,
    ]
    .map(|kind| {
        builder.input(
            RecursionAirCompositionInputSource::ChildKindSelector { kind },
            M31Word::from(u16::from(
                witness.parent_binary_selector && witness.child_kind == kind,
            )),
        )
    });
    let statement_words = core::array::from_fn(|index| {
        builder.input(
            RecursionAirCompositionInputSource::StatementWord {
                word_index: u32::try_from(index).expect("statement word index fits u32"),
            },
            witness.statement_words[index],
        )
    });
    bind_child_kind(&mut builder, &active, &selectors, &statement_words);

    let sampled_values = witness
        .sampled_values
        .iter()
        .copied()
        .enumerate()
        .map(|(item_index, value)| {
            builder.secure_input(value, |word_index| {
                RecursionAirCompositionInputSource::SampledValueWord {
                    item_index: u32::try_from(item_index).expect("sampled-value index fits u32"),
                    word_index,
                }
            })
        })
        .collect::<Vec<_>>();
    let claimed_sums = witness
        .claimed_sums
        .iter()
        .copied()
        .enumerate()
        .map(|(item_index, value)| {
            builder.secure_input(value, |word_index| {
                RecursionAirCompositionInputSource::ClaimedSumWord {
                    item_index: u32::try_from(item_index).expect("claimed-sum index fits u32"),
                    word_index,
                }
            })
        })
        .collect::<Vec<_>>();
    let relation_challenges = witness
        .relation_challenges
        .iter()
        .enumerate()
        .map(|(challenge, words)| {
            RelationChallengeCircuit::new(core::array::from_fn(|word_index| {
                builder.input(
                    RecursionAirCompositionInputSource::RelationChallengeWord {
                        challenge: u32::try_from(challenge).expect("challenge index fits u32"),
                        word_index: u32::try_from(word_index).expect("challenge word fits u32"),
                    },
                    words[word_index],
                )
            }))
        })
        .collect::<Vec<_>>();
    let relation_parameters =
        bind_relation_parameters(&UniversalRelations::DESCRIPTORS, &relation_challenges)?;
    constrain_global_logup(
        &mut builder,
        &active,
        &statement_words,
        &claimed_sums,
        &relation_parameters,
    );
    let composition_randomness = builder
        .composition_words(witness.composition_randomness, |word_index| {
            RecursionAirCompositionInputSource::CompositionRandomnessWord { word_index }
        });
    let oods_seed = builder.composition_words(witness.oods_point, |word_index| {
        RecursionAirCompositionInputSource::OodsPointWord { word_index }
    });
    let oods_point = oods_point_from_seed(oods_seed)?;

    for ((program, selector), kind) in programs.iter().zip(selectors).zip([
        ProofKind::SegmentLeaf,
        ProofKind::BinaryNode,
        ProofKind::EmptyLeaf,
    ]) {
        debug_assert_eq!(kind, witness_kind_for_program(kind));
        let evaluation = program.evaluate(
            &sampled_values,
            &claimed_sums,
            &relation_parameters,
            composition_randomness.clone(),
            &oods_point,
        )?;
        builder.constrain_zero(active.clone() * selector * evaluation.equality);
    }
    Ok(builder.finish(()))
}

fn constrain_global_logup(
    builder: &mut TrackedBuilder,
    active: &Rec,
    statement_words: &[Rec; SPAN_STATEMENT_CANONICAL_WORDS],
    claimed_sums: &[Rec],
    relation_parameters: &std::collections::HashMap<String, Rec>,
) {
    let public_sum = statement_word_sum(statement_words, relation_parameters);
    let claimed_sum = claimed_sums
        .iter()
        .cloned()
        .fold(Rec::zero(), |sum, value| sum + value);
    // A composition equality alone does not prove that all LogUp relations
    // close; the child is accepted only when its verifier-owned public terms
    // cancel every component interaction claim.
    builder.constrain(active, claimed_sum + public_sum);
}

fn statement_word_sum(
    words: &[Rec; SPAN_STATEMENT_CANONICAL_WORDS],
    parameters: &std::collections::HashMap<String, Rec>,
) -> Rec {
    let name = STATEMENT_WORD.name;
    let z = &parameters[&format!("{name}_z")];
    let alphas = core::array::from_fn::<_, { STATEMENT_WORD.size }, _>(|index| {
        &parameters[&format!("{name}_alpha{index}")]
    });
    let scope = Rec::from(BaseField::from(PARENT_STATEMENT_SCOPE));
    words
        .iter()
        .enumerate()
        .fold(Rec::zero(), |sum, (index, word)| {
            let index = u32::try_from(index).expect("statement word index fits u32");
            let tuple = statement_word_tuple(
                scope.clone(),
                Rec::from(BaseField::from(index)),
                word.clone(),
            );
            // Reduce from the first product to keep the recorded operation order.
            let combined = tuple
                .into_iter()
                .zip(alphas)
                .map(|(value, alpha)| value * alpha.clone())
                .reduce(core::ops::Add::add)
                .expect("a statement tuple has at least one field");
            sum + (combined - z.clone()).inverse()
        })
}

fn bind_child_kind(
    builder: &mut TrackedBuilder,
    active: &Rec,
    selectors: &[Rec; 3],
    statement: &[Rec; SPAN_STATEMENT_CANONICAL_WORDS],
) {
    let [segment, binary, empty] = selectors;
    let one = Rec::one();
    builder.constrain(
        active,
        segment.clone() + binary.clone() + empty.clone() - one.clone(),
    );
    for selector in selectors {
        builder.constrain(active, selector.clone() * (one.clone() - selector.clone()));
    }
    let height = statement[canonical_layout::SLOT_HEIGHT].clone();
    builder.constrain(active, (segment.clone() + empty.clone()) * height.clone());
    let safe_height = height.clone() + one.clone() - binary.clone();
    let height_inverse = safe_height.inverse();
    builder.constrain(active, safe_height * height_inverse.clone() - one.clone());
    builder.constrain(active, height * height_inverse - binary.clone());
    let body_tag = statement[canonical_layout::BODY_TAG].clone();
    builder.constrain(
        active,
        segment.clone()
            * (body_tag.clone()
                - Rec::from(BaseField::from(CanonicalTag::ExecutedBody.word().as_u32()))),
    );
    builder.constrain(
        active,
        empty.clone()
            * (body_tag - Rec::from(BaseField::from(CanonicalTag::EmptyBody.word().as_u32()))),
    );
}

const fn witness_kind_for_program(kind: ProofKind) -> ProofKind {
    kind
}

/// Invalid child-composition profile, input assignment, or AIR evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecursionAirCompositionCircuitError {
    Program(AirProgramError),
    Relation(AirRelationParameterError),
    Oods(OodsCircuitError),
    ProgramGeometryMismatch,
    SampledValueCountMismatch { expected: usize, actual: usize },
    ClaimedSumCountMismatch { expected: usize, actual: usize },
    RelationChallengeCountMismatch { expected: usize, actual: usize },
}

impl fmt::Display for RecursionAirCompositionCircuitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for RecursionAirCompositionCircuitError {}

impl From<AirProgramError> for RecursionAirCompositionCircuitError {
    fn from(error: AirProgramError) -> Self {
        Self::Program(error)
    }
}

impl From<AirRelationParameterError> for RecursionAirCompositionCircuitError {
    fn from(error: AirRelationParameterError) -> Self {
        Self::Relation(error)
    }
}

impl From<OodsCircuitError> for RecursionAirCompositionCircuitError {
    fn from(error: OodsCircuitError) -> Self {
        Self::Oods(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::circuit::{CircuitTraces, lower_arena_operations};
    use crate::profile::{recursion_component_log_sizes, recursion_preprocessed_column_ids};

    #[test]
    fn child_public_statement_sum_matches_native_terms() {
        use crate::statement_input_air::public_statement_terms;
        use crate::statement_semantics_circuit::statement_words;
        use prover::poseidon2_channel::Poseidon2M31Channel;
        use stwo::core::channel::Channel;

        let (_, _, parent) = crate::test_fixtures::two_executed();
        let mut channel = Poseidon2M31Channel::default();
        let relations = UniversalRelations::draw(&mut channel.clone());
        let challenges = UniversalRelations::DESCRIPTORS.map(|_| {
            let draw = channel.draw_secure_felts(2);
            RelationChallengeCircuit::new(core::array::from_fn(|i| {
                Rec::from(draw[i / SECURE_WORD_COUNT].to_m31_array()[i % SECURE_WORD_COUNT])
            }))
        });
        let parameters = bind_relation_parameters(&UniversalRelations::DESCRIPTORS, &challenges)
            .expect("one draw per relation");
        let words = statement_words(&parent)
            .expect("canonical fixture")
            .map(|word| Rec::from(BaseField::from(word.as_u32())));
        assert_eq!(
            statement_word_sum(&words, &parameters).value(),
            public_statement_terms(&parent, &relations).expect("canonical fixture")
        );
    }

    #[test]
    fn combined_child_kind_graph_has_a_fixed_measured_shape() {
        let reference = build_recursion_air_composition_reference(
            recursion_component_log_sizes(),
            &recursion_preprocessed_column_ids(),
        )
        .expect("recursion composition reference builds");
        let mut traces = CircuitTraces::default();
        lower_arena_operations(
            &mut traces,
            1,
            &reference.circuit().arena(),
            reference.circuit().outputs(),
        );
        let log_size = |rows: usize| {
            rows.max(1)
                .next_power_of_two()
                .ilog2()
                .max(crate::fixed_columns::MIN_LOG_SIZE)
        };
        assert_eq!(
            [
                log_size(traces.qm31_mul.len()),
                log_size(traces.qm31_inv.len()),
                log_size(traces.linear_ops.len()),
            ],
            [15, 9, 15]
        );
    }
}

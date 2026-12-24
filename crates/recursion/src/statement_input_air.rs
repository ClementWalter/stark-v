//! Statement-word boundary for the recursion verifier.
//!
//! Transcript payloads expose each verified proof's statement as indexed
//! words. This component consumes those verifier-input tuples and re-emits
//! them under segment, left-child, or right-child scopes. The statement
//! semantics AIR consumes those private scopes together with parent words
//! emitted by verifier-computed LogUp terms. No proof-dependent statement
//! value enters preprocessing.

use core::fmt;

use air::digest::M31Word;
use num_traits::Zero;
use stwo::core::ColumnVec;
use stwo::core::fields::FieldExpOps;
use stwo::core::fields::m31::{BaseField, M31};
use stwo::core::fields::qm31::QM31;
use stwo::prover::backend::simd::SimdBackend;
use stwo::prover::poly::BitReversedOrder;
use stwo::prover::poly::circle::CircleEvaluation;
use stwo_constraint_framework::Relation;
use stwo_constraint_framework::preprocessed_columns::PreProcessedColumnId;

use super::control_air::{
    LEFT_RECURSION_VERIFIER_ID, POSEIDON2_VERIFIER_ID, RIGHT_RECURSION_VERIFIER_ID,
    SEGMENT_VERIFIER_ID,
};
use super::fixed_columns::fixed_columns;
use super::kernel::VerifierStep;
use super::protocol::CanonicalWords;
use super::statement::{SPAN_STATEMENT_CANONICAL_WORDS, SpanStatement};
use super::transcript_binding_air::TranscriptCallPreprocessed;
use super::transcript_layout::TranscriptLayout;
use super::transcript_payload_air::{CONSUME_ONCE, VerifierInputKind};
use super::wire::ProofKind;
use crate::fixed_columns::{MAX_LOG_SIZE, MIN_LOG_SIZE};
use crate::universal_relations::UniversalRelations;

pub const SEGMENT_STATEMENT_SCOPE: u32 = 0;
pub const LEFT_STATEMENT_SCOPE: u32 = 1;
pub const RIGHT_STATEMENT_SCOPE: u32 = 2;
pub const PARENT_STATEMENT_SCOPE: u32 = 3;
pub const VM_CLAIM_STATEMENT_SCOPE: u32 = 4;

/// Tables that read every word of one statement scope, once per entry.
///
/// The number of emitted copies is the length of this list.
pub const fn statement_readers(scope: u32) -> &'static [&'static str] {
    match scope {
        // `statement_input` reads the copy that ties the Poseidon2 lane.
        SEGMENT_STATEMENT_SCOPE => &["statement_input", "statement_semantics_input"],
        LEFT_STATEMENT_SCOPE | RIGHT_STATEMENT_SCOPE => {
            &["statement_semantics_input", "vm_air_composition_input"]
        }
        PARENT_STATEMENT_SCOPE => &["statement_semantics_input"],
        VM_CLAIM_STATEMENT_SCOPE => &["vm_public_claim_semantics_input"],
        _ => &[],
    }
}

const fn statement_copies(scope: u32) -> u32 {
    statement_readers(scope).len() as u32
}

// `public_statement_terms` emits each parent word once.
const _: () = assert!(statement_copies(PARENT_STATEMENT_SCOPE) == 1);

/// Fixed statement-word routing for two segment lanes and two recursion lanes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementInputPreprocessed {
    log_size: u32,
    rows: Vec<StatementInputFixedRow>,
}

impl StatementInputPreprocessed {
    #[cfg(test)]
    pub(crate) fn word_row(&self, verifier_id: u32, word_index: u32) -> usize {
        self.rows
            .iter()
            .position(|row| row.verifier_id == verifier_id && row.word_index == word_index)
            .expect("every lane consumes its whole statement")
    }

    pub fn new(calls: &TranscriptCallPreprocessed) -> Result<Self, StatementInputError> {
        validate_statement_layout("VM", calls.vm_layout())?;
        validate_statement_layout("Poseidon2", calls.poseidon2_layout())?;
        validate_statement_layout("recursion", calls.recursion_layout())?;

        let row_count = SPAN_STATEMENT_CANONICAL_WORDS
            .checked_mul(4)
            .ok_or(StatementInputError::RowCountOverflow)?;
        let padded_rows = row_count
            .checked_next_power_of_two()
            .ok_or(StatementInputError::RowCountOverflow)?
            .max(1 << MIN_LOG_SIZE);
        let log_size = padded_rows.ilog2();
        if log_size > MAX_LOG_SIZE {
            return Err(StatementInputError::LogSizeOutOfRange { log_size });
        }

        let mut rows = Vec::with_capacity(row_count);
        append_lane_rows(
            &mut rows,
            SEGMENT_VERIFIER_ID,
            SEGMENT_STATEMENT_SCOPE,
            1,
            0,
            statement_copies(SEGMENT_STATEMENT_SCOPE),
            statement_copies(VM_CLAIM_STATEMENT_SCOPE),
        )?;
        append_lane_rows(
            &mut rows,
            POSEIDON2_VERIFIER_ID,
            SEGMENT_STATEMENT_SCOPE,
            1,
            0,
            // Both lanes of a segment absorb one statement.
            CONSUME_ONCE,
            0,
        )?;
        append_lane_rows(
            &mut rows,
            LEFT_RECURSION_VERIFIER_ID,
            LEFT_STATEMENT_SCOPE,
            0,
            1,
            statement_copies(LEFT_STATEMENT_SCOPE),
            0,
        )?;
        append_lane_rows(
            &mut rows,
            RIGHT_RECURSION_VERIFIER_ID,
            RIGHT_STATEMENT_SCOPE,
            0,
            1,
            statement_copies(RIGHT_STATEMENT_SCOPE),
            0,
        )?;
        Ok(Self { log_size, rows })
    }

    pub const fn log_size(&self) -> u32 {
        self.log_size
    }

    pub const fn active_word_count(kind: ProofKind) -> usize {
        match kind {
            ProofKind::SegmentLeaf => 2 * SPAN_STATEMENT_CANONICAL_WORDS,
            ProofKind::BinaryNode => 2 * SPAN_STATEMENT_CANONICAL_WORDS,
            ProofKind::EmptyLeaf => 0,
        }
    }

    pub fn column_ids() -> Vec<PreProcessedColumnId> {
        preprocessed_column_ids()
    }

    pub fn gen_columns(
        &self,
    ) -> ColumnVec<CircleEvaluation<SimdBackend, BaseField, BitReversedOrder>> {
        fixed_columns(self.rows.iter().copied(), self.log_size)
    }
}

fn validate_statement_layout(
    schema: &'static str,
    layout: &TranscriptLayout,
) -> Result<(), StatementInputError> {
    let mut operations = layout
        .operations()
        .iter()
        .filter(|operation| operation.step() == VerifierStep::BindStatement);
    let operation = operations
        .next()
        .ok_or(StatementInputError::StatementBindingMissing { schema })?;
    if operations.next().is_some() {
        return Err(StatementInputError::StatementBindingDuplicated { schema });
    }
    let expected = u32::try_from(SPAN_STATEMENT_CANONICAL_WORDS)
        .map_err(|_| StatementInputError::WordCountOutOfRange)?;
    if operation.payload_word_count() != expected {
        return Err(StatementInputError::StatementWidthMismatch {
            schema,
            expected,
            actual: operation.payload_word_count(),
        });
    }
    Ok(())
}

fn append_lane_rows(
    rows: &mut Vec<StatementInputFixedRow>,
    verifier_id: u32,
    statement_scope: u32,
    segment_mask: u32,
    binary_mask: u32,
    statement_use_count: u32,
    vm_claim_mask: u32,
) -> Result<(), StatementInputError> {
    for word_index in 0..SPAN_STATEMENT_CANONICAL_WORDS {
        rows.push(StatementInputFixedRow {
            row_mask: 1,
            segment_mask,
            binary_mask,
            verifier_id,
            statement_scope,
            word_index: u32::try_from(word_index)
                .map_err(|_| StatementInputError::WordIndexOutOfRange { word_index })?,
            statement_use_count,
            vm_claim_mask,
        });
    }
    Ok(())
}

stwo_macros::define_air_fns! {
    max_degree: 3,
    embedded: [],
    embedded_component: true,
    embedded_enabler_boolean: false,
    embedded_relations: crate::universal_relations::UniversalRelations,
    logup_batch: 2,
    embedded_preprocessed: {
        row_mask: "recursion_statement_input_row_mask",
        segment_mask: "recursion_statement_input_segment_mask",
        binary_mask: "recursion_statement_input_binary_mask",
        verifier_id: "recursion_statement_input_verifier_id",
        statement_scope: "recursion_statement_input_scope",
        word_index: "recursion_statement_input_word_index",
        statement_use_count: "recursion_statement_input_statement_use_count",
        vm_claim_mask: "recursion_statement_input_vm_claim_mask",
    },
    embedded_proof_kind: crate::wire::ProofKind,
    embedded_params: {
        segment_active: u32::from(proof_kind == ProofKind::SegmentLeaf),
        binary_active: u32::from(proof_kind == ProofKind::BinaryNode),
        statement_input_kind: VerifierInputKind::Statement.as_u32(),
        input_item: 0,
        vm_claim_scope: VM_CLAIM_STATEMENT_SCOPE,
    },

    relation verifier_input_word(5);
    relation statement_word(3);

    fn statement_input(
        value,
        row_mask, segment_mask, binary_mask, verifier_id, statement_scope, word_index,
        statement_use_count, vm_claim_mask,
        segment_active, binary_active, statement_input_kind, input_item, vm_claim_scope,
    ) {
        let active = segment_mask * segment_active + binary_mask * binary_active;

        constrain enabler - row_mask;
        constrain (row_mask - active) * value;

        consume(active) verifier_input_word(
            verifier_id, statement_input_kind, input_item, word_index, value,
        );
        emit(active * statement_use_count) statement_word(
            statement_scope, word_index, value,
        );
        emit(active * vm_claim_mask) statement_word(
            vm_claim_scope, word_index, value,
        );

        return value;
    }
}

pub use component::air::{Component, Eval};

/// Statement inputs needed by the selected universal verifier mode.
#[derive(Clone, Copy)]
pub enum StatementInputWitness<'a> {
    Segment(&'a SpanStatement),
    Binary {
        left: &'a SpanStatement,
        right: &'a SpanStatement,
    },
    Empty,
}

impl StatementInputWitness<'_> {
    pub const fn proof_kind(self) -> ProofKind {
        match self {
            Self::Segment(_) => ProofKind::SegmentLeaf,
            Self::Binary { .. } => ProofKind::BinaryNode,
            Self::Empty => ProofKind::EmptyLeaf,
        }
    }
}

/// Materializes active child statement words and zeroes every inactive lane.
pub fn push_statement_inputs(
    table: &mut StatementInputTable,
    preprocessed: &StatementInputPreprocessed,
    witness: StatementInputWitness<'_>,
) -> Result<(), StatementInputError> {
    let (segment, poseidon2, left, right) = match witness {
        StatementInputWitness::Segment(statement) => {
            let words = canonical_words(statement)?;
            (Some(words), Some(words), None, None)
        }
        StatementInputWitness::Binary { left, right } => (
            None,
            None,
            Some(canonical_words(left)?),
            Some(canonical_words(right)?),
        ),
        StatementInputWitness::Empty => (None, None, None, None),
    };

    for row in &preprocessed.rows {
        let words = match row.verifier_id {
            SEGMENT_VERIFIER_ID => segment.as_ref(),
            POSEIDON2_VERIFIER_ID => poseidon2.as_ref(),
            LEFT_RECURSION_VERIFIER_ID => left.as_ref(),
            RIGHT_RECURSION_VERIFIER_ID => right.as_ref(),
            verifier_id => return Err(StatementInputError::UnknownVerifierId { verifier_id }),
        };
        let value = if let Some(words) = words {
            let index = usize::try_from(row.word_index).map_err(|_| {
                StatementInputError::WordIndexDoesNotFitUsize {
                    word_index: row.word_index,
                }
            })?;
            words
                .get(index)
                .copied()
                .ok_or(StatementInputError::StatementWordMissing { index })?
                .as_u32()
        } else {
            0
        };
        table.activate(StatementInputActivation { value });
    }
    Ok(())
}

pub(crate) const STATEMENT_WORD: prover::relations::RelationDescriptor =
    UniversalRelations::descriptor("statement_word");

/// Shared tuple order for the public verifier term and the child circuit.
pub(crate) fn statement_word_tuple<T>(scope: T, index: T, word: T) -> [T; STATEMENT_WORD.size] {
    [scope, index, word]
}

/// Verifier-owned contribution that emits every public parent statement word.
pub fn public_statement_terms(
    statement: &SpanStatement,
    relations: &UniversalRelations,
) -> Result<QM31, StatementInputError> {
    statement_scope_terms(statement, PARENT_STATEMENT_SCOPE, relations)
}

fn statement_scope_terms(
    statement: &SpanStatement,
    scope: u32,
    relations: &UniversalRelations,
) -> Result<QM31, StatementInputError> {
    let words = canonical_words(statement)?;
    let mut total = QM31::zero();
    for (index, word) in words.into_iter().enumerate() {
        let index = u32::try_from(index)
            .map_err(|_| StatementInputError::WordIndexOutOfRange { word_index: index })?;
        let denominator: QM31 = relations.statement_word.combine(&statement_word_tuple(
            M31::from(scope),
            M31::from(index),
            M31::from(word.as_u32()),
        ));
        total += denominator.inverse();
    }
    Ok(total)
}

fn canonical_words(
    statement: &SpanStatement,
) -> Result<[M31Word; SPAN_STATEMENT_CANONICAL_WORDS], StatementInputError> {
    let words = statement.canonical_words();
    let actual = words.len();
    words
        .try_into()
        .map_err(|_| StatementInputError::CanonicalWordCountMismatch {
            expected: SPAN_STATEMENT_CANONICAL_WORDS,
            actual,
        })
}

/// Invalid statement-input preprocessing, witness, or canonical encoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatementInputError {
    RowCountOverflow,
    LogSizeOutOfRange {
        log_size: u32,
    },
    StatementBindingMissing {
        schema: &'static str,
    },
    StatementBindingDuplicated {
        schema: &'static str,
    },
    WordCountOutOfRange,
    StatementWidthMismatch {
        schema: &'static str,
        expected: u32,
        actual: u32,
    },
    WordIndexOutOfRange {
        word_index: usize,
    },
    WordIndexDoesNotFitUsize {
        word_index: u32,
    },
    UnknownVerifierId {
        verifier_id: u32,
    },
    StatementWordMissing {
        index: usize,
    },
    CanonicalWordCountMismatch {
        expected: usize,
        actual: usize,
    },
}

impl fmt::Display for StatementInputError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RowCountOverflow => write!(formatter, "statement input row count overflowed"),
            Self::LogSizeOutOfRange { log_size } => write!(
                formatter,
                "statement input log size {log_size} exceeds the supported maximum {MAX_LOG_SIZE}"
            ),
            Self::StatementBindingMissing { schema } => {
                write!(formatter, "{schema} transcript has no statement binding")
            }
            Self::StatementBindingDuplicated { schema } => write!(
                formatter,
                "{schema} transcript has more than one statement binding"
            ),
            Self::WordCountOutOfRange => {
                write!(formatter, "canonical statement word count does not fit u32")
            }
            Self::StatementWidthMismatch {
                schema,
                expected,
                actual,
            } => write!(
                formatter,
                "{schema} statement binding has {actual} words, expected {expected}"
            ),
            Self::WordIndexOutOfRange { word_index } => {
                write!(
                    formatter,
                    "statement word index {word_index} does not fit u32"
                )
            }
            Self::WordIndexDoesNotFitUsize { word_index } => write!(
                formatter,
                "statement word index {word_index} does not fit usize"
            ),
            Self::UnknownVerifierId { verifier_id } => {
                write!(formatter, "unknown statement verifier id {verifier_id}")
            }
            Self::StatementWordMissing { index } => {
                write!(formatter, "canonical statement has no word {index}")
            }
            Self::CanonicalWordCountMismatch { expected, actual } => write!(
                formatter,
                "canonical statement has {actual} words, expected {expected}"
            ),
        }
    }
}

impl std::error::Error for StatementInputError {}

#[cfg(test)]
mod tests {
    use air::digest::{Digest8, IoDigest, MemoryDigest, ProgramDigest, ProtocolId};
    use prover::poseidon2_channel::Poseidon2M31Channel;
    use rstest::rstest;
    use stwo::core::pcs::TreeVec;
    use stwo::core::poly::circle::CanonicCoset;
    use stwo_constraint_framework::{FrameworkEval, assert_constraints_on_polys};

    use super::*;
    use crate::kernel::{VerifierControlPlan, VerifierProgramSpec, VerifierSchema};
    use crate::protocol::{FixedProofShape, OptionalM31Word, PcsParameters};
    use crate::statement::{
        CompleteExecutionStatement, EdgeClaim, ExecutedSpan, JobContext, MachineState,
    };
    use crate::test_fixtures::recursion_root;

    fn word(value: u16) -> M31Word {
        M31Word::from(value)
    }

    fn digest(seed: u16) -> Digest8 {
        Digest8::new(core::array::from_fn(|offset| word(seed + offset as u16)))
    }

    fn pcs() -> PcsParameters {
        PcsParameters {
            interaction_pow_bits: M31Word::ZERO,
            pow_bits: M31Word::ZERO,
            fri_log_blowup_factor: word(1),
            fri_n_queries: word(1),
            fri_log_last_layer_degree_bound: M31Word::ZERO,
            fri_fold_step: word(2),
            lifting_log_size: OptionalM31Word::Some(word(4)),
        }
    }

    fn shape() -> FixedProofShape<1, 4, 2> {
        FixedProofShape {
            claimed_sum_count: word(1),
            sampled_value_count: word(1),
            queried_value_count: word(1),
            trace_path_count: word(4),
            raw_query_count: word(1),
            last_layer_coefficient_count: word(1),
            table_log_sizes: [word(3)],
            tree_heights: [word(4); 4],
            fri_layer_fold_widths: [word(4), word(2)],
            fri_layer_tree_heights: [word(2), word(2)],
        }
    }

    fn plan(schema: VerifierSchema) -> VerifierControlPlan {
        let spec = VerifierProgramSpec::new(schema, 1, 1, 1, 1)
            .expect("fixture program has every verifier phase");
        VerifierControlPlan::new(spec, pcs(), &shape())
            .expect("fixture geometry matches its PCS profile")
    }

    fn preprocessing() -> StatementInputPreprocessed {
        let calls = TranscriptCallPreprocessed::new(
            &plan(VerifierSchema::Vm),
            &plan(VerifierSchema::Poseidon2),
            &plan(VerifierSchema::Recursion),
        )
        .expect("fixture plans occupy their canonical transcript lanes");
        StatementInputPreprocessed::new(&calls)
            .expect("fixture transcript layouts bind one canonical statement")
    }

    fn state(seed: u32) -> MachineState {
        let mut registers = [0_u32; 32];
        registers[1] = seed;
        MachineState::new(
            seed * 4,
            registers,
            MemoryDigest::from(digest(seed as u16 + 10)),
            IoDigest::from(digest(seed as u16 + 20)),
        )
        .expect("fixture keeps the zero register immutable")
    }

    fn child_statements() -> (SpanStatement, SpanStatement) {
        let complete = CompleteExecutionStatement::new(
            ProtocolId::from(digest(1)),
            ProgramDigest::from(digest(2)),
            state(0),
            state(2),
            IoDigest::from(digest(3)),
            IoDigest::from(digest(4)),
            10,
        )
        .expect("fixture execution is nonempty");
        let job =
            JobContext::new(complete, 2, recursion_root()).expect("fixture job has two segments");
        let left_span = ExecutedSpan::new(
            0,
            1,
            0,
            4,
            state(0),
            state(1),
            EdgeClaim::present(complete.public_input()),
            EdgeClaim::absent(),
        )
        .expect("left fixture span is nonempty");
        let right_span = ExecutedSpan::new(
            1,
            1,
            4,
            6,
            state(1),
            state(2),
            EdgeClaim::absent(),
            EdgeClaim::present(complete.public_output()),
        )
        .expect("right fixture span is nonempty");
        (
            SpanStatement::segment_leaf(job, 0, left_span)
                .expect("left fixture statement covers slot zero"),
            SpanStatement::segment_leaf(job, 1, right_span)
                .expect("right fixture statement covers slot one"),
        )
    }

    fn assert_constraints(kind: ProofKind, tamper_inactive: bool) {
        let preprocessing = preprocessing();
        let (left, right) = child_statements();
        let witness = match kind {
            ProofKind::SegmentLeaf => StatementInputWitness::Segment(&left),
            ProofKind::BinaryNode => StatementInputWitness::Binary {
                left: &left,
                right: &right,
            },
            ProofKind::EmptyLeaf => StatementInputWitness::Empty,
        };
        let mut table = StatementInputTable::new();
        push_statement_inputs(&mut table, &preprocessing, witness)
            .expect("fixture statement words materialize");
        if tamper_inactive {
            table.value[0] = 1;
        }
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

    fn component_claimed_sum(
        witness: StatementInputWitness<'_>,
        relations: &UniversalRelations,
    ) -> QM31 {
        let preprocessing = preprocessing();
        let mut table = StatementInputTable::new();
        push_statement_inputs(&mut table, &preprocessing, witness)
            .expect("fixture statement words materialize");
        let (_, claimed_sum) = gen_interaction_trace(
            &table.into_witness(),
            &preprocessing.gen_columns(),
            witness.proof_kind(),
            relations,
        );
        claimed_sum
    }

    fn input_statement_terms(
        statement: &SpanStatement,
        verifier_id: u32,
        relations: &UniversalRelations,
    ) -> QM31 {
        let words = canonical_words(statement).expect("fixture statement width is canonical");
        let mut total = QM31::zero();
        for (index, word) in words.into_iter().enumerate() {
            let denominator: QM31 = relations.verifier_input_word.combine(&[
                M31::from(verifier_id),
                M31::from(VerifierInputKind::Statement.as_u32()),
                M31::from(0),
                M31::from(index as u32),
                M31::from(word.as_u32()),
            ]);
            total += denominator.inverse();
        }
        total
    }

    #[rstest]
    #[case::segment(ProofKind::SegmentLeaf)]
    #[case::binary(ProofKind::BinaryNode)]
    #[case::empty(ProofKind::EmptyLeaf)]
    fn every_universal_mode_satisfies_statement_input_routing(#[case] kind: ProofKind) {
        assert_constraints(kind, false);
    }

    #[rstest]
    #[case::segment(ProofKind::SegmentLeaf, 2 * SPAN_STATEMENT_CANONICAL_WORDS)]
    #[case::binary(ProofKind::BinaryNode, 2 * SPAN_STATEMENT_CANONICAL_WORDS)]
    #[case::empty(ProofKind::EmptyLeaf, 0)]
    fn proof_kind_activates_only_its_child_statement_words(
        #[case] kind: ProofKind,
        #[case] expected: usize,
    ) {
        assert_eq!(
            StatementInputPreprocessed::active_word_count(kind),
            expected
        );
    }

    #[rstest]
    #[should_panic]
    fn inactive_statement_input_values_must_be_zero() {
        assert_constraints(ProofKind::EmptyLeaf, true);
    }

    #[rstest]
    fn segment_statement_closes_into_the_leaf_semantics_scope() {
        let (statement, _) = child_statements();
        let mut channel = Poseidon2M31Channel::default();
        let relations = UniversalRelations::draw(&mut channel);
        let component =
            component_claimed_sum(StatementInputWitness::Segment(&statement), &relations);
        // The Poseidon2 lane consumes one of the VM lane's scoped copies.
        let input = input_statement_terms(&statement, SEGMENT_VERIFIER_ID, &relations)
            + input_statement_terms(&statement, POSEIDON2_VERIFIER_ID, &relations);
        let segment = statement_scope_terms(&statement, SEGMENT_STATEMENT_SCOPE, &relations)
            .expect("fixture statement has canonical width");
        let vm_claim = statement_scope_terms(&statement, VM_CLAIM_STATEMENT_SCOPE, &relations)
            .expect("fixture statement has canonical width");
        assert_eq!(component + input - segment - vm_claim, QM31::zero());
    }

    #[rstest]
    fn a_poseidon2_lane_over_another_statement_leaves_lookups_open() {
        let (statement, other) = child_statements();
        let relations = UniversalRelations::draw(&mut Poseidon2M31Channel::default());
        let preprocessing = preprocessing();
        let mut table = StatementInputTable::new();
        push_statement_inputs(
            &mut table,
            &preprocessing,
            StatementInputWitness::Segment(&statement),
        )
        .expect("fixture statement words materialize");
        let first = preprocessing.word_row(POSEIDON2_VERIFIER_ID, 0);
        for (offset, word) in other.canonical_words().into_iter().enumerate() {
            table.value[first + offset] = word.as_u32();
        }
        let (_, component) = gen_interaction_trace(
            &table.into_witness(),
            &preprocessing.gen_columns(),
            ProofKind::SegmentLeaf,
            &relations,
        );
        let input = input_statement_terms(&statement, SEGMENT_VERIFIER_ID, &relations)
            + input_statement_terms(&other, POSEIDON2_VERIFIER_ID, &relations);
        let scoped = [SEGMENT_STATEMENT_SCOPE, VM_CLAIM_STATEMENT_SCOPE]
            .map(|scope| {
                statement_scope_terms(&statement, scope, &relations)
                    .expect("fixture statement has canonical width")
            })
            .into_iter()
            .fold(QM31::zero(), |sum, terms| sum + terms);
        assert_ne!(component + input - scoped, QM31::zero());
    }

    #[rstest]
    fn binary_statements_close_into_distinct_fold_scopes() {
        let (left, right) = child_statements();
        let mut channel = Poseidon2M31Channel::default();
        let relations = UniversalRelations::draw(&mut channel);
        let component = component_claimed_sum(
            StatementInputWitness::Binary {
                left: &left,
                right: &right,
            },
            &relations,
        );
        let inputs = input_statement_terms(&left, LEFT_RECURSION_VERIFIER_ID, &relations)
            + input_statement_terms(&right, RIGHT_RECURSION_VERIFIER_ID, &relations);
        let children = statement_scope_terms(&left, LEFT_STATEMENT_SCOPE, &relations)
            .expect("left fixture statement has canonical width")
            + statement_scope_terms(&right, RIGHT_STATEMENT_SCOPE, &relations)
                .expect("right fixture statement has canonical width");
        assert_eq!(component + inputs - children - children, QM31::zero());
    }

    #[rstest]
    fn statement_input_constraint_profile_stays_cubic() {
        use stwo_constraint_framework::expr::ExprEvaluator;

        let eval = eval(4, ProofKind::SegmentLeaf, &UniversalRelations::dummy());
        let degrees = eval
            .evaluate(ExprEvaluator::new())
            .constraint_degree_bounds();
        assert_eq!((degrees.len(), degrees.into_iter().max()), (4, Some(3)));
    }

    /// Words that `kind` does not read exactly as `statement_readers` declares.
    fn wrongly_declared_statement_words(kind: ProofKind, scopes: &[u32]) -> Vec<Vec<u32>> {
        let tables = crate::word_flow::frozen_fixed_tables();
        let flows = crate::word_flow::word_flows(&tables, "StatementWordRelation", kind);
        let declared = scopes.iter().flat_map(|&scope| {
            let readers = crate::word_flow::sorted(statement_readers(scope));
            (0..SPAN_STATEMENT_CANONICAL_WORDS as u32)
                .map(move |word| (vec![scope, word], readers.clone()))
        });
        let mut declared = declared.collect::<std::collections::BTreeMap<_, _>>();
        let mut wrong = Vec::new();
        for (word, flow) in flows {
            // The verifier emits the parent words outside every table.
            let is_parent = word[0] == PARENT_STATEMENT_SCOPE;
            let emitted = flow.emitters.len() + usize::from(is_parent);
            if declared.remove(&word) != Some(flow.readers.clone()) || emitted != flow.readers.len()
            {
                wrong.push(word);
            }
        }
        wrong.extend(declared.into_keys());
        wrong
    }

    #[rstest]
    #[case::segment(
        ProofKind::SegmentLeaf,
        &[SEGMENT_STATEMENT_SCOPE, VM_CLAIM_STATEMENT_SCOPE, PARENT_STATEMENT_SCOPE]
    )]
    #[case::binary(
        ProofKind::BinaryNode,
        &[LEFT_STATEMENT_SCOPE, RIGHT_STATEMENT_SCOPE, PARENT_STATEMENT_SCOPE]
    )]
    #[case::empty(ProofKind::EmptyLeaf, &[PARENT_STATEMENT_SCOPE])]
    fn statement_words_are_read_by_the_declared_tables(
        #[case] kind: ProofKind,
        #[case] scopes: &[u32],
    ) {
        assert_eq!(
            wrongly_declared_statement_words(kind, scopes),
            Vec::<Vec<u32>>::new()
        );
    }

    /// Dropping a lookup together with its declaration must be deliberate.
    #[rstest]
    #[case::segment(SEGMENT_STATEMENT_SCOPE, &["statement_input", "statement_semantics_input"])]
    #[case::left(
        LEFT_STATEMENT_SCOPE,
        &["statement_semantics_input", "vm_air_composition_input"]
    )]
    #[case::right(
        RIGHT_STATEMENT_SCOPE,
        &["statement_semantics_input", "vm_air_composition_input"]
    )]
    #[case::parent(PARENT_STATEMENT_SCOPE, &["statement_semantics_input"])]
    #[case::vm_claim(VM_CLAIM_STATEMENT_SCOPE, &["vm_public_claim_semantics_input"])]
    fn each_statement_scope_keeps_its_readers(#[case] scope: u32, #[case] expected: &[&str]) {
        assert_eq!(statement_readers(scope), expected);
    }
}

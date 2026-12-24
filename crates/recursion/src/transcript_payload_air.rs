//! Semantic payload adapter for the recursion transcript.
//!
//! Each trusted payload slot has one fixed source class, item coordinate, and
//! limb coordinate. Protocol words, PCS words and the preprocessed roots of
//! the segment lanes are constrained directly from verifier-owned constants.
//! Statement and proof words are exported through a scoped input relation so
//! later verification gadgets must use the same values that entered
//! Fiat-Shamir. Fixed relation multiplicities account for semantic words that
//! feed more than one verifier circuit.

use core::fmt;

use air::digest::{Digest8, M31Word, ProtocolId};
use air::poseidon2::DIGEST_WORDS;
use stwo::core::ColumnVec;
use stwo::core::fields::m31::{BaseField, P as M31_MODULUS};
use stwo::prover::backend::simd::SimdBackend;
use stwo::prover::poly::BitReversedOrder;
use stwo::prover::poly::circle::CircleEvaluation;
use stwo_constraint_framework::preprocessed_columns::PreProcessedColumnId;

use super::control_air::{
    LEFT_RECURSION_VERIFIER_ID, POSEIDON2_VERIFIER_ID, RIGHT_RECURSION_VERIFIER_ID,
    SEGMENT_VERIFIER_ID,
};
use super::fixed_columns::fixed_columns;
use super::kernel::{VerifierControlPlan, VerifierSchema, VerifierStep};
use super::protocol::{CanonicalWords, SECURE_WORD_COUNT};
use super::statement::canonical_layout;
use super::transcript::{RecordingTranscriptBackend, TranscriptTrace};
use super::transcript_binding_air::{TranscriptCallPreprocessed, UniversalTranscriptWitness};
use super::transcript_layout::{TranscriptLayout, TranscriptLayoutError, TranscriptWordSource};
use super::transcript_program::VerifierTranscriptExecution;
use super::wire::ProofKind;
use crate::fixed_columns::{MAX_LOG_SIZE, MIN_LOG_SIZE};

const PREPROCESSED_TREE: u32 = 0;
/// Statement word that starts the recursion root.
pub const RECURSION_ROOT_START: u32 = canonical_layout::JOB_RECURSION_ROOT_START as u32;

/// Non-interchangeable source classes for transcript payload words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum VerifierInputKind {
    Protocol = 1,
    Statement = 2,
    PcsParameters = 3,
    Commitment = 4,
    ClaimedSum = 5,
    SampledValue = 6,
    FriCommitment = 7,
    LastLayerCoefficient = 8,
    InteractionPowNonce = 9,
    PcsPowNonce = 10,
    VmPublicClaimDigest = 11,
    AirClaimedSum = 12,
    Poseidon2LogSize = 13,
    JointInteractionSeed = 14,
    SharedRelationSum = 15,
}

impl VerifierInputKind {
    pub const fn as_u32(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PayloadSource {
    kind: VerifierInputKind,
    item_index: u32,
    limb_index: u32,
    constant: Option<M31Word>,
    /// Consumes the input word that another payload slot exports, which
    /// makes both slots hold one value.
    repeats_input: bool,
}

/// Multiplicity that turns an emission into a consumption.
pub(crate) const CONSUME_ONCE: u32 = M31_MODULUS - 1;

/// What keeps a prover from choosing an absorbed value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PayloadOwner {
    /// The payload table fixes the value.
    Constant,
    /// The value is a word of the statement that the verifier states.
    Statement,
    /// A constraint of the consumers fixes the value.
    Checked,
    /// The value is proof content. The reason says why that is sound.
    ProverChosen(&'static str),
}

/// Trust declaration of one absorbed source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PayloadDeclaration {
    pub owner: PayloadOwner,
    /// Tables that consume the exported input word, once per entry.
    pub consumers: &'static [&'static str],
}

const OPENED: PayloadOwner = PayloadOwner::ProverChosen("every query opens a path to it");
const GROUND: PayloadOwner =
    PayloadOwner::ProverChosen("the proof-of-work check reads the challenge drawn after it");
const EVALUATED: PayloadOwner =
    PayloadOwner::ProverChosen("the AIR evaluation constrains it at a random point");
const FOLDED: PayloadOwner =
    PayloadOwner::ProverChosen("the last FRI fold compares the queries with it");

/// Declares who owns each source that a lane's transcript absorbs.
///
/// Neither match has a wildcard on the source kind, so a new kind cannot be
/// absorbed without a declaration.
pub const fn payload_declaration(
    schema: VerifierSchema,
    kind: VerifierInputKind,
    item_index: u32,
    limb_index: u32,
) -> PayloadDeclaration {
    use PayloadOwner::{Checked, Constant, Statement};
    use VerifierInputKind as Kind;
    use VerifierSchema::{Poseidon2, Recursion, Vm};

    let (owner, consumers): (_, &[&str]) = match (kind, schema) {
        (Kind::Protocol | Kind::PcsParameters | Kind::Poseidon2LogSize, _) => (Constant, &[]),
        (Kind::Statement, Recursion) if is_recursion_root_word(limb_index) => (
            Statement,
            &["statement_input", "transcript_payload", "merkle_root"],
        ),
        (Kind::Statement, _) => (Statement, &["statement_input"]),
        (Kind::Commitment, Vm | Poseidon2) if item_index == PREPROCESSED_TREE => {
            (Constant, &["merkle_root"])
        }
        (Kind::Commitment, _) => (OPENED, &["merkle_root"]),
        (Kind::FriCommitment, _) => (OPENED, &["merkle_root"]),
        (Kind::InteractionPowNonce, Vm | Poseidon2) => (GROUND, &["vm_public_logup_control"]),
        (Kind::InteractionPowNonce, Recursion) => (GROUND, &[]),
        (Kind::PcsPowNonce, _) => (GROUND, &[]),
        (Kind::JointInteractionSeed, _) => (Checked, &["vm_public_logup_control"]),
        (Kind::SharedRelationSum, _) => (
            Checked,
            &["vm_public_logup_input", "vm_public_logup_control"],
        ),
        (Kind::ClaimedSum, Vm) => (EVALUATED, &["vm_public_logup_input"]),
        (Kind::ClaimedSum, Poseidon2) => (EVALUATED, &["vm_public_logup_control"]),
        (Kind::ClaimedSum, Recursion) => (EVALUATED, &["vm_air_composition_input"]),
        // Second export of a claimed sum: no transcript step absorbs it.
        (Kind::AirClaimedSum, Vm | Poseidon2) => (EVALUATED, &["vm_air_composition_input"]),
        (Kind::AirClaimedSum, Recursion) => (EVALUATED, &[]),
        (Kind::SampledValue, _) => (EVALUATED, &["vm_air_composition_input", "pcs_deep_input"]),
        (Kind::LastLayerCoefficient, _) => (FOLDED, &["fri_verifier_input"]),
        (Kind::VmPublicClaimDigest, _) => (Checked, &["vm_public_claim_hash"]),
    };
    PayloadDeclaration { owner, consumers }
}

impl PayloadSource {
    const fn declaration(self, schema: VerifierSchema) -> PayloadDeclaration {
        payload_declaration(schema, self.kind, self.item_index, self.limb_index)
    }

    const fn input_relation_use_count(self, schema: VerifierSchema) -> u32 {
        if self.repeats_input {
            CONSUME_ONCE
        } else {
            self.declaration(schema).consumers.len() as u32
        }
    }

    /// Copies exported a second time, for the segment AIR evaluation.
    const fn air_claimed_sum_use_count(self, schema: VerifierSchema) -> u32 {
        match self.kind {
            VerifierInputKind::ClaimedSum => payload_declaration(
                schema,
                VerifierInputKind::AirClaimedSum,
                self.item_index,
                self.limb_index,
            )
            .consumers
            .len() as u32,
            _ => 0,
        }
    }
}

/// Payload values the verifier owns; a proof that absorbs others is rejected.
#[derive(Clone, Copy, Debug)]
pub struct PayloadConstants {
    pub protocol_id: ProtocolId,
    pub vm_preprocessed_root: Digest8,
    pub poseidon2_preprocessed_root: Digest8,
    pub poseidon2_log_size: M31Word,
}

const fn is_recursion_root_word(word_index: u32) -> bool {
    word_index >= RECURSION_ROOT_START && word_index < RECURSION_ROOT_START + DIGEST_WORDS as u32
}

#[derive(Clone, Copy)]
struct LaneContext<'a> {
    plan: &'a VerifierControlPlan,
    constants: &'a PayloadConstants,
    verifier_id: u32,
    segment_mask: u32,
    binary_mask: u32,
}

/// One payload word and the transcript frame cell that supplies its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PayloadRow {
    fixed: TranscriptPayloadFixedRow,
    hash_id: u32,
    word_index: u32,
}

/// Universal payload-source layout for one protocol and three verifier plans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptPayloadPreprocessed {
    log_size: u32,
    rows: Vec<PayloadRow>,
    vm_layout: TranscriptLayout,
    poseidon2_layout: TranscriptLayout,
    recursion_layout: TranscriptLayout,
}

impl TranscriptPayloadPreprocessed {
    /// First limb of one lane's preprocessed-tree commitment.
    #[cfg(test)]
    pub(crate) fn preprocessed_root_row(&self, verifier_id: u32) -> usize {
        self.rows
            .iter()
            .position(|row| {
                row.fixed.verifier_id == verifier_id
                    && (row.fixed.input_use_count == CONSUME_ONCE
                        || row.fixed.source_kind == VerifierInputKind::Commitment.as_u32()
                            && row.fixed.item_index == PREPROCESSED_TREE)
            })
            .expect("every lane absorbs a preprocessed commitment")
    }

    /// First word of one lane's payload rows of `kind`.
    #[cfg(test)]
    pub(crate) fn first_row_of(&self, verifier_id: u32, kind: VerifierInputKind) -> usize {
        self.rows
            .iter()
            .position(|row| {
                row.fixed.verifier_id == verifier_id && row.fixed.source_kind == kind.as_u32()
            })
            .expect("the lane absorbs this kind")
    }

    /// First limb of the recursion root that one child states.
    #[cfg(test)]
    pub(crate) fn stated_root_row(&self, verifier_id: u32) -> usize {
        self.rows
            .iter()
            .position(|row| {
                row.fixed.verifier_id == verifier_id
                    && row.fixed.source_kind == VerifierInputKind::Statement.as_u32()
                    && row.fixed.limb_index == RECURSION_ROOT_START
                    && row.fixed.input_use_count != CONSUME_ONCE
            })
            .expect("every lane absorbs its statement")
    }

    pub fn new(
        calls: &TranscriptCallPreprocessed,
        constants: &PayloadConstants,
    ) -> Result<Self, TranscriptPayloadError> {
        let vm_layout = calls.vm_layout().clone();
        let poseidon2_layout = calls.poseidon2_layout().clone();
        let recursion_layout = calls.recursion_layout().clone();
        let vm_count = payload_count(&vm_layout)?;
        let poseidon2_count = payload_count(&poseidon2_layout)?;
        let recursion_count = payload_count(&recursion_layout)?;
        let row_count = vm_count
            .checked_add(poseidon2_count)
            .ok_or(TranscriptPayloadError::RowCountOverflow)?
            .checked_add(
                recursion_count
                    .checked_mul(2)
                    .ok_or(TranscriptPayloadError::RowCountOverflow)?,
            )
            .ok_or(TranscriptPayloadError::RowCountOverflow)?;
        let padded_rows = row_count
            .checked_next_power_of_two()
            .ok_or(TranscriptPayloadError::RowCountOverflow)?
            .max(1 << MIN_LOG_SIZE);
        let log_size = padded_rows.ilog2();
        if log_size > MAX_LOG_SIZE {
            return Err(TranscriptPayloadError::LogSizeOutOfRange { log_size });
        }

        let mut rows = Vec::with_capacity(row_count);
        append_layout_rows(
            &mut rows,
            &vm_layout,
            LaneContext {
                plan: calls.vm_plan(),
                constants,
                verifier_id: SEGMENT_VERIFIER_ID,
                segment_mask: 1,
                binary_mask: 0,
            },
        )?;
        append_layout_rows(
            &mut rows,
            &poseidon2_layout,
            LaneContext {
                plan: calls.poseidon2_plan(),
                constants,
                verifier_id: POSEIDON2_VERIFIER_ID,
                segment_mask: 1,
                binary_mask: 0,
            },
        )?;
        append_layout_rows(
            &mut rows,
            &recursion_layout,
            LaneContext {
                plan: calls.recursion_plan(),
                constants,
                verifier_id: LEFT_RECURSION_VERIFIER_ID,
                segment_mask: 0,
                binary_mask: 1,
            },
        )?;
        append_layout_rows(
            &mut rows,
            &recursion_layout,
            LaneContext {
                plan: calls.recursion_plan(),
                constants,
                verifier_id: RIGHT_RECURSION_VERIFIER_ID,
                segment_mask: 0,
                binary_mask: 1,
            },
        )?;
        Ok(Self {
            log_size,
            rows,
            vm_layout,
            poseidon2_layout,
            recursion_layout,
        })
    }

    pub const fn log_size(&self) -> u32 {
        self.log_size
    }

    pub fn active_payload_count(&self, kind: ProofKind) -> usize {
        self.rows
            .iter()
            .filter(|row| match kind {
                ProofKind::SegmentLeaf => row.fixed.segment_mask == 1,
                ProofKind::BinaryNode => row.fixed.binary_mask == 1,
                ProofKind::EmptyLeaf => false,
            })
            .count()
    }

    pub fn active_input_count(&self, kind: ProofKind) -> usize {
        self.rows
            .iter()
            .filter(|row| {
                row.fixed.input_use_count != 0
                    && match kind {
                        ProofKind::SegmentLeaf => row.fixed.segment_mask == 1,
                        ProofKind::BinaryNode => row.fixed.binary_mask == 1,
                        ProofKind::EmptyLeaf => false,
                    }
            })
            .count()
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

fn payload_count(layout: &TranscriptLayout) -> Result<usize, TranscriptPayloadError> {
    layout
        .operations()
        .iter()
        .try_fold(0_usize, |total, operation| {
            let count = usize::try_from(operation.payload_word_count()).map_err(|_| {
                TranscriptPayloadError::PayloadCountOutOfRange {
                    count: operation.payload_word_count(),
                }
            })?;
            total
                .checked_add(count)
                .ok_or(TranscriptPayloadError::RowCountOverflow)
        })
}

fn append_layout_rows(
    rows: &mut Vec<PayloadRow>,
    layout: &TranscriptLayout,
    lane: LaneContext<'_>,
) -> Result<(), TranscriptPayloadError> {
    for operation in layout.operations() {
        let first_frame = usize::try_from(operation.first_hash_id()).map_err(|_| {
            TranscriptPayloadError::FrameIndexOutOfRange {
                hash_id: operation.first_hash_id(),
            }
        })?;
        let frame = layout.frames().get(first_frame).ok_or(
            TranscriptPayloadError::OperationFrameMissing {
                sequence: operation.sequence(),
            },
        )?;
        let encoded = operation.step().encode();
        let mut found = 0_u32;
        for (word_index, source) in frame.words().iter().copied().enumerate() {
            let TranscriptWordSource::Payload { index } = source else {
                continue;
            };
            if index != found {
                return Err(TranscriptPayloadError::PayloadIndexMismatch {
                    sequence: operation.sequence(),
                    expected: found,
                    actual: index,
                });
            }
            let word_index = u32::try_from(word_index)
                .map_err(|_| TranscriptPayloadError::WordIndexOutOfRange { word_index })?;
            let source = payload_source(lane.plan, lane.constants, operation.step(), index)?;
            let declared = source.declaration(lane.plan.schema()).owner == PayloadOwner::Constant;
            if declared != source.constant.is_some() {
                return Err(TranscriptPayloadError::ConstantDeclarationMismatch {
                    kind: source.kind,
                    item_index: source.item_index,
                });
            }
            rows.push(PayloadRow {
                fixed: TranscriptPayloadFixedRow {
                    row_mask: 1,
                    segment_mask: lane.segment_mask,
                    binary_mask: lane.binary_mask,
                    verifier_id: lane.verifier_id,
                    sequence: operation.sequence(),
                    tag: encoded.tag(),
                    arg: encoded.args(),
                    payload_index: index,
                    source_kind: source.kind.as_u32(),
                    item_index: source.item_index,
                    limb_index: source.limb_index,
                    constant_mask: u32::from(source.constant.is_some()),
                    input_use_count: source.input_relation_use_count(lane.plan.schema()),
                    constant_value: source.constant.unwrap_or(M31Word::ZERO).as_u32(),
                    vm_air_claimed_sum_mask: source.air_claimed_sum_use_count(lane.plan.schema()),
                },
                hash_id: frame.hash_id(),
                word_index,
            });
            found = found
                .checked_add(1)
                .ok_or(TranscriptPayloadError::PayloadIndexOverflow)?;
        }
        if found != operation.payload_word_count() {
            return Err(TranscriptPayloadError::PayloadCountMismatch {
                sequence: operation.sequence(),
                expected: operation.payload_word_count(),
                actual: found,
            });
        }
    }
    Ok(())
}

fn payload_source(
    plan: &VerifierControlPlan,
    constants: &PayloadConstants,
    step: VerifierStep,
    payload_index: u32,
) -> Result<PayloadSource, TranscriptPayloadError> {
    let dynamic = |kind, item_index, limb_index| PayloadSource {
        kind,
        item_index,
        limb_index,
        constant: None,
        repeats_input: false,
    };
    let constant = |kind, value| PayloadSource {
        kind,
        item_index: 0,
        limb_index: payload_index,
        constant: Some(value),
        repeats_input: false,
    };
    let source = match step {
        VerifierStep::BindProtocol => constant(
            VerifierInputKind::Protocol,
            indexed_word(
                "protocol",
                constants.protocol_id.digest().words(),
                payload_index,
            )?,
        ),
        VerifierStep::BindStatement => dynamic(VerifierInputKind::Statement, 0, payload_index),
        VerifierStep::BindPcsParameters => constant(
            VerifierInputKind::PcsParameters,
            indexed_word(
                "PCS parameters",
                &plan.pcs_parameters().canonical_words(),
                payload_index,
            )?,
        ),
        VerifierStep::AbsorbTraceCommitment { tree, .. } => {
            require_payload_width("commitment", payload_index, DIGEST_WORDS as u32)?;
            // The preprocessed columns are the verifier's own tables, so their
            // root is never the proof's to choose.
            let trusted_root = |root: Digest8| {
                indexed_word("preprocessed root", root.words(), payload_index)
                    .map(|word| constant(VerifierInputKind::Commitment, word))
            };
            match (tree, plan.schema()) {
                (PREPROCESSED_TREE, VerifierSchema::Vm) => {
                    trusted_root(constants.vm_preprocessed_root)?
                }
                (PREPROCESSED_TREE, VerifierSchema::Poseidon2) => {
                    trusted_root(constants.poseidon2_preprocessed_root)?
                }
                // A fixed column cannot hold the root of the fixed columns, so
                // the statement carries it up to the native verifier.
                (PREPROCESSED_TREE, VerifierSchema::Recursion) => PayloadSource {
                    kind: VerifierInputKind::Statement,
                    item_index: 0,
                    limb_index: RECURSION_ROOT_START + payload_index,
                    constant: None,
                    repeats_input: true,
                },
                _ => dynamic(VerifierInputKind::Commitment, tree, payload_index),
            }
        }
        VerifierStep::VerifyAndAbsorbInteractionPow { .. } => {
            require_payload_width(
                "interaction PoW nonce",
                payload_index,
                SECURE_WORD_COUNT as u32,
            )?;
            dynamic(VerifierInputKind::InteractionPowNonce, 0, payload_index)
        }
        VerifierStep::AbsorbJointInteractionSeeds => {
            indexed_qm31_source(VerifierInputKind::JointInteractionSeed, payload_index, 2)?
        }
        VerifierStep::AbsorbJointInteractionNonce { .. } => {
            require_payload_width(
                "joint interaction nonce",
                payload_index,
                SECURE_WORD_COUNT as u32,
            )?;
            dynamic(VerifierInputKind::InteractionPowNonce, 0, payload_index)
        }
        VerifierStep::AbsorbSharedRelationSum => {
            require_payload_width(
                "shared relation sum",
                payload_index,
                SECURE_WORD_COUNT as u32,
            )?;
            dynamic(VerifierInputKind::SharedRelationSum, 0, payload_index)
        }
        VerifierStep::AbsorbClaimedSums { count } => {
            indexed_qm31_source(VerifierInputKind::ClaimedSum, payload_index, count)?
        }
        VerifierStep::AbsorbSampledValues { count } => {
            indexed_qm31_source(VerifierInputKind::SampledValue, payload_index, count)?
        }
        VerifierStep::AbsorbFriCommitment { layer } => {
            require_payload_width("FRI commitment", payload_index, DIGEST_WORDS as u32)?;
            dynamic(VerifierInputKind::FriCommitment, layer, payload_index)
        }
        VerifierStep::AbsorbLastLayerCoefficients { count } => indexed_qm31_source(
            VerifierInputKind::LastLayerCoefficient,
            payload_index,
            count,
        )?,
        VerifierStep::VerifyAndAbsorbPcsPow { .. } => {
            require_payload_width("PCS PoW nonce", payload_index, SECURE_WORD_COUNT as u32)?;
            dynamic(VerifierInputKind::PcsPowNonce, 0, payload_index)
        }
        VerifierStep::AbsorbPublicClaim => match plan.schema() {
            VerifierSchema::Vm => {
                require_payload_width(
                    "VM public claim digest",
                    payload_index,
                    DIGEST_WORDS as u32,
                )?;
                dynamic(VerifierInputKind::VmPublicClaimDigest, 0, payload_index)
            }
            VerifierSchema::Poseidon2 => {
                require_payload_width("Poseidon2 log size", payload_index, 1)?;
                constant(
                    VerifierInputKind::Poseidon2LogSize,
                    constants.poseidon2_log_size,
                )
            }
            VerifierSchema::Recursion => {
                return Err(TranscriptPayloadError::UnexpectedPayload {
                    step,
                    payload_index,
                });
            }
        },
        VerifierStep::DrawInteractionSeed
        | VerifierStep::DrawRelationChallenge { .. }
        | VerifierStep::DrawCompositionRandomness
        | VerifierStep::DrawOodsPoint
        | VerifierStep::DrawDeepRandomness
        | VerifierStep::DrawFriAlpha { .. }
        | VerifierStep::DrawQueryBlock { .. }
        | VerifierStep::AccumulatePublicLogupTerm { .. }
        | VerifierStep::AssertVmSharedRelation
        | VerifierStep::AssertSegmentSharedRelationZero
        | VerifierStep::AssertGlobalLogupZero
        | VerifierStep::EvaluateAirInstruction { .. }
        | VerifierStep::AssertComposition { .. }
        | VerifierStep::VerifyTraceMerklePath { .. }
        | VerifierStep::EvaluateDeepQuotient { .. }
        | VerifierStep::VerifyFriMerklePath { .. }
        | VerifierStep::FoldFri { .. }
        | VerifierStep::VerifyLastLayer { .. }
        | VerifierStep::CloseRelation { .. }
        | VerifierStep::Complete => {
            return Err(TranscriptPayloadError::UnexpectedPayload {
                step,
                payload_index,
            });
        }
    };
    Ok(source)
}

fn indexed_qm31_source(
    kind: VerifierInputKind,
    payload_index: u32,
    item_count: u32,
) -> Result<PayloadSource, TranscriptPayloadError> {
    let payload_count = item_count
        .checked_mul(SECURE_WORD_COUNT as u32)
        .ok_or(TranscriptPayloadError::PayloadIndexOverflow)?;
    require_payload_width("QM31 array", payload_index, payload_count)?;
    Ok(PayloadSource {
        kind,
        item_index: payload_index / SECURE_WORD_COUNT as u32,
        limb_index: payload_index % SECURE_WORD_COUNT as u32,
        constant: None,
        repeats_input: false,
    })
}

fn indexed_word(
    field: &'static str,
    words: &[M31Word],
    index: u32,
) -> Result<M31Word, TranscriptPayloadError> {
    let index = usize::try_from(index)
        .map_err(|_| TranscriptPayloadError::PayloadIndexDoesNotFitUsize { index })?;
    words
        .get(index)
        .copied()
        .ok_or(TranscriptPayloadError::ConstantWordMissing {
            field,
            index,
            len: words.len(),
        })
}

fn require_payload_width(
    field: &'static str,
    index: u32,
    width: u32,
) -> Result<(), TranscriptPayloadError> {
    if index >= width {
        return Err(TranscriptPayloadError::PayloadWidthExceeded {
            field,
            index,
            width,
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
        row_mask: "recursion_transcript_payload_row_mask",
        segment_mask: "recursion_transcript_payload_segment_mask",
        binary_mask: "recursion_transcript_payload_binary_mask",
        verifier_id: "recursion_transcript_payload_verifier_id",
        sequence: "recursion_transcript_payload_sequence",
        tag: "recursion_transcript_payload_tag",
        arg: ["recursion_transcript_payload_arg_{}"; 4],
        payload_index: "recursion_transcript_payload_index",
        source_kind: "recursion_transcript_payload_source_kind",
        item_index: "recursion_transcript_payload_item_index",
        limb_index: "recursion_transcript_payload_limb_index",
        constant_mask: "recursion_transcript_payload_constant_mask",
        input_use_count: "recursion_transcript_payload_input_use_count",
        constant_value: "recursion_transcript_payload_constant",
        vm_air_claimed_sum_mask: "recursion_transcript_payload_vm_air_claimed_sum_mask",
    },
    embedded_proof_kind: crate::wire::ProofKind,
    embedded_params: {
        segment_active: u32::from(proof_kind == ProofKind::SegmentLeaf),
        binary_active: u32::from(proof_kind == ProofKind::BinaryNode),
        vm_air_claimed_sum_kind: VerifierInputKind::AirClaimedSum.as_u32(),
    },

    relation transcript_payload_word(9);
    relation verifier_input_word(5);

    fn transcript_payload(
        value,
        row_mask, segment_mask, binary_mask, verifier_id,
        sequence, tag, arg_0, arg_1, arg_2, arg_3,
        payload_index, source_kind, item_index, limb_index,
        constant_mask, input_use_count, constant_value, vm_air_claimed_sum_mask,
        segment_active, binary_active, vm_air_claimed_sum_kind,
    ) {
        let active = segment_mask * segment_active + binary_mask * binary_active;
        let shared_input = active * input_use_count;

        constrain enabler - row_mask;
        constrain (row_mask - active) * value;
        constrain active * constant_mask * (value - constant_value);

        emit(active) transcript_payload_word(
            verifier_id, sequence, tag, arg_0, arg_1, arg_2, arg_3, payload_index, value,
        );
        emit(shared_input) verifier_input_word(
            verifier_id, source_kind, item_index, limb_index, value,
        );
        emit(active * vm_air_claimed_sum_mask) verifier_input_word(
            verifier_id, vm_air_claimed_sum_kind, item_index, limb_index, value,
        );

        return value;
    }
}

pub use component::air::{Component, Eval};

/// Materializes active payload values from validated transcript executions.
/// Materializes active payload values from validated transcript executions.
pub fn push_transcript_payloads(
    table: &mut TranscriptPayloadTable,
    preprocessed: &TranscriptPayloadPreprocessed,
    witness: UniversalTranscriptWitness<'_>,
) -> Result<(), TranscriptPayloadError> {
    let (segment, poseidon2, left, right) = match witness {
        UniversalTranscriptWitness::Segment { vm, poseidon2 } => (
            Some(validated_trace(&preprocessed.vm_layout, vm)?),
            Some(validated_trace(&preprocessed.poseidon2_layout, poseidon2)?),
            None,
            None,
        ),
        UniversalTranscriptWitness::Binary { left, right } => (
            None,
            None,
            Some(validated_trace(&preprocessed.recursion_layout, left)?),
            Some(validated_trace(&preprocessed.recursion_layout, right)?),
        ),
        UniversalTranscriptWitness::Empty => (None, None, None, None),
    };

    for row in &preprocessed.rows {
        let trace = match row.fixed.verifier_id {
            SEGMENT_VERIFIER_ID => segment,
            POSEIDON2_VERIFIER_ID => poseidon2,
            LEFT_RECURSION_VERIFIER_ID => left,
            RIGHT_RECURSION_VERIFIER_ID => right,
            verifier_id => return Err(TranscriptPayloadError::UnknownVerifierId { verifier_id }),
        };
        let value = if let Some(trace) = trace {
            let frame_index = usize::try_from(row.hash_id).map_err(|_| {
                TranscriptPayloadError::FrameIndexOutOfRange {
                    hash_id: row.hash_id,
                }
            })?;
            let word_index = usize::try_from(row.word_index).map_err(|_| {
                TranscriptPayloadError::WordIndexDoesNotFitUsize {
                    word_index: row.word_index,
                }
            })?;
            trace
                .hash_frames
                .get(frame_index)
                .and_then(|frame| frame.words.get(word_index))
                .copied()
                .ok_or(TranscriptPayloadError::WordMissing {
                    verifier_id: row.fixed.verifier_id,
                    hash_id: row.hash_id,
                    word_index: row.word_index,
                })?
                .as_u32()
        } else {
            0
        };
        table.activate(TranscriptPayloadActivation { value });
    }
    Ok(())
}

fn validated_trace<'a>(
    layout: &TranscriptLayout,
    execution: &'a VerifierTranscriptExecution<RecordingTranscriptBackend>,
) -> Result<&'a TranscriptTrace, TranscriptPayloadError> {
    layout
        .validate_execution(execution.operations(), execution.backend().trace())
        .map_err(TranscriptPayloadError::Layout)?;
    Ok(execution.backend().trace())
}

/// Invalid payload preprocessing or witness materialization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TranscriptPayloadError {
    Layout(TranscriptLayoutError),
    ConstantDeclarationMismatch {
        kind: VerifierInputKind,
        item_index: u32,
    },
    RowCountOverflow,
    LogSizeOutOfRange {
        log_size: u32,
    },
    PayloadCountOutOfRange {
        count: u32,
    },
    FrameIndexOutOfRange {
        hash_id: u32,
    },
    OperationFrameMissing {
        sequence: u32,
    },
    WordIndexOutOfRange {
        word_index: usize,
    },
    WordIndexDoesNotFitUsize {
        word_index: u32,
    },
    PayloadIndexMismatch {
        sequence: u32,
        expected: u32,
        actual: u32,
    },
    PayloadIndexOverflow,
    PayloadCountMismatch {
        sequence: u32,
        expected: u32,
        actual: u32,
    },
    PayloadIndexDoesNotFitUsize {
        index: u32,
    },
    ConstantWordMissing {
        field: &'static str,
        index: usize,
        len: usize,
    },
    PayloadWidthExceeded {
        field: &'static str,
        index: u32,
        width: u32,
    },
    UnexpectedPayload {
        step: VerifierStep,
        payload_index: u32,
    },
    UnknownVerifierId {
        verifier_id: u32,
    },
    WordMissing {
        verifier_id: u32,
        hash_id: u32,
        word_index: u32,
    },
}

impl fmt::Display for TranscriptPayloadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Layout(error) => write!(formatter, "invalid transcript layout: {error}"),
            Self::ConstantDeclarationMismatch { kind, item_index } => write!(
                formatter,
                "{kind:?} item {item_index} is declared constant but absorbed as proof content, or the reverse"
            ),
            Self::RowCountOverflow => write!(formatter, "transcript payload row count overflowed"),
            Self::LogSizeOutOfRange { log_size } => write!(
                formatter,
                "transcript payload log size {log_size} exceeds the supported maximum {MAX_LOG_SIZE}"
            ),
            Self::PayloadCountOutOfRange { count } => {
                write!(
                    formatter,
                    "transcript payload count {count} does not fit usize"
                )
            }
            Self::FrameIndexOutOfRange { hash_id } => {
                write!(
                    formatter,
                    "transcript frame index {hash_id} does not fit usize"
                )
            }
            Self::OperationFrameMissing { sequence } => write!(
                formatter,
                "transcript operation {sequence} has no mix frame"
            ),
            Self::WordIndexOutOfRange { word_index } => {
                write!(
                    formatter,
                    "transcript word index {word_index} does not fit u32"
                )
            }
            Self::WordIndexDoesNotFitUsize { word_index } => write!(
                formatter,
                "transcript word index {word_index} does not fit usize"
            ),
            Self::PayloadIndexMismatch {
                sequence,
                expected,
                actual,
            } => write!(
                formatter,
                "transcript operation {sequence} payload index is {actual}, expected {expected}"
            ),
            Self::PayloadIndexOverflow => write!(formatter, "transcript payload index overflowed"),
            Self::PayloadCountMismatch {
                sequence,
                expected,
                actual,
            } => write!(
                formatter,
                "transcript operation {sequence} has {actual} payload words, expected {expected}"
            ),
            Self::PayloadIndexDoesNotFitUsize { index } => {
                write!(
                    formatter,
                    "transcript payload index {index} does not fit usize"
                )
            }
            Self::ConstantWordMissing { field, index, len } => write!(
                formatter,
                "{field} payload index {index} exceeds length {len}"
            ),
            Self::PayloadWidthExceeded {
                field,
                index,
                width,
            } => write!(
                formatter,
                "{field} payload index {index} exceeds width {width}"
            ),
            Self::UnexpectedPayload {
                step,
                payload_index,
            } => write!(
                formatter,
                "non-payload verifier step {step:?} has payload index {payload_index}"
            ),
            Self::UnknownVerifierId { verifier_id } => {
                write!(formatter, "unknown transcript verifier id {verifier_id}")
            }
            Self::WordMissing {
                verifier_id,
                hash_id,
                word_index,
            } => write!(
                formatter,
                "transcript verifier {verifier_id} frame {hash_id} has no word {word_index}"
            ),
        }
    }
}

impl std::error::Error for TranscriptPayloadError {}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use itertools::Itertools;
    use rstest::rstest;

    use super::*;

    #[test]
    fn sampled_values_feed_both_composition_and_deep_circuits() {
        let source = PayloadSource {
            kind: VerifierInputKind::SampledValue,
            item_index: 0,
            limb_index: 0,
            constant: None,
            repeats_input: false,
        };
        assert_eq!(source.input_relation_use_count(VerifierSchema::Vm), 2);
    }

    #[rstest]
    #[case::vm(VerifierSchema::Vm, 1)]
    #[case::poseidon2(VerifierSchema::Poseidon2, 1)]
    #[case::recursion(VerifierSchema::Recursion, 0)]
    fn interaction_nonce_use_matches_the_verifier_lane(
        #[case] schema: VerifierSchema,
        #[case] expected: u32,
    ) {
        let source = PayloadSource {
            kind: VerifierInputKind::InteractionPowNonce,
            item_index: 0,
            limb_index: 0,
            constant: None,
            repeats_input: false,
        };
        assert_eq!(source.input_relation_use_count(schema), expected);
    }

    fn frozen_constants(profile: &crate::profile::FrozenProtocolProfile) -> PayloadConstants {
        PayloadConstants {
            protocol_id: profile.manifest().protocol_id(),
            vm_preprocessed_root: profile.vm_preprocessed_root(),
            poseidon2_preprocessed_root: profile.poseidon2_preprocessed_root(),
            poseidon2_log_size: M31Word::ZERO,
        }
    }

    /// Every absorbed word of the frozen plans with its verifier schema.
    fn frozen_sources() -> Vec<(VerifierSchema, PayloadSource)> {
        let profile = crate::profile::frozen_protocol_profile().expect("frozen profile is valid");
        let constants = frozen_constants(&profile);
        let mut sources = Vec::new();
        for plan in [
            profile.vm_plan(),
            profile.poseidon2_plan(),
            profile.recursion_plan(),
        ] {
            let layout = TranscriptLayout::new(plan).expect("frozen plan has a layout");
            for operation in layout.operations() {
                for index in 0..operation.payload_word_count() {
                    let source = payload_source(plan, &constants, operation.step(), index)
                        .expect("every frozen payload word has a source");
                    sources.push((plan.schema(), source));
                }
            }
        }
        sources
    }

    /// Every source that the frozen plans absorb, with one entry per tree.
    fn frozen_declarations() -> BTreeMap<String, PayloadDeclaration> {
        frozen_sources()
            .into_iter()
            .map(|(schema, source)| {
                let detail = match source.kind {
                    VerifierInputKind::Commitment => format!(" {}", source.item_index),
                    VerifierInputKind::Statement
                        if schema == VerifierSchema::Recursion
                            && is_recursion_root_word(source.limb_index) =>
                    {
                        " root".to_owned()
                    }
                    _ => String::new(),
                };
                (
                    format!("{schema:?} {:?}{detail}", source.kind),
                    source.declaration(schema),
                )
            })
            .collect()
    }

    /// Everything a prover may choose. A value that must match a trusted one
    /// does not belong here.
    #[test]
    fn only_these_absorbed_values_are_the_provers_choice() {
        let chosen = frozen_declarations()
            .into_iter()
            .filter(|(_, declared)| matches!(declared.owner, PayloadOwner::ProverChosen(_)))
            .map(|(source, _)| source)
            .collect::<Vec<_>>();
        assert_eq!(
            chosen,
            [
                "Poseidon2 ClaimedSum",
                "Poseidon2 Commitment 1",
                "Poseidon2 Commitment 2",
                "Poseidon2 Commitment 3",
                "Poseidon2 FriCommitment",
                "Poseidon2 InteractionPowNonce",
                "Poseidon2 LastLayerCoefficient",
                "Poseidon2 PcsPowNonce",
                "Poseidon2 SampledValue",
                "Recursion ClaimedSum",
                "Recursion Commitment 1",
                "Recursion Commitment 2",
                "Recursion Commitment 3",
                "Recursion FriCommitment",
                "Recursion InteractionPowNonce",
                "Recursion LastLayerCoefficient",
                "Recursion PcsPowNonce",
                "Recursion SampledValue",
                "Vm ClaimedSum",
                "Vm Commitment 1",
                "Vm Commitment 2",
                "Vm Commitment 3",
                "Vm FriCommitment",
                "Vm InteractionPowNonce",
                "Vm LastLayerCoefficient",
                "Vm PcsPowNonce",
                "Vm SampledValue",
            ]
        );
    }

    /// Readers of every exported word of the lanes that `kind` runs.
    fn declared_readers(kind: ProofKind) -> BTreeMap<Vec<u32>, Vec<&'static str>> {
        let mut words = BTreeMap::new();
        for (schema, source) in frozen_sources() {
            let lanes: &[u32] = match (schema, kind) {
                (VerifierSchema::Vm, ProofKind::SegmentLeaf) => &[SEGMENT_VERIFIER_ID],
                (VerifierSchema::Poseidon2, ProofKind::SegmentLeaf) => &[POSEIDON2_VERIFIER_ID],
                (VerifierSchema::Recursion, ProofKind::BinaryNode) => {
                    &[LEFT_RECURSION_VERIFIER_ID, RIGHT_RECURSION_VERIFIER_ID]
                }
                _ => &[],
            };
            let mut kinds = vec![source.kind];
            if source.kind == VerifierInputKind::ClaimedSum {
                kinds.push(VerifierInputKind::AirClaimedSum);
            }
            for (&lane, &exported) in lanes.iter().cartesian_product(&kinds) {
                let (item, limb) = (source.item_index, source.limb_index);
                let readers = payload_declaration(schema, exported, item, limb).consumers;
                if !readers.is_empty() {
                    words.insert(
                        vec![lane, exported.as_u32(), item, limb],
                        crate::word_flow::sorted(readers),
                    );
                }
            }
        }
        words
    }

    #[rstest]
    #[case::segment(ProofKind::SegmentLeaf)]
    #[case::binary(ProofKind::BinaryNode)]
    #[case::empty(ProofKind::EmptyLeaf)]
    fn exported_words_are_read_by_the_declared_tables(#[case] kind: ProofKind) {
        let tables = crate::word_flow::frozen_fixed_tables();
        let flows = crate::word_flow::word_flows(&tables, "VerifierInputWordRelation", kind);
        let mut declared = declared_readers(kind);
        let mut wrong = Vec::new();
        for (word, flow) in flows {
            if declared.remove(&word) != Some(flow.readers.clone())
                || flow.emitters.len() != flow.readers.len()
            {
                wrong.push(word);
            }
        }
        wrong.extend(declared.into_keys());
        assert_eq!(wrong, Vec::<Vec<u32>>::new());
    }

    /// Dropping a lookup together with its declaration must be deliberate.
    #[test]
    fn each_absorbed_value_keeps_its_readers() {
        let readers = frozen_declarations()
            .into_iter()
            .filter(|(_, declared)| !declared.consumers.is_empty())
            .map(|(source, declared)| format!("{source}: {}", declared.consumers.join(", ")))
            .collect::<Vec<_>>();
        assert_eq!(
            readers,
            [
                "Poseidon2 ClaimedSum: vm_public_logup_control",
                "Poseidon2 Commitment 0: merkle_root",
                "Poseidon2 Commitment 1: merkle_root",
                "Poseidon2 Commitment 2: merkle_root",
                "Poseidon2 Commitment 3: merkle_root",
                "Poseidon2 FriCommitment: merkle_root",
                "Poseidon2 InteractionPowNonce: vm_public_logup_control",
                "Poseidon2 JointInteractionSeed: vm_public_logup_control",
                "Poseidon2 LastLayerCoefficient: fri_verifier_input",
                "Poseidon2 SampledValue: vm_air_composition_input, pcs_deep_input",
                "Poseidon2 Statement: statement_input",
                "Recursion ClaimedSum: vm_air_composition_input",
                "Recursion Commitment 1: merkle_root",
                "Recursion Commitment 2: merkle_root",
                "Recursion Commitment 3: merkle_root",
                "Recursion FriCommitment: merkle_root",
                "Recursion LastLayerCoefficient: fri_verifier_input",
                "Recursion SampledValue: vm_air_composition_input, pcs_deep_input",
                "Recursion Statement: statement_input",
                "Recursion Statement root: statement_input, transcript_payload, merkle_root",
                "Vm ClaimedSum: vm_public_logup_input",
                "Vm Commitment 0: merkle_root",
                "Vm Commitment 1: merkle_root",
                "Vm Commitment 2: merkle_root",
                "Vm Commitment 3: merkle_root",
                "Vm FriCommitment: merkle_root",
                "Vm InteractionPowNonce: vm_public_logup_control",
                "Vm JointInteractionSeed: vm_public_logup_control",
                "Vm LastLayerCoefficient: fri_verifier_input",
                "Vm SampledValue: vm_air_composition_input, pcs_deep_input",
                "Vm SharedRelationSum: vm_public_logup_input, vm_public_logup_control",
                "Vm Statement: statement_input",
                "Vm VmPublicClaimDigest: vm_public_claim_hash",
            ]
        );
    }

    #[rstest]
    #[case::vm(VerifierSchema::Vm, &["vm_air_composition_input"])]
    #[case::poseidon2(VerifierSchema::Poseidon2, &["vm_air_composition_input"])]
    #[case::recursion(VerifierSchema::Recursion, &[])]
    fn each_claimed_sum_keeps_its_air_evaluation(
        #[case] schema: VerifierSchema,
        #[case] expected: &[&str],
    ) {
        let kind = VerifierInputKind::AirClaimedSum;
        assert_eq!(payload_declaration(schema, kind, 0, 0).consumers, expected);
    }

    #[test]
    fn a_checked_value_has_a_consumer() {
        let unchecked = frozen_declarations()
            .into_iter()
            .filter(|(_, declared)| {
                matches!(
                    declared.owner,
                    PayloadOwner::Checked | PayloadOwner::Statement
                ) && declared.consumers.is_empty()
            })
            .map(|(source, _)| source)
            .collect::<Vec<_>>();
        assert_eq!(unchecked, Vec::<String>::new());
    }

    #[rstest]
    #[case::segment(ProofKind::SegmentLeaf, 1)]
    #[case::binary(ProofKind::BinaryNode, 0)]
    fn active_profile_interaction_nonce_rows_have_exact_external_uses(
        #[case] kind: ProofKind,
        #[case] expected: u32,
    ) {
        let profile = crate::profile::frozen_protocol_profile().expect("frozen profile is valid");
        let calls = TranscriptCallPreprocessed::new(
            profile.vm_plan(),
            profile.poseidon2_plan(),
            profile.recursion_plan(),
        )
        .expect("active transcript layouts are valid");
        let preprocessing = TranscriptPayloadPreprocessed::new(
            &calls,
            &PayloadConstants {
                protocol_id: profile.manifest().protocol_id(),
                vm_preprocessed_root: profile.vm_preprocessed_root(),
                poseidon2_preprocessed_root: profile.poseidon2_preprocessed_root(),
                poseidon2_log_size: M31Word::ZERO,
            },
        )
        .expect("active payload layout is valid");
        let active_nonce_rows = preprocessing
            .rows
            .iter()
            .filter(|row| {
                row.fixed.source_kind == VerifierInputKind::InteractionPowNonce.as_u32()
                    && match kind {
                        ProofKind::SegmentLeaf => row.fixed.segment_mask == 1,
                        ProofKind::BinaryNode => row.fixed.binary_mask == 1,
                        ProofKind::EmptyLeaf => false,
                    }
            })
            .collect::<Vec<_>>();
        assert_eq!(
            (
                active_nonce_rows.len(),
                active_nonce_rows
                    .iter()
                    .all(|row| row.fixed.input_use_count == expected),
            ),
            (8, true),
        );
    }

    #[test]
    fn shared_relation_sum_feeds_public_logup_and_joint_cancellation() {
        let source = PayloadSource {
            kind: VerifierInputKind::SharedRelationSum,
            item_index: 0,
            limb_index: 0,
            constant: None,
            repeats_input: false,
        };
        assert_eq!(source.input_relation_use_count(VerifierSchema::Vm), 2);
    }

    #[test]
    fn poseidon2_log_size_is_a_verifier_owned_constant() {
        let plan = crate::transcript_program::tests::plan_for_schema(VerifierSchema::Poseidon2, 1);
        let log_size = M31Word::from(11_u16);
        let source = payload_source(
            &plan,
            &PayloadConstants {
                protocol_id: ProtocolId::from(Digest8::ZERO),
                vm_preprocessed_root: Digest8::ZERO,
                poseidon2_preprocessed_root: Digest8::ZERO,
                poseidon2_log_size: log_size,
            },
            VerifierStep::AbsorbPublicClaim,
            0,
        )
        .expect("the fixed Poseidon2 claim has one word");
        assert_eq!(
            (
                source.kind,
                source.constant,
                source.input_relation_use_count(VerifierSchema::Poseidon2),
            ),
            (VerifierInputKind::Poseidon2LogSize, Some(log_size), 0),
        );
    }
}

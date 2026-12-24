//! Native prover and verifier for the universal recursion AIR.
//!
//! The trusted preprocessing owns the generated 36-component roster and its
//! fixed geometry. Proving commits the relation-independent main trace first,
//! derives every LogUp challenge from the manifest-bound transcript, then
//! materializes the interaction trace under those challenges.

use core::fmt;

use air::digest::{Digest8, ProtocolId, RecursionPreprocessedRoot};
use num_traits::Zero;
use prover::VerificationError;
use prover::poseidon2_channel::{Poseidon2M31MerkleChannel, Poseidon2M31MerkleHasher};
use prover::proof_shape::{ProofShapeError, check_canonical_hashes, is_canonical, verify_stark};
use stwo::core::air::Components as CoreComponents;
use stwo::core::channel::Channel;
use stwo::core::fields::qm31::SecureField;
use stwo::core::pcs::quotients::CommitmentSchemeProofAux;
use stwo::core::pcs::{CommitmentSchemeVerifier, PcsConfig, TreeVec};
use stwo::core::poly::circle::CanonicCoset;
use stwo::core::proof::StarkProof;
use stwo::core::utils::MaybeOwned;
use stwo::prover::backend::simd::SimdBackend;
use stwo::prover::poly::circle::PolyOps;
use stwo::prover::poly::twiddles::TwiddleTree;
use stwo::prover::vcs_lifted::prover::MerkleProverLifted;
use stwo::prover::{CommitmentSchemeProver, CommitmentTreeProver, Poly};
use stwo_constraint_framework::preprocessed_columns::PreProcessedColumnId;

use crate::profile::{FrozenProtocolProfile, RootProofWire, recursion_preprocessed_column_ids};
use crate::profiled_channel::{ProfiledPoseidon2M31Channel, ProfiledPoseidon2M31MerkleChannel};
use crate::recursion_air_program::universal_components;
use crate::roster::{PerComponent, UniversalComponentLogSizes};
use crate::segment_leaf::VmSegmentLeafWire;
use crate::statement::SpanStatement;
use crate::universal_relations::UniversalRelations;
use crate::universal_witness::{
    UniversalColumn, UniversalInteractions, UniversalMainWitness, UniversalPreprocessing,
    UniversalTrace, UniversalWitnessError, into_interactions, prepare_binary_node,
    prepare_empty_leaf, prepare_segment_leaf, universal_public_relation_sum,
};
use crate::wire::ProofKind;

/// Extended columns and their Poseidon2 commitment.
type ColumnTree = CommitmentTreeProver<SimdBackend, ProfiledPoseidon2M31MerkleChannel>;

/// Verifier-owned universal preprocessing and its cached Poseidon commitment.
pub struct RecursionPreprocessing {
    protocol: ProtocolId,
    component_log_sizes: UniversalComponentLogSizes,
    column_log_sizes: TreeVec<Vec<u32>>,
    ids: Vec<PreProcessedColumnId>,
    committed: ColumnTree,
}

impl RecursionPreprocessing {
    /// Trusted root of the fixed columns, as built from the frozen profile.
    pub fn root(&self) -> Result<RecursionPreprocessedRoot, RecursionProofError> {
        Digest8::try_from(self.committed.commitment.root().0)
            .map(RecursionPreprocessedRoot::from)
            .map_err(|_| RecursionProofError::Geometry("non-canonical preprocessing root"))
    }

    /// The frozen geometry over an empty tree, whose root no proof can match.
    #[cfg(test)]
    pub(crate) fn without_fixed_columns(profile: &FrozenProtocolProfile) -> Self {
        Self {
            protocol: profile.manifest().protocol_id(),
            component_log_sizes: *profile.recursion_program().component_log_sizes(),
            column_log_sizes: profile.recursion_program().column_log_sizes().clone(),
            ids: recursion_preprocessed_column_ids(),
            committed: commit_fixed_tree(
                profile.manifest().recursion_pcs().config(),
                UniversalTrace::new(),
            ),
        }
    }
}

/// Public component geometry selecting one universal predicate branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecursionComponentClaim {
    pub proof_kind: ProofKind,
    pub log_sizes: UniversalComponentLogSizes,
}

/// Public LogUp claims and interaction-tree geometry.
#[derive(Clone, Debug)]
pub struct RecursionInteractionClaim {
    pub claimed_sums: PerComponent<SecureField>,
    pub public_relation_sum: SecureField,
    pub log_sizes: Vec<u32>,
}

/// One manifest-shaped native proof of a universal recursion statement.
#[derive(Clone, Debug)]
pub struct RecursionProof {
    pub protocol: ProtocolId,
    pub statement: SpanStatement,
    pub component_claim: RecursionComponentClaim,
    pub interaction_claim: RecursionInteractionClaim,
    pub stark_proof: StarkProof<Poseidon2M31MerkleHasher>,
    /// Expansion data required to encode independent raw-query child openings.
    pub stark_aux: CommitmentSchemeProofAux<Poseidon2M31MerkleHasher>,
    pub interaction_pow: u64,
}

/// Preprocesses the fixed universal AIR under the frozen protocol profile.
pub fn preprocess_recursion(
    profile: &FrozenProtocolProfile,
) -> Result<RecursionPreprocessing, RecursionProofError> {
    let universal = UniversalPreprocessing::new(profile).map_err(RecursionProofError::Witness)?;
    let fixed_columns = universal
        .preprocessed_components(&profile.recursion_program().column_log_sizes()[0])
        .map_err(RecursionProofError::Witness)?
        .into_iter()
        .flatten()
        .collect();
    drop(universal);
    commit_fixed_columns(profile, fixed_columns)
}

fn commit_fixed_columns(
    profile: &FrozenProtocolProfile,
    trace: UniversalTrace,
) -> Result<RecursionPreprocessing, RecursionProofError> {
    let column_log_sizes = profile.recursion_program().column_log_sizes().clone();
    let component_log_sizes = *profile.recursion_program().component_log_sizes();
    let ids = recursion_preprocessed_column_ids();
    if trace.len() != ids.len() {
        return Err(RecursionProofError::Geometry(
            "preprocessing column count differs from the frozen registry",
        ));
    }
    let committed = commit_fixed_tree(profile.manifest().recursion_pcs().config(), trace);
    Ok(RecursionPreprocessing {
        protocol: profile.manifest().protocol_id(),
        component_log_sizes,
        column_log_sizes,
        ids,
        committed,
    })
}

/// Extends and commits the fixed columns outside any proof transcript.
fn commit_fixed_tree(config: PcsConfig, trace: UniversalTrace) -> ColumnTree {
    let max_log_size = trace.iter().map(|c| c.domain.log_size()).max().unwrap_or(0);
    let twiddles = twiddles_for(max_log_size, config);
    let mut scheme = CommitmentSchemeProver::<_, Poseidon2M31MerkleChannel>::new(config, &twiddles);
    let mut builder = scheme.tree_builder();
    builder.extend_evals(trace);
    builder.commit(&mut Default::default());
    let Some(MaybeOwned::Owned(tree)) = scheme.trees.0.pop() else {
        unreachable!("the builder appends one owned tree")
    };
    CommitmentTreeProver {
        polynomials: tree.polynomials,
        commitment: tree.commitment,
    }
}

/// Proves one authenticated VM segment through the universal recursion AIR.
pub fn prove_segment_leaf(
    profile: &FrozenProtocolProfile,
    preprocessing: &RecursionPreprocessing,
    leaf: &VmSegmentLeafWire,
) -> Result<RecursionProof, RecursionProofError> {
    validate_preprocessing(profile, preprocessing)?;
    check_recursion_root(preprocessing, leaf.statement())?;
    let main = prepare_segment_leaf(profile, leaf).map_err(RecursionProofError::Witness)?;
    prove_prepared(profile, preprocessing, *leaf.statement(), main)
}

/// Proves one canonical padding statement through the universal recursion AIR.
pub fn prove_empty_leaf(
    profile: &FrozenProtocolProfile,
    preprocessing: &RecursionPreprocessing,
    statement: &SpanStatement,
) -> Result<RecursionProof, RecursionProofError> {
    validate_preprocessing(profile, preprocessing)?;
    check_recursion_root(preprocessing, statement)?;
    let main = prepare_empty_leaf(profile, statement).map_err(RecursionProofError::Witness)?;
    prove_prepared(profile, preprocessing, *statement, main)
}

/// Proves one parent whose complete witness verifies two recursion children.
pub fn prove_binary_node(
    profile: &FrozenProtocolProfile,
    preprocessing: &RecursionPreprocessing,
    left: &RootProofWire,
    right: &RootProofWire,
) -> Result<RecursionProof, RecursionProofError> {
    validate_preprocessing(profile, preprocessing)?;
    let statement = SpanStatement::fold(left.statement(), right.statement())
        .map_err(|error| RecursionProofError::StatementFold(error.to_string()))?;
    check_recursion_root(preprocessing, &statement)?;
    let main = prepare_binary_node(profile, left, right).map_err(RecursionProofError::Witness)?;
    prove_prepared(profile, preprocessing, statement, main)
}

fn prove_prepared(
    profile: &FrozenProtocolProfile,
    preprocessing: &RecursionPreprocessing,
    statement: SpanStatement,
    main: UniversalMainWitness,
) -> Result<RecursionProof, RecursionProofError> {
    let config = profile.manifest().recursion_pcs().config();
    let interaction_pow_bits = profile.manifest().recursion_pcs().interaction_pow_bits();
    let twiddles = universal_twiddles(&preprocessing.column_log_sizes, config);
    let mut channel = ProfiledPoseidon2M31Channel::for_recursion_proof(
        profile.recursion_plan(),
        preprocessing.protocol,
        &statement,
    )
    .map_err(|error| RecursionProofError::Transcript(error.to_string()))?;
    let mut commitment_scheme =
        CommitmentSchemeProver::<_, ProfiledPoseidon2M31MerkleChannel>::new(config, &twiddles);
    commitment_scheme.commit_tree(MaybeOwned::Borrowed(&preprocessing.committed), &mut channel);
    let original = commit_main_tree(config, &twiddles, main.original_columns());
    commitment_scheme.commit_tree(MaybeOwned::Owned(original), &mut channel);
    channel
        .absorb_recursion_public_claim()
        .map_err(|error| RecursionProofError::Transcript(error.to_string()))?;
    let interaction_pow = <SimdBackend as stwo::core::proof_of_work::GrindOps<_>>::grind(
        &channel,
        interaction_pow_bits,
    );
    channel.mix_u64(interaction_pow);
    let relations = UniversalRelations::draw(&mut channel);
    let proof_kind = main.proof_kind();
    let UniversalInteractions {
        trace: interaction_trace,
        claimed_sums,
        public_relation_sum,
    } = into_interactions(main, &relations).map_err(RecursionProofError::Witness)?;
    let interaction_log_sizes = interaction_trace
        .iter()
        .map(|column| column.domain.log_size())
        .collect::<Vec<_>>();

    channel
        .absorb_claimed_sums(&claimed_sums.into_array())
        .map_err(|error| RecursionProofError::Transcript(error.to_string()))?;
    commit_trace(&mut commitment_scheme, interaction_trace, &mut channel);

    let components = universal_components(
        &preprocessing.ids,
        &relations,
        proof_kind,
        &preprocessing.component_log_sizes,
        &claimed_sums,
    );
    let extended = stwo::prover::prove_ex(
        &components.provers(),
        &mut channel,
        commitment_scheme,
        false,
    )
    .map_err(|error| RecursionProofError::Stwo(error.to_string()))?;
    channel
        .finish()
        .map_err(|error| RecursionProofError::Transcript(error.to_string()))?;

    Ok(RecursionProof {
        protocol: preprocessing.protocol,
        statement,
        component_claim: RecursionComponentClaim {
            proof_kind,
            log_sizes: preprocessing.component_log_sizes,
        },
        interaction_claim: RecursionInteractionClaim {
            claimed_sums,
            public_relation_sum,
            log_sizes: interaction_log_sizes,
        },
        stark_proof: extended.proof,
        stark_aux: extended.aux,
        interaction_pow,
    })
}

/// Verifies one recursion proof against caller-owned protocol and statement claims.
pub fn verify_recursion_proof(
    profile: &FrozenProtocolProfile,
    preprocessing: &RecursionPreprocessing,
    expected_protocol: ProtocolId,
    expected_statement: &SpanStatement,
    proof: RecursionProof,
) -> Result<(), RecursionProofError> {
    validate_preprocessing(profile, preprocessing)?;
    if expected_protocol != preprocessing.protocol || proof.protocol != expected_protocol {
        return Err(RecursionProofError::ProtocolMismatch);
    }
    if expected_statement != &proof.statement {
        return Err(RecursionProofError::StatementMismatch);
    }
    if expected_statement.job().complete().protocol() != expected_protocol {
        return Err(RecursionProofError::StatementProtocolMismatch);
    }
    // Every proof below was verified against the fixed columns named here.
    check_recursion_root(preprocessing, expected_statement)?;
    let expected_kind = ProofKind::for_statement(expected_statement);
    if proof.component_claim.proof_kind != expected_kind {
        return Err(RecursionProofError::ProofKindMismatch);
    }
    if proof.component_claim.log_sizes != preprocessing.component_log_sizes {
        return Err(RecursionProofError::ComponentLogSizesMismatch);
    }
    if proof.interaction_claim.log_sizes != preprocessing.column_log_sizes[2] {
        return Err(RecursionProofError::InteractionLogSizesMismatch);
    }
    let config = profile.manifest().recursion_pcs().config();
    if proof.stark_proof.config != config {
        return Err(RecursionProofError::PcsConfigMismatch);
    }
    if proof.stark_proof.commitments.len() != crate::kernel::COMMITMENT_TREE_COUNT {
        return Err(RecursionProofError::CommitmentCountMismatch);
    }
    // The transcript and the sums below accept only canonical words.
    check_canonical_hashes(&proof.stark_proof).map_err(RecursionProofError::Shape)?;
    let sums = proof.interaction_claim.claimed_sums.into_array();
    if !sums.into_iter().all(is_canonical) {
        return Err(RecursionProofError::Shape(ProofShapeError::NonCanonical {
            field: "claimed sums",
        }));
    }
    if proof.stark_proof.commitments[0] != preprocessing.committed.commitment.root() {
        return Err(RecursionProofError::PreprocessingCommitmentMismatch);
    }

    let mut channel = ProfiledPoseidon2M31Channel::for_recursion_proof(
        profile.recursion_plan(),
        expected_protocol,
        expected_statement,
    )
    .map_err(|error| RecursionProofError::Transcript(error.to_string()))?;
    let mut commitment_scheme =
        CommitmentSchemeVerifier::<ProfiledPoseidon2M31MerkleChannel>::new(config);
    commitment_scheme.commit(
        proof.stark_proof.commitments[0],
        &preprocessing.column_log_sizes[0],
        &mut channel,
    );
    commitment_scheme.commit(
        proof.stark_proof.commitments[1],
        &preprocessing.column_log_sizes[1],
        &mut channel,
    );
    channel
        .absorb_recursion_public_claim()
        .map_err(|error| RecursionProofError::Transcript(error.to_string()))?;
    let interaction_pow_bits = profile.manifest().recursion_pcs().interaction_pow_bits();
    if !channel.verify_pow_nonce(interaction_pow_bits, proof.interaction_pow) {
        return Err(RecursionProofError::InteractionPow);
    }
    channel.mix_u64(proof.interaction_pow);
    let relations = UniversalRelations::draw(&mut channel);
    let public_relation_sum = universal_public_relation_sum(expected_statement, &relations)
        .map_err(RecursionProofError::Witness)?;
    if public_relation_sum != proof.interaction_claim.public_relation_sum {
        return Err(RecursionProofError::PublicRelationSumMismatch);
    }
    if !(proof
        .interaction_claim
        .claimed_sums
        .iter()
        .copied()
        .sum::<SecureField>()
        + public_relation_sum)
        .is_zero()
    {
        return Err(RecursionProofError::GlobalRelationSum);
    }
    channel
        .absorb_claimed_sums(&proof.interaction_claim.claimed_sums.into_array())
        .map_err(|error| RecursionProofError::Transcript(error.to_string()))?;
    commitment_scheme.commit(
        proof.stark_proof.commitments[2],
        &proof.interaction_claim.log_sizes,
        &mut channel,
    );

    let components = universal_components(
        &preprocessing.ids,
        &relations,
        expected_kind,
        &proof.component_claim.log_sizes,
        &proof.interaction_claim.claimed_sums,
    );
    let core_components = CoreComponents {
        components: components.verifiers(),
        n_preprocessed_columns: preprocessing.ids.len(),
    };
    let expected_degree = core_components.composition_log_degree_bound() - 1;
    if preprocessing.column_log_sizes[3]
        != vec![expected_degree; preprocessing.column_log_sizes[3].len()]
    {
        return Err(RecursionProofError::Geometry(
            "composition geometry differs from the generated roster",
        ));
    }
    verify_stark(
        &components.verifiers(),
        &mut channel,
        &mut commitment_scheme,
        proof.stark_proof,
    )
    .map_err(|error| match error {
        VerificationError::Shape(error) => RecursionProofError::Shape(error),
        error => RecursionProofError::Stwo(error.to_string()),
    })?;
    channel
        .finish()
        .map_err(|error| RecursionProofError::Transcript(error.to_string()))
}

fn validate_preprocessing(
    profile: &FrozenProtocolProfile,
    preprocessing: &RecursionPreprocessing,
) -> Result<(), RecursionProofError> {
    if preprocessing.protocol != profile.manifest().protocol_id() {
        return Err(RecursionProofError::ProtocolMismatch);
    }
    if preprocessing.component_log_sizes != *profile.recursion_program().component_log_sizes()
        || preprocessing.column_log_sizes.0 != profile.recursion_program().column_log_sizes().0
        || preprocessing.ids != recursion_preprocessed_column_ids()
    {
        return Err(RecursionProofError::Geometry(
            "preprocessing differs from the frozen recursion AIR",
        ));
    }
    Ok(())
}

fn check_recursion_root(
    preprocessing: &RecursionPreprocessing,
    statement: &SpanStatement,
) -> Result<(), RecursionProofError> {
    statement
        .job()
        .check_recursion_root(preprocessing.root()?)
        .map_err(|_| RecursionProofError::RecursionRootMismatch)
}

fn universal_twiddles(
    column_log_sizes: &TreeVec<Vec<u32>>,
    config: PcsConfig,
) -> TwiddleTree<SimdBackend> {
    let max_log_size = column_log_sizes
        .iter()
        .flatten()
        .copied()
        .max()
        .unwrap_or(0);
    twiddles_for(max_log_size, config)
}

/// Twiddles reaching the extension domain of columns up to `max_log_size`.
fn twiddles_for(max_log_size: u32, config: PcsConfig) -> TwiddleTree<SimdBackend> {
    // The registry includes the split composition columns. Cover both their
    // extension and the unsplit polynomial interpolated before commitment.
    let extra = config
        .fri_config
        .log_blowup_factor
        .max(stwo::core::verifier::COMPOSITION_LOG_SPLIT);
    SimdBackend::precompute_twiddles(
        CanonicCoset::new(max_log_size + extra)
            .circle_domain()
            .half_coset,
    )
}

/// Interactions still need the evaluations. Interpolate one private copy per
/// worker so the coefficient buffers never span the entire main trace.
fn commit_main_tree(
    config: PcsConfig,
    twiddles: &TwiddleTree<SimdBackend>,
    columns: Vec<&UniversalColumn>,
) -> ColumnTree {
    #[cfg(feature = "parallel")]
    use rayon::prelude::*;
    #[cfg(feature = "parallel")]
    let columns = columns.into_par_iter();
    #[cfg(not(feature = "parallel"))]
    let columns = columns.into_iter();
    let polynomials = columns
        .map(|column| {
            let log = column.domain.log_size() + config.fri_config.log_blowup_factor;
            let domain = CanonicCoset::new(log).circle_domain();
            let coefficients = column.clone().interpolate_with_twiddles(twiddles);
            Poly::new(None, coefficients.evaluate_with_twiddles(domain, twiddles))
        })
        .collect::<Vec<_>>();
    let height = polynomials
        .iter()
        .map(|p| p.evals.domain.log_size())
        .fold(config.min_lifting_log_size, u32::max);
    let commitment = MerkleProverLifted::commit(
        polynomials.iter().map(|p| &p.evals.values).collect(),
        height,
        0,
    );
    ColumnTree {
        polynomials,
        commitment,
    }
}

fn commit_trace(
    commitment_scheme: &mut CommitmentSchemeProver<
        '_,
        SimdBackend,
        ProfiledPoseidon2M31MerkleChannel,
    >,
    trace: UniversalTrace,
    channel: &mut ProfiledPoseidon2M31Channel,
) {
    let mut builder = commitment_scheme.tree_builder();
    builder.extend_evals(trace);
    builder.commit(channel);
}

/// A malformed public claim, preprocessing key, or STWO proof.
#[derive(Debug)]
pub enum RecursionProofError {
    Witness(UniversalWitnessError),
    ProtocolMismatch,
    StatementMismatch,
    StatementProtocolMismatch,
    RecursionRootMismatch,
    StatementFold(String),
    ProofKindMismatch,
    ComponentLogSizesMismatch,
    InteractionLogSizesMismatch,
    PcsConfigMismatch,
    CommitmentCountMismatch,
    PreprocessingCommitmentMismatch,
    InteractionPow,
    PublicRelationSumMismatch,
    GlobalRelationSum,
    Geometry(&'static str),
    Transcript(String),
    Shape(ProofShapeError),
    Stwo(String),
}

impl fmt::Display for RecursionProofError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Witness(error) => write!(formatter, "universal witness: {error}"),
            Self::ProtocolMismatch => write!(formatter, "recursion protocol does not match"),
            Self::StatementMismatch => write!(formatter, "recursion statement does not match"),
            Self::StatementProtocolMismatch => {
                write!(
                    formatter,
                    "statement protocol does not match the expected protocol"
                )
            }
            Self::RecursionRootMismatch => write!(
                formatter,
                "the statement names other recursion fixed columns than the trusted ones"
            ),
            Self::StatementFold(detail) => write!(formatter, "invalid binary fold: {detail}"),
            Self::ProofKindMismatch => write!(formatter, "proof kind does not match the statement"),
            Self::ComponentLogSizesMismatch => {
                write!(formatter, "component geometry does not match preprocessing")
            }
            Self::InteractionLogSizesMismatch => {
                write!(
                    formatter,
                    "interaction geometry does not match preprocessing"
                )
            }
            Self::PcsConfigMismatch => write!(formatter, "PCS configuration does not match"),
            Self::CommitmentCountMismatch => write!(formatter, "commitment count does not match"),
            Self::PreprocessingCommitmentMismatch => {
                write!(formatter, "preprocessing commitment does not match")
            }
            Self::InteractionPow => write!(formatter, "interaction proof of work is invalid"),
            Self::PublicRelationSumMismatch => {
                write!(formatter, "public relation sum does not match")
            }
            Self::GlobalRelationSum => write!(formatter, "global relation sum is nonzero"),
            Self::Geometry(detail) => write!(formatter, "invalid recursion geometry: {detail}"),
            Self::Transcript(detail) => write!(formatter, "invalid recursion transcript: {detail}"),
            Self::Shape(error) => write!(formatter, "recursion proof shape: {error}"),
            Self::Stwo(detail) => write!(formatter, "STWO proof error: {detail}"),
        }
    }
}

impl std::error::Error for RecursionProofError {}

#[cfg(test)]
mod preprocessing_tests;

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    use air::digest::{Digest8, IoDigest, M31Word, ProgramDigest};
    use num_traits::One;
    use prover::poseidon2_channel::Poseidon2M31Channel;
    use rstest::rstest;
    use stwo::core::fields::m31::{BaseField, P};
    use stwo::core::vcs_lifted::verifier::MerkleVerificationError;
    use stwo::prover::backend::Column;

    use super::*;
    use crate::statement::{CompleteExecutionStatement, EdgeClaim, ExecutedSpan, JobContext};
    use crate::test_fixtures::{digest, state};
    use crate::universal_witness::finish_prepared_witness;

    #[rstest]
    #[case::natural(0)]
    #[case::lifted(10)]
    fn streamed_main_matches_stwo_tree(#[case] min_lifting_log_size: u32) {
        let config = PcsConfig {
            min_lifting_log_size,
            ..PcsConfig::default()
        };
        let trace = [5u32, 7, 4, 7]
            .into_iter()
            .enumerate()
            .map(|(index, log)| {
                UniversalColumn::new(
                    CanonicCoset::new(log).circle_domain(),
                    (0..1u32 << log)
                        .map(|row| BaseField::from(row + 31 * index as u32))
                        .collect(),
                )
            })
            .collect::<UniversalTrace>();
        let actual = commit_main_tree(config, &twiddles_for(7, config), trace.iter().collect());
        let expected = commit_fixed_tree(config, trace);
        assert_eq!(actual.commitment.layers, expected.commitment.layers);
    }

    fn trusted_root(preprocessing: &RecursionPreprocessing) -> RecursionPreprocessedRoot {
        preprocessing
            .root()
            .expect("the preprocessing has a canonical root")
    }

    fn empty_statement(
        profile: &FrozenProtocolProfile,
        recursion_root: RecursionPreprocessedRoot,
        program_seed: u16,
    ) -> SpanStatement {
        let complete = CompleteExecutionStatement::new(
            profile.manifest().protocol_id(),
            ProgramDigest::from(digest(program_seed)),
            state(0),
            state(3),
            IoDigest::from(digest(3)),
            IoDigest::from(digest(4)),
            12,
        )
        .expect("fixture execution is nonempty");
        let job =
            JobContext::new(complete, 3, recursion_root).expect("fixture job has three segments");
        SpanStatement::empty_leaf(job, 3).expect("slot three is canonical padding")
    }

    fn binary_statement(
        profile: &FrozenProtocolProfile,
        recursion_root: RecursionPreprocessedRoot,
    ) -> SpanStatement {
        let complete = CompleteExecutionStatement::new(
            profile.manifest().protocol_id(),
            ProgramDigest::from(digest(2)),
            state(0),
            state(2),
            IoDigest::from(digest(3)),
            IoDigest::from(digest(4)),
            2,
        )
        .expect("fixture execution is nonempty");
        let job =
            JobContext::new(complete, 2, recursion_root).expect("fixture job has two segments");
        let left_span = ExecutedSpan::new(
            0,
            1,
            0,
            1,
            state(0),
            state(1),
            EdgeClaim::present(complete.public_input()),
            EdgeClaim::absent(),
        )
        .expect("left fixture span is nonempty");
        let right_span = ExecutedSpan::new(
            1,
            1,
            1,
            1,
            state(1),
            state(2),
            EdgeClaim::absent(),
            EdgeClaim::present(complete.public_output()),
        )
        .expect("right fixture span is nonempty");
        let left =
            SpanStatement::segment_leaf(job, 0, left_span).expect("left statement matches the job");
        let right = SpanStatement::segment_leaf(job, 1, right_span)
            .expect("right statement matches the job");
        SpanStatement::fold(&left, &right).expect("fixture leaves form one binary span")
    }

    fn padding_pair(
        profile: &FrozenProtocolProfile,
        recursion_root: RecursionPreprocessedRoot,
    ) -> (SpanStatement, SpanStatement, SpanStatement) {
        let complete = CompleteExecutionStatement::new(
            profile.manifest().protocol_id(),
            ProgramDigest::from(digest(2)),
            state(0),
            state(5),
            IoDigest::from(digest(3)),
            IoDigest::from(digest(4)),
            20,
        )
        .expect("fixture execution is nonempty");
        let job =
            JobContext::new(complete, 5, recursion_root).expect("fixture job has five segments");
        let left = SpanStatement::empty_leaf(job, 6).expect("slot six is suffix padding");
        let right = SpanStatement::empty_leaf(job, 7).expect("slot seven is suffix padding");
        let parent = SpanStatement::fold(&left, &right).expect("padding children fold");
        (left, right, parent)
    }

    struct BinaryChildFixture {
        profile: FrozenProtocolProfile,
        left: Box<RootProofWire>,
        right: Box<RootProofWire>,
        parent_statement: SpanStatement,
        pair_rejections: BinaryPairRejections,
    }

    fn binary_child_fixture() -> &'static BinaryChildFixture {
        static FIXTURE: OnceLock<BinaryChildFixture> = OnceLock::new();
        FIXTURE.get_or_init(|| {
            // Proving each child once keeps independent mutation cases focused
            // on child verification rather than repeated outer proving.
            let _assembly_guard = crate::segment_leaf::tests::universal_assembly_guard();
            let profile =
                crate::profile::frozen_protocol_profile().expect("frozen profile is valid");
            let preprocessing =
                preprocess_recursion(&profile).expect("universal preprocessing is valid");
            let (left_statement, right_statement, parent_statement) =
                padding_pair(&profile, trusted_root(&preprocessing));
            let left =
                proved_child_wire(&profile, &preprocessing, &left_statement, "left-child.bin");
            let right = proved_child_wire(
                &profile,
                &preprocessing,
                &right_statement,
                "right-child.bin",
            );
            let pair_rejections =
                evaluate_binary_pair_rejections(&profile, &preprocessing, &left, &right);
            BinaryChildFixture {
                profile,
                left,
                right,
                parent_statement,
                pair_rejections,
            }
        })
    }

    #[derive(Clone, Copy)]
    enum ChildMutation {
        Statement,
        Commitment,
        Opening,
        ClaimedSum,
        FriValue,
    }

    #[derive(Clone, Copy)]
    enum BinaryPairAttack {
        Swapped,
        Duplicated,
        Gapped,
        Overlapping,
        Mismatched,
    }

    struct BinaryPairRejections {
        swapped: bool,
        duplicated: bool,
        gapped: bool,
        overlapping: bool,
        mismatched: bool,
    }

    impl BinaryPairRejections {
        const fn rejected(&self, attack: BinaryPairAttack) -> bool {
            match attack {
                BinaryPairAttack::Swapped => self.swapped,
                BinaryPairAttack::Duplicated => self.duplicated,
                BinaryPairAttack::Gapped => self.gapped,
                BinaryPairAttack::Overlapping => self.overlapping,
                BinaryPairAttack::Mismatched => self.mismatched,
            }
        }
    }

    fn mutated_left_child(
        fixture: &BinaryChildFixture,
        mutation: ChildMutation,
    ) -> Box<RootProofWire> {
        let mut statement = *fixture.left.statement();
        let mut stark = fixture.left.stark().clone();
        match mutation {
            ChildMutation::Statement => {
                statement = empty_statement(&fixture.profile, statement.job().recursion_root(), 20);
            }
            ChildMutation::Commitment => {
                let mut words = stark.commitments[1].into_words();
                words[0] = if words[0] == M31Word::ZERO {
                    M31Word::from(1_u16)
                } else {
                    M31Word::ZERO
                };
                stark.commitments[1] = Digest8::new(words);
            }
            ChildMutation::Opening => {
                stark.queried_values[0] = if stark.queried_values[0] == M31Word::ZERO {
                    M31Word::from(1_u16)
                } else {
                    M31Word::ZERO
                };
            }
            ChildMutation::ClaimedSum => {
                stark.claimed_sums[0] = crate::wire::Qm31Wire::from(
                    SecureField::from(stark.claimed_sums[0]) + SecureField::one(),
                );
            }
            ChildMutation::FriValue => {
                stark.last_layer_coefficients[0] = crate::wire::Qm31Wire::from(
                    SecureField::from(stark.last_layer_coefficients[0]) + SecureField::one(),
                );
            }
        }
        Box::new(
            RootProofWire::new(
                fixture.left.version(),
                fixture.left.kind(),
                statement,
                stark,
            )
            .expect("mutation preserves the fixed wire shape"),
        )
    }

    fn child_with_statement(child: &RootProofWire, statement: SpanStatement) -> Box<RootProofWire> {
        Box::new(
            RootProofWire::new(
                child.version(),
                child.kind(),
                statement,
                child.stark().clone(),
            )
            .expect("statement substitution preserves the fixed wire shape"),
        )
    }

    fn evaluate_binary_pair_rejections(
        profile: &FrozenProtocolProfile,
        preprocessing: &RecursionPreprocessing,
        left: &RootProofWire,
        right: &RootProofWire,
    ) -> BinaryPairRejections {
        // Pair rejection shares the fixture's trusted preprocessing so these
        // structural cases do not rebuild the full verifier circuit profile.
        let gap_left_statement = SpanStatement::empty_leaf(*left.statement().job(), 5)
            .expect("slot five is valid suffix padding");
        let gap_left = child_with_statement(left, gap_left_statement);
        let overlap_right = child_with_statement(right, *left.statement());
        let mismatched_right = child_with_statement(
            right,
            empty_statement(profile, trusted_root(preprocessing), 20),
        );

        let rejects_fold = |result: Result<RecursionProof, RecursionProofError>| {
            matches!(result, Err(RecursionProofError::StatementFold(_)))
        };
        BinaryPairRejections {
            swapped: rejects_fold(prove_binary_node(profile, preprocessing, right, left)),
            duplicated: rejects_fold(prove_binary_node(profile, preprocessing, left, left)),
            gapped: rejects_fold(prove_binary_node(profile, preprocessing, &gap_left, right)),
            overlapping: rejects_fold(prove_binary_node(
                profile,
                preprocessing,
                left,
                &overlap_right,
            )),
            mismatched: rejects_fold(prove_binary_node(
                profile,
                preprocessing,
                left,
                &mismatched_right,
            )),
        }
    }

    fn proved_child_wire(
        profile: &FrozenProtocolProfile,
        preprocessing: &RecursionPreprocessing,
        statement: &SpanStatement,
        cache_name: &str,
    ) -> Box<RootProofWire> {
        let cache_path = std::env::var_os("STARK_V_RECURSION_CHILD_CACHE_DIR")
            .map(PathBuf::from)
            .map(|directory| directory.join(cache_name));
        if let Some(wire) = cache_path
            .as_deref()
            .and_then(|path| read_cached_child(path, statement))
        {
            return wire;
        }
        let proof =
            prove_empty_leaf(profile, preprocessing, statement).expect("padding child proves");
        let wire = crate::recursion_child::adapt_recursion_child(profile, &proof)
            .expect("proof adapts to the child wire");
        if let Some(path) = cache_path {
            write_cached_child(&path, wire.as_ref());
        }
        wire
    }

    fn read_cached_child(
        path: &Path,
        expected_statement: &SpanStatement,
    ) -> Option<Box<RootProofWire>> {
        let raw = std::fs::read(path).ok()?;
        let wire = std::thread::Builder::new()
            .name("recursion-child-decode".into())
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                let bytes = crate::profile::RootProofBytes::try_from_slice(&raw).ok()?;
                RootProofWire::decode(&bytes).ok().map(Box::new)
            })
            .ok()?
            .join()
            .ok()??;
        (wire.statement() == expected_statement).then_some(wire)
    }

    fn write_cached_child(path: &Path, wire: &RootProofWire) {
        let owned = wire.clone();
        let raw = std::thread::Builder::new()
            .name("recursion-child-encode".into())
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                owned
                    .encode::<{ crate::profile::ROOT_PROOF_BYTE_SIZE }>()
                    .expect("child wire has the frozen byte size")
                    .into_bytes()
                    .to_vec()
            })
            .expect("child cache encoder starts")
            .join()
            .expect("child cache encoder completes");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("child cache directory is writable");
        }
        std::fs::write(path, raw).expect("child cache file is writable");
    }

    /// What a stored proof keeps beside the protocol and statement it proves:
    /// the STARK proof and its expansion data, the claimed sums, the public
    /// relation sum, the sizes of the interaction columns and the nonce.
    type StoredProof = (
        String,
        StarkProof<Poseidon2M31MerkleHasher>,
        CommitmentSchemeProofAux<Poseidon2M31MerkleHasher>,
        Vec<SecureField>,
        SecureField,
        Vec<u32>,
        u64,
    );

    /// Names the protocol and the statement of a stored proof, recursion root
    /// included, so a file made under other AIRs is never taken for this one.
    fn stored_proof_key(protocol: ProtocolId, statement: &SpanStatement) -> String {
        format!("{protocol:?} {statement:?}")
    }

    fn write_stored_proof(path: &Path, proof: &RecursionProof) {
        let stored = (
            stored_proof_key(proof.protocol, &proof.statement),
            &proof.stark_proof,
            &proof.stark_aux,
            proof.interaction_claim.claimed_sums.into_array().to_vec(),
            proof.interaction_claim.public_relation_sum,
            &proof.interaction_claim.log_sizes,
            proof.interaction_pow,
        );
        let raw = serde_json::to_vec(&stored).expect("the proof encodes");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("proof cache directory is writable");
        }
        std::fs::write(path, raw).expect("proof cache file is writable");
    }

    /// The empty-leaf proof of a file. The claims that the verifier compares
    /// with its own inputs are rebuilt from those inputs.
    fn read_stored_proof(
        path: &Path,
        preprocessing: &RecursionPreprocessing,
        statement: &SpanStatement,
    ) -> RecursionProof {
        let raw = std::fs::read(path).expect("proof cache file is readable");
        let stored: StoredProof =
            serde_json::from_slice(&raw).expect("the proof cache file decodes");
        let (key, stark_proof, stark_aux, claimed_sums, public_relation_sum, log_sizes, pow) =
            stored;
        if key != stored_proof_key(preprocessing.protocol, statement) {
            panic!(
                "{} proves another protocol or statement: delete it",
                path.display()
            );
        }
        let claimed_sums: [SecureField; crate::roster::UNIVERSAL_COMPONENT_COUNT] = claimed_sums
            .try_into()
            .expect("one claimed sum per component");
        RecursionProof {
            protocol: preprocessing.protocol,
            statement: *statement,
            component_claim: RecursionComponentClaim {
                proof_kind: ProofKind::EmptyLeaf,
                log_sizes: preprocessing.component_log_sizes,
            },
            interaction_claim: RecursionInteractionClaim {
                claimed_sums: PerComponent::from_array(claimed_sums),
                public_relation_sum,
                log_sizes,
            },
            stark_proof,
            stark_aux,
            interaction_pow: pow,
        }
    }

    /// The empty-leaf proof of `statement`. When
    /// `STARK_V_RECURSION_PROOF_CACHE_DIR` names a folder the proof is the one
    /// its file holds, proved and written first if the file is missing: a
    /// machine too small to prove then checks a proof made elsewhere.
    fn stored_empty_leaf(
        profile: &FrozenProtocolProfile,
        preprocessing: &RecursionPreprocessing,
        statement: &SpanStatement,
    ) -> RecursionProof {
        let prove = || {
            prove_empty_leaf(profile, preprocessing, statement).expect("canonical padding proves")
        };
        let Some(directory) = std::env::var_os("STARK_V_RECURSION_PROOF_CACHE_DIR") else {
            return prove();
        };
        let path = PathBuf::from(directory).join("empty-leaf.json");
        if !path.exists() {
            write_stored_proof(&path, &prove());
        }
        // Also read after writing, so the run that makes the file checks it.
        read_stored_proof(&path, preprocessing, statement)
    }

    #[test]
    fn empty_proof_binds_every_public_claim_and_stark_region() {
        let _assembly_guard = crate::segment_leaf::tests::universal_assembly_guard();
        let profile = crate::profile::frozen_protocol_profile().expect("frozen profile is valid");
        let preprocessing =
            preprocess_recursion(&profile).expect("universal preprocessing is valid");
        let recursion_root = trusted_root(&preprocessing);
        let statement = empty_statement(&profile, recursion_root, 2);
        let proof = stored_empty_leaf(&profile, &preprocessing, &statement);
        let protocol = profile.manifest().protocol_id();
        let valid = verify_recursion_proof(
            &profile,
            &preprocessing,
            protocol,
            &statement,
            proof.clone(),
        )
        .is_ok();

        let wrong_protocol = ProtocolId::from(digest(90));
        let expected_protocol_rejected = verify_recursion_proof(
            &profile,
            &preprocessing,
            wrong_protocol,
            &statement,
            proof.clone(),
        )
        .is_err();
        let mut protocol_claim = proof.clone();
        protocol_claim.protocol = wrong_protocol;
        let protocol_claim_rejected = verify_recursion_proof(
            &profile,
            &preprocessing,
            protocol,
            &statement,
            protocol_claim,
        )
        .is_err();

        let other_statement = empty_statement(&profile, recursion_root, 20);
        let expected_statement_rejected = verify_recursion_proof(
            &profile,
            &preprocessing,
            protocol,
            &other_statement,
            proof.clone(),
        )
        .is_err();
        // Refused before the transcript: the proof itself stays untouched.
        let foreign_root_statement =
            empty_statement(&profile, RecursionPreprocessedRoot::default(), 2);
        let mut foreign_root = proof.clone();
        foreign_root.statement = foreign_root_statement;
        let foreign_root_rejected = matches!(
            verify_recursion_proof(
                &profile,
                &preprocessing,
                protocol,
                &foreign_root_statement,
                foreign_root,
            ),
            Err(RecursionProofError::RecursionRootMismatch)
        );
        let mut statement_claim = proof.clone();
        statement_claim.statement = other_statement;
        let statement_claim_rejected = verify_recursion_proof(
            &profile,
            &preprocessing,
            protocol,
            &statement,
            statement_claim,
        )
        .is_err();

        let mut proof_kind = proof.clone();
        proof_kind.component_claim.proof_kind = ProofKind::BinaryNode;
        let proof_kind_rejected =
            verify_recursion_proof(&profile, &preprocessing, protocol, &statement, proof_kind)
                .is_err();
        let binary_statement = binary_statement(&profile, recursion_root);
        let mut binary_claim_without_binary_proof = proof.clone();
        binary_claim_without_binary_proof.statement = binary_statement;
        binary_claim_without_binary_proof.component_claim.proof_kind = ProofKind::BinaryNode;
        let binary_claim_without_binary_proof_rejected = verify_recursion_proof(
            &profile,
            &preprocessing,
            protocol,
            &binary_statement,
            binary_claim_without_binary_proof,
        )
        .is_err();
        let mut component_geometry = proof.clone();
        component_geometry.component_claim.log_sizes.control += 1;
        let component_geometry_rejected = verify_recursion_proof(
            &profile,
            &preprocessing,
            protocol,
            &statement,
            component_geometry,
        )
        .is_err();
        let mut interaction_geometry = proof.clone();
        interaction_geometry.interaction_claim.log_sizes[0] += 1;
        let interaction_geometry_rejected = verify_recursion_proof(
            &profile,
            &preprocessing,
            protocol,
            &statement,
            interaction_geometry,
        )
        .is_err();

        let mut claimed_sum = proof.clone();
        claimed_sum.interaction_claim.claimed_sums.control += SecureField::one();
        let claimed_sum_rejected = matches!(
            verify_recursion_proof(&profile, &preprocessing, protocol, &statement, claimed_sum),
            Err(RecursionProofError::GlobalRelationSum)
        );
        let mut public_sum = proof.clone();
        public_sum.interaction_claim.public_relation_sum += SecureField::one();
        let public_sum_rejected = matches!(
            verify_recursion_proof(&profile, &preprocessing, protocol, &statement, public_sum),
            Err(RecursionProofError::PublicRelationSumMismatch)
        );

        let mut pcs_config = proof.clone();
        pcs_config.stark_proof.0.config.pow_bits += 1;
        let pcs_config_rejected =
            verify_recursion_proof(&profile, &preprocessing, protocol, &statement, pcs_config)
                .is_err();
        let mut interaction_pow = proof.clone();
        interaction_pow.interaction_pow = interaction_pow.interaction_pow.wrapping_add(1);
        let interaction_pow_rejected = matches!(
            verify_recursion_proof(
                &profile,
                &preprocessing,
                protocol,
                &statement,
                interaction_pow
            ),
            Err(RecursionProofError::InteractionPow)
        );
        let mut commitment_count = proof.clone();
        commitment_count.stark_proof.0.commitments.pop();
        let commitment_count_rejected = verify_recursion_proof(
            &profile,
            &preprocessing,
            protocol,
            &statement,
            commitment_count,
        )
        .is_err();
        let mut preprocessing_commitment = proof.clone();
        preprocessing_commitment.stark_proof.0.commitments[0].0[0] ^= 1;
        let preprocessing_commitment_rejected = verify_recursion_proof(
            &profile,
            &preprocessing,
            protocol,
            &statement,
            preprocessing_commitment,
        )
        .is_err();
        let mut main_commitment = proof.clone();
        main_commitment.stark_proof.0.commitments[1].0[0] ^= 1;
        let main_commitment_rejected = verify_recursion_proof(
            &profile,
            &preprocessing,
            protocol,
            &statement,
            main_commitment,
        )
        .is_err();
        let mut interaction_commitment = proof.clone();
        interaction_commitment.stark_proof.0.commitments[2].0[0] ^= 1;
        let interaction_commitment_rejected = verify_recursion_proof(
            &profile,
            &preprocessing,
            protocol,
            &statement,
            interaction_commitment,
        )
        .is_err();
        let mut composition_commitment = proof.clone();
        composition_commitment.stark_proof.0.commitments[3].0[0] ^= 1;
        let composition_commitment_rejected = verify_recursion_proof(
            &profile,
            &preprocessing,
            protocol,
            &statement,
            composition_commitment,
        )
        .is_err();
        let mut root_alias = proof.clone();
        root_alias.stark_proof.0.commitments[1].0[0] += P;
        let root_alias_rejected = matches!(
            verify_recursion_proof(&profile, &preprocessing, protocol, &statement, root_alias),
            Err(RecursionProofError::Shape(ProofShapeError::NonCanonical {
                field: "hashes"
            }))
        );
        let mut sum_alias = proof.clone();
        sum_alias.interaction_claim.claimed_sums.control.0.0.0 += P;
        let sum_alias_rejected = matches!(
            verify_recursion_proof(&profile, &preprocessing, protocol, &statement, sum_alias),
            Err(RecursionProofError::Shape(ProofShapeError::NonCanonical {
                field: "claimed sums"
            }))
        );
        let mut missing_sample = proof.clone();
        missing_sample.stark_proof.0.sampled_values[1][0].pop();
        let missing_sample_rejected = matches!(
            verify_recursion_proof(
                &profile,
                &preprocessing,
                protocol,
                &statement,
                missing_sample
            ),
            Err(RecursionProofError::Shape(ProofShapeError::ColumnCount {
                field: "samples",
                tree: 1,
                column: 0,
                ..
            }))
        );
        let mut sampled_value = proof;
        sampled_value.stark_proof.0.sampled_values[0][0][0] += SecureField::one();
        let sampled_value_rejected = verify_recursion_proof(
            &profile,
            &preprocessing,
            protocol,
            &statement,
            sampled_value,
        )
        .is_err();

        assert_eq!(
            [
                valid,
                expected_protocol_rejected,
                protocol_claim_rejected,
                expected_statement_rejected,
                statement_claim_rejected,
                foreign_root_rejected,
                proof_kind_rejected,
                binary_claim_without_binary_proof_rejected,
                component_geometry_rejected,
                interaction_geometry_rejected,
                claimed_sum_rejected,
                public_sum_rejected,
                pcs_config_rejected,
                interaction_pow_rejected,
                commitment_count_rejected,
                preprocessing_commitment_rejected,
                main_commitment_rejected,
                interaction_commitment_rejected,
                composition_commitment_rejected,
                root_alias_rejected,
                sum_alias_rejected,
                missing_sample_rejected,
                sampled_value_rejected,
            ],
            [true; 23]
        );
    }

    /// The queries are drawn after the proof of work, so an opened value moves
    /// no earlier check: the STARK verifier alone compares it with its commitment.
    #[test]
    fn an_opened_value_outside_its_commitment_is_refused() {
        let _assembly_guard = crate::segment_leaf::tests::universal_assembly_guard();
        let profile = crate::profile::frozen_protocol_profile().expect("frozen profile is valid");
        let preprocessing =
            preprocess_recursion(&profile).expect("universal preprocessing is valid");
        let statement = empty_statement(&profile, trusted_root(&preprocessing), 2);
        let mut proof = stored_empty_leaf(&profile, &preprocessing, &statement);
        proof.stark_proof.0.queried_values[1][0][0] += BaseField::one();
        let protocol = profile.manifest().protocol_id();
        assert!(matches!(
            verify_recursion_proof(&profile, &preprocessing, protocol, &statement, proof),
            Err(RecursionProofError::Stwo(reason))
                if reason == MerkleVerificationError::RootMismatch.to_string()
        ));
    }

    #[test]
    fn real_segment_leaf_produces_a_valid_recursion_proof() {
        let _assembly_guard = crate::segment_leaf::tests::universal_assembly_guard();
        let fixture = crate::segment_leaf::tests::real_fixture();
        let preprocessing =
            preprocess_recursion(&fixture.profile).expect("universal preprocessing is valid");
        let proof = prove_segment_leaf(&fixture.profile, &preprocessing, &fixture.wire)
            .expect("the authenticated VM segment proves through the universal AIR");
        assert!(
            verify_recursion_proof(
                &fixture.profile,
                &preprocessing,
                fixture.profile.manifest().protocol_id(),
                fixture.wire.statement(),
                proof,
            )
            .is_ok()
        );
    }

    #[test]
    fn two_recursion_children_produce_a_valid_binary_proof() {
        let fixture = binary_child_fixture();
        let _assembly_guard = crate::segment_leaf::tests::universal_assembly_guard();
        let preprocessing =
            preprocess_recursion(&fixture.profile).expect("universal preprocessing is valid");
        let proof = prove_binary_node(
            &fixture.profile,
            &preprocessing,
            &fixture.left,
            &fixture.right,
        )
        .expect("two authenticated children prove one binary parent");
        assert!(
            verify_recursion_proof(
                &fixture.profile,
                &preprocessing,
                fixture.profile.manifest().protocol_id(),
                &fixture.parent_statement,
                proof,
            )
            .is_ok()
        );
    }

    #[test]
    fn two_recursion_children_close_binary_witness_relations() {
        let fixture = binary_child_fixture();
        let _assembly_guard = crate::segment_leaf::tests::universal_assembly_guard();
        let main = prepare_binary_node(&fixture.profile, &fixture.left, &fixture.right)
            .expect("two authenticated children assemble one binary witness");
        let mut channel = Poseidon2M31Channel::default();
        let relations = UniversalRelations::draw(&mut channel);
        let witness =
            finish_prepared_witness(main, &relations).expect("binary witness relations close");
        assert!(witness.global_relation_sum().is_zero());
    }

    /// Fixed columns with one Merkle root cell changed. Padding leaves verify
    /// no proof, so they never look that cell up and still prove.
    fn foreign_preprocessing(profile: &FrozenProtocolProfile) -> RecursionPreprocessing {
        let universal = UniversalPreprocessing::new(profile).expect("fixed tables are valid");
        let mut columns = universal
            .preprocessed_components(&profile.recursion_program().column_log_sizes()[0])
            .expect("fixed columns fit the profile")
            .into_iter()
            .flatten()
            .collect::<UniversalTrace>();
        let item = recursion_preprocessed_column_ids()
            .iter()
            .position(|id| id.id == "recursion_merkle_root_item")
            .expect("the Merkle root table has an item column");
        let honest = columns[item].values.at(0);
        columns[item].values.set(0, honest + BaseField::one());
        drop(universal);
        commit_fixed_columns(profile, columns).expect("foreign columns commit")
    }

    /// Whether a binary node over two padding children satisfies every
    /// constraint, when the children are proven over `child_columns`.
    fn node_accepts_children_over(
        child_columns: fn(&FrozenProtocolProfile) -> RecursionPreprocessing,
    ) -> bool {
        let _assembly_guard = crate::segment_leaf::tests::universal_assembly_guard();
        let profile = crate::profile::frozen_protocol_profile().expect("frozen profile is valid");
        // Only the root is needed while proving over the child columns.
        let root = trusted_root(
            &preprocess_recursion(&profile).expect("universal preprocessing is valid"),
        );
        let children = child_columns(&profile);
        let (left, right, _) = padding_pair(&profile, root);
        let [left, right] = [left, right].map(|statement| {
            // `prove_empty_leaf` refuses columns that the statement does not name.
            let main =
                prepare_empty_leaf(&profile, &statement).expect("padding statement prepares");
            let proof =
                prove_prepared(&profile, &children, statement, main).expect("padding leaf proves");
            crate::recursion_child::adapt_recursion_child(&profile, &proof)
                .expect("proof adapts to the child wire")
        });
        drop(children);
        let relations = UniversalRelations::draw(&mut Poseidon2M31Channel::default());
        let Ok(witness) = prepare_binary_node(&profile, &left, &right)
            .and_then(|main| finish_prepared_witness(main, &relations))
        else {
            return false;
        };
        // The constraint gate panics on the first component that rejects.
        let components = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::recursion_air_program::assert_universal_constraints(
                witness.traces(),
                witness.preprocessing_ids(),
                &relations,
                witness.proof_kind(),
                witness.component_log_sizes(),
                witness.claimed_sums(),
            )
        }));
        witness.global_relation_sum().is_zero()
            && matches!(components, Ok(crate::roster::UNIVERSAL_COMPONENT_COUNT))
    }

    #[rstest]
    #[case::trusted(
        |profile: &FrozenProtocolProfile| preprocess_recursion(profile).expect("universal preprocessing is valid"),
        true
    )]
    #[case::foreign(foreign_preprocessing, false)]
    fn binary_node_accepts_only_children_over_the_trusted_fixed_columns(
        #[case] child_columns: fn(&FrozenProtocolProfile) -> RecursionPreprocessing,
        #[case] accepted: bool,
    ) {
        assert_eq!(node_accepts_children_over(child_columns), accepted);
    }

    #[rstest]
    #[case::statement(ChildMutation::Statement)]
    #[case::commitment(ChildMutation::Commitment)]
    #[case::opening(ChildMutation::Opening)]
    #[case::claimed_sum(ChildMutation::ClaimedSum)]
    #[case::fri_value(ChildMutation::FriValue)]
    fn recursion_child_rejects_a_mutated_proof_region(#[case] mutation: ChildMutation) {
        let fixture = binary_child_fixture();
        let mutated = mutated_left_child(fixture, mutation);
        let _assembly_guard = crate::segment_leaf::tests::universal_assembly_guard();
        let preprocessing =
            UniversalPreprocessing::new(&fixture.profile).expect("assembly schedules");
        assert!(
            crate::universal_witness::validate_recursion_child_for_test(
                &fixture.profile,
                &preprocessing,
                &mutated,
            )
            .is_err()
        );
    }

    #[rstest]
    #[case::swapped(BinaryPairAttack::Swapped)]
    #[case::duplicated(BinaryPairAttack::Duplicated)]
    #[case::gapped(BinaryPairAttack::Gapped)]
    #[case::overlapping(BinaryPairAttack::Overlapping)]
    #[case::mismatched(BinaryPairAttack::Mismatched)]
    fn binary_node_rejects_an_invalid_child_pair(#[case] attack: BinaryPairAttack) {
        assert!(binary_child_fixture().pair_rejections.rejected(attack));
    }
}

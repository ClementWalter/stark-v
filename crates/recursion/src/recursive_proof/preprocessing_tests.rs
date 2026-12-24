//! Fixed columns prepared for another protocol or another geometry are refused,
//! and so is every claim that a check before the transcript compares.

use air::digest::{IoDigest, ProgramDigest};
use prover::poseidon2_channel::Poseidon2M31Hash;
use rstest::rstest;
use stwo::core::fields::m31::P;
use stwo::core::fri::{FriLayerProof, FriLayerProofAux, FriProof, FriProofAux};
use stwo::core::pcs::quotients::CommitmentSchemeProof;
use stwo::core::poly::line::LinePoly;
use stwo::core::vcs_lifted::verifier::{MerkleDecommitmentLifted, MerkleDecommitmentLiftedAux};

use super::*;
use crate::profile::frozen_protocol_profile;
use crate::statement::{CompleteExecutionStatement, JobContext};
use crate::test_fixtures::{digest, state};

/// Verdict on the frozen preprocessing after `change`.
fn verdict_after(change: fn(&mut RecursionPreprocessing)) -> Result<(), String> {
    let profile = frozen_protocol_profile().expect("frozen profile is valid");
    let mut preprocessing = RecursionPreprocessing::without_fixed_columns(&profile);
    change(&mut preprocessing);
    validate_preprocessing(&profile, &preprocessing).map_err(|error| error.to_string())
}

const GEOMETRY: RecursionProofError =
    RecursionProofError::Geometry("preprocessing differs from the frozen recursion AIR");

#[rstest]
#[case::protocol(|fixed: &mut RecursionPreprocessing| fixed.protocol = ProtocolId::from(digest(90)), RecursionProofError::ProtocolMismatch)]
#[case::table_size(|fixed: &mut RecursionPreprocessing| fixed.component_log_sizes.control += 1, GEOMETRY)]
#[case::column_size(|fixed: &mut RecursionPreprocessing| fixed.column_log_sizes[3][0] += 1, GEOMETRY)]
#[case::column_name(|fixed: &mut RecursionPreprocessing| fixed.ids.swap(0, 1), GEOMETRY)]
fn preprocessing_of_another_profile_is_refused(
    #[case] change: fn(&mut RecursionPreprocessing),
    #[case] expected: RecursionProofError,
) {
    assert_eq!(verdict_after(change), Err(expected.to_string()));
}

#[test]
fn the_frozen_preprocessing_is_accepted() {
    assert_eq!(verdict_after(|_| ()), Ok(()));
}

/// What the verifier is asked, and the proof it is given. Nothing is proved: the
/// verifier reads the STARK part only after the checks tested here.
struct Attempt {
    trusted: RecursionPreprocessedRoot,
    expected_protocol: ProtocolId,
    expected_statement: SpanStatement,
    proof: RecursionProof,
}

impl Attempt {
    /// The verifier and the prover agree on another statement.
    fn state(&mut self, statement: SpanStatement) {
        self.expected_statement = statement;
        self.proof.statement = statement;
    }
}

/// The padding leaf of a job of three segments.
fn padding(protocol: ProtocolId, root: RecursionPreprocessedRoot, program: u16) -> SpanStatement {
    let complete = CompleteExecutionStatement::new(
        protocol,
        ProgramDigest::from(digest(program)),
        state(0),
        state(3),
        IoDigest::from(digest(3)),
        IoDigest::from(digest(4)),
        12,
    )
    .expect("fixture execution is nonempty");
    let job = JobContext::new(complete, 3, root).expect("fixture job has three segments");
    SpanStatement::empty_leaf(job, 3).expect("slot three is canonical padding")
}

/// A proof whose claims all agree with the verifier, over an empty STARK proof.
fn claims_that_agree(
    profile: &FrozenProtocolProfile,
    preprocessing: &RecursionPreprocessing,
) -> Attempt {
    let protocol = profile.manifest().protocol_id();
    let trusted = preprocessing.root().expect("the root is canonical");
    let statement = padding(protocol, trusted, 2);
    let opening = || MerkleDecommitmentLifted {
        hash_witness: Vec::new(),
    };
    let opening_aux = || MerkleDecommitmentLiftedAux {
        all_node_values: Vec::new(),
    };
    let hash = Poseidon2M31Hash([1; 8]);
    let fixed = preprocessing.committed.commitment.root();
    let proof = RecursionProof {
        protocol,
        statement,
        component_claim: RecursionComponentClaim {
            proof_kind: ProofKind::EmptyLeaf,
            log_sizes: preprocessing.component_log_sizes,
        },
        interaction_claim: RecursionInteractionClaim {
            claimed_sums: PerComponent::from_fn(|_| SecureField::zero()),
            public_relation_sum: SecureField::zero(),
            log_sizes: preprocessing.column_log_sizes[2].clone(),
        },
        stark_proof: StarkProof(CommitmentSchemeProof {
            config: profile.manifest().recursion_pcs().config(),
            commitments: TreeVec::new(vec![fixed, hash, hash, hash]),
            sampled_values: TreeVec::default(),
            decommitments: TreeVec::default(),
            queried_values: TreeVec::default(),
            proof_of_work: 0,
            fri_proof: FriProof {
                first_layer: FriLayerProof {
                    fri_witness: Vec::new(),
                    decommitment: opening(),
                    commitment: hash,
                },
                inner_layers: Vec::new(),
                last_layer_poly: LinePoly::new(vec![SecureField::zero()]),
            },
        }),
        stark_aux: CommitmentSchemeProofAux {
            unsorted_query_locations: Vec::new(),
            trace_decommitment: TreeVec::default(),
            fri: FriProofAux {
                first_layer: FriLayerProofAux {
                    all_values: Vec::new(),
                    decommitment: opening_aux(),
                },
                inner_layers: Vec::new(),
            },
        },
        interaction_pow: 0,
    };
    Attempt {
        trusted,
        expected_protocol: protocol,
        expected_statement: statement,
        proof,
    }
}

/// Why the verifier refuses the claims after `change`.
fn refusal_after(change: fn(&mut Attempt)) -> String {
    let profile = frozen_protocol_profile().expect("frozen profile is valid");
    let preprocessing = RecursionPreprocessing::without_fixed_columns(&profile);
    let mut attempt = claims_that_agree(&profile, &preprocessing);
    change(&mut attempt);
    verify_recursion_proof(
        &profile,
        &preprocessing,
        attempt.expected_protocol,
        &attempt.expected_statement,
        attempt.proof,
    )
    .expect_err("an empty STARK proof is never accepted")
    .to_string()
}

const fn not_canonical(field: &'static str) -> RecursionProofError {
    RecursionProofError::Shape(ProofShapeError::NonCanonical { field })
}

/// Claims that agree pass every comparison: the first refusal is the proof of work.
#[test]
fn claims_that_agree_reach_the_proof_of_work() {
    assert_eq!(
        refusal_after(|_| ()),
        RecursionProofError::InteractionPow.to_string()
    );
}

/// Each case breaks one check, and the refusal names that check.
#[rstest]
#[case::protocol_asked_for(
    |attempt: &mut Attempt| {
        let foreign = ProtocolId::from(digest(90));
        attempt.expected_protocol = foreign;
        attempt.proof.protocol = foreign;
        attempt.state(padding(foreign, attempt.trusted, 2));
    },
    RecursionProofError::ProtocolMismatch
)]
#[case::protocol_claimed(
    |attempt: &mut Attempt| attempt.proof.protocol = ProtocolId::from(digest(90)),
    RecursionProofError::ProtocolMismatch
)]
#[case::protocol_of_the_statement(
    |attempt: &mut Attempt| {
        attempt.state(padding(ProtocolId::from(digest(90)), attempt.trusted, 2));
    },
    RecursionProofError::StatementProtocolMismatch
)]
#[case::statement(
    |attempt: &mut Attempt| {
        attempt.proof.statement = padding(attempt.expected_protocol, attempt.trusted, 5);
    },
    RecursionProofError::StatementMismatch
)]
#[case::recursion_root(
    |attempt: &mut Attempt| {
        let foreign = RecursionPreprocessedRoot::from(digest(91));
        attempt.state(padding(attempt.expected_protocol, foreign, 2));
    },
    RecursionProofError::RecursionRootMismatch
)]
#[case::proof_kind(
    |attempt: &mut Attempt| {
        attempt.proof.component_claim.proof_kind = ProofKind::SegmentLeaf;
    },
    RecursionProofError::ProofKindMismatch
)]
#[case::component_sizes(
    |attempt: &mut Attempt| attempt.proof.component_claim.log_sizes.control += 1,
    RecursionProofError::ComponentLogSizesMismatch
)]
#[case::interaction_sizes(
    |attempt: &mut Attempt| attempt.proof.interaction_claim.log_sizes[0] += 1,
    RecursionProofError::InteractionLogSizesMismatch
)]
#[case::pcs_config(
    |attempt: &mut Attempt| attempt.proof.stark_proof.0.config.pow_bits += 1,
    RecursionProofError::PcsConfigMismatch
)]
#[case::commitment_count(
    |attempt: &mut Attempt| {
        attempt.proof.stark_proof.0.commitments.pop();
    },
    RecursionProofError::CommitmentCountMismatch
)]
#[case::hash_words(
    |attempt: &mut Attempt| attempt.proof.stark_proof.0.commitments[1].0[0] = P,
    not_canonical("hashes")
)]
#[case::claimed_sum_words(
    |attempt: &mut Attempt| {
        attempt.proof.interaction_claim.claimed_sums.control.0.0.0 = P;
    },
    not_canonical("claimed sums")
)]
#[case::fixed_columns(
    |attempt: &mut Attempt| {
        attempt.proof.stark_proof.0.commitments[0] = Poseidon2M31Hash([7; 8]);
    },
    RecursionProofError::PreprocessingCommitmentMismatch
)]
fn a_claim_is_refused_by_the_check_it_breaks(
    #[case] change: fn(&mut Attempt),
    #[case] expected: RecursionProofError,
) {
    assert_eq!(refusal_after(change), expected.to_string());
}

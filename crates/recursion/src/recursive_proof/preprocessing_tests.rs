//! Fixed columns prepared for another protocol or another geometry are refused,
//! and so is a proof over fixed columns that the verifier did not build.

use air::digest::{IoDigest, ProgramDigest};
use prover::poseidon2_channel::Poseidon2M31Hash;
use rstest::rstest;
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

/// A padding claim that names the trusted root, over a proof that commits to
/// `fixed_root`. The verifier compares the roots before it reads the rest.
fn is_refused_for_its_fixed_columns(fixed_root: fn(Poseidon2M31Hash) -> Poseidon2M31Hash) -> bool {
    let profile = frozen_protocol_profile().expect("frozen profile is valid");
    let preprocessing = RecursionPreprocessing::without_fixed_columns(&profile);
    let protocol = profile.manifest().protocol_id();
    let trusted = preprocessing.root().expect("the root is canonical");
    let complete = CompleteExecutionStatement::new(
        protocol,
        ProgramDigest::from(digest(2)),
        state(0),
        state(3),
        IoDigest::from(digest(3)),
        IoDigest::from(digest(4)),
        12,
    )
    .expect("fixture execution is nonempty");
    let job = JobContext::new(complete, 3, trusted).expect("fixture job has three segments");
    let statement = SpanStatement::empty_leaf(job, 3).expect("slot three is canonical padding");

    let opening = || MerkleDecommitmentLifted {
        hash_witness: Vec::new(),
    };
    let opening_aux = || MerkleDecommitmentLiftedAux {
        all_node_values: Vec::new(),
    };
    let hash = Poseidon2M31Hash([1; 8]);
    let fixed = fixed_root(preprocessing.committed.commitment.root());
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
    matches!(
        verify_recursion_proof(&profile, &preprocessing, protocol, &statement, proof),
        Err(RecursionProofError::PreprocessingCommitmentMismatch)
    )
}

/// The statement alone does not show which fixed columns a proof uses.
#[rstest]
#[case::trusted(|root| root, false)]
#[case::foreign(|_| Poseidon2M31Hash([7; 8]), true)]
fn a_proof_over_other_fixed_columns_is_refused(
    #[case] fixed_root: fn(Poseidon2M31Hash) -> Poseidon2M31Hash,
    #[case] refused: bool,
) {
    assert_eq!(is_refused_for_its_fixed_columns(fixed_root), refused);
}

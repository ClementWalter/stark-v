//! The verifier compares every length and size in a proof with its AIR.

use num_traits::Zero;
use prover::components::{COMPONENT_COUNT, COMPONENT_NAMES, Claim, ClaimedSum, Components};
use prover::e2e::{ensure_guest_built, guest_bin_dir};
use prover::proof_shape::ProofShapeError::{
    self, ColumnCount, ColumnSizes, Config, Count, LastLayerLength, NonCanonical, TraceSize,
    TreeCount,
};
use prover::relations::Relations;
use prover::{PcsConfig, SegmentProof, VerificationError, preprocess, prove_rv32im, verify_rv32im};
use rstest::rstest;
use stwo::core::fields::m31::{M31, P};
use stwo::core::fields::qm31::SecureField;
use stwo::core::pcs::TreeVec;
use stwo::core::poly::line::LinePoly;
use stwo::core::vcs_lifted::blake2_merkle::Blake2sMerkleHasher;
use stwo::core::verifier::VerificationError as StwoError;
use stwo_constraint_framework::TraceLocationAllocator;

type HonestProof = SegmentProof<Blake2sMerkleHasher>;

/// Verdict on the honest proof of a short run after `change`.
fn verdict_after(change: fn(&mut HonestProof)) -> Result<(), VerificationError> {
    ensure_guest_built();
    let elf = std::fs::read(guest_bin_dir().join("input_len_echo")).expect("guest ELF is built");
    let run = runner::run_with_input(&elf, &[7, 1], 1_000_000).expect("guest halts");
    let config = PcsConfig::default();
    let preprocessing = preprocess(config);
    let mut proof = prove_rv32im(run, config, &preprocessing).expect("run is provable");
    change(&mut proof);
    verify_rv32im(proof, config, &preprocessing)
}

/// A field element whose first word is the field order, a second name for zero.
fn non_canonical() -> SecureField {
    SecureField::from_m31_array([M31(P), M31(0), M31(0), M31(0)])
}

/// Halves the last fixed lookup table in the claim.
fn halve_a_fixed_table(proof: &mut HonestProof) {
    let mut sizes = proof.vm.claim.component_log_sizes();
    sizes[COMPONENT_COUNT - 1] -= 1;
    proof.vm.claim = Claim::from_component_log_sizes(sizes);
}

fn break_a_component_sum(proof: &mut HonestProof) {
    let claim = &mut proof.vm.interaction_claim.claimed_sum;
    let mut sums = claim.component_values();
    sums[0] = non_canonical();
    *claim = ClaimedSum::from_component_values(sums);
}

/// The Poseidon2 table reads no fixed column.
fn add_a_witness_to_an_empty_tree(proof: &mut HonestProof) {
    let proof = &mut proof.poseidon2.stark_proof.0;
    let root = proof.commitments[0];
    proof.decommitments[0].hash_witness.push(root);
}

/// The polynomial states 2^5 coefficients and holds one.
fn overstate_the_last_layer(proof: &mut HonestProof) {
    let polynomial = &mut proof.vm.stark_proof.0.fri_proof.last_layer_poly;
    let bytes = postcard::to_allocvec(&(polynomial.to_vec(), 5_u32)).expect("words serialize");
    *polynomial = postcard::from_bytes(&bytes).expect("words are a polynomial");
}

#[test]
fn an_honest_proof_has_the_expected_shape() {
    assert!(verdict_after(|_| ()).is_ok());
}

#[rstest]
#[case::no_interaction_sizes(|proof: &mut HonestProof| proof.vm.interaction_claim.log_sizes.clear(), ColumnSizes { tree: 2 })]
#[case::one_interaction_size_missing(|proof: &mut HonestProof| { proof.vm.interaction_claim.log_sizes.pop(); }, ColumnSizes { tree: 2 })]
#[case::one_interaction_size_more(|proof: &mut HonestProof| proof.vm.interaction_claim.log_sizes.push(4), ColumnSizes { tree: 2 })]
#[case::another_interaction_size(|proof: &mut HonestProof| proof.vm.interaction_claim.log_sizes[0] += 1, ColumnSizes { tree: 2 })]
#[case::another_fixed_table_size(halve_a_fixed_table, ColumnSizes { tree: 0 })]
#[case::non_canonical_sum(|proof: &mut HonestProof| proof.vm.interaction_claim.shared_relation_sum = non_canonical(), NonCanonical { field: "claimed sums" })]
#[case::non_canonical_component_sum(break_a_component_sum, NonCanonical { field: "claimed sums" })]
#[case::no_poseidon2_interaction_sizes(|proof: &mut HonestProof| proof.poseidon2.interaction_claim.log_sizes.clear(), ColumnSizes { tree: 2 })]
#[case::one_poseidon2_interaction_size_missing(|proof: &mut HonestProof| { proof.poseidon2.interaction_claim.log_sizes.pop(); }, ColumnSizes { tree: 2 })]
#[case::empty_poseidon2_trace(|proof: &mut HonestProof| proof.poseidon2.claim.log_size = 0, TraceSize { log_size: 0 })]
#[case::huge_poseidon2_trace(|proof: &mut HonestProof| proof.poseidon2.claim.log_size = u32::MAX, TraceSize { log_size: u32::MAX })]
#[case::non_canonical_poseidon2_sum(|proof: &mut HonestProof| proof.poseidon2.interaction_claim.claimed_sum = non_canonical(), NonCanonical { field: "claimed sums" })]
fn a_claim_of_another_shape_is_refused(
    #[case] change: fn(&mut HonestProof),
    #[case] expected: ProofShapeError,
) {
    let refused = match verdict_after(change) {
        Err(VerificationError::Shape(error)) => Some(error),
        _ => None,
    };
    assert_eq!(refused, Some(expected));
}

#[rstest]
#[case::configuration(|proof: &mut HonestProof| proof.vm.stark_proof.0.config.pow_bits += 1, Config)]
#[case::one_commitment_more(|proof: &mut HonestProof| { let root = proof.vm.stark_proof.0.commitments[0]; proof.vm.stark_proof.0.commitments.push(root); }, Count { field: "commitments", expected: 4, actual: 5 })]
#[case::one_decommitment_missing(|proof: &mut HonestProof| { proof.vm.stark_proof.0.decommitments.pop(); }, Count { field: "decommitments", expected: 4, actual: 3 })]
#[case::one_sampled_tree_missing(|proof: &mut HonestProof| { proof.vm.stark_proof.0.sampled_values.pop(); }, Count { field: "sampled trees", expected: 4, actual: 3 })]
#[case::one_queried_tree_missing(|proof: &mut HonestProof| { proof.vm.stark_proof.0.queried_values.pop(); }, Count { field: "queried trees", expected: 4, actual: 3 })]
#[case::one_composition_sample_missing(|proof: &mut HonestProof| { proof.vm.stark_proof.0.sampled_values[3].pop(); }, TreeCount { field: "sampled columns", tree: 3, expected: 8, actual: 7 })]
#[case::one_composition_query_missing(|proof: &mut HonestProof| { proof.vm.stark_proof.0.queried_values[3].pop(); }, TreeCount { field: "queried columns", tree: 3, expected: 8, actual: 7 })]
#[case::a_query_column_in_an_empty_tree(|proof: &mut HonestProof| proof.poseidon2.stark_proof.0.queried_values[0].push(vec![]), TreeCount { field: "queried columns", tree: 0, expected: 0, actual: 1 })]
#[case::a_witness_for_an_empty_tree(add_a_witness_to_an_empty_tree, TreeCount { field: "decommitment hashes", tree: 0, expected: 0, actual: 1 })]
#[case::one_point_missing(|proof: &mut HonestProof| { proof.vm.stark_proof.0.sampled_values[1][0].pop(); }, ColumnCount { field: "samples", tree: 1, column: 0, expected: 1, actual: 0 })]
#[case::two_coefficients(|proof: &mut HonestProof| proof.vm.stark_proof.0.fri_proof.last_layer_poly = LinePoly::new(vec![SecureField::default(); 2]), Count { field: "last-layer coefficients", expected: 1, actual: 2 })]
#[case::overstated_last_layer(overstate_the_last_layer, LastLayerLength)]
#[case::non_canonical_sample(|proof: &mut HonestProof| proof.vm.stark_proof.0.sampled_values[1][0][0] = non_canonical(), NonCanonical { field: "sampled values" })]
#[case::non_canonical_query(|proof: &mut HonestProof| proof.vm.stark_proof.0.queried_values[1][0][0] = M31(P), NonCanonical { field: "queried values" })]
#[case::non_canonical_fri_value(|proof: &mut HonestProof| proof.vm.stark_proof.0.fri_proof.first_layer.fri_witness[0] = non_canonical(), NonCanonical { field: "FRI values" })]
fn a_stark_proof_of_another_shape_is_refused(
    #[case] change: fn(&mut HonestProof),
    #[case] expected: ProofShapeError,
) {
    let refused = match verdict_after(change) {
        Err(VerificationError::Shape(error)) => Some(error),
        _ => None,
    };
    assert_eq!(refused, Some(expected));
}

/// These counts depend on the trace size and on the drawn queries.
#[rstest]
#[case::one_layer_missing(|proof: &mut HonestProof| { proof.vm.stark_proof.0.fri_proof.inner_layers.pop(); }, "inner FRI layers")]
#[case::one_query_value_missing(|proof: &mut HonestProof| { proof.vm.stark_proof.0.queried_values[1][0].pop(); }, "queried values")]
#[case::one_query_value_more(|proof: &mut HonestProof| proof.vm.stark_proof.0.queried_values[1][0].push(M31(0)), "queried values")]
fn an_opening_of_another_length_is_refused(
    #[case] change: fn(&mut HonestProof),
    #[case] expected: &str,
) {
    let refused = match verdict_after(change) {
        Err(VerificationError::Shape(Count { field, .. } | ColumnCount { field, .. })) => {
            Some(field)
        }
        _ => None,
    };
    assert_eq!(refused, Some(expected));
}

/// States 2^29 program rows, and the interaction columns that go with them.
fn claim_a_huge_program_table(proof: &mut HonestProof) {
    let mut sizes = proof.vm.claim.component_log_sizes();
    let program = COMPONENT_NAMES.iter().position(|name| *name == "program");
    sizes[program.expect("the program table is a component")] = 29;
    proof.vm.claim = Claim::from_component_log_sizes(sizes);
    let components = Components::new(
        &proof.vm.claim,
        &mut TraceLocationAllocator::default(),
        Relations::dummy(),
        &ClaimedSum::from_component_values([SecureField::zero(); COMPONENT_COUNT]),
    );
    let trees = TreeVec::concat_cols(components.trace_log_degree_bounds().into_iter());
    proof.vm.interaction_claim.log_sizes = trees[2].clone();
}

#[test]
fn a_claim_with_as_many_terms_as_the_field_order_is_refused() {
    assert!(matches!(
        verdict_after(claim_a_huge_program_table),
        Err(VerificationError::TooManyTerms { .. })
    ));
}

#[test]
fn another_shared_sum_than_the_one_of_the_tables_is_refused() {
    assert!(matches!(
        verdict_after(
            |proof| proof.vm.interaction_claim.shared_relation_sum += SecureField::from(M31(1))
        ),
        Err(VerificationError::InvalidSharedRelationClaim)
    ));
}

#[test]
fn a_joint_nonce_without_work_is_refused() {
    assert!(matches!(
        verdict_after(|proof| proof.joint_interaction.pow_nonce += 1),
        Err(VerificationError::InvalidStructure(reason))
            if reason.contains("joint interaction proof of work")
    ));
}

#[test]
fn a_stark_nonce_without_work_is_refused() {
    assert!(matches!(
        verdict_after(|proof| proof.vm.stark_proof.0.proof_of_work += 1),
        Err(VerificationError::Stwo(StwoError::ProofOfWork))
    ));
}

/// The queries are drawn after the proof of work, so an opened value moves no
/// earlier check: the STARK verifier alone compares it with its commitment.
#[rstest]
#[case::vm(|proof: &mut HonestProof| proof.vm.stark_proof.0.queried_values[1][0][0] += M31(1))]
#[case::poseidon2(|proof: &mut HonestProof| proof.poseidon2.stark_proof.0.queried_values[1][0][0] += M31(1))]
fn an_opened_value_outside_its_commitment_is_refused(#[case] change: fn(&mut HonestProof)) {
    assert!(matches!(
        verdict_after(change),
        Err(VerificationError::Stwo(StwoError::Merkle(_)))
    ));
}

#[test]
fn a_fri_value_outside_its_commitment_is_refused() {
    assert!(matches!(
        verdict_after(|proof| {
            proof.vm.stark_proof.0.fri_proof.first_layer.fri_witness[0] +=
                SecureField::from(M31(1));
        }),
        Err(VerificationError::Stwo(StwoError::Fri(_)))
    ));
}

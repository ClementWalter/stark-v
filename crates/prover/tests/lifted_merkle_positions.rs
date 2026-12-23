//! Lifted Merkle openings at positions that are not sorted.
//!
//! The fixed-column tree is opened at positions mapped from the lifting
//! domain. When that tree is the shorter one the map is not monotone, so its
//! positions reach the Merkle verifier out of order and with repeats.

use std::panic::{AssertUnwindSafe, catch_unwind};

use rstest::rstest;
use stwo::core::channel::Blake2sChannel;
use stwo::core::circle::SECURE_FIELD_CIRCLE_GEN;
use stwo::core::fields::m31::BaseField;
use stwo::core::fri::FriConfig;
use stwo::core::pcs::{CommitmentSchemeVerifier, PcsConfig, TreeVec};
use stwo::core::poly::circle::CanonicCoset;
use stwo::core::vcs_lifted::blake2_merkle::{Blake2sMerkleChannel, Blake2sMerkleHasher};
use stwo::core::vcs_lifted::verifier::MerkleVerifierLifted;
use stwo::prover::CommitmentSchemeProver;
use stwo::prover::backend::CpuBackend;
use stwo::prover::poly::circle::{CircleCoefficients, PolyOps};
use stwo::prover::vcs_lifted::prover::MerkleProverLifted;

const LOG_SIZE: u32 = 3;

fn column(seed: u32) -> Vec<BaseField> {
    (0..1 << LOG_SIZE)
        .map(|row| BaseField::from(seed + row))
        .collect()
}

/// Opens two equal-height columns at `positions`, adds `change` to the first
/// column's value of the last query, and returns whether the opening verifies.
/// A verifier that panics has refused the opening.
fn opens(positions: &[usize], change: u32) -> bool {
    let columns = [column(100), column(200)];
    let tree = MerkleProverLifted::<CpuBackend, Blake2sMerkleHasher>::commit(
        columns.iter().collect(),
        LOG_SIZE,
        0,
    );
    let (mut values, decommitment) = tree.decommit(positions, columns.iter().collect());
    *values[0].last_mut().expect("one value per query") += BaseField::from(change);
    // The default lifting size leaves the tree at its own height.
    let verifier = MerkleVerifierLifted::new(tree.root(), vec![LOG_SIZE; 2], Default::default());
    catch_unwind(AssertUnwindSafe(|| {
        verifier
            .verify(positions, values, decommitment.decommitment)
            .is_ok()
    }))
    .unwrap_or(false)
}

#[rstest]
#[case::sorted(&[2, 3])]
#[case::right_child_first(&[3, 2])]
#[case::repeat_after_its_sibling(&[2, 3, 2])]
fn an_honest_opening_verifies(#[case] positions: &[usize]) {
    assert!(opens(positions, 0));
}

#[rstest]
#[case::sorted(&[2, 3])]
#[case::right_child_first(&[3, 2])]
#[case::repeat_after_its_sibling(&[2, 3, 2])]
fn a_changed_value_is_rejected(#[case] positions: &[usize]) {
    assert!(!opens(positions, 1));
}

/// Commits one column per tree, opens both at one point, and returns whether
/// the commitment scheme verifier accepts. Sixteen queries over at most eight
/// leaf pairs of the shorter tree repeat and reorder its positions.
fn commitment_scheme_accepts(fixed_log_size: u32, main_log_size: u32) -> bool {
    let config = PcsConfig {
        pow_bits: 0,
        fri_config: FriConfig::new(0, 1, 16, 1),
        ..PcsConfig::default()
    };
    let log_sizes = [fixed_log_size, main_log_size];
    let tallest = fixed_log_size.max(main_log_size) + config.fri_config.log_blowup_factor;
    let twiddles = CpuBackend::precompute_twiddles(CanonicCoset::new(tallest).half_coset());
    let mut prover =
        CommitmentSchemeProver::<CpuBackend, Blake2sMerkleChannel>::new(config, &twiddles);
    let mut channel = Blake2sChannel::default();
    for log_size in log_sizes {
        let mut tree = prover.tree_builder();
        tree.extend_polys(vec![CircleCoefficients::new(
            (0..1 << log_size).map(BaseField::from).collect(),
        )]);
        tree.commit(&mut channel);
    }
    let point = SECURE_FIELD_CIRCLE_GEN.mul(7);
    let points = TreeVec(vec![vec![vec![point]]; 2]);
    let proof = prover.prove_values(points.clone(), &mut channel).proof;

    let mut channel = Blake2sChannel::default();
    let mut verifier = CommitmentSchemeVerifier::<Blake2sMerkleChannel>::new(config);
    for (root, log_size) in proof.commitments.iter().zip(log_sizes) {
        verifier.commit(*root, &[log_size], &mut channel);
    }
    verifier.verify_values(points, proof, &mut channel).is_ok()
}

#[rstest]
#[case::fixed_tree_shorter(3, 6)]
#[case::same_height(6, 6)]
fn honest_openings_verify_whatever_the_fixed_tree_height(
    #[case] fixed_log_size: u32,
    #[case] main_log_size: u32,
) {
    assert!(commitment_scheme_accepts(fixed_log_size, main_log_size));
}

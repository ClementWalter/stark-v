//! Verifier for RV32IM proofs.

use air::trace::MAX_SEGMENT_CLOCK;
use num_traits::Zero;
use stwo::core::channel::{Channel, MerkleChannel};
use stwo::core::fields::m31::P as M31_MODULUS;
use stwo::core::pcs::{CommitmentSchemeVerifier, PcsConfig, TreeVec};
use stwo::core::vcs_lifted::blake2_merkle::{Blake2sMerkleChannel, Blake2sMerkleHasher};
use stwo::core::vcs_lifted::merkle_hasher::MerkleHasherLifted;
use stwo_constraint_framework::{INTERACTION_TRACE_IDX, TraceLocationAllocator};

use crate::InteractionClaim;
use crate::Preprocessing;
use crate::Proof;
use crate::SegmentProof;
use crate::components::Components;
use crate::errors::VerificationError;
use crate::poseidon2_precompile::replay_poseidon2_precompile;
use crate::precompile::{bind_joint_interaction, verify_joint_interaction_in_channel};
use crate::proof_shape::{
    ProofHasher, ProofShapeError, check_fixed_columns, is_canonical, verify_stark,
};
use crate::public_checks::check_public_data;
use crate::relations::Relations;

/// Replays the VM transcript through its main commitment.
fn replay_vm_main<MC: MerkleChannel>(
    proof: &Proof<MC::H>,
    config: PcsConfig,
    preprocessing: &Preprocessing<MC::H>,
) -> Result<(MC::C, CommitmentSchemeVerifier<MC>), VerificationError> {
    // Preprocessing defines trusted lookup columns, so its commitment must not come from the proof.
    let proof_preprocessing_root = proof
        .stark_proof
        .commitments
        .first()
        .ok_or(VerificationError::MissingProofPreprocessingCommitment)?;
    let verifier_preprocessing_root = preprocessing
        .commitment_root()
        .ok_or(VerificationError::MissingVerifierPreprocessingCommitment)?;
    if *proof_preprocessing_root != verifier_preprocessing_root {
        return Err(VerificationError::PreprocessingCommitmentMismatch);
    }

    let mut channel = MC::C::default();
    let mut commitment_scheme = CommitmentSchemeVerifier::<MC>::new(config);

    // Public data.
    proof.public_data.mix_into(&mut channel);

    // Preprocessed trace — use pre-computed log sizes from preprocessing.
    let commitments = &proof.stark_proof.commitments;
    let preprocessing_root = commitments
        .first()
        .ok_or(VerificationError::MissingProofPreprocessingCommitment)?;
    let main_root = commitments.get(1).ok_or_else(|| {
        VerificationError::InvalidStructure("VM proof has no main commitment".to_string())
    })?;
    commitment_scheme.commit(*preprocessing_root, &preprocessing.log_sizes, &mut channel);
    commitment_scheme.commit(
        *main_root,
        &proof.claim.main_trace_log_sizes(),
        &mut channel,
    );
    proof.claim.mix_into(&mut channel);
    Ok((channel, commitment_scheme))
}

/// Verify that some program ran between the proof's own public states.
///
/// Binding those states to an expected program is the job of
/// [`crate::program_binding::check_execution`].
pub fn verify_rv32im(
    proof: SegmentProof<Blake2sMerkleHasher>,
    config: PcsConfig,
    preprocessing: &Preprocessing,
) -> Result<(), VerificationError> {
    verify_rv32im_with_channel::<Blake2sMerkleChannel>(proof, config, preprocessing)
}

/// Rejects geometry in which the memory argument's timestamps can wrap.
///
/// Every instruction row steps the clock by one, so a cycle of rows needs a
/// multiple of the field order. With fewer rows, instruction clocks are
/// exactly `1..=clock`, and the bound keeps their timestamps below the field.
pub fn check_clock_range(clock: u32, component_log_sizes: &[u32]) -> Result<(), VerificationError> {
    if clock > MAX_SEGMENT_CLOCK {
        return Err(VerificationError::SegmentTooLong {
            clock,
            max: MAX_SEGMENT_CLOCK,
        });
    }
    // Counting every component over-approximates the clocked ones.
    let rows = component_log_sizes
        .iter()
        .try_fold(0_u64, |rows, log_size| {
            1_u64
                .checked_shl(*log_size)
                .and_then(|size| rows.checked_add(size))
        });
    match rows {
        Some(rows) if rows < u64::from(M31_MODULUS) => Ok(()),
        _ => Err(VerificationError::TraceTooLarge),
    }
}

/// Compares the sizes and sums that a proof claims with what the AIR allows, and
/// returns the interaction column sizes of the AIR.
///
/// The AIR and the trusted fixed columns determine the size of every lookup
/// table and of every interaction column; the claim only repeats them.
fn check_claim_shape<H: MerkleHasherLifted>(
    proof: &Proof<H>,
    preprocessing: &Preprocessing<H>,
) -> Result<Vec<u32>, ProofShapeError> {
    let InteractionClaim {
        claimed_sum,
        shared_relation_sum,
        log_sizes,
    } = &proof.interaction_claim;
    let sums = claimed_sum.component_values().into_iter();
    if !sums.chain([*shared_relation_sum]).all(is_canonical) {
        return Err(ProofShapeError::NonCanonical {
            field: "claimed sums",
        });
    }
    // Sizes do not depend on the drawn relations.
    let components = Components::new(
        &proof.claim,
        &mut TraceLocationAllocator::new_with_preprocessed_columns(&preprocessing.column_ids()),
        Relations::dummy(),
        claimed_sum,
    );
    check_fixed_columns(&components.verifiers(), &preprocessing.log_sizes, 0)?;
    let mut sizes = TreeVec::concat_cols(components.trace_log_degree_bounds().into_iter());
    let expected = sizes.swap_remove(INTERACTION_TRACE_IDX);
    if *log_sizes != expected {
        return Err(ProofShapeError::ColumnSizes {
            tree: INTERACTION_TRACE_IDX,
        });
    }
    Ok(expected)
}

/// Verify an RV32IM proof with any Merkle channel.
pub fn verify_rv32im_with_channel<MC: MerkleChannel<H: ProofHasher>>(
    proof: SegmentProof<MC::H>,
    config: PcsConfig,
    preprocessing: &Preprocessing<MC::H>,
) -> Result<(), VerificationError> {
    let SegmentProof {
        vm,
        poseidon2,
        joint_interaction,
    } = proof;
    check_clock_range(vm.public_data.clock, &vm.claim.component_log_sizes())?;
    check_public_data(&vm.public_data)?;
    let interaction_log_sizes = check_claim_shape(&vm, preprocessing)?;
    let (mut vm_channel, mut vm_commitment_scheme) =
        replay_vm_main::<MC>(&vm, config, preprocessing)?;
    let vm_seed = vm_channel.draw_secure_felt();
    let (poseidon2_seed, mut poseidon2_verifier) =
        replay_poseidon2_precompile::<MC>(poseidon2, config)?;
    let seeds = [vm_seed, poseidon2_seed];
    verify_joint_interaction_in_channel(&mut vm_channel, seeds, joint_interaction, true)?;
    let relations = Relations::draw(&mut vm_channel);
    bind_joint_interaction(&mut poseidon2_verifier.channel, seeds, joint_interaction);

    let shared_relation_sum =
        vm.interaction_claim.claimed_sum.total() + vm.public_data.logup_sum(&relations);
    if shared_relation_sum != vm.interaction_claim.shared_relation_sum {
        return Err(VerificationError::InvalidSharedRelationClaim);
    }
    if !(shared_relation_sum + poseidon2_verifier.claimed_sum()).is_zero() {
        return Err(VerificationError::SharedRelationMismatch);
    }

    let preprocessed_ids = preprocessing.column_ids();
    let mut location_allocator =
        TraceLocationAllocator::new_with_preprocessed_columns(&preprocessed_ids);
    let components = Components::new(
        &vm.claim,
        &mut location_allocator,
        relations.clone(),
        &vm.interaction_claim.claimed_sum,
    );

    vm.interaction_claim.mix_into(&mut vm_channel);
    let interaction_root = vm
        .stark_proof
        .commitments
        .get(INTERACTION_TRACE_IDX)
        .ok_or_else(|| {
            VerificationError::InvalidStructure(
                "VM proof has no interaction commitment".to_string(),
            )
        })?;
    vm_commitment_scheme.commit(*interaction_root, &interaction_log_sizes, &mut vm_channel);

    verify_stark(
        &components.verifiers(),
        &mut vm_channel,
        &mut vm_commitment_scheme,
        vm.stark_proof,
    )?;
    poseidon2_verifier.verify_bound(seeds, relations)
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::longest_segment(MAX_SEGMENT_CLOCK, &[20, 20])]
    #[case::rows_below_the_field(1, &[30, 29, 28])]
    fn clock_range_accepts(#[case] clock: u32, #[case] log_sizes: &[u32]) {
        assert!(check_clock_range(clock, log_sizes).is_ok());
    }

    #[rstest]
    #[case::segment_too_long(MAX_SEGMENT_CLOCK + 1, &[20])]
    #[case::rows_reach_the_field(1, &[30, 30])]
    #[case::log_size_overflows(1, &[64])]
    fn clock_range_rejects(#[case] clock: u32, #[case] log_sizes: &[u32]) {
        assert!(check_clock_range(clock, log_sizes).is_err());
    }
}

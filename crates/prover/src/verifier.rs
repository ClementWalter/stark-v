//! Verifier for RV32IM proofs.

use std::collections::BTreeMap;

use air::poseidon2::component::air::Eval as Poseidon2Eval;
use air::trace::MAX_SEGMENT_CLOCK;
use num_traits::Zero;
use stwo::core::channel::{Channel, MerkleChannel};
use stwo::core::fields::m31::P as M31_MODULUS;
use stwo::core::fields::qm31::QM31;
use stwo::core::pcs::{CommitmentSchemeVerifier, PcsConfig, TreeVec};
use stwo::core::vcs_lifted::blake2_merkle::{Blake2sMerkleChannel, Blake2sMerkleHasher};
use stwo::core::vcs_lifted::merkle_hasher::MerkleHasherLifted;
use stwo_constraint_framework::{
    FrameworkComponent, FrameworkEval, INTERACTION_TRACE_IDX, InfoEvaluator, TraceLocationAllocator,
};

use crate::InteractionClaim;
use crate::Preprocessing;
use crate::Proof;
use crate::SegmentProof;
use crate::components::{COMPONENT_COUNT, Claim, ClaimedSum, ComponentVisitor, Components};
use crate::errors::VerificationError;
use crate::poseidon2_precompile::replay_poseidon2_precompile;
use crate::precompile::{bind_joint_interaction, verify_joint_interaction_in_channel};
use crate::proof_shape::{
    ProofHasher, ProofShapeError, check_fixed_columns, is_canonical, verify_stark,
};
use crate::prover::{NativeVmClaimTranscript, bind_vm_interaction, bind_vm_main};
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

    let main_root = proof.stark_proof.commitments.get(1).ok_or_else(|| {
        VerificationError::InvalidStructure("VM proof has no main commitment".to_string())
    })?;
    bind_vm_main(
        &NativeVmClaimTranscript,
        &mut channel,
        &proof.public_data,
        &proof.claim,
        &mut commitment_scheme,
        |scheme, channel| {
            scheme.commit(*proof_preprocessing_root, &preprocessing.log_sizes, channel)
        },
        |scheme, channel| scheme.commit(*main_root, &proof.claim.main_trace_log_sizes(), channel),
    )
    .unwrap_or_else(|never| match never {});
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

/// LogUp terms per relation, counted from the entries each AIR evaluates.
#[derive(Default)]
struct TermCounts(BTreeMap<String, u64>);

impl TermCounts {
    fn add_table(&mut self, table: &impl FrameworkEval) {
        let rows = 1_u64.checked_shl(table.log_size()).unwrap_or(u64::MAX);
        let info = table.evaluate(InfoEvaluator::empty());
        for (relation, entries) in info.logup_counts.iter() {
            let terms = self.0.entry(relation.clone()).or_default();
            *terms = terms.saturating_add(rows.saturating_mul(*entries as u64));
        }
    }
}

impl ComponentVisitor for TermCounts {
    fn visit<E: FrameworkEval>(&mut self, component: &FrameworkComponent<E>, _: QM31) {
        self.add_table(&**component);
    }
}

/// Rejects sizes at which one relation can hold as many terms as the field
/// order, because that many equal terms cancel without a counterpart.
///
/// Both signs count together: some multiplicities, such as the one of the
/// memory table, take either sign. An entry with a free multiplicity counts
/// once per row. It only supplies a tuple that a fixed table or a tree root
/// authenticates, so it cannot replace a missing counterpart.
pub fn check_term_counts(
    component_log_sizes: [u32; COMPONENT_COUNT],
    poseidon2_log_size: u32,
    public_terms: u64,
) -> Result<(), VerificationError> {
    // Entries depend neither on the drawn relations nor on the claimed sums.
    let claimed_sum = ClaimedSum::from_component_values([QM31::zero(); COMPONENT_COUNT]);
    let components = Components::new(
        &Claim::from_component_log_sizes(component_log_sizes),
        &mut TraceLocationAllocator::default(),
        Relations::dummy(),
        &claimed_sum,
    );
    let mut counts = TermCounts::default();
    components.visit_components(&claimed_sum, &mut counts);
    counts.add_table(&Poseidon2Eval {
        log_size: poseidon2_log_size,
        relations: Relations::dummy(),
    });
    let Some((relation, terms)) = counts.0.into_iter().max_by_key(|(_, terms)| *terms) else {
        return Ok(());
    };
    // Charging every public term to the fullest relation needs no list of
    // which public value enters which relation.
    let terms = terms.saturating_add(public_terms);
    if terms < u64::from(M31_MODULUS) {
        Ok(())
    } else {
        Err(VerificationError::TooManyTerms { relation, terms })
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
    let poseidon2_log_size = poseidon2.claim.log_size;
    let (poseidon2_seed, mut poseidon2_verifier) =
        replay_poseidon2_precompile::<MC>(poseidon2, config)?;
    check_term_counts(
        vm.claim.component_log_sizes(),
        poseidon2_log_size,
        vm.public_data.term_count(),
    )?;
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

    let interaction_root = vm
        .stark_proof
        .commitments
        .get(INTERACTION_TRACE_IDX)
        .ok_or_else(|| {
            VerificationError::InvalidStructure(
                "VM proof has no interaction commitment".to_string(),
            )
        })?;
    bind_vm_interaction(
        &NativeVmClaimTranscript,
        &mut vm_channel,
        &vm.interaction_claim,
        |channel| {
            vm_commitment_scheme.commit(*interaction_root, &interaction_log_sizes, channel);
        },
    )
    .unwrap_or_else(|never| match never {});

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
    use crate::components::COMPONENT_NAMES;

    /// The smallest layout, with the named tables enlarged.
    fn layout(tables: &[(&str, u32)]) -> [u32; COMPONENT_COUNT] {
        assert!(
            tables
                .iter()
                .all(|(name, _)| COMPONENT_NAMES.contains(name))
        );
        COMPONENT_NAMES.map(|name| {
            tables
                .iter()
                .find(|(table, _)| *table == name)
                .map_or(4, |(_, log_size)| *log_size)
        })
    }

    /// 1.1 billion rows that hold 1.5 p terms on `range_check_8_8`.
    const RANGE_CHECK_OVERFLOW: &[(&str, u32)] =
        &[("memory", 29), ("clock_update", 29), ("div", 26)];

    #[test]
    fn a_relation_with_as_many_terms_as_the_field_order_is_refused() {
        assert!(matches!(
            check_term_counts(layout(RANGE_CHECK_OVERFLOW), 4, 0),
            Err(VerificationError::TooManyTerms { relation, .. }) if relation == "range_check_8_8"
        ));
    }

    /// The row bound alone does not cover the case above.
    #[test]
    fn the_row_bound_accepts_a_layout_whose_terms_overflow() {
        assert!(check_clock_range(1, &layout(RANGE_CHECK_OVERFLOW)).is_ok());
    }

    #[rstest]
    #[case::four_leaves_per_program_row(&[("program", 29)])]
    #[case::four_leaves_per_memory_row(&[("memory", 29)])]
    #[case::two_children_per_merkle_row(&[("merkle", 29)])]
    fn a_tree_table_at_the_domain_limit_is_refused(#[case] tables: &[(&str, u32)]) {
        assert!(matches!(
            check_term_counts(layout(tables), 4, 0),
            Err(VerificationError::TooManyTerms { relation, .. }) if relation == "merkle"
        ));
    }

    #[rstest]
    #[case::capacity_planner([20; COMPONENT_COUNT], 20)]
    #[case::largest_gap_table(layout(&[("clock_update", 29)]), 4)]
    #[case::large_tree_tables(layout(&[("program", 20), ("memory", 26), ("merkle", 28)]), 28)]
    #[case::large_unsplit_run(
        layout(&[
            ("base_alu_imm", 26),
            ("load_store", 25),
            ("program", 20),
            ("memory", 24),
            ("merkle", 27),
            ("clock_update", 26),
            ("bitwise", 18),
            ("range_check_20", 20),
        ]),
        27
    )]
    #[case::longest_run_of_divisions(layout(&[("div", 26), ("clock_update", 26)]), 20)]
    fn term_counts_accept(
        #[case] component_log_sizes: [u32; COMPONENT_COUNT],
        #[case] poseidon2_log_size: u32,
    ) {
        assert!(check_term_counts(component_log_sizes, poseidon2_log_size, 0).is_ok());
    }

    #[rstest]
    #[case::poseidon2_table(31, 0)]
    #[case::poseidon2_size_overflows(64, 0)]
    #[case::public_terms(4, u64::from(M31_MODULUS))]
    fn terms_outside_the_vm_tables_count(#[case] poseidon2_log_size: u32, #[case] public: u64) {
        assert!(check_term_counts(layout(&[]), poseidon2_log_size, public).is_err());
    }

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

//! Roots and leaves that carry a STARK proof of another AIR are refused.
//!
//! No recursion proof is made here: every refusal comes from a comparison that
//! runs before, or from the shape checks of the recursion verifier.

use air::trace::Poseidon2Table;
use num_traits::Zero;
use prover::PublicData;
use prover::e2e::{ensure_guest_built, guest_bin_dir};
use prover::poseidon2_channel::Poseidon2M31MerkleChannel;
use prover::poseidon2_precompile::{
    commit_poseidon2_precompile, precompute_poseidon2_precompile_twiddles,
};
use prover::precompile::JointInteractionProof;
use prover::relations::Relations;
use rstest::{fixture, rstest};
use runner::{ProgramCommitment, RunResult};
use stwo::core::fields::m31::P;
use stwo::core::fields::qm31::SecureField;

use crate::profile::{
    FrozenProtocolProfile, frozen_protocol_profile, recursion_component_log_sizes,
};
use crate::recursive_proof::{
    RecursionComponentClaim, RecursionInteractionClaim, RecursionPreprocessing, RecursionProof,
};
use crate::root::{CompleteExecutionField, RootVerificationError, verify_recursive_root};
use crate::root_execution::{RootExecutionError, verify_recursive_execution};
use crate::roster::{PerComponent, UNIVERSAL_COMPONENT_COUNT};
use crate::segment_leaf::SegmentLeafError;
use crate::statement::{CompleteExecutionStatement, EdgeClaim, ExecutedSpan, SpanStatement};
use crate::test_fixtures::two_executed;
use crate::tree::{TreeProverError, execution_job, prove_recursion_tree};
use crate::wire::ProofKind;

struct Verifier {
    profile: FrozenProtocolProfile,
    preprocessing: RecursionPreprocessing,
}

#[fixture]
fn verifier() -> Verifier {
    let profile = frozen_protocol_profile().expect("frozen profile is valid");
    let preprocessing = RecursionPreprocessing::without_fixed_columns(&profile);
    Verifier {
        profile,
        preprocessing,
    }
}

/// `statement` with a valid proof of one Poseidon2 permutation in place of its own.
fn unproven(statement: SpanStatement) -> RecursionProof {
    let config = prover::PcsConfig::default();
    let log_size = 4;
    let mut table = Poseidon2Table::new();
    air::poseidon2::poseidon2_traced_state(&mut table, [3; 16], false, true);
    let twiddles = precompute_poseidon2_precompile_twiddles(config, log_size);
    let committed = commit_poseidon2_precompile::<Poseidon2M31MerkleChannel>(
        table,
        log_size,
        config,
        &twiddles,
        Default::default(),
        true,
    )
    .expect("one permutation fits the table");
    let (seed, seeded) = committed.into_seeded();
    let (proof, _) = seeded
        .prove(
            [SecureField::zero(), seed],
            JointInteractionProof { pow_nonce: 0 },
            Relations::dummy(),
        )
        .expect("the permutation is provable");
    RecursionProof {
        protocol: statement.job().complete().protocol(),
        statement,
        component_claim: RecursionComponentClaim {
            proof_kind: ProofKind::for_statement(&statement),
            log_sizes: recursion_component_log_sizes(),
        },
        interaction_claim: RecursionInteractionClaim {
            claimed_sums: PerComponent::from_array(
                [SecureField::zero(); UNIVERSAL_COMPONENT_COUNT],
            ),
            public_relation_sum: SecureField::zero(),
            log_sizes: Vec::new(),
        },
        stark_proof: proof.stark_proof,
        stark_aux: proof.stark_aux.expect("the expansion is retained"),
        interaction_pow: 0,
    }
}

fn root_statement() -> SpanStatement {
    two_executed().2
}

#[rstest]
fn a_root_of_another_execution_than_expected_is_refused(verifier: Verifier) {
    let actual = *root_statement().job().complete();
    let expected = CompleteExecutionStatement::new(
        actual.protocol(),
        actual.program(),
        actual.initial_state(),
        actual.final_state(),
        actual.public_input(),
        actual.public_output(),
        actual.total_cycles() + 1,
    )
    .expect("a longer execution has a statement");
    assert!(matches!(
        verify_recursive_root(
            &verifier.profile,
            &verifier.preprocessing,
            &expected,
            unproven(root_statement()),
        ),
        Err(RootVerificationError::ExpectedExecutionMismatch(
            CompleteExecutionField::TotalCycles
        ))
    ));
}

#[rstest]
fn a_root_without_its_proof_is_refused(verifier: Verifier) {
    let statement = root_statement();
    assert!(matches!(
        verify_recursive_root(
            &verifier.profile,
            &verifier.preprocessing,
            statement.job().complete(),
            unproven(statement),
        ),
        Err(RootVerificationError::Proof(_))
    ));
}

/// The honest statement of a run in one segment.
fn statement_of(verifier: &Verifier, run: &RunResult, data: &PublicData) -> SpanStatement {
    let root = verifier
        .preprocessing
        .root()
        .expect("the root is canonical");
    let data = std::slice::from_ref(data);
    let job = execution_job(&verifier.profile, data, run.cycles, 1, root)
        .expect("an honest run has a statement");
    let complete = job.complete();
    let span = ExecutedSpan::new(
        0,
        1,
        0,
        run.cycles,
        complete.initial_state(),
        complete.final_state(),
        EdgeClaim::present(complete.public_input()),
        EdgeClaim::present(complete.public_output()),
    )
    .expect("the run has cycles");
    SpanStatement::segment_leaf(job, 0, span).expect("the segment is the whole job")
}

/// The proof alone is wrong: the statement is the one of the honest run.
#[rstest]
fn an_execution_without_its_root_proof_is_refused(verifier: Verifier) {
    ensure_guest_built();
    let elf = std::fs::read(guest_bin_dir().join("commit_once")).expect("guest ELF is built");
    let run = runner::run(&elf, 10_000).expect("guest halts");
    let program = ProgramCommitment::from_elf(&elf).expect("guest ELF is a program");
    let data = PublicData::new(&run).expect("run has public data");
    let proof = unproven(statement_of(&verifier, &run, &data));
    assert!(matches!(
        verify_recursive_execution(
            &verifier.profile,
            &verifier.preprocessing,
            &program,
            &data.io_entries,
            run.halt_flag.as_ref(),
            proof,
        ),
        Err(RootExecutionError::Root(RootVerificationError::Proof(_)))
    ));
}

#[rstest]
#[case::missing(None, SegmentLeafError::MissingRoot { field: "program root" })]
#[case::non_canonical(Some([P; 8]), SegmentLeafError::NonCanonicalRoot { field: "program root", value: P })]
fn a_job_without_a_canonical_program_root_is_refused(
    #[case] program_root: Option<[u32; 8]>,
    #[case] error: SegmentLeafError,
) {
    ensure_guest_built();
    let elf = std::fs::read(guest_bin_dir().join("commit_once")).expect("guest ELF is built");
    let run = runner::run(&elf, 10_000).expect("guest halts");
    let mut data = PublicData::new(&run).expect("run has public data");
    data.program_root = program_root;
    let profile = frozen_protocol_profile().expect("frozen profile is valid");
    let job = execution_job(&profile, &[data], run.cycles, 1, Default::default());
    assert_eq!(
        job.map_err(|error| error.to_string()),
        Err(TreeProverError::PublicRoot { segment: 0, error }.to_string())
    );
}

#[rstest]
fn a_tree_with_a_leaf_missing_is_refused(verifier: Verifier) {
    let (left, _, _) = two_executed();
    assert!(matches!(
        prove_recursion_tree(
            &verifier.profile,
            &verifier.preprocessing,
            vec![unproven(left)]
        ),
        Err(TreeProverError::LeafCountMismatch {
            expected: 2,
            actual: 1
        })
    ));
}

/// The two leaves of a job, then its root.
type Statements = (SpanStatement, SpanStatement, SpanStatement);

#[rstest]
#[case::repeated_slot(|(left, _, _): Statements| [left, left], 1)]
#[case::swapped_slots(|(left, right, _): Statements| [right, left], 0)]
#[case::binary_node(|(left, _, root): Statements| [left, root], 1)]
#[case::another_job(|(left, _, _): Statements| [left, leaf_of_a_longer_job()], 1)]
fn a_tree_over_another_leaf_is_refused(
    verifier: Verifier,
    #[case] choose: fn(Statements) -> [SpanStatement; 2],
    #[case] position: usize,
) {
    let leaves = choose(two_executed()).map(unproven).to_vec();
    assert!(matches!(
        prove_recursion_tree(&verifier.profile, &verifier.preprocessing, leaves),
        Err(TreeProverError::InvalidExecutedLeaf { index }) if index == position
    ));
}

/// Slot one of a job with the right number of segments and one more cycle.
fn leaf_of_a_longer_job() -> SpanStatement {
    use crate::test_fixtures::{job, leaf, state};
    leaf(job(2, 11), 1, 4, 7, state(1), state(2))
}

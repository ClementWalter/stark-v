//! Lookup closure of the recursion root a child states, absorbs and opens.
//!
//! The payload, statement and Merkle root tables meet on one key per digest
//! limb. A child verified against other fixed columns leaves a key open.

use std::collections::{BTreeSet, HashMap};

use air::digest::{Digest8, M31Word};
use num_traits::Zero;
use rstest::rstest;
use stwo::core::ColumnVec;
use stwo::core::fields::m31::{BaseField, M31};
use stwo::core::fields::qm31::SecureField;
use stwo::core::pcs::TreeVec;
use stwo::prover::backend::Column;
use stwo::prover::backend::simd::SimdBackend;
use stwo::prover::poly::BitReversedOrder;
use stwo::prover::poly::circle::CircleEvaluation;
use stwo_constraint_framework::relation_tracker::RelationTrackerEvaluator;
use stwo_constraint_framework::{FrameworkEval, Relation};

use super::control_air::{LEFT_RECURSION_VERIFIER_ID, RIGHT_RECURSION_VERIFIER_ID};
use super::kernel::VerifierSchema;
use super::merkle_root_air::{
    self, MerkleRootPreprocessed, MerkleRootSet, MerkleRootTable, UniversalMerkleRootWitness,
    push_merkle_roots,
};
use super::statement_input_air::{
    self, StatementInputPreprocessed, StatementInputTable, StatementInputWitness,
    push_statement_inputs,
};
use super::test_fixtures::{digest, recursion_root};
use super::transcript_binding_air::{TranscriptCallPreprocessed, UniversalTranscriptWitness};
use super::transcript_payload_air::{
    self, RECURSION_ROOT_START, TranscriptPayloadPreprocessed, TranscriptPayloadTable,
    VerifierInputKind, push_transcript_payloads,
};
use super::transcript_program::tests::{
    payload_constants, pcs, plan_for_schema, recording_execution_for, shape, statement,
};
use super::universal_relations::UniversalRelations;
use super::wire::ProofKind;

/// Roots one child lane works with; an honest child has three equal ones.
#[derive(Clone, Copy)]
struct ChildRoots {
    stated: Digest8,
    absorbed: Digest8,
    opened: Digest8,
}

impl ChildRoots {
    fn honest() -> Self {
        let trusted = recursion_root().into_digest();
        Self {
            stated: trusted,
            absorbed: trusted,
            opened: trusted,
        }
    }
}

type Columns = ColumnVec<CircleEvaluation<SimdBackend, BaseField, BitReversedOrder>>;

/// Adds one table's verifier-input lookups to the running balance.
fn collect<E: FrameworkEval>(
    balance: &mut HashMap<Vec<M31>, M31>,
    relation: &str,
    eval: &E,
    preprocessed: Columns,
    trace: Columns,
) {
    let values = TreeVec::new(vec![preprocessed, trace])
        .map_cols(|column| column.values.to_cpu().into_iter().collect::<Vec<_>>());
    let columns = values.as_cols_ref();
    for row in 0..1 << eval.log_size() {
        let evaluator = RelationTrackerEvaluator::new(&columns, row, eval.log_size());
        for entry in eval.evaluate(evaluator).entries() {
            if entry.relation == relation {
                *balance.entry(entry.values).or_insert_with(M31::zero) += entry.mult;
            }
        }
    }
}

/// Limbs of the lane's stated recursion root whose lookups do not cancel.
fn open_limbs(verifier_id: u32, roots: ChildRoots) -> BTreeSet<u32> {
    let kind = ProofKind::BinaryNode;
    let relations = UniversalRelations::dummy();
    let relation = <_ as Relation<M31, SecureField>>::get_name(&relations.verifier_input_word);
    let recursion_plan = plan_for_schema(VerifierSchema::Recursion, 1);
    let calls = TranscriptCallPreprocessed::new(
        &plan_for_schema(VerifierSchema::Vm, 1),
        &plan_for_schema(VerifierSchema::Poseidon2, 1),
        &recursion_plan,
    )
    .expect("fixture plans occupy their canonical transcript lanes");
    let mut balance = HashMap::new();

    let payloads = TranscriptPayloadPreprocessed::new(&calls, &payload_constants())
        .expect("trusted payload slots have canonical sources");
    let mut table = TranscriptPayloadTable::new();
    push_transcript_payloads(
        &mut table,
        &payloads,
        UniversalTranscriptWitness::Binary {
            left: &recording_execution_for(&recursion_plan, 1),
            right: &recording_execution_for(&recursion_plan, 2),
        },
    )
    .expect("fixture payloads materialize");
    for (row, root) in [
        (payloads.stated_root_row(verifier_id), roots.stated),
        (payloads.preprocessed_root_row(verifier_id), roots.absorbed),
    ] {
        for (limb, word) in root.words().map(M31Word::as_u32).into_iter().enumerate() {
            table.value[row + limb] = word;
        }
    }
    collect(
        &mut balance,
        relation,
        &transcript_payload_air::eval(payloads.log_size(), kind, &relations),
        payloads.gen_columns(),
        table.into_witness(),
    );

    let statements =
        StatementInputPreprocessed::new(&calls).expect("the layouts bind one statement");
    let mut table = StatementInputTable::new();
    push_statement_inputs(
        &mut table,
        &statements,
        StatementInputWitness::Binary {
            left: &statement(1),
            right: &statement(2),
        },
    )
    .expect("fixture statements materialize");
    let row = statements.word_row(verifier_id, RECURSION_ROOT_START);
    for (limb, word) in roots
        .stated
        .words()
        .map(M31Word::as_u32)
        .into_iter()
        .enumerate()
    {
        table.value[row + limb] = word;
    }
    collect(
        &mut balance,
        relation,
        &statement_input_air::eval(statements.log_size(), kind, &relations),
        statements.gen_columns(),
        table.into_witness(),
    );

    let pcs = pcs().validate().expect("fixture PCS parameters are valid");
    let shape = shape(1);
    let merkle = MerkleRootPreprocessed::new(pcs, &shape, pcs, &shape, pcs, &shape)
        .expect("fixture Merkle geometry is valid");
    let honest = [80, 90, 100, 110].map(digest);
    let tampered = [roots.opened, honest[1], honest[2], honest[3]];
    let lane = |id| {
        if id == verifier_id {
            &tampered
        } else {
            &honest
        }
    };
    let fri = [150, 160].map(digest);
    let mut table = MerkleRootTable::new();
    push_merkle_roots(
        &mut table,
        &merkle,
        UniversalMerkleRootWitness::Binary {
            left: MerkleRootSet {
                trace: lane(LEFT_RECURSION_VERIFIER_ID),
                fri: &fri,
            },
            right: MerkleRootSet {
                trace: lane(RIGHT_RECURSION_VERIFIER_ID),
                fri: &fri,
            },
        },
    )
    .expect("fixture roots materialize");
    collect(
        &mut balance,
        relation,
        &merkle_root_air::eval(merkle.log_size(), kind, &relations),
        merkle.gen_columns(),
        table.into_witness(),
    );

    let lane = [verifier_id, VerifierInputKind::Statement.as_u32(), 0].map(M31::from);
    balance
        .into_iter()
        .filter(|(key, sum)| key[..3] == lane && !sum.is_zero())
        .filter_map(|(key, _)| key[3].0.checked_sub(RECURSION_ROOT_START))
        .filter(|limb| *limb < 8)
        .collect()
}

#[rstest]
fn an_honest_child_closes_its_recursion_root(
    #[values(LEFT_RECURSION_VERIFIER_ID, RIGHT_RECURSION_VERIFIER_ID)] verifier_id: u32,
) {
    assert_eq!(
        open_limbs(verifier_id, ChildRoots::honest()),
        BTreeSet::new()
    );
}

#[rstest]
#[case::stated(|roots: &mut ChildRoots| roots.stated = digest(200))]
#[case::absorbed(|roots: &mut ChildRoots| roots.absorbed = digest(200))]
#[case::opened(|roots: &mut ChildRoots| roots.opened = digest(200))]
#[case::absorbed_and_opened(|roots: &mut ChildRoots| {
    roots.absorbed = digest(200);
    roots.opened = digest(200);
})]
fn a_child_over_another_recursion_root_leaves_lookups_open(
    #[values(LEFT_RECURSION_VERIFIER_ID, RIGHT_RECURSION_VERIFIER_ID)] verifier_id: u32,
    #[case] change: fn(&mut ChildRoots),
) {
    let mut roots = ChildRoots::honest();
    change(&mut roots);
    assert_eq!(open_limbs(verifier_id, roots), (0..8).collect());
}

//! Which tables emit and which tables read each word of a relation.
//!
//! Runs the component AIRs over the generated fixed tables, so the answer
//! comes from the lookups themselves and not from a description of them.

use std::collections::BTreeMap;

use stwo::core::fields::m31::{BaseField, P};
use stwo::core::pcs::TreeVec;
use stwo::prover::backend::Column;
use stwo_constraint_framework::relation_tracker::RelationTrackerEvaluator;
use stwo_constraint_framework::{FrameworkEval, InfoEvaluator, ORIGINAL_TRACE_IDX};

use crate::roster::{PerComponent, RosterVisitor, visit_universal_components};
use crate::universal_relations::UniversalRelations;
use crate::universal_witness::{UniversalPreprocessing, UniversalTrace};
use crate::wire::ProofKind;

/// Every witness cell. A coordinate or a multiplicity that reads a witness
/// column inherits it and matches no expected word.
const WITNESS_CELL: BaseField = BaseField::from_u32_unchecked(0x2bad_cafe);
const MAX_COPIES: u32 = 16;

/// Lookups on one word, each table listed once per copy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Flow {
    pub emitters: Vec<&'static str>,
    pub readers: Vec<&'static str>,
}

/// Flows by fixed coordinates: the tuple without its last cell, the value.
pub(crate) type WordFlows = BTreeMap<Vec<u32>, Flow>;

struct FlowVisitor {
    relation: &'static str,
    flows: WordFlows,
}

impl RosterVisitor<&UniversalTrace> for FlowVisitor {
    fn component<E: FrameworkEval + Clone + Sync + 'static>(
        &mut self,
        name: &'static str,
        table: &UniversalTrace,
        eval: E,
    ) {
        let info = eval.evaluate(InfoEvaluator::empty());
        if !info
            .logup_counts
            .iter()
            .any(|(relation, _)| relation == self.relation)
        {
            return;
        }
        let rows = 1_usize << eval.log_size();
        let fixed = table
            .iter()
            .map(|column| column.values.to_cpu())
            .collect::<Vec<_>>();
        let witness = vec![WITNESS_CELL; rows];
        let trace = TreeVec::new(vec![
            fixed.iter().collect(),
            vec![&witness; info.mask_offsets[ORIGINAL_TRACE_IDX].len()],
        ]);
        for row in 0..rows {
            let evaluator = RelationTrackerEvaluator::new(&trace, row, eval.log_size());
            for entry in eval.evaluate(evaluator).entries() {
                if entry.relation != self.relation {
                    continue;
                }
                let is_read = entry.mult.0 > P / 2;
                let copies = if is_read {
                    P - entry.mult.0
                } else {
                    entry.mult.0
                };
                if copies == 0 {
                    continue;
                }
                assert!(copies <= MAX_COPIES, "{name} row {row}: {entry:?}");
                let (_, word) = entry.values.split_last().expect("a word has a value");
                let word = word.iter().map(|cell| cell.0).collect();
                let flow = self.flows.entry(word).or_default();
                let tables = if is_read {
                    &mut flow.readers
                } else {
                    &mut flow.emitters
                };
                tables.extend((0..copies).map(|_| name));
            }
        }
    }

    /// The permutation knows the VM relations only.
    fn dynamic_component(
        &mut self,
        _: &'static str,
        _: &UniversalTrace,
        _: air::poseidon2::component::air::Eval,
    ) {
    }
}

/// Fixed tables of the frozen profile.
pub(crate) fn frozen_fixed_tables() -> PerComponent<UniversalTrace> {
    let profile = crate::profile::frozen_protocol_profile().expect("frozen profile is valid");
    UniversalPreprocessing::new(&profile)
        .and_then(|fixed| {
            fixed.preprocessed_components(&profile.recursion_program().column_log_sizes()[0])
        })
        .expect("universal preprocessing is valid")
}

/// Flows of every word of `relation`, a relation type name, in one proof kind.
pub(crate) fn word_flows(
    tables: &PerComponent<UniversalTrace>,
    relation: &'static str,
    kind: ProofKind,
) -> WordFlows {
    let mut visitor = FlowVisitor {
        relation,
        flows: WordFlows::new(),
    };
    visit_universal_components(
        &mut visitor,
        &crate::profile::recursion_component_log_sizes(),
        kind,
        &UniversalRelations::dummy(),
        tables.as_ref(),
    );
    let mut flows = visitor.flows;
    assert!(
        kind == ProofKind::EmptyLeaf || !flows.is_empty(),
        "{relation} has no lookup"
    );
    for flow in flows.values_mut() {
        flow.emitters.sort_unstable();
        flow.readers.sort_unstable();
    }
    flows
}

/// The declared readers in the order [`word_flows`] reports them.
pub(crate) fn sorted(readers: &[&'static str]) -> Vec<&'static str> {
    let mut readers = readers.to_vec();
    readers.sort_unstable();
    readers
}

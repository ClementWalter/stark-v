//! Every LogUp multiplicity must vanish on padding rows of both rosters.
//!
//! A padding row whose multiplicity is unconstrained lets a prover add
//! relation entries that no active row accounts for. The check records each
//! component's constraints symbolically and proves that they force every
//! multiplicity to zero once the enabler or a schedule mask is zero. The proof
//! search is sound but incomplete: an entry it cannot prove is reported.

use std::any::type_name;
use std::collections::{BTreeMap, BTreeSet};

use num_traits::Zero;
use prover::components::{COMPONENT_COUNT, COMPONENT_NAMES, Claim, ClaimedSum, ComponentVisitor};
use rstest::rstest;
use stwo::core::fields::qm31::SecureField;
use stwo_constraint_framework::{FrameworkComponent, FrameworkEval, InfoEvaluator};

use crate::padding_analysis::analyze_padding;
use crate::roster::{PerComponent, RosterVisitor, visit_universal_components};
use crate::universal_relations::UniversalRelations;
use crate::wire::ProofKind;

/// Tables whose rows are all active: each row is one fixed tuple of the
/// verifier-known table, so any multiplicity only counts valid lookups.
const LOOKUP_TABLES: [&str; 6] = [
    "bitwise",
    "range_check_20",
    "range_check_8_11",
    "range_check_8_8_4",
    "range_check_8_8",
    "range_check_m31",
];

/// Components with a multiplicity that only verifier-known schedule columns
/// set, on rows whose enabler those columns also fix.
const SCHEDULED_COMPONENTS: [&str; 24] = [
    "fri_merkle_anchor",
    "fri_merkle_leaf",
    "fri_merkle_node",
    "fri_verifier_control",
    "fri_verifier_input",
    "merkle_root",
    "pcs_deep_input",
    "query_bits",
    "query_mapping",
    "statement_input",
    "statement_semantics_input",
    "trace_merkle",
    "transcript_binding",
    "transcript_payload",
    "transcript_state",
    "transcript_word",
    "vm_air_composition_control",
    "vm_air_composition_input",
    "vm_public_claim_hash",
    "vm_public_claim_input",
    "vm_public_claim_semantics_input",
    "vm_public_io_hash",
    "vm_public_logup_control",
    "vm_public_logup_input",
];

const MEMORY_RELATION: &str = "memory_access";

/// Schema tables that write memory accesses by hand.
///
/// - `clock_update` copies one value from a start clock to a later one.
/// - `commit` reads a7 then a0 in slots 0 and 1 of its cycle, each strictly
///   after the access it consumes.
/// - `memory` holds the first and last value of each word of the segment.
const HANDWRITTEN_MEMORY_TABLES: [&str; 3] = ["clock_update", "commit", "memory"];

const LOG_SIZE: u32 = 4;

#[derive(Default)]
struct Findings {
    kind: Option<ProofKind>,
    visited: Vec<&'static str>,
    free: BTreeMap<&'static str, BTreeSet<String>>,
    scheduled: BTreeSet<&'static str>,
    memory_writers: BTreeSet<&'static str>,
    without_enabler: BTreeSet<&'static str>,
}

impl Findings {
    fn inspect<E: FrameworkEval>(&mut self, name: &'static str, eval: &E) {
        self.visited.push(name);
        let relations = eval.evaluate(InfoEvaluator::empty()).logup_counts;
        // Function tables get their entries from the access lowering.
        if !type_name::<E>().starts_with("air::opcodes::")
            && relations
                .iter()
                .any(|(relation, _)| relation == MEMORY_RELATION)
        {
            self.memory_writers.insert(name);
        }
        let analysis = analyze_padding(eval, self.kind);
        if !analysis.enabler_is_pinned {
            self.without_enabler.insert(name);
        }
        if !LOOKUP_TABLES.contains(&name) {
            for entry in analysis.entries {
                match entry.multiplicity {
                    None => {
                        let entry = format!("entry {} on {:?}", entry.index, entry.gate);
                        self.free.entry(name).or_default().insert(entry);
                    }
                    Some(multiplicity) if multiplicity != Default::default() => {
                        self.scheduled.insert(name);
                    }
                    Some(_) => {}
                }
            }
        }
    }
}

impl ComponentVisitor for Findings {
    fn visit<E: FrameworkEval>(&mut self, component: &FrameworkComponent<E>, _: SecureField) {
        self.inspect(COMPONENT_NAMES[self.visited.len()], &**component);
    }
}

impl RosterVisitor<()> for Findings {
    fn component<E: FrameworkEval + Clone + Sync + 'static>(
        &mut self,
        name: &'static str,
        (): (),
        eval: E,
    ) {
        self.inspect(name, &eval);
    }

    fn dynamic_component(
        &mut self,
        name: &'static str,
        (): (),
        eval: air::poseidon2::component::air::Eval,
    ) {
        self.inspect(name, &eval);
    }
}

fn inspect_vm() -> Findings {
    let claim = Claim::from_component_log_sizes([LOG_SIZE; COMPONENT_COUNT]);
    let sums = ClaimedSum::from_component_values([SecureField::zero(); COMPONENT_COUNT]);
    let mut findings = Findings::default();
    crate::vm_air_program::build_components(&claim, prover::relations::Relations::dummy(), &sums)
        .visit_components(&sums, &mut findings);
    findings
}

#[test]
fn vm_padding_rows_have_no_free_multiplicity() {
    let free = inspect_vm().free;
    assert!(free.is_empty(), "{free:#?}");
}

#[test]
fn vm_multiplicities_do_not_rely_on_a_schedule() {
    assert_eq!(inspect_vm().scheduled, BTreeSet::new());
}

#[test]
fn only_the_pinned_schema_tables_write_memory_accesses() {
    assert_eq!(
        inspect_vm().memory_writers,
        BTreeSet::from(HANDWRITTEN_MEMORY_TABLES)
    );
}

fn inspect_universal(kind: ProofKind) -> Findings {
    let mut findings = Findings {
        kind: Some(kind),
        ..Findings::default()
    };
    visit_universal_components(
        &mut findings,
        &PerComponent::from_fn(|_| LOG_SIZE),
        kind,
        &UniversalRelations::dummy(),
        PerComponent::from_fn(|_| ()),
    );
    findings
}

#[rstest]
#[case::segment(ProofKind::SegmentLeaf)]
#[case::binary(ProofKind::BinaryNode)]
#[case::empty(ProofKind::EmptyLeaf)]
fn universal_padding_rows_have_no_free_multiplicity(#[case] kind: ProofKind) {
    let free = inspect_universal(kind).free;
    assert!(free.is_empty(), "{free:#?}");
}

#[test]
fn scheduled_multiplicities_are_the_pinned_ones() {
    let scheduled = [
        ProofKind::SegmentLeaf,
        ProofKind::BinaryNode,
        ProofKind::EmptyLeaf,
    ]
    .into_iter()
    .flat_map(|kind| inspect_universal(kind).scheduled)
    .collect::<BTreeSet<_>>();
    assert_eq!(scheduled, BTreeSet::from(SCHEDULED_COMPONENTS));
}

#[test]
fn every_vm_table_but_the_lookup_tables_has_an_enabler() {
    assert_eq!(inspect_vm().without_enabler, BTreeSet::from(LOOKUP_TABLES));
}

#[rstest]
#[case::segment(ProofKind::SegmentLeaf)]
#[case::binary(ProofKind::BinaryNode)]
#[case::empty(ProofKind::EmptyLeaf)]
fn every_universal_table_but_the_lookup_table_has_an_enabler(#[case] kind: ProofKind) {
    assert_eq!(
        inspect_universal(kind).without_enabler,
        BTreeSet::from(["range_check_8_8"])
    );
}

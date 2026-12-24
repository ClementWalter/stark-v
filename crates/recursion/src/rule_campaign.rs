//! One rule of the universal recursion components removed at a time.
//!
//! The witnesses are the leaf of a real VM segment proof and the empty leaf.
//! Their statement is kept as the terms the rows leave: the statement words
//! as the AIRs read them. A forgery may move the value of a word, which the
//! checks a verifier makes on a statement outside the AIRs do not see here.
//! `tools/mutate.py --machine recursion` runs `campaign`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use rule_probe::forge::{
    Key, Machine, Report, Rule, Session, Supply, Tables, key, list_difference, rule_list,
};
use rule_probe::{Columns, Component, Entry, RowOutcome};
use stwo::core::fields::m31::BaseField;
use stwo::core::fields::qm31::SecureField;
use stwo::prover::backend::Column;
use stwo_constraint_framework::{FrameworkEval, Relation};

use crate::profile::{frozen_protocol_profile, recursion_component_log_sizes};
use crate::roster::{
    PerComponent, RosterVisitor, UniversalComponentLogSizes, visit_universal_components,
};
use crate::segment_leaf::tests::{real_fixture, universal_assembly_guard};
use crate::statement::SpanStatement;
use crate::test_fixtures::job;
use crate::universal_relations::UniversalRelations;
use crate::universal_witness::{UniversalWitness, assemble_empty_leaf, assemble_segment_leaf};
use crate::wire::ProofKind;

const KINDS: [ProofKind; 3] = [
    ProofKind::SegmentLeaf,
    ProofKind::BinaryNode,
    ProofKind::EmptyLeaf,
];

/// Honest witnesses the campaign forges.
const UNITS: [&str; 2] = ["segment_leaf", "empty_leaf"];

/// The table whose counts the prover chooses.
const RANGE_CHECK: &str = "range_check_8_8";

/// Time for the search of a component that states nothing on a witness.
const IDLE_BUDGET: Duration = Duration::from_secs(20);

struct Collector(Vec<(&'static str, Box<dyn Component>)>);

impl RosterVisitor<()> for Collector {
    fn component<E: FrameworkEval + Clone + Sync + 'static>(
        &mut self,
        name: &'static str,
        (): (),
        eval: E,
    ) {
        self.0.push((name, Box::new(eval)));
    }

    fn dynamic_component(
        &mut self,
        name: &'static str,
        (): (),
        eval: air::poseidon2::component::air::Eval,
    ) {
        self.0.push((name, Box::new(eval)));
    }
}

/// The universal components of one proof kind.
struct Universal {
    components: Vec<(&'static str, Box<dyn Component>)>,
    range_check: String,
}

impl Universal {
    fn new(kind: ProofKind, log_sizes: &UniversalComponentLogSizes) -> Self {
        let relations = UniversalRelations::dummy();
        let mut collector = Collector(Vec::new());
        visit_universal_components(
            &mut collector,
            log_sizes,
            kind,
            &relations,
            PerComponent::from_fn(|_| ()),
        );
        let range_check =
            Relation::<BaseField, SecureField>::get_name(&relations.vm.range_check_8_8).to_owned();
        Self {
            components: collector.0,
            range_check,
        }
    }

    fn shapes(&self) -> Vec<Columns> {
        self.components
            .iter()
            .map(|(_, component)| component.shape())
            .collect()
    }
}

impl Machine for Universal {
    /// The statement's own terms.
    type Statement = Vec<Entry>;

    fn names(&self) -> Vec<String> {
        self.components
            .iter()
            .map(|(name, _)| (*name).to_owned())
            .collect()
    }

    fn evaluate(&self, component: usize, columns: &Columns, row: usize) -> RowOutcome {
        self.components[component].1.outcome(columns, row)
    }

    fn terms(&self, statement: &Vec<Entry>) -> Vec<Entry> {
        statement.clone()
    }

    /// Moves the statement word that a leftover tuple names by its scope and
    /// index: the verifier can be asked to check any word.
    fn restate(&self, statement: &Vec<Entry>, surplus: &[(Key, BaseField)]) -> Option<Vec<Entry>> {
        let at = |values: &[u32], index: usize| values.get(index).copied().unwrap_or(0);
        let mut next = statement.clone();
        for (tuple, net) in surplus {
            for term in &mut next {
                let stated = key(term);
                let slot = (0..2).all(|index| at(&stated.1, index) == at(&tuple.1, index));
                // A row takes the word of this slot and the statement gives another.
                if stated.0 == tuple.0 && slot && stated.1 != tuple.1 && term.multiplicity == -*net
                {
                    term.values = tuple
                        .1
                        .iter()
                        .map(|value| BaseField::from(*value))
                        .collect();
                }
            }
        }
        (next != *statement).then_some(next)
    }

    fn supplies(&self) -> Vec<Supply> {
        let component = self
            .components
            .iter()
            .position(|(name, _)| *name == RANGE_CHECK)
            .expect("the roster has the range table");
        vec![Supply {
            relation: self.range_check.clone(),
            component,
            fixed: true,
        }]
    }
}

/// The columns of each component, from the flat trees of an assembled proof.
fn columns(machine: &Universal, assembled: &UniversalWitness) -> Vec<Columns> {
    let positions: HashMap<String, usize> = assembled
        .preprocessing_ids()
        .iter()
        .enumerate()
        .map(|(position, id)| (id.id.clone(), position))
        .collect();
    // The columns of the lookup argument, the third tree, are not read.
    let trees = assembled.traces();
    let (fixed_tree, main_tree) = (&trees[0], &trees[1]);
    let wanted: Vec<Vec<usize>> = machine
        .components
        .iter()
        .map(|(_, component)| {
            let ids = component.fixed_ids();
            ids.iter().map(|id| positions[id]).collect()
        })
        .collect();
    let mut readers = vec![0usize; positions.len()];
    for &position in wanted.iter().flatten() {
        readers[position] += 1;
    }
    let mut fixed: Vec<Vec<BaseField>> = fixed_tree
        .iter()
        .map(|column| column.values.to_cpu())
        .collect();
    let mut main = main_tree.iter();
    machine
        .components
        .iter()
        .zip(wanted)
        .map(|((_, component), wanted)| {
            let shape = component.shape();
            let preprocessed = wanted
                .into_iter()
                .map(|position| {
                    readers[position] -= 1;
                    // The last reader takes the column instead of a copy.
                    if readers[position] == 0 {
                        std::mem::take(&mut fixed[position])
                    } else {
                        fixed[position].clone()
                    }
                })
                .collect();
            Columns {
                log_size: shape.log_size,
                preprocessed,
                main: main
                    .by_ref()
                    .take(shape.main.len())
                    .map(|column| column.values.to_cpu())
                    .collect(),
            }
        })
        .collect()
}

fn assemble(unit: &str) -> UniversalWitness {
    let relations = UniversalRelations::dummy();
    if unit == "segment_leaf" {
        let fixture = real_fixture();
        return assemble_segment_leaf(&fixture.profile, &fixture.wire, &relations)
            .expect("the real leaf assembles");
    }
    let profile = frozen_protocol_profile().expect("frozen profile is valid");
    let statement = SpanStatement::empty_leaf(job(3, 12), 3).expect("slot three is padding");
    assemble_empty_leaf(&profile, &statement, &relations).expect("the empty leaf assembles")
}

fn rules_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/mutation/recursion_rules.json")
}

/// The rules of one proof kind at the frozen table sizes.
fn rules_of(kind: ProofKind) -> Vec<Rule> {
    let machine = Universal::new(kind, &recursion_component_log_sizes());
    rule_list(&machine, &machine.shapes())
}

/// The rules of the segment leaf, with the fingerprints of the three kinds.
fn listed_rules() -> Vec<Rule> {
    let [leaf, node, empty] = KINDS.map(rules_of);
    leaf.into_iter()
        .zip(node)
        .zip(empty)
        .map(|((leaf, node), empty)| Rule {
            id: leaf.id,
            fingerprint: [leaf.fingerprint, node.fingerprint, empty.fingerprint].join("/"),
        })
        .collect()
}

fn ids(kind: ProofKind) -> Vec<String> {
    rules_of(kind).into_iter().map(|rule| rule.id).collect()
}

#[test]
fn a_binary_node_has_the_rules_of_a_segment_leaf() {
    assert_eq!(ids(ProofKind::BinaryNode), ids(ProofKind::SegmentLeaf));
}

#[test]
fn an_empty_leaf_has_the_rules_of_a_segment_leaf() {
    assert_eq!(ids(ProofKind::EmptyLeaf), ids(ProofKind::SegmentLeaf));
}

/// Fails when a rule appears, disappears or changes without the list.
/// `RULE_LIST_WRITE=1` rewrites the list from the AIRs.
#[test]
fn the_committed_list_holds_every_rule_of_the_airs() {
    assert_eq!(list_difference(&listed_rules(), &rules_path()), None);
}

/// A leaf assembles only when the tuples of all its rows and of its
/// statement cancel: an entry taken out of an AIR whose rows state it leaves
/// a sum that is not zero.
#[test]
fn the_tuples_of_a_real_leaf_cancel() {
    let _assembly_guard = universal_assembly_guard();
    let fixture = real_fixture();
    let relations = UniversalRelations::dummy();

    let assembled = assemble_segment_leaf(&fixture.profile, &fixture.wire, &relations);

    assert!(assembled.is_ok());
}

fn environment(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Forges this shard's components on each witness and writes what each rule's
/// removal lets in. `RULE_REPORT` names the report, which a second run resumes;
/// `RULE_SHARD=i/n` keeps the components of index `i` modulo `n`; `RULE_GUESTS`
/// replaces the witness list; `RULE_ONLY` keeps the components it names;
/// `RULE_BUDGET` is the number of seconds one component's search may take.
#[test]
#[ignore = "run by tools/mutate.py"]
fn campaign() {
    let path = PathBuf::from(environment("RULE_REPORT").expect("RULE_REPORT names the report"));
    let shard = environment("RULE_SHARD").unwrap_or_else(|| "0/1".to_owned());
    let (index, count) = shard.split_once('/').expect("RULE_SHARD is i/n");
    let (index, count): (usize, usize) = (
        index.parse().expect("shard index"),
        count.parse().expect("shard count"),
    );
    let units: Vec<String> = match environment("RULE_GUESTS") {
        Some(names) => names.split(',').map(str::to_owned).collect(),
        None => UNITS.map(str::to_owned).to_vec(),
    };
    let only: Vec<String> = environment("RULE_ONLY")
        .map(|names| names.split(',').map(str::to_owned).collect())
        .unwrap_or_default();
    let budget = environment("RULE_BUDGET")
        .map(|seconds| Duration::from_secs(seconds.parse().expect("budget")));

    let mut report = Report::load(&path);
    for unit in &units {
        let _assembly_guard = universal_assembly_guard();
        let assembled = assemble(unit);
        let machine = Universal::new(assembled.proof_kind(), assembled.component_log_sizes());
        let names = machine.names();
        let columns = columns(&machine, &assembled);
        // The search holds its own copy of the columns.
        drop(assembled);
        let tables = Tables::default();
        let mut session = Session::open(&machine, unit, columns, &tables, |owed| owed)
            .unwrap_or_else(|error| panic!("{unit}: {error}"));
        for (component, name) in names.iter().enumerate() {
            let piece = format!("{unit}/{name}");
            let wanted = component % count == index && (only.is_empty() || only.contains(name));
            if !wanted || report.done.contains(&piece) {
                continue;
            }
            // A component that states nothing on this witness still has
            // cells that a constraint keeps at zero: a short search forges
            // those, and says nothing of the other rules.
            if !session.exercises(component) {
                session.attack(component, &mut report.ledger, Some(IDLE_BUDGET));
                report.done.push(piece);
                report.save(&path);
                continue;
            }
            if !session.attack(component, &mut report.ledger, budget) {
                report.cut.insert(name.clone());
            }
            report.attacked.insert(name.clone());
            report.done.push(piece);
            report.save(&path);
        }
    }
    report.save(&path);
    assert!(path.exists());
}

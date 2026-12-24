//! Forged witnesses of one machine and the verdict with rules removed.
//!
//! A [`Session`] holds an honest witness and a copy it forges in place. The
//! verdict of the copy is exact: the honest witness balances, so only the rows
//! that read a changed cell, the statement and the removed entries can move
//! it. A rule is caught by a witness that is rejected with every rule and
//! accepted once that rule alone is removed. It is caught locally by one row
//! that, once the rule alone is removed, keeps its constraints, takes the
//! tuples the honest row takes and gives another one.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::hash_map::Entry as Slot;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use num_traits::Zero;
use serde::{Deserialize, Serialize};
use stwo::core::fields::FieldExpOps;
use stwo::core::fields::m31::{BaseField, P};
use stwo::core::fields::qm31::SecureField;

use crate::{Columns, Entry, RowOutcome, row_at};

/// Rows of a component a session attacks: enabled ones, then padding ones.
const ACTIVE_ROWS: usize = 2;
const PADDING_ROWS: usize = 1;
/// Rows scanned to find them.
const SCANNED_ROWS: usize = 1 << 12;
/// Most values of a fixed column that selects what a row does.
const SELECTOR_VALUES: usize = 4;
/// Most rows attacked for the settings of the selectors.
const SCHEDULED_ROWS: usize = 24;
/// Row evaluations spent to find the rows that exercise an idle constraint.
const EXERCISE_EVALUATIONS: usize = 1 << 16;
/// Constraints a forged cell breaks that the search tries to isolate.
const TARGETS: usize = 6;
/// The same when the search stops at the verdict of one row: the first ones
/// are those that define the cell.
const ROW_TARGETS: usize = 2;
/// Cells the search re-derives to isolate one constraint, in a component
/// with fewer constraints than that.
const REPAIRS: usize = 8;
/// Largest set of rules recorded as rejecting a forgery together.
const JOINT_RULES: usize = 3;
/// Tuples of one entry kept to cancel them when the entry is removed. An
/// entry with more of them cannot be cancelled by a forgery of a few cells.
const SUM_TUPLES: usize = 1 << 12;
/// Rows a forged tuple is followed through before the search gives up.
const CHAIN_STEPS: usize = 16;
/// Last rows of a component among which one that states nothing is looked
/// for: the order of the trace domain spreads the padding over them.
const IDLE_ROWS: usize = 64;
/// Tuples away from the statement at which a row is still attacked first.
const BOUNDARY_STEPS: usize = 3;
/// Rows visited to find the ones near the statement.
const BOUNDARY_ROWS: usize = 1 << 12;
/// Values freed in one part of an entry when each needs another row moved:
/// the value then matters to no public check.
const CHAINED_VALUES: usize = 3;

/// A relation and a tuple without its trailing zeros, which no relation sees.
pub type Key = (String, Vec<u32>);

/// Row of each tuple a component supplies.
pub type TupleRows = HashMap<Vec<u32>, u32>;

pub fn key(entry: &Entry) -> Key {
    let mut values: Vec<u32> = entry.values.iter().map(|value| value.0).collect();
    while values.last() == Some(&0) {
        values.pop();
    }
    (entry.relation.clone(), values)
}

/// A relation whose supplier counts each tuple as often as the prover says.
#[derive(Clone, Debug)]
pub struct Supply {
    pub relation: String,
    pub component: usize,
    /// The supplier's rows are the same in every witness.
    pub fixed: bool,
}

/// The AIRs of one proof and its statement.
pub trait Machine {
    /// The public values a proof is about.
    type Statement: Clone;

    /// Component names, in the order of a witness's columns.
    fn names(&self) -> Vec<String>;
    /// Name of a main column, for the evidence of a forgery.
    fn column(&self, component: usize, column: usize) -> String {
        let _ = component;
        format!("column {column}")
    }
    /// What `component` states at `row` of `columns`.
    fn evaluate(&self, component: usize, columns: &Columns, row: usize) -> RowOutcome;
    /// The statement's own relation terms.
    fn terms(&self, statement: &Self::Statement) -> Vec<Entry>;
    /// A statement the verifier accepts whose terms take up `surplus`, the
    /// tuples left over with their net multiplicity, when one exists.
    fn restate(
        &self,
        statement: &Self::Statement,
        surplus: &[(Key, BaseField)],
    ) -> Option<Self::Statement>;
    /// What `restated` is worth next to the honest statement, when the
    /// machine can tell.
    fn judge(&self, honest: &Self::Statement, restated: &Self::Statement) -> Restatement {
        let _ = (honest, restated);
        Restatement::Other
    }
    /// Relations with a prover-chosen count.
    fn supplies(&self) -> Vec<Supply>;
    /// Whether a forged tuple is followed to the row that states it too. The
    /// rows of every tuple are then kept, which a large witness cannot afford.
    fn follows_chains(&self) -> bool {
        false
    }
}

#[derive(Clone)]
pub struct Witness<S> {
    pub columns: Vec<Columns>,
    pub statement: S,
}

/// Rows of the supplied relations whose tables no witness changes.
#[derive(Clone, Default)]
pub struct Tables(pub BTreeMap<String, Arc<TupleRows>>);

impl Tables {
    pub fn build<M: Machine>(machine: &M, witness: &Witness<M::Statement>) -> Self {
        let tables = machine
            .supplies()
            .into_iter()
            .filter(|supply| supply.fixed)
            .map(|supply| {
                let rows = tuple_rows(machine, &witness.columns[supply.component], &supply);
                (supply.relation, Arc::new(rows))
            })
            .collect();
        Self(tables)
    }
}

fn tuple_rows<M: Machine>(machine: &M, columns: &Columns, supply: &Supply) -> TupleRows {
    let mut rows = TupleRows::new();
    for row in 0..1usize << columns.log_size {
        for entry in machine.evaluate(supply.component, columns, row).entries {
            if entry.relation == supply.relation {
                rows.entry(key(&entry).1).or_insert(row as u32);
            }
        }
    }
    rows
}

/// The part of a component a rule states.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Kind {
    /// The `add_constraint` call of this index.
    Constraint(usize),
    /// The `add_to_relation` call of this index, as a whole.
    Lookup(usize),
    /// The multiplicity of that call.
    Multiplicity(usize),
    /// One value of the tuple of that call.
    Field(usize, usize),
}

/// A rule and a hash of what it evaluates to on fixed pseudo-random columns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    pub fingerprint: String,
}

/// One rule taken out of the verdict.
#[derive(Clone, Debug)]
pub enum Removal {
    /// The constraint is not checked.
    Constraint { component: usize, index: usize },
    /// The entry is not counted.
    Lookup { component: usize, index: usize },
    /// The entry counts on `row` as often as the prover says.
    Multiplicity {
        component: usize,
        index: usize,
        row: usize,
        value: BaseField,
    },
    /// The entry carries on `row` the value the prover gives for `field`.
    Field {
        component: usize,
        index: usize,
        field: usize,
        row: usize,
        value: BaseField,
    },
}

/// Why a witness is rejected.
#[derive(Clone, Debug, Default)]
pub struct Finding {
    /// Component and index of each constraint that is not zero on some row.
    pub violated: BTreeSet<(usize, usize)>,
    /// Tuples that do not cancel, with their net multiplicity.
    pub surplus: Vec<(Key, BaseField)>,
    /// Relations of the removed entries whose tuples are too many to list.
    pub unmatched: Vec<String>,
}

impl Finding {
    pub fn accepted(&self) -> bool {
        self.violated.is_empty() && self.surplus.is_empty() && self.unmatched.is_empty()
    }
}

/// A changed cell of a forged witness.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Cell {
    pub component: String,
    pub column: String,
    pub row: usize,
    pub from: u32,
    pub to: u32,
}

/// The forged cell that shows the prover chooses a column.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    /// The honest witness the forgery starts from.
    pub unit: String,
    pub row: usize,
    pub from: u32,
    pub to: u32,
    /// The column forged first: the other cells of the row follow from it.
    pub driver: String,
}

/// What a statement other than the honest one says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Restatement {
    /// True of the same program and input: an honest proof of it exists.
    True,
    /// No honest run of the same program and input states it.
    False,
    /// Another program, initial state or input, or a run nobody compared.
    Other,
}

/// The forged witness that shows a rule is needed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Evidence {
    /// The honest witness the forgery starts from.
    pub unit: String,
    pub cells: Vec<Cell>,
    /// Value the prover chose for a freed multiplicity or tuple value.
    pub free: Option<u32>,
    /// Whether the forgery proves another statement than the honest one.
    pub restated: bool,
    /// What that other statement is worth.
    #[serde(default)]
    pub claim: Option<Restatement>,
}

pub const CAUGHT: &str = "caught";
pub const JOINT: &str = "joint";
pub const HONEST_ONLY: &str = "honest only";
pub const SURVIVED: &str = "survived";

fn rank(status: &str) -> usize {
    [SURVIVED, HONEST_ONLY, JOINT, CAUGHT]
        .iter()
        .position(|known| *known == status)
        .unwrap_or(0)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    /// `caught`: a forgery only this rule rejects. `joint`: a forgery this
    /// rule and those of `with` reject, and none of its own. `honest only`:
    /// without the rule the honest witness is rejected. `survived`: neither.
    pub status: String,
    pub evidence: Option<Evidence>,
    pub with: Vec<String>,
}

/// The best verdict found for each rule.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Ledger {
    pub rules: BTreeMap<String, Record>,
    /// Rules caught locally: a row only this rule keeps from giving another
    /// tuple for the tuples it takes.
    #[serde(default)]
    pub local: BTreeMap<String, Evidence>,
    /// Columns a row changes with every rule in place while it takes the same
    /// tuples and gives another: values the prover chooses, each with the
    /// first forged cell that shows it.
    #[serde(default)]
    pub chosen: BTreeMap<String, Choice>,
    /// Columns each constraint and each entry moves with on a forged row:
    /// what tells a rule apart in the source.
    #[serde(default)]
    pub reads: BTreeMap<String, BTreeSet<String>>,
}

impl Ledger {
    pub fn note(&mut self, rule: String, record: Record) {
        let better = match self.rules.get(&rule) {
            None => true,
            Some(known) if rank(&record.status) != rank(&known.status) => {
                rank(&record.status) > rank(&known.status)
            }
            Some(known) => record.status == JOINT && record.with.len() < known.with.len(),
        };
        if better {
            self.rules.insert(rule, record);
        }
    }

    /// Keeps the better verdict of the two ledgers for every rule.
    pub fn merge(&mut self, other: Ledger) {
        for (rule, record) in other.rules {
            self.note(rule, record);
        }
        for (rule, evidence) in other.local {
            self.local.entry(rule).or_insert(evidence);
        }
        for (column, choice) in other.chosen {
            self.chosen.entry(column).or_insert(choice);
        }
        for (rule, columns) in other.reads {
            self.reads.entry(rule).or_default().extend(columns);
        }
    }
}

/// What a campaign has done so far, as it is kept on disk.
#[derive(Default, Serialize, Deserialize)]
pub struct Report {
    /// Pieces of work that are finished and a second run skips.
    pub done: Vec<String>,
    /// Components forged on a witness that uses them.
    pub attacked: BTreeSet<String>,
    /// Components whose search stopped at its time budget.
    pub cut: BTreeSet<String>,
    pub ledger: Ledger,
}

impl Report {
    /// The report at `path`, or an empty one when there is none.
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .map(|text| serde_json::from_str(&text).expect("report parses"))
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        let text = serde_json::to_string_pretty(self).expect("report serializes");
        fs::write(path, text + "\n").expect("report is writable");
    }
}

/// The first rule the AIRs and their committed list do not share. With
/// `RULE_LIST_WRITE` set, the list is first rewritten from the AIRs.
pub fn list_difference(listed: &[Rule], path: &Path) -> Option<String> {
    if std::env::var_os("RULE_LIST_WRITE").is_some() {
        let text = serde_json::to_string_pretty(listed).expect("rules serialize");
        fs::write(path, text + "\n").expect("rule list is writable");
    }
    let committed: Vec<Rule> = serde_json::from_str(&fs::read_to_string(path).expect("rule list"))
        .expect("rule list parses");
    (0..listed.len().max(committed.len()))
        .find(|&index| listed.get(index) != committed.get(index))
        .map(|index| {
            format!(
                "rule {index}: the AIRs state {:?}, the list holds {:?}",
                listed.get(index),
                committed.get(index)
            )
        })
}

struct Supplier {
    component: usize,
    column: usize,
    /// Multiplicity the supplier's entry gains when its column gains one.
    unit: BaseField,
    fixed: bool,
    rows: Arc<TupleRows>,
}

/// Constraint count and the relation and arity of each entry of a component.
struct Shape {
    constraints: usize,
    entries: Vec<(String, usize)>,
}

/// Constraints and entries that move with one column.
struct Influence {
    constraints: BTreeSet<usize>,
    entries: BTreeSet<usize>,
}

type Snapshot<S> = (Vec<(usize, usize, usize, BaseField)>, S, bool);

/// Component, column, row and honest value of a forged cell.
type Change = (usize, usize, usize, BaseField);

/// Component, row and entry that state a tuple.
type Place = (usize, usize, usize);

/// Positions at which two tuples of one length differ.
fn distance_of(left: &[BaseField], right: &[BaseField]) -> usize {
    left.iter().zip(right).filter(|(a, b)| a != b).count()
}

/// Positions at which two tuples without their trailing zeros differ.
fn distance(left: &[u32], right: &[u32]) -> usize {
    (0..left.len().max(right.len()))
        .filter(|&at| left.get(at).unwrap_or(&0) != right.get(at).unwrap_or(&0))
        .count()
}

pub struct Session<'m, M: Machine> {
    machine: &'m M,
    /// Label of the honest witness in the evidence.
    unit: String,
    names: Vec<String>,
    /// The honest witness with the forged cells written over it.
    work: Witness<M::Statement>,
    honest_statement: M::Statement,
    restated: bool,
    suppliers: BTreeMap<String, Supplier>,
    offsets: Vec<Vec<isize>>,
    shapes: Vec<Shape>,
    /// Honest sum of each entry of each component over its rows.
    sums: Vec<Vec<Sum>>,
    /// Where the honest witness states each tuple that links two rows.
    partners: HashMap<Key, Vec<Place>>,
    changes: Vec<Change>,
    /// Honest outcome of rows, among them every row that reads a forged cell.
    honest_rows: RefCell<HashMap<(usize, usize), RowOutcome>>,
    /// When the running search stops trying new cells.
    deadline: Option<Instant>,
    /// Rows the search tried to move to a forged tuple.
    redirects: usize,
    /// Whether the search stops at the verdict of one row.
    rows_only: bool,
}

/// What one entry states over the honest rows of its component.
#[derive(Clone)]
enum Sum {
    /// Its tuples with their net multiplicity.
    Exact(HashMap<Key, BaseField>),
    /// More than `SUM_TUPLES` tuples.
    Large,
}

impl Sum {
    fn is_empty(&self) -> bool {
        matches!(self, Self::Exact(tuples) if tuples.is_empty())
    }

    fn add(&mut self, key: Key, amount: BaseField) {
        let Self::Exact(tuples) = self else {
            return;
        };
        add(tuples, key, amount);
        if tuples.len() > SUM_TUPLES {
            *self = Self::Large;
        }
    }
}

fn add(nets: &mut HashMap<Key, BaseField>, key: Key, amount: BaseField) {
    match nets.entry(key) {
        Slot::Occupied(mut slot) => {
            let net = *slot.get() + amount;
            if net.is_zero() {
                slot.remove();
            } else {
                slot.insert(net);
            }
        }
        Slot::Vacant(slot) => {
            if !amount.is_zero() {
                slot.insert(amount);
            }
        }
    }
}

/// Whether an entry gives its tuple to the rows that take it.
fn gives(entry: &Entry) -> bool {
    (1..P / 2).contains(&entry.multiplicity.0)
}

/// The entry as the removals leave it on this row, if it is still counted.
fn counted(
    removals: &[Removal],
    component: usize,
    row: usize,
    index: usize,
    entry: &Entry,
) -> Option<Entry> {
    let mut entry = entry.clone();
    for removal in removals {
        match removal {
            Removal::Lookup {
                component: owner,
                index: removed,
            } if (*owner, *removed) == (component, index) => return None,
            Removal::Multiplicity {
                component: owner,
                index: freed,
                row: at,
                value,
            } if (*owner, *freed, *at) == (component, index, row) => entry.multiplicity = *value,
            Removal::Field {
                component: owner,
                index: freed,
                field,
                row: at,
                value,
            } if (*owner, *freed, *at) == (component, index, row) => entry.values[*field] = *value,
            _ => {}
        }
    }
    Some(entry)
}

/// Values worth trying in place of `old`: the next ones, range ends and
/// extremes, or only the next one, the other bit and a value no table holds.
fn candidates(old: BaseField, wide: bool) -> Vec<BaseField> {
    let value = u64::from(old.0);
    let modulus = u64::from(P);
    let narrow = [value + 1, value ^ 1, modulus - 1];
    let tried = [
        value + 1,
        value + modulus - 1,
        0,
        1,
        2,
        value ^ 1,
        value + 256,
        value + modulus - 256,
        value + 65536,
        255,
        256,
        65535,
        65536,
        (1 << 20) - 1,
        1 << 20,
        modulus - 1,
        modulus - 2,
        2 * value,
        modulus.div_ceil(2),
    ];
    let tried = if wide { &tried[..] } else { &narrow[..] };
    let mut values = Vec::new();
    for &candidate in tried {
        let candidate = BaseField::from((candidate % modulus) as u32);
        if candidate != old && !values.contains(&candidate) {
            values.push(candidate);
        }
    }
    values
}

fn fingerprint(words: impl IntoIterator<Item = u32>) -> String {
    // FNV-1a over the little-endian bytes.
    let mut hash = 14_695_981_039_346_656_037_u64;
    for word in words {
        for byte in word.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(1_099_511_628_211);
        }
    }
    format!("{hash:016x}")
}

/// Columns of the widths of `shape` with fixed pseudo-random cells.
fn noise(shape: &Columns, seed: u64) -> Columns {
    const LOG_SIZE: u32 = 3;
    // SplitMix64.
    let mut state = seed;
    let mut next = move || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = state;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        BaseField::from(((mixed ^ (mixed >> 31)) % u64::from(P)) as u32)
    };
    let mut fill = |count: usize| -> Vec<Vec<BaseField>> {
        (0..count)
            .map(|_| (0..1 << LOG_SIZE).map(|_| next()).collect())
            .collect()
    };
    let preprocessed = fill(shape.preprocessed.len());
    let main = fill(shape.main.len());
    Columns {
        log_size: LOG_SIZE,
        preprocessed,
        main,
    }
}

fn rule_id(name: &str, relation: Option<&str>, kind: Kind) -> String {
    let relation = relation.unwrap_or_default();
    match kind {
        Kind::Constraint(index) => format!("{name}.c{index:03}"),
        Kind::Lookup(index) => format!("{name}.l{index:02}.{relation}"),
        Kind::Multiplicity(index) => format!("{name}.l{index:02}.{relation}.m"),
        Kind::Field(index, field) => format!("{name}.l{index:02}.{relation}.f{field:02}"),
    }
}

/// Every rule of the machine: each constraint, each relation entry, and the
/// multiplicity and each value of an entry no supplier counts.
pub fn rule_list<M: Machine>(machine: &M, shapes: &[Columns]) -> Vec<Rule> {
    let supplied: BTreeSet<String> = machine
        .supplies()
        .into_iter()
        .map(|supply| supply.relation)
        .collect();
    let mut rules = Vec::new();
    for (component, name) in machine.names().iter().enumerate() {
        let columns = noise(&shapes[component], component as u64 + 1);
        let outcome = machine.evaluate(component, &columns, 1);
        for (index, value) in outcome.constraints.iter().enumerate() {
            rules.push(Rule {
                id: rule_id(name, None, Kind::Constraint(index)),
                fingerprint: fingerprint(value.to_m31_array().map(|limb| limb.0)),
            });
        }
        for (index, entry) in outcome.entries.iter().enumerate() {
            let words = entry
                .relation
                .bytes()
                .map(u32::from)
                .chain([entry.multiplicity.0])
                .chain(entry.values.iter().map(|value| value.0));
            let hash = fingerprint(words);
            let mut kinds = vec![Kind::Lookup(index)];
            if !supplied.contains(&entry.relation) {
                kinds.push(Kind::Multiplicity(index));
                kinds.extend((0..entry.values.len()).map(|field| Kind::Field(index, field)));
            }
            for kind in kinds {
                rules.push(Rule {
                    id: rule_id(name, Some(&entry.relation), kind),
                    fingerprint: hash.clone(),
                });
            }
        }
    }
    rules
}

/// What the columns of an honest witness say before any statement.
struct Frame {
    suppliers: BTreeMap<String, Supplier>,
    offsets: Vec<Vec<isize>>,
    shapes: Vec<Shape>,
    sums: Vec<Vec<Sum>>,
    partners: HashMap<Key, Vec<Place>>,
    /// Tuples the rows leave, with their net multiplicity.
    left: HashMap<Key, BaseField>,
}

/// The main column that counts the tuples of a supplied relation.
fn count_column<M: Machine>(
    machine: &M,
    name: &str,
    columns: &mut Columns,
    supply: &Supply,
) -> Result<(usize, BaseField), String> {
    let before = machine.evaluate(supply.component, columns, 0);
    let entry = before
        .entries
        .iter()
        .position(|entry| entry.relation == supply.relation)
        .ok_or_else(|| format!("{name} has no {} entry", supply.relation))?;
    for column in 0..columns.main.len() {
        let old = columns.main[column][0];
        columns.main[column][0] = old + BaseField::from(1u32);
        let after = machine.evaluate(supply.component, columns, 0);
        columns.main[column][0] = old;
        let unit = after.entries[entry].multiplicity - before.entries[entry].multiplicity;
        if !unit.is_zero() && after.entries[entry].values == before.entries[entry].values {
            return Ok((column, unit));
        }
    }
    Err(format!(
        "{name} has no count column for {}",
        supply.relation
    ))
}

/// Checks every constraint on every row and sums each entry.
fn frame<M: Machine>(
    machine: &M,
    names: &[String],
    columns: &mut [Columns],
    tables: &Tables,
) -> Result<Frame, String> {
    let mut frame = Frame {
        suppliers: BTreeMap::new(),
        offsets: Vec::new(),
        shapes: Vec::new(),
        sums: Vec::new(),
        partners: HashMap::new(),
        left: HashMap::new(),
    };
    let follows = machine.follows_chains();
    for (component, columns) in columns.iter().enumerate() {
        let outcome = machine.evaluate(component, columns, 0);
        frame.shapes.push(Shape {
            constraints: outcome.constraints.len(),
            entries: outcome
                .entries
                .iter()
                .map(|entry| (entry.relation.clone(), entry.values.len()))
                .collect(),
        });
        frame.offsets.push(outcome.offsets);
    }
    for supply in machine.supplies() {
        let component = supply.component;
        let rows = match tables.0.get(&supply.relation) {
            Some(rows) if supply.fixed => rows.clone(),
            _ => Arc::new(tuple_rows(machine, &columns[component], &supply)),
        };
        let (column, unit) =
            count_column(machine, &names[component], &mut columns[component], &supply)?;
        frame.suppliers.insert(
            supply.relation.clone(),
            Supplier {
                component,
                column,
                unit,
                fixed: supply.fixed,
                rows,
            },
        );
    }
    for (component, columns) in columns.iter().enumerate() {
        let name = &names[component];
        let mut sums = vec![Sum::Exact(HashMap::new()); frame.shapes[component].entries.len()];
        // A fixed table's row with a zero count states nothing.
        let count = frame
            .suppliers
            .values()
            .find(|supplier| supplier.component == component && supplier.fixed)
            .map(|supplier| supplier.column);
        for row in 0..1usize << columns.log_size {
            if count.is_some_and(|column| columns.main[column][row].is_zero()) {
                continue;
            }
            let outcome = machine.evaluate(component, columns, row);
            if let Some(index) = outcome
                .constraints
                .iter()
                .position(|value| !value.is_zero())
            {
                return Err(format!(
                    "honest {name} breaks constraint {index} on row {row}"
                ));
            }
            for (index, entry) in outcome.entries.iter().enumerate() {
                sums[index].add(key(entry), entry.multiplicity);
                add(&mut frame.left, key(entry), entry.multiplicity);
                let links = !frame.suppliers.contains_key(&entry.relation);
                if follows && links && !entry.multiplicity.is_zero() {
                    let places = frame.partners.entry(key(entry)).or_default();
                    places.push((component, row, index));
                }
            }
        }
        frame.sums.push(sums);
    }
    Ok(frame)
}

impl<'m, M: Machine> Session<'m, M> {
    /// Starts from a witness that must be accepted with every rule.
    pub fn new(
        machine: &'m M,
        unit: &str,
        witness: Witness<M::Statement>,
        tables: &Tables,
    ) -> Result<Self, String> {
        let Witness { columns, statement } = witness;
        Self::open(machine, unit, columns, tables, |_| statement)
    }

    /// Starts from columns alone: `close` makes the statement from the terms
    /// that cancel what the rows leave.
    pub fn open(
        machine: &'m M,
        unit: &str,
        mut columns: Vec<Columns>,
        tables: &Tables,
        close: impl FnOnce(Vec<Entry>) -> M::Statement,
    ) -> Result<Self, String> {
        let names = machine.names();
        let mut frame = frame(machine, &names, &mut columns, tables)?;
        let owed = frame
            .left
            .iter()
            .map(|((relation, values), net)| Entry {
                relation: relation.clone(),
                multiplicity: -*net,
                values: values.iter().map(|value| BaseField::from(*value)).collect(),
            })
            .collect();
        let statement = close(owed);
        for entry in machine.terms(&statement) {
            add(&mut frame.left, key(&entry), entry.multiplicity);
        }
        if let Some((tuple, net)) = frame.left.iter().next() {
            return Err(format!(
                "the honest witness leaves {} tuples, among them {tuple:?} x {}",
                frame.left.len(),
                net.0
            ));
        }
        Ok(Self {
            machine,
            unit: unit.to_owned(),
            names,
            honest_statement: statement.clone(),
            work: Witness { columns, statement },
            restated: false,
            suppliers: frame.suppliers,
            offsets: frame.offsets,
            shapes: frame.shapes,
            sums: frame.sums,
            partners: frame.partners,
            changes: Vec::new(),
            honest_rows: RefCell::new(HashMap::new()),
            deadline: None,
            redirects: 0,
            rows_only: false,
        })
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn shapes(&self) -> &[Columns] {
        &self.work.columns
    }

    fn id(&self, component: usize, kind: Kind) -> String {
        let relation = match kind {
            Kind::Constraint(_) => None,
            Kind::Lookup(index) | Kind::Multiplicity(index) | Kind::Field(index, _) => {
                Some(self.shapes[component].entries[index].0.as_str())
            }
        };
        rule_id(&self.names[component], relation, kind)
    }

    /// The outcome of a row of the honest witness. A row that is not kept
    /// yet reads no forged cell, so the forged witness still holds it.
    /// Whether a supplier counts the tuples of an entry.
    fn is_supplied(&self, component: usize, index: usize) -> bool {
        self.suppliers
            .contains_key(&self.shapes[component].entries[index].0)
    }

    fn honest_row(&self, component: usize, row: usize) -> RowOutcome {
        self.honest_rows
            .borrow_mut()
            .entry((component, row))
            .or_insert_with(|| self.forged_row(component, row))
            .clone()
    }

    fn forged_row(&self, component: usize, row: usize) -> RowOutcome {
        self.machine
            .evaluate(component, &self.work.columns[component], row)
    }

    fn cell(&self, component: usize, column: usize, row: usize) -> BaseField {
        self.work.columns[component].main[column][row]
    }

    /// Rows of the component that read a cell of `row`.
    fn readers(&self, component: usize, row: usize) -> BTreeSet<usize> {
        let log_size = self.work.columns[component].log_size;
        let mut rows = BTreeSet::from([row]);
        for &offset in &self.offsets[component] {
            rows.insert(row_at(row, -offset, log_size));
        }
        rows
    }

    fn set(&mut self, component: usize, column: usize, row: usize, value: BaseField) {
        let known = self
            .changes
            .iter()
            .any(|&(owner, at, on, _)| (owner, at, on) == (component, column, row));
        if !known {
            // Their honest outcome is read before the cell leaves it.
            for reader in self.readers(component, row) {
                self.honest_row(component, reader);
            }
            let honest = self.cell(component, column, row);
            self.changes.push((component, column, row, honest));
        }
        self.work.columns[component].main[column][row] = value;
    }

    /// Writes a forged value into a main cell.
    pub fn forge(&mut self, component: usize, column: usize, row: usize, value: BaseField) {
        self.set(component, column, row, value);
    }

    /// Back to the honest witness.
    pub fn reset(&mut self) {
        for (component, column, row, honest) in std::mem::take(&mut self.changes) {
            self.work.columns[component].main[column][row] = honest;
        }
        self.work.statement = self.honest_statement.clone();
        self.restated = false;
    }

    fn mark(&self) -> Snapshot<M::Statement> {
        let cells = self
            .changes
            .iter()
            .map(|&(component, column, row, _)| {
                (component, column, row, self.cell(component, column, row))
            })
            .collect();
        (cells, self.work.statement.clone(), self.restated)
    }

    fn rollback(&mut self, snapshot: &Snapshot<M::Statement>) {
        self.reset();
        for &(component, column, row, value) in &snapshot.0 {
            self.set(component, column, row, value);
        }
        self.work.statement = snapshot.1.clone();
        self.restated = snapshot.2;
    }

    /// Rows that read a forged cell or hold a freed entry.
    fn changed_rows(&self, removals: &[Removal]) -> BTreeSet<(usize, usize)> {
        let mut rows = BTreeSet::new();
        for &(component, _, row, _) in &self.changes {
            rows.extend(
                self.readers(component, row)
                    .into_iter()
                    .map(|reader| (component, reader)),
            );
        }
        for removal in removals {
            if let Removal::Multiplicity { component, row, .. }
            | Removal::Field { component, row, .. } = removal
            {
                rows.insert((*component, *row));
            }
        }
        rows
    }

    /// The verdict of the forged witness as it stands, without `removals`.
    pub fn verdict(&self, removals: &[Removal]) -> Finding {
        let mut violated = BTreeSet::new();
        let mut nets = HashMap::new();
        let mut unmatched = Vec::new();
        let rows = self.changed_rows(removals);
        for &(component, row) in &rows {
            let honest = self.honest_row(component, row);
            let forged = self.forged_row(component, row);
            for (index, value) in forged.constraints.iter().enumerate() {
                let removed = removals.iter().any(|removal| {
                    matches!(removal, Removal::Constraint { component: owner, index: gone }
                        if (*owner, *gone) == (component, index))
                });
                if !value.is_zero() && !removed {
                    violated.insert((component, index));
                }
            }
            for entry in &honest.entries {
                add(&mut nets, key(entry), -entry.multiplicity);
            }
            for (index, entry) in forged.entries.iter().enumerate() {
                if let Some(entry) = counted(removals, component, row, index, entry) {
                    add(&mut nets, key(&entry), entry.multiplicity);
                }
            }
        }
        for removal in removals {
            let Removal::Lookup { component, index } = removal else {
                continue;
            };
            // The entry leaves every row. A supplier counts its honest tuples
            // that much less, which leaves nothing of them.
            if !self.is_supplied(*component, *index) {
                match &self.sums[*component][*index] {
                    Sum::Exact(tuples) => {
                        for (tuple, amount) in tuples {
                            add(&mut nets, tuple.clone(), -*amount);
                        }
                    }
                    Sum::Large => {
                        unmatched.push(self.shapes[*component].entries[*index].0.clone());
                    }
                }
            }
            // Its part on the changed rows left above.
            for &(owner, row) in &rows {
                if owner == *component {
                    let honest = self.honest_row(owner, row);
                    let entry = &honest.entries[*index];
                    add(&mut nets, key(entry), entry.multiplicity);
                }
            }
        }
        if self.restated {
            for entry in self.machine.terms(&self.honest_statement) {
                add(&mut nets, key(&entry), -entry.multiplicity);
            }
            for entry in self.machine.terms(&self.work.statement) {
                add(&mut nets, key(&entry), entry.multiplicity);
            }
        }
        let mut surplus: Vec<_> = nets.into_iter().collect();
        surplus.sort_by(|left, right| left.0.cmp(&right.0));
        Finding {
            violated,
            surplus,
            unmatched,
        }
    }

    /// Moves the count of each supplied tuple by what the rows leave of it.
    fn recount(&mut self, removals: &[Removal]) {
        for (tuple, net) in self.verdict(removals).surplus {
            let Some(supplier) = self.suppliers.get(&tuple.0) else {
                continue;
            };
            let Some(&row) = supplier.rows.get(&tuple.1) else {
                continue;
            };
            let (component, column, unit) = (supplier.component, supplier.column, supplier.unit);
            let count = self.cell(component, column, row as usize);
            self.set(
                component,
                column,
                row as usize,
                count - net * unit.inverse(),
            );
        }
    }

    /// Completes the forged cells with what the prover is free to choose: the
    /// counts of the supplied relations, the statement, and the rows that
    /// state the other side of a forged tuple. Returns whether the result is
    /// accepted without `removals`.
    pub fn settle(&mut self, removals: &[Removal]) -> bool {
        for _ in 0..=CHAIN_STEPS {
            if self.expired() {
                return false;
            }
            self.recount(removals);
            let finding = self.verdict(removals);
            if finding.accepted() || !finding.violated.is_empty() {
                return finding.accepted();
            }
            // A statement that is still true has an honest proof: taking it
            // up shows no forgery.
            let restated = self
                .machine
                .restate(&self.work.statement, &finding.surplus)
                .filter(|statement| {
                    self.machine.judge(&self.honest_statement, statement) != Restatement::True
                });
            if let Some(statement) = restated {
                let before = (self.work.statement.clone(), self.restated);
                self.work.statement = statement;
                self.restated = true;
                if self.verdict(removals).accepted() {
                    return true;
                }
                (self.work.statement, self.restated) = before;
            }
            if !self.follow(removals, &finding.surplus) {
                return false;
            }
        }
        false
    }

    fn is_changed(&self, component: usize, row: usize) -> bool {
        self.changes
            .iter()
            .any(|&(owner, _, on, _)| (owner, on) == (component, row))
    }

    /// Rows that hold a forged cell, the first forged one first.
    fn forged_rows(&self) -> Vec<(usize, usize)> {
        let mut rows = Vec::new();
        for &(component, _, row, _) in &self.changes {
            if !rows.contains(&(component, row)) {
                rows.push((component, row));
            }
        }
        rows
    }

    /// Entries that state `tuple` with the multiplicity it keeps: the one of
    /// an honest row no forgery reached, or else those of the forged rows.
    fn places(
        &self,
        tuple: &Key,
        net: BaseField,
        removals: &[Removal],
        honest: bool,
    ) -> Vec<Place> {
        if honest {
            let known = self.partners.get(tuple).into_iter().flatten().copied();
            return known
                .filter(|&(component, row, index)| {
                    !self.is_changed(component, row)
                        && self.honest_row(component, row).entries[index].multiplicity == net
                })
                .take(1)
                .collect();
        }
        let mut rows = self.forged_rows();
        for removal in removals {
            if let Removal::Multiplicity { component, row, .. }
            | Removal::Field { component, row, .. } = removal
                && !rows.contains(&(*component, *row))
            {
                rows.push((*component, *row));
            }
        }
        let mut places = Vec::new();
        for (component, row) in rows {
            let entries = self.forged_row(component, row).entries;
            for (index, entry) in entries.iter().enumerate() {
                let stated = counted(removals, component, row, index, entry);
                if stated.is_some_and(|entry| entry.multiplicity == net && key(&entry) == *tuple) {
                    places.push((component, row, index));
                }
            }
        }
        places
    }

    /// Takes a tuple that lost its other side and makes a row that still
    /// states it state the forged tuple instead: an honest row first, then a
    /// row the forgery already reached, which keeps its forged cells.
    fn follow(&mut self, removals: &[Removal], surplus: &[(Key, BaseField)]) -> bool {
        let one = BaseField::from(1u32);
        for honest in [true, false] {
            for (lost, net) in surplus {
                if *net != one && *net != -one {
                    continue;
                }
                let forged = surplus
                    .iter()
                    .filter(|(tuple, other)| tuple.0 == lost.0 && *other == -*net)
                    .min_by_key(|(tuple, _)| distance(&tuple.1, &lost.1));
                let Some((forged, _)) = forged else {
                    continue;
                };
                for (component, row, index) in self.places(lost, *net, removals, honest) {
                    if self.redirect(component, row, index, &forged.1, removals) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Changes cells of a row so that one of its entries states `values`,
    /// then re-derives the cells that depend on them. The cells of the row
    /// that are already forged stay as they are.
    fn redirect(
        &mut self,
        component: usize,
        row: usize,
        index: usize,
        values: &[u32],
        removals: &[Removal],
    ) -> bool {
        self.redirects += 1;
        let start = self.mark();
        let influence = self.influence(component, row);
        let width = self.honest_row(component, row).entries[index].values.len();
        let mut pinned: Vec<usize> = self
            .changes
            .iter()
            .filter(|&&(owner, _, on, _)| (owner, on) == (component, row))
            .map(|&(_, column, _, _)| column)
            .collect();
        for field in 0..width {
            let target = BaseField::from(values.get(field).copied().unwrap_or(0));
            // A value that a removal frees is stated whatever the cells hold.
            let entries = self.forged_row(component, row).entries;
            let stated = counted(removals, component, row, index, &entries[index]);
            if stated.is_some_and(|entry| entry.values[field] == target) {
                continue;
            }
            let cells = (0..influence.len())
                .filter(|column| influence[*column].entries.contains(&index))
                .filter(|column| !pinned.contains(column))
                .collect::<Vec<_>>();
            let Some(column) = self.steer(component, row, index, field, target, &cells) else {
                self.rollback(&start);
                return false;
            };
            pinned.extend(column);
        }
        let derived = self.isolate(component, row, None, pinned, &influence, removals);
        if !derived {
            self.rollback(&start);
        }
        derived
    }

    /// Sets the cell among `cells` that gives one value of an entry `target`
    /// and moves the fewest other entries. Returns the cell, none when the
    /// value is already `target`, or nothing when no cell does it.
    fn steer(
        &mut self,
        component: usize,
        row: usize,
        index: usize,
        field: usize,
        target: BaseField,
        cells: &[usize],
    ) -> Option<Option<usize>> {
        let base = self.forged_row(component, row);
        let current = base.entries[index].values[field];
        if current == target {
            return Some(None);
        }
        let mut best: Option<(usize, usize, BaseField)> = None;
        for &column in cells {
            let old = self.cell(component, column, row);
            let mut moved = [base.clone(), base.clone()];
            for (step, outcome) in moved.iter_mut().enumerate() {
                self.work.columns[component].main[column][row] =
                    old + BaseField::from(step as u32 + 1);
                *outcome = self.forged_row(component, row);
            }
            self.work.columns[component].main[column][row] = old;
            let [once, twice] = moved.map(|outcome| outcome.entries);
            let slope = once[index].values[field] - current;
            let affine = twice[index].values[field] - once[index].values[field] == slope;
            let counted = once[index].multiplicity == base.entries[index].multiplicity;
            if slope.is_zero() || !affine || !counted {
                continue;
            }
            // Other entries the cell moves, and other values of this one.
            let others = (0..once.len())
                .filter(|&entry| entry != index && once[entry] != base.entries[entry])
                .count()
                + distance_of(&once[index].values, &base.entries[index].values)
                - 1;
            if best.is_none_or(|(known, _, _)| others < known) {
                best = Some((others, column, old + (target - current) * slope.inverse()));
            }
        }
        let (_, column, value) = best?;
        self.set(component, column, row, value);
        Some(Some(column))
    }

    fn evidence(&self, free: Option<BaseField>) -> Evidence {
        let cells = self
            .changes
            .iter()
            .map(|&(component, column, row, honest)| Cell {
                component: self.names[component].clone(),
                column: self.machine.column(component, column),
                row,
                from: honest.0,
                to: self.cell(component, column, row).0,
            })
            .collect();
        let claim = self.restated.then(|| {
            self.machine
                .judge(&self.honest_statement, &self.work.statement)
        });
        Evidence {
            unit: self.unit.clone(),
            cells,
            free: free.map(|value| value.0),
            restated: self.restated,
            claim,
        }
    }

    /// Whether a forgery already shows the rule is needed.
    fn is_caught(&self, ledger: &Ledger, component: usize, kind: Kind) -> bool {
        ledger
            .rules
            .get(&self.id(component, kind))
            .is_some_and(|record| record.status == CAUGHT)
    }

    /// Whether a forgery already shows the rule is needed, at least on a row.
    fn is_settled(&self, ledger: &Ledger, component: usize, kind: Kind) -> bool {
        ledger.local.contains_key(&self.id(component, kind))
            || self.is_caught(ledger, component, kind)
    }

    /// Whether the forged row stands by itself once `removals` are gone: it
    /// keeps its constraints, takes what the honest row takes and gives
    /// another tuple as often. No other row has to change, as long as the
    /// rows that take the tuple accept any value.
    fn stands_alone(&mut self, component: usize, row: usize, removals: &[Removal]) -> bool {
        let elsewhere = self
            .changes
            .iter()
            .any(|&(owner, _, on, _)| (owner, on) != (component, row));
        if elsewhere || !self.verdict(removals).violated.is_empty() {
            return false;
        }
        // A row that reads these cells states what it stated.
        for reader in self.readers(component, row) {
            let moved = self.forged_row(component, reader).entries
                != self.honest_row(component, reader).entries;
            if reader != row && moved {
                return false;
            }
        }
        let honest = self.honest_row(component, row);
        let forged = self.forged_row(component, row);
        let mut gives_another = false;
        for (index, (was, now)) in honest.entries.iter().zip(&forged.entries).enumerate() {
            // A removed entry states nothing on any row.
            let Some(now) = counted(removals, component, row, index, now) else {
                continue;
            };
            let silent = was.multiplicity.is_zero() && now.multiplicity.is_zero();
            if silent || now == *was {
                continue;
            }
            if let Some(supplier) = self.suppliers.get(&now.relation) {
                // Its table counts any tuple it holds.
                let held = supplier.rows.contains_key(&key(&now).1);
                if !now.multiplicity.is_zero() && !held {
                    return false;
                }
                continue;
            }
            if !gives(was) || now.multiplicity != was.multiplicity {
                return false;
            }
            gives_another = true;
        }
        gives_another
    }

    /// Records each rule whose removal alone lets the forged row stand by
    /// itself: the constraint it breaks, a value it takes, or the entry that
    /// takes it.
    fn conclude_locally(&mut self, component: usize, row: usize, ledger: &mut Ledger) {
        if self.stands_alone(component, row, &[]) {
            // The row gives another tuple with every rule in place.
            let named = |owner: usize, column: usize| {
                let name = self.machine.column(owner, column);
                format!("{}.{name}", self.names[owner])
            };
            let driver = self
                .changes
                .first()
                .map_or_else(String::new, |&(owner, column, _, _)| named(owner, column));
            for &(owner, column, on, honest) in &self.changes {
                let choice = Choice {
                    unit: self.unit.clone(),
                    row: on,
                    from: honest.0,
                    to: self.cell(owner, column, on).0,
                    driver: driver.clone(),
                };
                ledger.chosen.entry(named(owner, column)).or_insert(choice);
            }
            return;
        }
        let violated = self.verdict(&[]).violated;
        let honest = self.honest_row(component, row);
        let mut rules: Vec<(Kind, Removal)> = Vec::new();
        if violated.is_empty() {
            let parts = self.moved_parts(component, row);
            let mut entries = BTreeSet::new();
            for (_, kind, removal) in parts {
                // Only an entry that takes its tuple is tried as a whole.
                if let Kind::Multiplicity(index) | Kind::Field(index, _) = kind
                    && !gives(&honest.entries[index])
                {
                    entries.insert(index);
                }
                rules.push((kind, removal));
            }
            // So is a lookup into a table that the forged cells left.
            let forged = self.forged_row(component, row);
            for (index, (was, now)) in honest.entries.iter().zip(&forged.entries).enumerate() {
                if was != now && self.is_supplied(component, index) {
                    entries.insert(index);
                }
            }
            for index in entries {
                let removal = Removal::Lookup { component, index };
                rules.push((Kind::Lookup(index), removal));
            }
        } else if violated.len() == 1 {
            for &(owner, index) in &violated {
                if owner == component {
                    let removal = Removal::Constraint { component, index };
                    rules.push((Kind::Constraint(index), removal));
                }
            }
        }
        for (kind, removal) in rules {
            let open = !self.is_settled(ledger, component, kind);
            if open && self.stands_alone(component, row, std::slice::from_ref(&removal)) {
                self.caught_locally(ledger, component, kind, None);
            }
        }
    }

    fn caught_locally(
        &self,
        ledger: &mut Ledger,
        component: usize,
        kind: Kind,
        free: Option<BaseField>,
    ) {
        ledger
            .local
            .entry(self.id(component, kind))
            .or_insert_with(|| self.evidence(free));
    }

    fn caught(&self, ledger: &mut Ledger, component: usize, kind: Kind, free: Option<BaseField>) {
        ledger.note(
            self.id(component, kind),
            Record {
                status: CAUGHT.to_owned(),
                evidence: Some(self.evidence(free)),
                with: Vec::new(),
            },
        );
    }

    /// One row for each setting of the fixed columns that hold few values:
    /// such columns select what a row of a scheduled table does.
    fn scheduled_rows(&self, component: usize) -> Vec<usize> {
        let columns = &self.work.columns[component];
        let selectors: Vec<&Vec<BaseField>> = columns
            .preprocessed
            .iter()
            .filter(|column| {
                let mut values = HashSet::new();
                column.iter().all(|value| {
                    values.insert(value.0);
                    values.len() <= SELECTOR_VALUES
                })
            })
            .collect();
        let mut rows = Vec::new();
        if selectors.is_empty() {
            return rows;
        }
        let mut settings = HashSet::new();
        for row in 0..1usize << columns.log_size {
            let setting: Vec<u32> = selectors.iter().map(|column| column[row].0).collect();
            if settings.insert(setting) {
                rows.push(row);
            }
            if rows.len() == SCHEDULED_ROWS {
                break;
            }
        }
        rows
    }

    /// Rows worth forging and whether to try every value on them: the first
    /// enabled rows and the first padding ones, then the scheduled ones and
    /// the last one.
    fn rows_to_attack(&self, component: usize) -> Vec<(usize, bool)> {
        let mut rows: Vec<(usize, bool)> = self
            .first_rows(component)
            .into_iter()
            .map(|row| (row, true))
            .collect();
        // The last row is padding wherever a table has any.
        let last = (1usize << self.work.columns[component].log_size) - 1;
        for row in self.scheduled_rows(component).into_iter().chain([last]) {
            if !rows.iter().any(|&(listed, _)| listed == row) {
                rows.push((row, false));
            }
        }
        rows
    }

    /// Constraints of the component that one cell of the row moves.
    fn moved_constraints(&mut self, component: usize, row: usize) -> BTreeSet<usize> {
        let influence = self.influence(component, row);
        influence
            .into_iter()
            .flat_map(|moved| moved.constraints)
            .collect()
    }

    /// For each constraint that no cell of `rows` moves, the first scanned
    /// row where one does: on the rows chosen by position a factor of such a
    /// constraint is zero.
    fn exercising_rows(&mut self, component: usize, rows: &[(usize, bool)]) -> Vec<usize> {
        self.reset();
        let width = self.work.columns[component].main.len();
        let size = 1usize << self.work.columns[component].log_size;
        let count = self.forged_row(component, 0).constraints.len();
        let mut idle: BTreeSet<usize> = (0..count).collect();
        for &(row, _) in rows {
            let moved = self.moved_constraints(component, row);
            idle.retain(|index| !moved.contains(index));
        }
        let mut found = Vec::new();
        // A row costs one evaluation for each of its cells.
        let scanned = size.min(EXERCISE_EVALUATIONS / (width + 1));
        for row in 0..scanned {
            if idle.is_empty() || self.expired() {
                break;
            }
            if rows.iter().any(|&(listed, _)| listed == row) {
                continue;
            }
            let moved = self.moved_constraints(component, row);
            let before = idle.len();
            idle.retain(|index| !moved.contains(index));
            if idle.len() < before {
                found.push(row);
            }
        }
        found
    }

    /// Rows of the component within a few tuples of the statement, nearest
    /// first: a forged tuple of such a row reaches the public values before
    /// the search gives up.
    fn boundary_rows(&self, component: usize) -> Vec<usize> {
        let terms = self.machine.terms(&self.honest_statement);
        let mut frontier: Vec<Key> = terms.iter().map(key).collect();
        let mut seen: HashSet<(usize, usize)> = HashSet::new();
        let mut rows = Vec::new();
        for _ in 0..BOUNDARY_STEPS {
            let mut next = Vec::new();
            for tuple in &frontier {
                for &(owner, row, _) in self.partners.get(tuple).into_iter().flatten() {
                    if seen.len() == BOUNDARY_ROWS || !seen.insert((owner, row)) {
                        continue;
                    }
                    if owner == component && !rows.contains(&row) {
                        rows.push(row);
                    }
                    let entries = self.honest_row(owner, row).entries;
                    let stated = entries.iter().filter(|entry| !entry.multiplicity.is_zero());
                    next.extend(stated.map(key));
                }
            }
            if rows.len() >= ACTIVE_ROWS {
                break;
            }
            frontier = next;
        }
        rows.truncate(ACTIVE_ROWS);
        rows
    }

    fn first_rows(&self, component: usize) -> Vec<usize> {
        let rows = 1usize << self.work.columns[component].log_size;
        let mut active = self.boundary_rows(component);
        let (mut scanned, mut padding) = (0, Vec::new());
        for row in 0..rows.min(SCANNED_ROWS) {
            let enabled = self
                .honest_row(component, row)
                .entries
                .iter()
                .any(|entry| !entry.multiplicity.is_zero());
            if enabled && scanned < ACTIVE_ROWS {
                scanned += 1;
                if !active.contains(&row) {
                    active.push(row);
                }
            }
            if !enabled && padding.len() < PADDING_ROWS {
                padding.push(row);
            }
            if scanned == ACTIVE_ROWS && padding.len() == PADDING_ROWS {
                break;
            }
        }
        active.extend(padding);
        active
    }

    /// Whether this witness has an enabled row of the component.
    pub fn exercises(&self, component: usize) -> bool {
        self.sums[component].iter().any(|sum| !sum.is_empty())
    }

    fn expired(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    /// Searches the component for forgeries and records what each one shows.
    /// Returns whether the search ended within `budget`.
    pub fn attack(
        &mut self,
        component: usize,
        ledger: &mut Ledger,
        budget: Option<Duration>,
    ) -> bool {
        let end = budget.map(|budget| Instant::now() + budget);
        self.deadline = end;
        let fixed = self
            .suppliers
            .values()
            .any(|supplier| supplier.component == component && supplier.fixed);
        // The cheap search first, then the rows nearest the statement, so a
        // cut search still has their verdicts.
        self.attack_entries(component, ledger);
        self.reset();
        if !fixed {
            let rows = self.rows_to_attack(component);
            // The verdicts of one row cost no other row: all of them first,
            // within a quarter of the time.
            self.rows_only = true;
            self.deadline = budget.map(|budget| Instant::now() + budget / 4);
            for &(row, wide) in &rows {
                self.attack_cells(component, row, wide, ledger);
            }
            self.rows_only = false;
            self.deadline = end;
            // A cut search has spent its time on the constraints, then on the
            // counts, then on the values.
            for &(row, wide) in &rows {
                if wide {
                    self.attack_halves(component, row, ledger);
                }
                self.attack_cells(component, row, wide, ledger);
            }
            for row in self.exercising_rows(component, &rows) {
                self.attack_cells(component, row, true, ledger);
            }
            for &(row, _) in &rows {
                self.attack_pairs(component, row, ledger);
            }
            for &(row, wide) in &rows {
                self.attack_tuples(component, row, wide, ledger);
            }
        }
        self.reset();
        !self.expired()
    }

    /// What each column of the row moves, from the row as it stands.
    fn influence(&mut self, component: usize, row: usize) -> Vec<Influence> {
        let honest = self.forged_row(component, row);
        let width = self.work.columns[component].main.len();
        let mut influence = Vec::with_capacity(width);
        for column in 0..width {
            let old = self.cell(component, column, row);
            self.work.columns[component].main[column][row] = old + BaseField::from(7919u32);
            let moved = self.forged_row(component, row);
            self.work.columns[component].main[column][row] = old;
            influence.push(Influence {
                constraints: (0..moved.constraints.len())
                    .filter(|&index| moved.constraints[index] != honest.constraints[index])
                    .collect(),
                entries: (0..moved.entries.len())
                    .filter(|&index| moved.entries[index] != honest.entries[index])
                    .collect(),
            });
        }
        influence
    }

    /// Forges each cell of the row in turn.
    /// Records under each constraint and entry the columns it moves with.
    fn note_reads(&self, component: usize, influence: &[Influence], ledger: &mut Ledger) {
        for (column, moved) in influence.iter().enumerate() {
            let name = self.machine.column(component, column);
            let constraints = moved.constraints.iter().copied().map(Kind::Constraint);
            let entries = moved.entries.iter().copied().map(Kind::Lookup);
            for kind in constraints.chain(entries) {
                let columns = ledger.reads.entry(self.id(component, kind)).or_default();
                columns.insert(name.clone());
            }
        }
    }

    fn attack_cells(&mut self, component: usize, row: usize, wide: bool, ledger: &mut Ledger) {
        self.reset();
        let influence = self.influence(component, row);
        self.note_reads(component, &influence, ledger);
        for column in 0..influence.len() {
            if self.expired() {
                break;
            }
            self.reset();
            let old = self.cell(component, column, row);
            let mut broken: HashSet<BTreeSet<(usize, usize)>> = HashSet::new();
            for value in candidates(old, wide) {
                self.reset();
                self.set(component, column, row, value);
                // No table holds the tuples of a cell that only links rows:
                // a second value that breaks the same rules meets the same
                // search.
                let rules = self.verdict(&[]).violated;
                let links = influence[column]
                    .entries
                    .iter()
                    .all(|&index| !self.is_supplied(component, index));
                if links && !broken.insert(rules) {
                    continue;
                }
                self.resolve(component, row, column, &influence, ledger);
            }
        }
        self.reset();
    }

    /// Finds which single rule rejects the forged cell, re-deriving the cells
    /// that depend on it when it breaks several constraints.
    fn resolve(
        &mut self,
        component: usize,
        row: usize,
        driver: usize,
        influence: &[Influence],
        ledger: &mut Ledger,
    ) {
        let violated = self.verdict(&[]).violated;
        let whole = !self.rows_only;
        self.conclude_locally(component, row, ledger);
        if violated.is_empty() {
            if whole {
                self.conclude_lookups(component, row, ledger);
                self.conclude_joint(component, row, &violated, ledger);
            }
            return;
        }
        let start = self.mark();
        let open = violated.iter().copied().filter(|&(owner, index)| {
            let kind = Kind::Constraint(index);
            if whole {
                !self.is_caught(ledger, owner, kind)
            } else {
                !self.is_settled(ledger, owner, kind)
            }
        });
        let targets = if whole { TARGETS } else { ROW_TARGETS };
        for target in open.take(targets).collect::<Vec<_>>() {
            if self.isolate(component, row, Some(target), vec![driver], influence, &[]) {
                self.conclude_locally(component, row, ledger);
                if whole {
                    self.conclude_constraint(target, ledger);
                }
            }
            self.rollback(&start);
        }
        // With every dependent cell re-derived, only a lookup can reject it.
        if self.isolate(component, row, None, vec![driver], influence, &[]) {
            self.conclude_locally(component, row, ledger);
            if whole {
                self.conclude_lookups(component, row, ledger);
                self.conclude_joint(component, row, &BTreeSet::new(), ledger);
            }
        }
        self.rollback(&start);
        if whole {
            self.conclude_joint(component, row, &violated, ledger);
            self.rollback(&start);
        }
    }

    /// The value of a cell that zeroes a constraint affine in it.
    fn solve(
        &mut self,
        component: usize,
        row: usize,
        constraint: usize,
        column: usize,
    ) -> Option<BaseField> {
        let old = self.cell(component, column, row);
        let mut values = [SecureField::zero(); 3];
        for (step, value) in values.iter_mut().enumerate() {
            self.work.columns[component].main[column][row] = old + BaseField::from(step as u32);
            *value = self.forged_row(component, row).constraints[constraint];
        }
        self.work.columns[component].main[column][row] = old;
        let slope = values[1] - values[0];
        if slope.is_zero() || values[2] - values[1] != slope {
            return None;
        }
        let [shift, a, b, c] = (-values[0] * slope.inverse()).to_m31_array();
        (a.is_zero() && b.is_zero() && c.is_zero()).then(|| old + shift)
    }

    /// Re-derives other cells of the row until its component breaks only
    /// `target`, or no constraint at all without a target. `pinned` cells
    /// stay as they are and `removals` are not checked. A repair either
    /// leaves fewer broken constraints or moves the first broken one further
    /// on, as when each cell of a row follows from the ones before it.
    fn isolate(
        &mut self,
        component: usize,
        row: usize,
        target: Option<(usize, usize)>,
        mut pinned: Vec<usize>,
        influence: &[Influence],
        removals: &[Removal],
    ) -> bool {
        let kept = |violated: &BTreeSet<(usize, usize)>| {
            target.is_none_or(|target| violated.contains(&target))
        };
        for _ in 0..REPAIRS.max(self.shapes[component].constraints) {
            if self.expired() {
                return false;
            }
            let violated = self.verdict(removals).violated;
            if !kept(&violated) {
                return false;
            }
            let other = violated
                .iter()
                .find(|rule| rule.0 == component && Some(**rule) != target);
            let Some(&(_, other)) = other else {
                return true;
            };
            let mut columns: Vec<usize> = (0..influence.len())
                .filter(|column| {
                    !pinned.contains(column) && influence[*column].constraints.contains(&other)
                })
                .collect();
            // The cell fewest rules read, and of those the last one.
            columns.sort_by_key(|&column| {
                (
                    influence[column].entries.len(),
                    influence[column].constraints.len(),
                    Reverse(column),
                )
            });
            let mut repaired = false;
            for column in columns {
                let Some(value) = self.solve(component, row, other, column) else {
                    continue;
                };
                let before = self.mark();
                self.set(component, column, row, value);
                let now = self.verdict(removals).violated;
                let later = now
                    .iter()
                    .all(|&rule| rule.0 != component || Some(rule) == target || rule.1 > other);
                if kept(&now) && (now.len() < violated.len() || later) {
                    pinned.push(column);
                    repaired = true;
                    break;
                }
                self.rollback(&before);
            }
            if !repaired {
                return false;
            }
        }
        false
    }

    /// The forged witness breaks one constraint: it shows the constraint is
    /// needed when the prover can complete it into a witness nothing else rejects.
    fn conclude_constraint(&mut self, target: (usize, usize), ledger: &mut Ledger) {
        let removal = Removal::Constraint {
            component: target.0,
            index: target.1,
        };
        if self.settle(std::slice::from_ref(&removal)) && !self.verdict(&[]).accepted() {
            self.caught(ledger, target.0, Kind::Constraint(target.1), None);
        }
    }

    /// The multiplicity and the values of the row's linking entries that the
    /// forged cells moved, each freed back to what the honest row states.
    fn moved_parts(&self, component: usize, row: usize) -> Vec<(usize, Kind, Removal)> {
        let honest = self.honest_row(component, row);
        let forged = self.forged_row(component, row);
        let mut parts = Vec::new();
        for (index, (was, now)) in honest.entries.iter().zip(&forged.entries).enumerate() {
            if self.is_supplied(component, index) {
                continue;
            }
            if was.multiplicity != now.multiplicity {
                let value = was.multiplicity;
                let removal = Removal::Multiplicity {
                    component,
                    index,
                    row,
                    value,
                };
                parts.push((component, Kind::Multiplicity(index), removal));
            }
            for field in 0..was.values.len() {
                if was.values[field] != now.values[field] {
                    let value = was.values[field];
                    let removal = Removal::Field {
                        component,
                        index,
                        field,
                        row,
                        value,
                    };
                    parts.push((component, Kind::Field(index, field), removal));
                }
            }
        }
        parts
    }

    /// The forged witness breaks rules the search could not separate: the
    /// constraints it violates, then also the tuple values it moved. Without
    /// all of them and nothing else it is accepted, so one rule left is
    /// needed alone and a few are needed together.
    fn conclude_joint(
        &mut self,
        component: usize,
        row: usize,
        violated: &BTreeSet<(usize, usize)>,
        ledger: &mut Ledger,
    ) {
        // A forgery the prover completes with every rule in place shows nothing.
        let start = self.mark();
        if violated.len() > JOINT_RULES || self.settle(&[]) {
            self.rollback(&start);
            return;
        }
        self.rollback(&start);
        // The forged cells keep every constraint: one tuple value they moved
        // may be all that rejects them.
        let parts = if violated.is_empty() {
            self.moved_parts(component, row)
        } else {
            Vec::new()
        };
        for (owner, kind, removal) in parts {
            if self.is_caught(ledger, owner, kind) {
                continue;
            }
            if self.settle(std::slice::from_ref(&removal)) && !self.verdict(&[]).accepted() {
                self.caught(ledger, owner, kind, None);
            }
            self.rollback(&start);
        }
        let mut rules: Vec<(usize, Kind, Removal)> = violated
            .iter()
            .map(|&(component, index)| {
                let removal = Removal::Constraint { component, index };
                (component, Kind::Constraint(index), removal)
            })
            .collect();
        let removals = |rules: &[(usize, Kind, Removal)]| -> Vec<Removal> {
            rules.iter().map(|rule| rule.2.clone()).collect()
        };
        if rules.is_empty() || !self.settle(&removals(&rules)) {
            self.rollback(&start);
            rules.extend(self.moved_parts(component, row));
            let few = (1..=JOINT_RULES).contains(&rules.len());
            if !few || !self.settle(&removals(&rules)) {
                self.rollback(&start);
                return;
            }
        }
        if self.verdict(&[]).accepted() {
            self.rollback(&start);
            return;
        }
        let evidence = self.evidence(None);
        // Rules reject a forgery together when it is still refused without
        // any one of them: a rule whose removal alone lets it in is caught.
        let mut alone = false;
        for (owner, kind, removal) in rules.iter().filter(|_| rules.len() > 1) {
            self.rollback(&start);
            if self.settle(std::slice::from_ref(removal)) && !self.verdict(&[]).accepted() {
                self.caught(ledger, *owner, *kind, None);
                alone = true;
            }
        }
        if alone {
            self.rollback(&start);
            return;
        }
        let ids: Vec<String> = rules
            .iter()
            .map(|&(owner, kind, _)| self.id(owner, kind))
            .collect();
        let status = if ids.len() == 1 { CAUGHT } else { JOINT };
        for id in &ids {
            ledger.note(
                id.clone(),
                Record {
                    status: status.to_owned(),
                    evidence: Some(evidence.clone()),
                    with: ids.iter().filter(|other| *other != id).cloned().collect(),
                },
            );
        }
        self.rollback(&start);
    }

    /// The forged witness keeps every constraint. When no completion makes it
    /// accepted, the entry whose removal alone lets it in is the one needed.
    fn conclude_lookups(&mut self, component: usize, row: usize, ledger: &mut Ledger) {
        let start = self.mark();
        if self.settle(&[]) {
            self.rollback(&start);
            return;
        }
        self.rollback(&start);
        let honest = self.honest_row(component, row);
        let forged = self.forged_row(component, row);
        for index in 0..forged.entries.len() {
            // Without an entry that links rows, the honest rows do not cancel.
            if honest.entries[index] == forged.entries[index]
                || !self.is_supplied(component, index)
                || self.is_caught(ledger, component, Kind::Lookup(index))
            {
                continue;
            }
            let removal = Removal::Lookup { component, index };
            if self.settle(std::slice::from_ref(&removal)) && !self.verdict(&[]).accepted() {
                self.caught(ledger, component, Kind::Lookup(index), None);
            }
            self.rollback(&start);
        }
    }

    /// Frees the multiplicity and each value of the row's entries in turn:
    /// the cells stay honest and the statement moves to what the entry says.
    fn attack_tuples(&mut self, component: usize, row: usize, wide: bool, ledger: &mut Ledger) {
        let honest = self.honest_row(component, row);
        for (index, entry) in honest.entries.iter().enumerate() {
            if self.suppliers.contains_key(&entry.relation) || self.expired() {
                continue;
            }
            let mut chained = 0;
            for value in candidates(entry.multiplicity, wide) {
                let kind = Kind::Multiplicity(index);
                if self.is_caught(ledger, component, kind) || chained == CHAINED_VALUES {
                    break;
                }
                let removal = Removal::Multiplicity {
                    component,
                    index,
                    row,
                    value,
                };
                chained += usize::from(self.free(component, kind, removal, value, ledger));
            }
            for field in 0..entry.values.len() {
                let mut chained = 0;
                for value in candidates(entry.values[field], wide) {
                    let kind = Kind::Field(index, field);
                    if self.is_caught(ledger, component, kind) || chained == CHAINED_VALUES {
                        break;
                    }
                    let removal = Removal::Field {
                        component,
                        index,
                        field,
                        row,
                        value,
                    };
                    chained += usize::from(self.free(component, kind, removal, value, ledger));
                }
            }
        }
    }

    /// A row of the component that states nothing, among its last ones.
    fn idle_row(&self, component: usize) -> Option<usize> {
        let size = 1usize << self.work.columns[component].log_size;
        (0..size).rev().take(IDLE_ROWS).find(|&row| {
            let entries = self.honest_row(component, row).entries;
            entries.iter().all(|entry| entry.multiplicity.is_zero())
        })
    }

    /// Splits a row in two: a row that states nothing takes its cells, then
    /// one column is halved on both. The two rows state together what the
    /// honest row states, so only a rule that fixes how much one row counts
    /// refuses them.
    fn attack_halves(&mut self, component: usize, row: usize, ledger: &mut Ledger) {
        let Some(idle) = self.idle_row(component).filter(|&idle| idle != row) else {
            return;
        };
        let width = self.work.columns[component].main.len();
        let half = BaseField::from(2u32).inverse();
        for column in 0..width {
            self.reset();
            let value = self.cell(component, column, row) * half;
            if value.is_zero() || self.expired() {
                continue;
            }
            for other in 0..width {
                let copied = self.cell(component, other, row);
                self.forge(component, other, idle, copied);
            }
            self.forge(component, column, idle, value);
            self.forge(component, column, row, value);
            let violated = self.verdict(&[]).violated;
            if !violated.is_empty() {
                self.conclude_joint(component, row, &violated, ledger);
            }
        }
        self.reset();
    }

    /// Frees together the count of an entry that takes a tuple and of one
    /// that gives a tuple of the same relation: the row skips the access, or
    /// makes it twice, and the rows that state those tuples are moved. Such a
    /// forgery is refused again with either count bound, so the two counts
    /// reject it together.
    fn attack_pairs(&mut self, component: usize, row: usize, ledger: &mut Ledger) {
        let honest = self.honest_row(component, row);
        let factors = [BaseField::zero(), BaseField::from(2u32)];
        for (taken, was) in honest.entries.iter().enumerate() {
            for (given, now) in honest.entries.iter().enumerate() {
                let linked = was.relation == now.relation
                    && !self.suppliers.contains_key(&was.relation)
                    && was.multiplicity == -now.multiplicity
                    && gives(now);
                let kinds = [Kind::Multiplicity(taken), Kind::Multiplicity(given)];
                // A pair with a forgery on an earlier row needs no second one.
                let open = kinds.iter().any(|&kind| {
                    let known = ledger.rules.get(&self.id(component, kind));
                    known.is_none_or(|record| record.status != CAUGHT && record.status != JOINT)
                });
                if !linked || !open || self.expired() {
                    continue;
                }
                for factor in factors {
                    let removals = [
                        Removal::Multiplicity {
                            component,
                            index: taken,
                            row,
                            value: was.multiplicity * factor,
                        },
                        Removal::Multiplicity {
                            component,
                            index: given,
                            row,
                            value: now.multiplicity * factor,
                        },
                    ];
                    self.reset();
                    let together = self.settle(&removals) && !self.verdict(&[]).accepted();
                    let apart = removals
                        .iter()
                        .all(|removal| !self.verdict(std::slice::from_ref(removal)).accepted());
                    if !together || !apart {
                        continue;
                    }
                    let evidence = self.evidence(None);
                    let ids = kinds.map(|kind| self.id(component, kind));
                    for (id, other) in [(&ids[0], &ids[1]), (&ids[1], &ids[0])] {
                        ledger.note(
                            id.clone(),
                            Record {
                                status: JOINT.to_owned(),
                                evidence: Some(evidence.clone()),
                                with: vec![other.clone()],
                            },
                        );
                    }
                    break;
                }
            }
        }
        self.reset();
    }

    /// Frees one part of an entry to `value`. Returns whether the search had
    /// to move another row to the freed tuple.
    fn free(
        &mut self,
        component: usize,
        kind: Kind,
        removal: Removal,
        value: BaseField,
        ledger: &mut Ledger,
    ) -> bool {
        self.reset();
        // With honest cells, the row gives the freed value of a tuple it gives.
        if let Removal::Multiplicity { row, .. } | Removal::Field { row, .. } = removal {
            let open = !self.is_settled(ledger, component, kind);
            if open && self.stands_alone(component, row, std::slice::from_ref(&removal)) {
                self.caught_locally(ledger, component, kind, Some(value));
            }
        }
        let before = self.redirects;
        if self.settle(std::slice::from_ref(&removal)) && !self.verdict(&[]).accepted() {
            self.caught(ledger, component, kind, Some(value));
        }
        self.reset();
        self.redirects > before
    }

    /// Removes each entry the witness uses from the honest witness: when no
    /// completion is accepted, the rule is one honest runs need.
    fn attack_entries(&mut self, component: usize, ledger: &mut Ledger) {
        for index in 0..self.shapes[component].entries.len() {
            if self.sums[component][index].is_empty() {
                continue;
            }
            self.reset();
            let removal = Removal::Lookup { component, index };
            if !self.settle(std::slice::from_ref(&removal)) {
                ledger.note(
                    self.id(component, Kind::Lookup(index)),
                    Record {
                        status: HONEST_ONLY.to_owned(),
                        evidence: Some(self.evidence(None)),
                        with: Vec::new(),
                    },
                );
            }
        }
        self.reset();
    }

    /// Number of constraints of a component.
    pub fn constraints(&self, component: usize) -> usize {
        self.shapes[component].constraints
    }
}

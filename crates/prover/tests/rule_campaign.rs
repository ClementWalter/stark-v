//! One rule of the VM's AIRs removed at a time.
//!
//! The witnesses are segments of one and of two cycles of the guest suite. In
//! the first every register and state tuple meets the public values directly,
//! so a forged row needs no second forged row to stay consistent. In the
//! second a forged tuple is followed into the next instruction. A whole run
//! adds the rows of a guest that halts and claims its output, and the last
//! segment of a long loop those that bridge a long clock gap.
//! `tools/mutate.py` runs `campaign` in shards and merges their reports.
//!
//! `calibration` gives the same forged runs to the probe and to the stock
//! prover and verifier, which must refuse them the same way.

mod forgery;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use air::trees::{FINAL_MEMORY_ROLE, INITIAL_MEMORY_ROLE, PROGRAM_ROLE};
use num_traits::Zero;
use prover::PublicData;
use prover::components::{
    COMPONENT_COUNT, COMPONENT_NAMES, Claim, ClaimedSum, ComponentVisitor, Components, gen_trace,
};
use prover::poseidon2_precompile::poseidon2_precompile_log_size;
use prover::public_boundary::{Sign, Tuple, visit_public_terms};
use prover::public_checks::check_public_data;
use prover::relations::{PreProcessedTrace, Relations};
use rule_probe::forge::{
    Key, Machine, Report, Restatement, Rule, Session, Supply, Tables, Witness, key,
    list_difference, rule_list,
};
use rule_probe::{Columns, Entry, RowOutcome, evaluate_row};
use runner::RunResult;
use stwo::core::fields::m31::BaseField;
use stwo::core::fields::qm31::{QM31, SecureField};
use stwo::prover::backend::Column;
use stwo_constraint_framework::{
    FrameworkComponent, FrameworkEval, ORIGINAL_TRACE_IDX, Relation, TraceLocationAllocator,
};

/// Guests whose segments the campaign forges: one per opcode, then the
/// syscall, memory and long-gap ones.
const GUESTS: &[&str] = &[
    "auipc",
    "addi",
    "xori",
    "ori",
    "andi",
    "add",
    "sub",
    "xor",
    "or",
    "and",
    "beq",
    "bne",
    "blt",
    "bge",
    "bltu",
    "bgeu",
    "div",
    "divu",
    "rem",
    "remu",
    "jal",
    "jalr",
    "lb",
    "lh",
    "lw",
    "lbu",
    "lhu",
    "sb",
    "sh",
    "sw",
    "slti",
    "sltiu",
    "slt",
    "sltu",
    "lui",
    "mul",
    "mulh",
    "mulhsu",
    "mulhu",
    "slli",
    "srli",
    "srai",
    "sll",
    "srl",
    "sra",
    "commit_once",
    "commit_twice",
    "memory",
    "max_div",
    "max_mul",
    "load_merge",
    LONG_LOOP,
];

/// Cycles of the segments the campaign forges.
const SEGMENT_CYCLES: [u32; 2] = [1, 2];

/// Segment length a whole run is filed under.
const WHOLE: u32 = 0;

/// Cycles up to which a witness keeps the rows of every tuple.
const FOLLOWED_CYCLES: u64 = 1 << 12;

/// Guest whose registers wait longer than one clock gap between two reads.
const LONG_LOOP: &str = "long_run";

/// Cycles of the long loop's segments: more than a clock gap.
const LONG_SEGMENT: u32 = 1 << 19;

/// The component only the long loop has rows of.
const CLOCK_UPDATE: &str = "clock_update";

/// Cycles no guest of the campaign reaches.
const MAX_CYCLES: u64 = 20_000_000;

/// Component after the VM's own: the detached hash table.
const POSEIDON2: usize = COMPONENT_COUNT;

/// The components of one segment proof at its table sizes.
struct Vm {
    components: Components,
    claimed: ClaimedSum,
    poseidon2: air::poseidon2::component::air::Eval,
    relations: Relations,
    /// Whether the witness is small enough to keep the rows of every tuple.
    follows: bool,
    /// The honest claims of shorter runs from the same start, by cycle count.
    shorter: BTreeMap<u32, PublicData>,
}

fn relation_name<R: Relation<BaseField, SecureField>>(relation: &R) -> String {
    relation.get_name().to_owned()
}

/// Evaluates the component of one index among the typed ones.
struct RowVisitor<'a> {
    target: usize,
    seen: usize,
    columns: &'a Columns,
    row: usize,
    outcome: Option<RowOutcome>,
}

impl ComponentVisitor for RowVisitor<'_> {
    fn visit<E: FrameworkEval>(&mut self, component: &FrameworkComponent<E>, _claimed_sum: QM31) {
        if self.seen == self.target {
            self.outcome = Some(evaluate_row(&**component, self.columns, self.row));
        }
        self.seen += 1;
    }
}

/// Main columns, fixed columns and size of each component.
#[derive(Default)]
struct Layout(Vec<(usize, Vec<usize>, u32)>);

impl ComponentVisitor for Layout {
    fn visit<E: FrameworkEval>(&mut self, component: &FrameworkComponent<E>, _claimed_sum: QM31) {
        let span = &component.trace_locations()[ORIGINAL_TRACE_IDX];
        self.0.push((
            span.col_end - span.col_start,
            component.preprocessed_column_indices().to_vec(),
            component.log_size(),
        ));
    }
}

fn column_names(component: &str) -> Vec<&'static str> {
    use air::trace::prover_columns as columns;
    match component {
        "auipc" => columns::AuipcColumns::<()>::NAMES.to_vec(),
        "base_alu_imm" => columns::BaseAluImmColumns::<()>::NAMES.to_vec(),
        "base_alu_reg" => columns::BaseAluRegColumns::<()>::NAMES.to_vec(),
        "branch_eq" => columns::BranchEqColumns::<()>::NAMES.to_vec(),
        "branch_lt" => columns::BranchLtColumns::<()>::NAMES.to_vec(),
        "commit" => columns::CommitColumns::<()>::NAMES.to_vec(),
        "div" => columns::DivColumns::<()>::NAMES.to_vec(),
        "jal" => columns::JalColumns::<()>::NAMES.to_vec(),
        "jalr" => columns::JalrColumns::<()>::NAMES.to_vec(),
        "load_store" => columns::LoadStoreColumns::<()>::NAMES.to_vec(),
        "lt_imm" => columns::LtImmColumns::<()>::NAMES.to_vec(),
        "lt_reg" => columns::LtRegColumns::<()>::NAMES.to_vec(),
        "lui" => columns::LuiColumns::<()>::NAMES.to_vec(),
        "mul" => columns::MulColumns::<()>::NAMES.to_vec(),
        "mulh" => columns::MulhColumns::<()>::NAMES.to_vec(),
        "shifts_imm" => columns::ShiftsImmColumns::<()>::NAMES.to_vec(),
        "shifts_reg" => columns::ShiftsRegColumns::<()>::NAMES.to_vec(),
        "program" => columns::ProgramColumns::<()>::NAMES.to_vec(),
        "memory" => columns::MemoryColumns::<()>::NAMES.to_vec(),
        "merkle" => columns::MerkleColumns::<()>::NAMES.to_vec(),
        "clock_update" => columns::ClockUpdateColumns::<()>::NAMES.to_vec(),
        "poseidon2" => columns::Poseidon2Columns::<()>::NAMES.to_vec(),
        _ => vec!["multiplicity"],
    }
}

impl Vm {
    fn new(claim: &Claim, poseidon2_log_size: u32, follows: bool) -> Self {
        let relations = Relations::dummy();
        let claimed = ClaimedSum::from_component_values([QM31::zero(); COMPONENT_COUNT]);
        let mut allocator =
            TraceLocationAllocator::new_with_preprocessed_columns(&PreProcessedTrace::column_ids());
        let components = Components::new(claim, &mut allocator, relations.clone(), &claimed);
        let poseidon2 = air::poseidon2::component::air::Eval {
            log_size: poseidon2_log_size,
            relations: relations.clone(),
        };
        Self {
            components,
            claimed,
            poseidon2,
            relations,
            follows,
            shorter: BTreeMap::new(),
        }
    }

    fn index(name: &str) -> usize {
        COMPONENT_NAMES
            .iter()
            .position(|component| *component == name)
            .expect("component")
    }
}

impl Machine for Vm {
    type Statement = PublicData;

    fn names(&self) -> Vec<String> {
        COMPONENT_NAMES
            .iter()
            .chain(&["poseidon2"])
            .map(|name| (*name).to_owned())
            .collect()
    }

    fn column(&self, component: usize, column: usize) -> String {
        let names = column_names(&self.names()[component]);
        names
            .get(column)
            .map_or_else(|| format!("column {column}"), |name| (*name).to_owned())
    }

    fn evaluate(&self, component: usize, columns: &Columns, row: usize) -> RowOutcome {
        if component == POSEIDON2 {
            return evaluate_row(&self.poseidon2, columns, row);
        }
        let mut visitor = RowVisitor {
            target: component,
            seen: 0,
            columns,
            row,
            outcome: None,
        };
        self.components
            .visit_components(&self.claimed, &mut visitor);
        visitor.outcome.expect("component index")
    }

    fn terms(&self, statement: &PublicData) -> Vec<Entry> {
        let one = BaseField::from(1u32);
        let mut entries = Vec::new();
        let Ok(()) = visit_public_terms(statement, |sign, _present, tuple| {
            let (relation, values) = match tuple {
                Tuple::Registers(values) => (
                    relation_name(&self.relations.registers_state),
                    values.to_vec(),
                ),
                Tuple::Memory(values) => (
                    relation_name(&self.relations.memory_access),
                    values.to_vec(),
                ),
                Tuple::Merkle(values) => (relation_name(&self.relations.merkle), values.to_vec()),
                Tuple::Journal(values) => (relation_name(&self.relations.journal), values.to_vec()),
            };
            entries.push(Entry {
                relation,
                multiplicity: match sign {
                    Sign::Positive => one,
                    Sign::Negative => -one,
                },
                values,
            });
            Ok(())
        });
        entries
    }

    /// Moves the public values that a leftover tuple names: the program
    /// counters, the registers, the roots and the journal.
    fn restate(&self, statement: &PublicData, surplus: &[(Key, BaseField)]) -> Option<PublicData> {
        let own: BTreeSet<Key> = self.terms(statement).iter().map(key).collect();
        let one = BaseField::from(1u32);
        let registers = relation_name(&self.relations.registers_state);
        let memory = relation_name(&self.relations.memory_access);
        let merkle = relation_name(&self.relations.merkle);
        let journal = relation_name(&self.relations.journal);
        let mut next = statement.clone();
        for (tuple, net) in surplus {
            if own.contains(tuple) {
                continue;
            }
            let (relation, values) = tuple;
            let at = |index: usize| values.get(index).copied().unwrap_or(0);
            // A row takes the tuple and nothing gives it, or the reverse.
            let (taken, given) = (*net == -one, *net == one);
            if *relation == registers {
                if taken && at(1) == 1 {
                    next.initial_pc = at(0);
                }
                if given && at(1) >= 1 {
                    next.final_pc = at(0);
                    next.clock = at(1) - 1;
                }
            } else if *relation == memory {
                let bytes = [at(3), at(4), at(5), at(6)];
                if at(0) != 0 || at(1) >= 32 || bytes.iter().any(|byte| *byte > 255) {
                    continue;
                }
                let word = u32::from_le_bytes(bytes.map(|byte| byte as u8));
                let register = at(1) as usize;
                if taken && at(2) == 0 {
                    next.initial_regs[register] = word;
                }
                if given {
                    next.final_regs[register] = word;
                    next.reg_last_clock[register] = at(2);
                }
            } else if *relation == merkle {
                if !taken || at(0) != 0 || at(1) != 0 {
                    continue;
                }
                let root = Some(core::array::from_fn(|index| at(2 + index)));
                match at(10) {
                    PROGRAM_ROLE => next.program_root = root,
                    INITIAL_MEMORY_ROLE => next.initial_rw_root = root,
                    FINAL_MEMORY_ROLE => next.final_rw_root = root,
                    _ => {}
                }
            } else if *relation == journal {
                let state = core::array::from_fn(|index| at(2 + index));
                if taken && at(0) == 0 && at(1) == 0 {
                    next.initial_public_io_state = state;
                }
                if given {
                    next.journal_count = at(0);
                    next.journal_last_clock = at(1);
                    next.final_public_io_state = state;
                }
            }
        }
        (next != *statement && check_public_data(&next).is_ok()).then_some(next)
    }

    /// Runs are deterministic: of the same program, input and initial state,
    /// a claim is true exactly when it is the honest claim of as many cycles.
    fn judge(&self, honest: &PublicData, restated: &PublicData) -> Restatement {
        if !same_start(honest, restated) {
            return Restatement::Other;
        }
        let truth = if restated.clock == honest.clock {
            Some(honest)
        } else {
            self.shorter.get(&restated.clock)
        };
        match truth {
            Some(truth) if truth == restated => Restatement::True,
            Some(_) => Restatement::False,
            None => Restatement::Other,
        }
    }

    fn follows_chains(&self) -> bool {
        self.follows
    }

    fn supplies(&self) -> Vec<Supply> {
        let relations = &self.relations;
        let fixed = [
            ("bitwise", relation_name(&relations.bitwise)),
            ("range_check_20", relation_name(&relations.range_check_20)),
            (
                "range_check_8_11",
                relation_name(&relations.range_check_8_11),
            ),
            (
                "range_check_8_8_4",
                relation_name(&relations.range_check_8_8_4),
            ),
            ("range_check_8_8", relation_name(&relations.range_check_8_8)),
            ("range_check_m31", relation_name(&relations.range_check_m31)),
        ];
        let mut supplies: Vec<Supply> = fixed
            .into_iter()
            .map(|(component, relation)| Supply {
                relation,
                component: Self::index(component),
                fixed: true,
            })
            .collect();
        // A program row supplies its instruction as often as it is fetched.
        supplies.push(Supply {
            relation: relation_name(&relations.program_access),
            component: Self::index("program"),
            fixed: false,
        });
        supplies
    }
}

/// The fixed columns of the VM, in the order of their identifiers.
fn fixed_columns() -> &'static [Vec<BaseField>] {
    static COLUMNS: OnceLock<Vec<Vec<BaseField>>> = OnceLock::new();
    COLUMNS.get_or_init(|| {
        PreProcessedTrace::new()
            .trace
            .iter()
            .map(|column| column.values.to_cpu())
            .collect()
    })
}

/// Whether two claims are about the same program, input and initial state.
fn same_start(left: &PublicData, right: &PublicData) -> bool {
    let (left_io, right_io) = (&left.io_entries, &right.io_entries);
    left.program_root == right.program_root
        && left.initial_pc == right.initial_pc
        && left.initial_regs == right.initial_regs
        && left.initial_rw_root == right.initial_rw_root
        && left.initial_public_io_state == right.initial_public_io_state
        && left_io.input_len_addr == right_io.input_len_addr
        && left_io.input_len == right_io.input_len
        && left_io.input_words == right_io.input_words
}

/// The machine and the witness of one run, when the run has public values: a
/// short last segment claims output words that an earlier one wrote.
fn unit(run: RunResult, follows: bool) -> Option<(Vm, Witness<PublicData>)> {
    let statement = PublicData::new(&run).ok()?;
    let mut tracer = run.tracer;
    let hashes = core::mem::take(&mut tracer.poseidon2);
    let poseidon2_log_size = poseidon2_precompile_log_size(hashes.len());
    let poseidon2 = hashes
        .into_witness_with_log_size(poseidon2_log_size)
        .expect("hash rows fit their table");
    let traces = gen_trace(tracer);
    let vm = Vm::new(&Claim::from(&traces), poseidon2_log_size, follows);

    let mut layout = Layout::default();
    vm.components.visit_components(&vm.claimed, &mut layout);
    let mut main = traces
        .into_columns()
        .into_iter()
        .map(|column| column.values.to_cpu());
    let fixed = fixed_columns();
    let mut columns: Vec<Columns> = layout
        .0
        .into_iter()
        .map(|(width, preprocessed, log_size)| Columns {
            log_size,
            preprocessed: preprocessed
                .into_iter()
                .map(|index| fixed[index].clone())
                .collect(),
            main: main.by_ref().take(width).collect(),
        })
        .collect();
    columns.push(Columns {
        log_size: poseidon2_log_size,
        preprocessed: Vec::new(),
        main: poseidon2
            .into_iter()
            .map(|column| column.values.to_cpu())
            .collect(),
    });
    Some((vm, Witness { columns, statement }))
}

fn elf(guest: &str) -> Vec<u8> {
    prover::e2e::ensure_guest_built();
    std::fs::read(prover::e2e::guest_bin_dir().join(guest)).expect("guest elf")
}

/// The segments of a guest cut every `cycles` cycles, or its whole run.
fn segments(guest: &str, cycles: Option<u32>) -> Vec<RunResult> {
    runner::run_segments_with_input(&elf(guest), &[], cycles, MAX_CYCLES).expect("guest runs")
}

/// The witnesses of a guest by segment length: every segment of one and of
/// two cycles and the whole run, or the segment of the long loop that reads
/// a register again after more than a clock gap. The runner closes a segment
/// before the output is written, so that segment is the one that ends the
/// loop, not the last.
fn witnesses(guest: &str) -> Vec<(u32, Vec<RunResult>)> {
    if guest == LONG_LOOP {
        let updated = segments(guest, Some(LONG_SEGMENT))
            .into_iter()
            .rev()
            .find(|run| !run.tracer.clock_update.is_empty());
        return vec![(LONG_SEGMENT, updated.into_iter().collect())];
    }
    let mut witnesses: Vec<(u32, Vec<RunResult>)> = SEGMENT_CYCLES
        .into_iter()
        .map(|cycles| (cycles, segments(guest, Some(cycles))))
        .collect();
    witnesses.push((WHOLE, segments(guest, None)));
    witnesses
}

/// The opcodes a run fetched, read in the guest's code.
fn fetched(code: &runner::Memory, run: &RunResult) -> BTreeSet<String> {
    run.tracer
        .program_reads
        .keys()
        .filter_map(|&pc| runner::DecodedInst::decode(code.read_u32(pc)))
        .map(|instruction| format!("{:?}", instruction.opcode))
        .collect()
}

/// Whether a component has a row that is not padding, and the opcode its
/// first row fetches, so that each opcode of a family is forged.
fn signature(vm: &Vm, witness: &Witness<PublicData>, component: usize) -> Option<u32> {
    let columns = &witness.columns[component];
    let used = columns
        .main
        .iter()
        .any(|column| column.iter().any(|cell| !cell.is_zero()));
    if !used {
        return None;
    }
    let program = relation_name(&vm.relations.program_access);
    let opcode = vm
        .evaluate(component, columns, 0)
        .entries
        .iter()
        .find(|entry| entry.relation == program && entry.values.len() > 1)
        .map_or(0, |entry| entry.values[1].0);
    Some(opcode)
}

fn rules_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tools/mutation/vm_rules.json")
}

fn listed_rules() -> Vec<Rule> {
    let run = segments("add", Some(1)).remove(0);
    let (vm, witness) = unit(run, false).expect("a first segment has public values");
    rule_list(&vm, &witness.columns)
}

/// Fails when a rule appears, disappears or changes without the list.
/// `RULE_LIST_WRITE=1` rewrites the list from the AIRs.
#[test]
fn the_committed_list_holds_every_rule_of_the_airs() {
    assert_eq!(list_difference(&listed_rules(), &rules_path()), None);
}

/// Cycles, and whether a clock update row is forged, for each segment of
/// the long loop that has public values.
fn long_loop_segments() -> Vec<(u64, bool)> {
    segments(LONG_LOOP, Some(LONG_SEGMENT))
        .into_iter()
        .filter_map(|run| {
            let cycles = run.cycles;
            let (vm, witness) = unit(run, false)?;
            let updates = signature(&vm, &witness, Vm::index(CLOCK_UPDATE)).is_some();
            Some((cycles, updates))
        })
        .collect()
}

/// The long loop is in the campaign for the clock updates only it needs.
#[test]
#[ignore = "traces a run of millions of cycles"]
fn a_segment_of_the_long_loop_updates_a_clock() {
    let segments = long_loop_segments();

    assert!(segments.iter().any(|segment| segment.1), "{segments:?}");
}

fn environment(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Forges the segments of this shard's guests and writes what each rule's
/// removal lets in. `RULE_REPORT` names the report, which a second run resumes;
/// `RULE_SHARD=i/n` keeps the guests of index `i` modulo `n`; `RULE_GUESTS`
/// replaces the guest list; `RULE_ONLY` keeps the components it names;
/// `RULE_LIMIT` is the number of segments forged per component and opcode;
/// `RULE_SEGMENTS` is the number of segments read per guest; `RULE_BUDGET` is
/// the number of seconds one component's search may take.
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
    let guests: Vec<String> = match environment("RULE_GUESTS") {
        Some(names) => names.split(',').map(str::to_owned).collect(),
        None => GUESTS.iter().map(|name| (*name).to_owned()).collect(),
    };
    let only: Vec<String> = environment("RULE_ONLY")
        .map(|names| names.split(',').map(str::to_owned).collect())
        .unwrap_or_default();
    let limit: usize = environment("RULE_LIMIT").map_or(1, |limit| limit.parse().expect("limit"));
    let read: usize =
        environment("RULE_SEGMENTS").map_or(usize::MAX, |read| read.parse().expect("segments"));

    let budget = environment("RULE_BUDGET")
        .map(|seconds| Duration::from_secs(seconds.parse().expect("budget")));

    let mut report = Report::load(&path);
    let mut tables: Option<Tables> = None;
    let mut forged: BTreeMap<(u32, usize, u32), usize> = BTreeMap::new();
    let mut seen: BTreeMap<(u32, String), usize> = BTreeMap::new();
    for (position, guest) in guests.iter().enumerate() {
        if position % count != index || report.done.contains(guest) {
            continue;
        }
        let code = runner::load_elf(&elf(guest)).expect("guest elf").memory;
        let runs = witnesses(guest);
        // What each single cycle claims: a segment of two cycles that stops
        // after its first one honestly claims the same.
        let single: Vec<Option<PublicData>> = runs
            .iter()
            .find(|(cycles, _)| *cycles == 1)
            .map(|(_, runs)| runs.iter().map(|run| PublicData::new(run).ok()).collect())
            .unwrap_or_default();
        for (cycles, runs) in runs {
            for (segment, run) in runs.into_iter().take(read).enumerate() {
                // Tracing a segment costs a second, and one whose opcodes were
                // all forged at this length has no new row.
                let opcodes = fetched(&code, &run);
                let fresh = |opcode: &String| {
                    seen.get(&(cycles, opcode.clone())).copied().unwrap_or(0) < limit
                };
                if !opcodes.iter().any(fresh) {
                    continue;
                }
                let follows = run.cycles <= FOLLOWED_CYCLES;
                let Some((mut vm, witness)) = unit(run, follows) else {
                    continue;
                };
                if cycles == 2
                    && let Some(Some(first)) = single.get(2 * segment)
                    && same_start(first, &witness.statement)
                {
                    vm.shorter.insert(first.clock, first.clone());
                }
                for opcode in opcodes {
                    *seen.entry((cycles, opcode)).or_default() += 1;
                }
                let names = vm.names();
                // A segment of the long loop has rows by the hundred thousand:
                // it is forged for the component no other witness has.
                let wanted: Vec<(u32, usize, u32)> = (0..names.len())
                    .filter(|&component| only.is_empty() || only.contains(&names[component]))
                    .filter(|&component| guest != LONG_LOOP || names[component] == CLOCK_UPDATE)
                    .filter_map(|component| {
                        Some((cycles, component, signature(&vm, &witness, component)?))
                    })
                    .filter(|target| forged.get(target).copied().unwrap_or(0) < limit)
                    .collect();
                if wanted.is_empty() {
                    continue;
                }
                let tables = tables.get_or_insert_with(|| Tables::build(&vm, &witness));
                let label = format!("{guest}#{segment}/{cycles}");
                let mut session = Session::new(&vm, &label, witness, tables)
                    .unwrap_or_else(|error| panic!("{label}: {error}"));
                for target in wanted {
                    if !session.attack(target.1, &mut report.ledger, budget) {
                        report.cut.insert(names[target.1].clone());
                    }
                    report.attacked.insert(names[target.1].clone());
                    *forged.entry(target).or_default() += 1;
                }
            }
        }
        report.done.push(guest.clone());
        report.save(&path);
    }
    assert!(path.exists());
}

/// Forged runs judged twice: by the AIRs as the probe evaluates them, and by
/// the stock prover and verifier.
mod calibration {
    use air::trace::{MerkleTable, Poseidon2Table};
    use rstest::rstest;
    use stwo::core::fields::m31::P;

    use super::forgery::{
        FINAL, INITIAL, Leaf, PROGRAM, Verdict, add_one_more, drop_one_fetch, final_in_place_addi,
        guest_image, guest_run, memory_leaves, program_leaves, prove_and_verify, push_tree,
    };
    use super::*;

    type Forgery = fn(&mut RunResult);

    /// The run as it is.
    fn nothing(_run: &mut RunResult) {}

    /// The final in-place `addi` writes one more than its sum and the public
    /// final register follows: the carries of the sum are no longer bits.
    fn a_sum_off_by_one(run: &mut RunResult) {
        let row = final_in_place_addi(run);
        let table = &mut run.tracer.base_alu_imm;
        table.rd_value_0[row] += 1;
        table.rd_next_0[row] += 1;
        run.final_regs[table.rd_addr[row] as usize] += 1;
    }

    /// The same sum with its immediate one higher: every constraint holds and
    /// the instruction is not the committed one.
    fn an_immediate_off_by_one(run: &mut RunResult) {
        add_one_more(run);
    }

    /// Hashes the three commitment trees again, the final memory tree last,
    /// so its top row and the permutation of that row are the last rows.
    fn rebuilt_trees(run: &mut RunResult) {
        let program = program_leaves(&run.tracer);
        let initial = memory_leaves(&run.tracer, INITIAL);
        let finals = memory_leaves(&run.tracer, FINAL);
        run.tracer.merkle = MerkleTable::new();
        run.tracer.poseidon2 = Poseidon2Table::new();
        push_tree(&mut run.tracer, &program, PROGRAM);
        push_tree(&mut run.tracer, &initial, INITIAL);
        push_tree(&mut run.tracer, &finals, FINAL);
    }

    /// The top row of the final memory tree and the public root hold one
    /// more than the hash of the row's children.
    fn a_root_off_by_one(run: &mut RunResult) {
        rebuilt_trees(run);
        let top = run.tracer.merkle.len() - 1;
        run.tracer.merkle.cur_0[top] += 1;
        run.roots.final_rw[0] += 1;
    }

    /// The permutation of that top row has one more in a cell in the middle
    /// of its rounds.
    fn a_hash_state_off_by_one(run: &mut RunResult) {
        rebuilt_trees(run);
        let columns = core::mem::take(&mut run.tracer.poseidon2).into_columns();
        let last = columns[0].len() - 1;
        for row in 0..=last {
            let mut cells: Vec<u32> = columns.iter().map(|column| column[row]).collect();
            if row == last {
                let middle = cells.len() / 2;
                cells[middle] = (cells[middle] + 1) % P;
            }
            run.tracer.poseidon2.push_row(&cells);
        }
    }

    /// The instruction of `an_immediate_off_by_one`, opened from the final
    /// memory tree, which the prover chooses: its four leaf claims carry the
    /// role of that tree and the program asks for its own.
    fn a_program_word_in_the_final_tree(run: &mut RunResult) {
        let pc = add_one_more(run);
        let word = drop_one_fetch(&mut run.tracer, pc);
        let [opcode, rd, rs1, imm] = word;
        let program = program_leaves(&run.tracer);
        let image = guest_image();
        let initial = memory_leaves(&run.tracer, INITIAL).with_image(&image);
        let mut finals = memory_leaves(&run.tracer, FINAL).with_image(&image);
        for (offset, value) in word.into_iter().enumerate() {
            finals.insert(pc + offset as u32, Leaf { value, openings: 1 });
        }
        run.tracer.merkle = MerkleTable::new();
        run.tracer.poseidon2 = Poseidon2Table::new();
        push_tree(&mut run.tracer, &program, PROGRAM);
        push_tree(&mut run.tracer, &initial, INITIAL);
        run.roots.final_rw = push_tree(&mut run.tracer, &finals, FINAL);
        run.tracer.program.push(pc, opcode, rd, rs1, imm, 1);
    }

    /// What the AIRs say of the witness of a run, as the probe evaluates them.
    fn probed(run: RunResult) -> Verdict {
        let Some((vm, witness)) = unit(run, false) else {
            return Verdict::Malformed("the run has no public values".to_owned());
        };
        let tables = Tables::build(&vm, &witness);
        match Session::new(&vm, "calibration", witness, &tables) {
            Ok(_) => Verdict::Accepted,
            Err(error) if error.contains("breaks constraint") => Verdict::ConstraintsNotSatisfied,
            Err(error) if error.contains("leaves") => Verdict::LookupsDoNotCancel,
            Err(error) => Verdict::Malformed(error),
        }
    }

    #[rstest]
    #[case::the_honest_run(nothing, Verdict::Accepted)]
    #[case::rebuilt_trees(rebuilt_trees, Verdict::Accepted)]
    #[case::a_sum_off_by_one(a_sum_off_by_one, Verdict::ConstraintsNotSatisfied)]
    #[case::an_immediate_off_by_one(an_immediate_off_by_one, Verdict::LookupsDoNotCancel)]
    #[case::a_root_off_by_one(a_root_off_by_one, Verdict::LookupsDoNotCancel)]
    #[case::a_hash_state_off_by_one(a_hash_state_off_by_one, Verdict::ConstraintsNotSatisfied)]
    #[case::a_program_word_in_the_final_tree(
        a_program_word_in_the_final_tree,
        Verdict::LookupsDoNotCancel
    )]
    fn the_stock_prover_and_verifier_say(#[case] forge: Forgery, #[case] verdict: Verdict) {
        let mut run = guest_run();
        forge(&mut run);

        assert_eq!(prove_and_verify(run), verdict);
    }

    #[rstest]
    #[case::the_honest_run(nothing, Verdict::Accepted)]
    #[case::rebuilt_trees(rebuilt_trees, Verdict::Accepted)]
    #[case::a_sum_off_by_one(a_sum_off_by_one, Verdict::ConstraintsNotSatisfied)]
    #[case::an_immediate_off_by_one(an_immediate_off_by_one, Verdict::LookupsDoNotCancel)]
    #[case::a_root_off_by_one(a_root_off_by_one, Verdict::LookupsDoNotCancel)]
    #[case::a_hash_state_off_by_one(a_hash_state_off_by_one, Verdict::ConstraintsNotSatisfied)]
    #[case::a_program_word_in_the_final_tree(
        a_program_word_in_the_final_tree,
        Verdict::LookupsDoNotCancel
    )]
    fn the_probe_says(#[case] forge: Forgery, #[case] verdict: Verdict) {
        let mut run = guest_run();
        forge(&mut run);

        assert_eq!(probed(run), verdict);
    }
}

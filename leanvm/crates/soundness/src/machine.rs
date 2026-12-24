//! A claimed execution, and the rules it breaks.

use crate::keccak::Step;
use isa::{CompiledProgram, Op, Program};
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;
use verifier::layout::machine::{BOUNDARIES, Boundary, Coordinate, Extent};
use verifier::layout::{
    BUS_BITS, BYTECODE_FINAL_COUNTERS, Form, KECCAK_FLAG_COL, KECCAK_IN, KECCAK_INW, KECCAK_OUT, KECCAK_PART_A_COL,
    KECCAK_PART_B_COL, MEMORY_0, MEMORY_1, MEMORY_2, MEMORY_FINAL_COUNTERS, N_TABLES, NUM_GLOBAL_COLUMNS, OP_DEREF,
    OP_JUMP, OP_KECCAK, OP_MUL, OP_SET, OP_XOR, SEP_BYTECODE, SEP_CONSTRAINT, SEP_MEM, SEP_STATE, Table, build_layout,
    gpow, table_log_heights, tables,
};
use verifier::{Bytecode, E};

static TABLES: LazyLock<Vec<Table>> = LazyLock::new(tables);

/// log2 of the memory's cells.
const LOG_MEMORY: usize = 7;

/// A rule a claimed execution breaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Violation {
    /// The state tuples pushed and pulled differ.
    State,
    Memory,
    Bytecode,
    Constraint,
    /// A count is zero, so its read cancels whatever it claims.
    ZeroCount,
    /// A virtual KECCAK column is not the word of the permutation it stands for.
    Word,
}

/// `g^i`.
pub fn g(i: usize) -> E {
    gpow(i as u64)
}

/// The jump that ends a run: taken, to the last instruction in frame 0, from cells 100 to 102 of its frame.
pub const fn exit() -> Op {
    Op::Jump {
        oc: 100,
        od: 101,
        of: 102,
    }
}

/// A claimed execution: the stated program, the memory image and each table's rows.
#[derive(Clone)]
pub struct Machine {
    ops: Vec<Op>,
    stated_program: Vec<Op>,
    /// Slot `s` of instruction `i` at `s * ops.len() + i`.
    stated: Vec<u64>,
    pub memory: Vec<E>,
    pub rows: [Vec<Vec<E>>; N_TABLES],
    /// The row counts the proof announces, where they are not the rows held.
    pub announced: [Option<usize>; N_TABLES],
    memory_counts: Vec<E>,
    bytecode_counts: Vec<E>,
}

fn program(ops: &[Op]) -> Program {
    Program::from(CompiledProgram {
        prog: ops.to_vec(),
        hints: HashMap::new(),
        main_frame: 0,
        fn_ranges: Vec::new(),
        src_lines: Vec::new(),
    })
}

/// The local index of table `table`'s column `name`.
fn column(table: usize, name: &str) -> usize {
    let columns = &TABLES[table].columns;
    let found = columns.iter().position(|column| column == name);
    found.unwrap_or_else(|| panic!("table {table} has no column {name}"))
}

/// The local index of the column a count coordinate reads.
fn count_column(count: &Form) -> usize {
    let mut terms = count.terms();
    match (terms.next(), terms.next()) {
        (Some((&[column], _)), None) => column,
        _ => panic!("a pulled count is one column"),
    }
}

fn evaluate(tuple: &[Form], row: &[E]) -> Vec<E> {
    tuple.iter().map(|form| form.evaluate(row)).collect()
}

/// A tuple as a map key, its missing high slots zero.
fn key(tuple: &[E]) -> [(u64, u64, u64); 1 << BUS_BITS] {
    let limbs = |value: &E| (value.c0, value.c1, value.c2);
    std::array::from_fn(|slot| tuple.get(slot).map_or((0, 0, 0), limbs))
}

impl Machine {
    /// The program `ops` over a memory of arbitrary words, with no row yet.
    pub fn new(ops: &[Op]) -> Self {
        Self::executing(ops, ops)
    }

    /// A machine that executes `ops` where the program states `stated`.
    pub fn executing(ops: &[Op], stated: &[Op]) -> Self {
        let mut rng = crate::keccak_model::Rng(0x9e37_79b9_7f4a_7c15);
        let mut machine = Self {
            ops: ops.to_vec(),
            stated_program: stated.to_vec(),
            stated: program(stated).stacked_bytecode().to_vec(),
            memory: (0..1 << LOG_MEMORY)
                .map(|_| E::new(rng.next(), rng.next(), rng.next()))
                .collect(),
            rows: Default::default(),
            announced: [None; N_TABLES],
            memory_counts: vec![E::ONE; 1 << LOG_MEMORY],
            bytecode_counts: vec![E::ONE; ops.len()],
        };
        // The public input, two words of 128 bits.
        for word in &mut machine.memory[..2] {
            word.c2 = 0;
        }
        machine.set_exit(0);
        machine
    }

    /// The stated program, for a machine whose slots [`Self::state_slot`] left alone.
    pub fn stated_program(&self) -> Program {
        program(&self.stated_program)
    }

    /// Every global column at its padded height, but the Keccak reduction's committed states, left empty.
    pub fn columns(&self) -> Vec<Vec<u64>> {
        let limb = |limb: fn(&E) -> u64| self.memory.iter().map(limb).collect();
        let low = |values: &[E]| values.iter().map(|value| value.c0).collect();
        let mut columns: Vec<Vec<u64>> = vec![Vec::new(); NUM_GLOBAL_COLUMNS];
        columns[MEMORY_0] = limb(|word| word.c0);
        columns[MEMORY_1] = limb(|word| word.c1);
        columns[MEMORY_2] = limb(|word| word.c2);
        columns[MEMORY_FINAL_COUNTERS] = low(&self.memory_counts);
        columns[BYTECODE_FINAL_COUNTERS] = low(&self.bytecode_counts);
        let heights = table_log_heights(&self.announced_rows());
        for (table, height) in TABLES.iter().zip(heights) {
            let row = |i: usize| self.rows[table.opcode].get(i).unwrap_or(&table.padding);
            columns.extend((0..table.columns.len()).map(|c| (0..1 << height).map(|i| row(i)[c].c0).collect()));
        }
        columns
    }

    /// The states the `KECCAK` rows permute.
    pub fn keccak_inputs(&self) -> Vec<[u64; 25]> {
        let input = |row: &Vec<E>| std::array::from_fn(|lane| row[KECCAK_IN + lane].c0);
        self.rows[OP_KECCAK].iter().map(input).collect()
    }

    /// Write what [`exit`] reads in frame `fp`.
    pub fn set_exit(&mut self, fp: usize) {
        self.memory[fp + 100] = E::ONE;
        self.memory[fp + 101] = g(self.ops.len() - 1);
        self.memory[fp + 102] = E::ONE;
    }

    /// State instruction `op` at `pc`; the rows keep what they executed.
    pub fn state_instruction(&mut self, pc: usize, op: Op) {
        self.stated_program[pc] = op;
        self.stated = program(&self.stated_program).stacked_bytecode().to_vec();
    }

    /// State at `pc` an instruction whose slot `slot` repeats slot `source`.
    pub fn state_slot(&mut self, pc: usize, slot: usize, source: usize) {
        let n = self.ops.len();
        self.stated[slot * n + pc] = self.stated[source * n + pc];
    }

    /// Execute the instruction at `pc` in frame `fp`, any but a `KECCAK`, on the memory as it is.
    pub fn visit(&mut self, pc: usize, fp: usize) {
        let cell = |offset: u32| self.memory[fp + offset as usize];
        let limb = |value: u64| E::new(value, 0, 0);
        let offset = |offset: u32| g(offset as usize);
        let mut values = vec![("pc", g(pc)), ("fp", g(fp))];
        let table = match self.ops[pc] {
            Op::Xor { a, b, c } | Op::Mul { a, b, c } => {
                let (va, vb) = (cell(a), cell(b));
                values.extend([("o_a", offset(a)), ("o_b", offset(b)), ("o_c", offset(c))]);
                values.extend([("va_0", limb(va.c0)), ("va_1", limb(va.c1)), ("va_2", limb(va.c2))]);
                values.extend([("vb_0", limb(vb.c0)), ("vb_1", limb(vb.c1)), ("vb_2", limb(vb.c2))]);
                if matches!(self.ops[pc], Op::Xor { .. }) {
                    OP_XOR
                } else {
                    OP_MUL
                }
            }
            Op::Set { o, k } => {
                values.push(("o", offset(o)));
                values.extend([("k_0", limb(k.c0)), ("k_1", limb(k.c1)), ("k_2", limb(k.c2))]);
                OP_SET
            }
            Op::Deref { o1, o2, o3, mode } => {
                let v3 = cell(o3);
                values.extend([("o1", offset(o1)), ("o2", offset(o2)), ("o3", offset(o3))]);
                values.extend([("f_pc", limb(mode.f_pc().into())), ("f_fp", limb(mode.f_fp().into()))]);
                values.push(("ptr", limb(cell(o1).c0)));
                values.extend([("v3_0", limb(v3.c0)), ("v3_1", limb(v3.c1)), ("v3_2", limb(v3.c2))]);
                OP_DEREF
            }
            Op::Jump { oc, od, of } => {
                let condition = limb(cell(oc).c0);
                let taken = condition != E::ZERO;
                values.extend([("o_c", offset(oc)), ("o_d", offset(od)), ("o_f", offset(of))]);
                values.extend([
                    ("v_cond", condition),
                    ("v_pc", limb(cell(od).c0)),
                    ("v_fp", limb(cell(of).c0)),
                ]);
                values.push(("w", if taken { condition.inv() } else { E::ZERO }));
                values.push(("b", limb(taken.into())));
                OP_JUMP
            }
            Op::Keccak { .. } => panic!("a KECCAK row is executed by visit_keccak"),
        };
        self.push(table, &values);
    }

    /// Execute the `KECCAK` at `pc` in frame 0 on `step`, whose cells the memory takes.
    pub fn visit_keccak(&mut self, pc: usize, step: &Step) {
        for (address, [low, high]) in step.cells() {
            self.memory[address] = E::new(low, high, 0);
        }
        let offsets = step.offsets();
        let mut values = vec![("pc", g(pc)), ("fp", E::ONE)];
        values.extend(offsets.iter().map(|&(name, offset)| (name, g(offset))));
        self.push(OP_KECCAK, &values);
        let row = self.rows[OP_KECCAK].last_mut().expect("the row just pushed");
        let word = |value: u64| E::new(value, 0, 0);
        for (name, value) in step.fills() {
            row[column(OP_KECCAK, name)] = word(value);
        }
        for (first, words) in [
            (KECCAK_IN, step.input.to_vec()),
            (KECCAK_OUT, step.output_words()),
            (KECCAK_INW, step.input_words()),
        ] {
            for (slot, value) in row[first..].iter_mut().zip(words) {
                *slot = word(value);
            }
        }
    }

    fn push(&mut self, table: usize, values: &[(&str, E)]) {
        let mut row = vec![E::ZERO; TABLES[table].columns.len()];
        for &(name, value) in values {
            row[column(table, name)] = value;
        }
        self.rows[table].push(row);
    }

    /// Set the `KECCAK` row's output word `word`.
    pub fn set_output_word(&mut self, word: usize, value: u64) {
        self.rows[OP_KECCAK][0][KECCAK_OUT + word] = E::new(value, 0, 0);
    }

    /// Set the `KECCAK` row's input word `word`.
    pub fn set_input_word(&mut self, word: usize, value: u64) {
        self.rows[OP_KECCAK][0][KECCAK_INW + word] = E::new(value, 0, 0);
    }

    /// Set column `name` of the first row of `table`.
    pub fn set(&mut self, table: usize, name: &str, value: E) {
        self.rows[table][0][column(table, name)] = value;
    }

    /// The row counts the proof announces.
    pub fn announced_rows(&self) -> [u64; N_TABLES] {
        std::array::from_fn(|table| self.announced[table].unwrap_or(self.rows[table].len()) as u64)
    }

    /// Give every read the count an honest prover would: the n-th correct read of an entry pulls `g^n`. A false read
    /// has no honest count and takes 1; so does a gated access that is off, which cancels at any count.
    pub fn count_reads(&mut self) {
        let index = |n: usize| -> HashMap<u64, usize> { (0..n).map(|i| (g(i).c0, i)).collect() };
        let (cells, instructions) = (index(self.memory.len()), index(self.ops.len()));
        let mut memory_reads = vec![0; self.memory.len()];
        let mut bytecode_reads = vec![0; self.ops.len()];
        let announced = self.announced_rows();
        for (table, rows) in TABLES.iter().zip(&mut self.rows) {
            let flushing = announced[table.opcode] as usize;
            for row in rows.iter_mut().take(flushing) {
                for (push, pull) in table.flushes.push().iter().zip(table.flushes.pull()) {
                    let separator = pull[0].evaluate(row);
                    if separator != SEP_MEM && separator != SEP_BYTECODE {
                        continue;
                    }
                    let count = count_column(&pull[2]);
                    row[count] = E::ONE;
                    let read = key(&evaluate(pull, row));
                    if key(&evaluate(push, row)) == read {
                        continue;
                    }
                    let address = read[1].0;
                    let (entry, reads) = if separator == SEP_MEM {
                        (cells.get(&address), &mut memory_reads)
                    } else {
                        (instructions.get(&address), &mut bytecode_reads)
                    };
                    let Some(&entry) = entry else { continue };
                    let held = if separator == SEP_MEM {
                        let word = self.memory[entry];
                        [word.c0, word.c1, word.c2].map(|limb| E::new(limb, 0, 0)).to_vec()
                    } else {
                        let slot = |slot: usize| self.stated[slot * self.ops.len() + entry];
                        (3..1 << BUS_BITS).map(|s| E::new(slot(s), 0, 0)).collect()
                    };
                    if key(&held)[..held.len()] == read[3..3 + held.len()] {
                        row[count] = g(reads[entry]);
                        reads[entry] += 1;
                    }
                }
            }
        }
        self.memory_counts = memory_reads.into_iter().map(g).collect();
        self.bytecode_counts = bytecode_reads.into_iter().map(g).collect();
    }

    fn boundary_tuple(&self, columns: &[Vec<u64>], tuple: &[Coordinate], i: usize) -> Vec<E> {
        let coordinate = |coordinate: &Coordinate| match *coordinate {
            Coordinate::Constant(value) => E::new(value, 0, 0),
            Coordinate::Index => g(i),
            Coordinate::LastPc => g(self.ops.len() - 1),
            Coordinate::Shared(column) => E::new(columns[column][i], 0, 0),
            Coordinate::Program(slot) => E::new(self.stated[slot * self.ops.len() + i], 0, 0),
        };
        tuple.iter().map(coordinate).collect()
    }

    /// The rules this execution breaks. None for an execution a proof can show.
    pub fn violations(&self) -> BTreeSet<Violation> {
        let bytecode = Bytecode::new(&self.stated).expect("the stated program is one");
        let layout = build_layout(&bytecode, LOG_MEMORY as u64, &self.announced_rows()).expect("the sizes are valid");
        let row = |table: usize, i: usize| self.rows[table].get(i).unwrap_or(&layout.tables[table].padding);
        let mut found = BTreeSet::new();

        let columns = self.columns();
        let mut balance = HashMap::new();
        let mut flush = |tuple: Vec<E>, sign: i64| *balance.entry(key(&tuple)).or_insert(0) += sign;
        for Boundary { extent, push, pull } in BOUNDARIES {
            let rows = match extent {
                Extent::One => 1,
                Extent::Memory => self.memory.len(),
                Extent::Bytecode => self.ops.len(),
                Extent::Table(_) => panic!("no boundary runs over a table's rows"),
            };
            for i in 0..rows {
                flush(self.boundary_tuple(&columns, push, i), 1);
                flush(self.boundary_tuple(&columns, pull, i), -1);
            }
        }
        for (blocks, sign) in [(&layout.push, 1), (&layout.pull, -1)] {
            for block in blocks {
                for i in 0..block.rows as usize {
                    flush(evaluate(&block.coordinates, row(block.owner, i)), sign);
                }
            }
        }
        let channels = [
            (SEP_STATE, Violation::State),
            (SEP_MEM, Violation::Memory),
            (SEP_BYTECODE, Violation::Bytecode),
            (SEP_CONSTRAINT, Violation::Constraint),
        ];
        for (tuple, _) in balance.iter().filter(|&(_, &sum)| sum != 0) {
            let channel = channels.iter().find(|(separator, _)| separator.c0 == tuple[0].0);
            found.insert(channel.expect("a tuple leads with a separator").1);
        }

        let zero_count = |block: &verifier::layout::BusBlock| {
            (0..block.rows as usize).any(|i| block.coordinates[0].evaluate(row(block.owner, i)) == E::ZERO)
        };
        if layout.count.iter().any(zero_count) {
            found.insert(Violation::ZeroCount);
        }
        if self.rows[OP_KECCAK].iter().any(|row| !words_hold(row)) {
            found.insert(Violation::Word);
        }
        found
    }
}

/// Whether a KECCAK row's virtual columns are the words `verifier::keccak` declares over its input, flags and fills.
fn words_hold(row: &[E]) -> bool {
    let input = std::array::from_fn(|lane| row[KECCAK_IN + lane].c0);
    let mut output = input;
    keccak256::keccak_f(&mut output);
    let [flags, part_b, part_a] = [KECCAK_FLAG_COL, KECCAK_PART_B_COL, KECCAK_PART_A_COL].map(|c| row[c].c0);
    let holds = |first: usize, words: &[u64]| words.iter().zip(&row[first..]).all(|(&w, &c)| c == E::new(w, 0, 0));
    holds(KECCAK_OUT, &verifier::keccak::output_words(&output))
        && holds(
            KECCAK_INW,
            &verifier::keccak::input_words(&input, flags, part_b, part_a),
        )
}

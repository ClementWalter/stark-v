//! Proofs of forged executions, and altered proofs of an honest one, each rejected by the verifier check that owns
//! the broken rule.
//!
//! The prover refuses to prove an unbalanced bus, so these forgeries balance: false reads at count zero, KECCAK words
//! that are not the permutation's, padding rows, and statements the witness does not match.

use super::*;
use crate::keccak::{Blocks, SLOTS};
use isa::Program;
use rstest::rstest;
use soundness::Machine;
use soundness::fixtures::{JUMP, MUL, SET, STATE, XOR, deref, keccak_run, repeated_run, run};
use soundness::forgeries::{false_flag, false_input_word, false_output_word, false_read};
use soundness::keccak::read_address;
use std::sync::LazyLock;
use verifier::VerifierError::{self, *};
use verifier::layout::{
    BYTECODE_FINAL_COUNTERS, OP_DEREF, OP_JUMP, OP_KECCAK, OP_MUL, OP_SET, OP_XOR, Reduction, table_log_heights,
};

const LOG_INV_RATE: usize = 1;

/// The witness whose columns are `columns`, in global order, a shared column that commits states left empty: they are
/// built from `states`, what each table that permutes takes.
fn witness_of(columns: Vec<Vec<u64>>, states: Vec<Vec<[u64; 25]>>, rows: [usize; tables::N_TABLES]) -> Witness {
    let log_of = |column: usize| crate::log2_strict_usize(columns[column].len());
    let (log_mem, log_bytecode) = (log_of(MEMORY_0), log_of(BYTECODE_FINAL_COUNTERS));
    let layout = layout_of(log_bytecode, log_mem, rows);
    let mut q = vec![F64::ZERO; layout.shape.committed_len()];
    let mut place = |(reduction, inputs): (Reduction, Vec<[u64; 25]>)| {
        let (start, _) = layout.window(reduction.carrier);
        // SAFETY: `place` writes only words.
        let window = unsafe { primitives::as_uninit_mut(&mut q[start..][..SLOTS << layout.taus[reduction.table]]) };
        Blocks(inputs).place(rows[reduction.table], window)
    };
    let keccak_reductions = layout.reductions().into_iter().zip(states).map(&mut place).collect();
    let mut virt = Vec::new();
    for (column, words) in columns.into_iter().enumerate().filter(|(_, words)| !words.is_empty()) {
        let values: Vec<F64> = words.into_iter().map(F64).collect();
        match layout.values_at(column) {
            Some(at) => q[at].copy_from_slice(&values),
            None => virt.push((column, values)),
        }
    }
    Witness {
        q,
        virt,
        layout,
        log_mem,
        keccak_reductions,
    }
}

/// What a proof claims: a program, seeding the transcript, and a public input.
struct Statement {
    program: Program,
    public_input: [F192; 2],
}

impl Statement {
    /// What `machine` executes: its stated program, and its first two cells.
    fn of(machine: &Machine) -> Self {
        Self {
            program: machine.stated_program(),
            public_input: [0, 1].map(|cell| from_scalar(machine.memory[cell])),
        }
    }

    fn verdict(&self, proof: &[u8]) -> Option<VerifierError> {
        verify(&self.program, &self.public_input, proof).err()
    }
}

/// Prove `statement` from `machine`'s columns, `alter`ed first.
fn prove_forged(machine: &Machine, statement: &Statement, alter: impl FnOnce(&mut [Vec<u64>])) -> Vec<u8> {
    let mut columns = machine.columns();
    alter(&mut columns);
    let rows = machine.announced_rows().map(|rows| rows as usize);
    let witness = witness_of(columns, vec![machine.keccak_inputs()], rows);
    let ps = ProverState::new(
        verifier::Digest(statement.program.bytecode().fiat_shamir_iv()).words(),
        verifier::Digest(public_input_bytes(&statement.public_input)).words(),
    );
    let program = machine.stated_program();
    let proved = prove_witness(ps, &program, witness, 0, 0, statement.public_input, LOG_INV_RATE);
    proved.expect("a proof is made").0
}

/// The verifier's error on `machine` proved as it is.
fn verdict(machine: &Machine) -> Option<VerifierError> {
    let statement = Statement::of(machine);
    statement.verdict(&prove_forged(machine, &statement, |_| {}))
}

#[rstest]
#[case::xor(run(XOR))]
#[case::mul(run(MUL))]
#[case::set(run(SET))]
#[case::deref(run(deref(DerefMode::Cell)))]
#[case::jump(run(JUMP))]
#[case::keccak(keccak_run(STATE))]
#[case::padded(repeated_run(XOR, 3))]
fn an_honest_run_is_accepted(#[case] machine: Machine) {
    assert_eq!(verdict(&machine), None);
}

#[rstest]
#[case::xor(run(XOR), OP_XOR, "cnt_a", 10)]
#[case::mul(run(MUL), OP_MUL, "cnt_b", 11)]
#[case::set(run(SET), OP_SET, "cnt", 10)]
#[case::deref(run(deref(DerefMode::Cell)), OP_DEREF, "cnt_target", 22)]
#[case::jump(run(JUMP), OP_JUMP, "cnt_f", 12)]
#[case::keccak(keccak_run(STATE), OP_KECCAK, "cnt_9", read_address(9))]
fn a_false_read_at_count_zero_is_rejected(
    #[case] machine: Machine,
    #[case] table: usize,
    #[case] count: &str,
    #[case] cell: usize,
) {
    assert_eq!(verdict(&false_read(machine, table, count, cell)), Some(BusCountZero));
}

#[rstest]
fn an_output_word_that_is_not_the_permutations_is_rejected(
    #[values(
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29,
        30, 31, 32, 33, 34, 35
    )]
    word: usize,
) {
    assert_eq!(verdict(&false_output_word(word, 1)), Some(KeccakProduct));
}

#[rstest]
fn a_flag_that_is_not_the_programs_is_rejected(#[values(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12)] flag: usize) {
    assert_eq!(verdict(&false_flag(flag)), Some(KeccakOpening));
}

#[rstest]
fn an_input_word_that_is_not_the_inputs_is_rejected(
    #[values(13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26)] word: usize,
) {
    assert_eq!(verdict(&false_input_word(word, 1)), Some(KeccakOpening));
}

/// A gate that is no bit would step a count by another factor than `g`. The flag `two` gates nothing, so the bus takes
/// the claim.
#[rstest]
fn a_flag_that_is_no_bit_is_rejected(#[values(2, 1 << 63)] mask: u64) {
    assert_eq!(verdict(&false_input_word(4, mask)), Some(KeccakOpening));
}

/// The last row of a table is past the rows it announces: it must hold the declared padding.
#[rstest]
#[case::xor(repeated_run(XOR, 3), OP_XOR)]
#[case::mul(repeated_run(MUL, 3), OP_MUL)]
#[case::set(repeated_run(SET, 3), OP_SET)]
#[case::deref(repeated_run(deref(DerefMode::Cell), 3), OP_DEREF)]
#[case::jump(repeated_run(JUMP, 2), OP_JUMP)]
#[case::keccak(keccak_run(STATE), OP_KECCAK)]
fn a_padding_row_with_a_pc_is_rejected(#[case] machine: Machine, #[case] table: usize) {
    let statement = Statement::of(&machine);
    let proof = prove_forged(&machine, &statement, |columns| {
        let pc = &mut columns[GLOBAL_COLUMN_BASES[table]];
        *pc.last_mut().expect("a table has a row") = 1;
    });
    assert_eq!(statement.verdict(&proof), Some(TableSumcheckTerminal));
}

/// The premise of the test above.
#[rstest]
#[case::xor(repeated_run(XOR, 3), OP_XOR)]
#[case::mul(repeated_run(MUL, 3), OP_MUL)]
#[case::set(repeated_run(SET, 3), OP_SET)]
#[case::deref(repeated_run(deref(DerefMode::Cell), 3), OP_DEREF)]
#[case::jump(repeated_run(JUMP, 2), OP_JUMP)]
#[case::keccak(keccak_run(STATE), OP_KECCAK)]
fn the_table_has_a_padding_row(#[case] machine: Machine, #[case] table: usize) {
    let rows = machine.announced_rows();
    assert!(rows[table] < 1 << table_log_heights(&rows)[table]);
}

/// The proof claims a public input whose cell `cell` differs from memory's in limb `limb`.
#[rstest]
fn a_public_input_memory_does_not_hold_is_rejected(#[values(0, 1)] cell: usize, #[values(0, 1)] limb: usize) {
    let machine = run(SET);
    let mut statement = Statement::of(&machine);
    statement.public_input[cell] += [F192::ONE, F192::new(0, 1, 0)][limb];
    let proof = prove_forged(&machine, &statement, |_| {});
    assert_eq!(statement.verdict(&proof), Some(WhirTerminal));
}

/// A public word is 128 bits: its cell's top limb is zero.
#[rstest]
fn a_public_cell_with_a_top_limb_is_rejected(#[values(0, 1)] cell: usize) {
    let mut machine = run(SET);
    let statement = Statement::of(&machine);
    machine.memory[cell].c2 = 1;
    let proof = prove_forged(&machine, &statement, |_| {});
    assert_eq!(statement.verdict(&proof), Some(WhirTerminal));
}

/// The rows execute one program and the statement names another of the same size.
#[test]
fn a_run_of_another_program_is_rejected() {
    let machine = run(XOR);
    let mut statement = Statement::of(&machine);
    statement.program = run(MUL).stated_program();
    let proof = prove_forged(&machine, &statement, |_| {});
    assert_eq!(statement.verdict(&proof), Some(BytecodeValue));
}

/// An honest proof to alter.
static HONEST: LazyLock<(Statement, Vec<u8>)> = LazyLock::new(|| {
    let machine = run(SET);
    let statement = Statement::of(&machine);
    let proof = prove_forged(&machine, &statement, |_| {});
    (statement, proof)
});

/// The bytes of a proof's scalar.
const SCALAR: usize = 24;
/// The scalars announced first: the memory's log size, the rows of each table, the rate.
const ANNOUNCED: usize = tables::N_TABLES + 2;
/// Where the bus's part starts: after the announcement, the commitment's root and its out-of-domain value.
const BUS: usize = ANNOUNCED * SCALAR + 32 + SCALAR;

/// The verdict on the honest proof with `value` added to the scalar at byte `at`.
fn altered(at: usize, value: u64) -> Option<VerifierError> {
    let (statement, proof) = &*HONEST;
    let mut proof = proof.clone();
    proof[at..at + 8]
        .iter_mut()
        .zip(value.to_le_bytes())
        .for_each(|(byte, v)| *byte ^= v);
    statement.verdict(&proof)
}

/// Push and pull have one root in the proof, so an unbalanced bus is a root or a layer value that is not the
/// product below it.
#[rstest]
#[case::shared_root(0)]
#[case::count_root(1)]
#[case::push_child(2)]
#[case::last_child_of_the_first_layer(7)]
fn an_altered_bus_product_is_rejected(#[case] scalar: usize) {
    assert!(matches!(altered(BUS + scalar * SCALAR, 1), Some(GkrLayer(_))));
}

#[rstest]
fn an_announced_size_with_a_high_limb_is_rejected(
    #[values(0, 1, 2, 3, 4, 5, 6, 7)] scalar: usize,
    #[values(8, 16)] limb: usize,
) {
    assert_eq!(altered(scalar * SCALAR + limb, 1), Some(AnnouncedHighLimb));
}

/// The verdict on the honest proof announcing `value` as its scalar `scalar`.
fn announcing(scalar: usize, value: u64) -> Option<VerifierError> {
    let (statement, proof) = &*HONEST;
    let mut proof = proof.clone();
    proof[scalar * SCALAR..][..8].copy_from_slice(&value.to_le_bytes());
    statement.verdict(&proof)
}

#[rstest]
#[case::no_memory(0, 0, AnnouncedTableSizes)]
#[case::memory_past_the_limit(0, 31, AnnouncedTableSizes)]
#[case::memory_past_any_shift(0, u64::MAX, AnnouncedTableSizes)]
#[case::rate_zero(7, 0, PcsInverseRate)]
#[case::rate_past_the_table(7, 5, PcsInverseRate)]
#[case::stack_past_the_limit(0, 30, CommittedSize)]
fn an_announced_size_out_of_range_is_rejected(#[case] scalar: usize, #[case] value: u64, #[case] error: VerifierError) {
    assert_eq!(announcing(scalar, value), Some(error));
}

/// The lookups' soundness bounds the reads, so every table's rows are capped.
#[rstest]
fn rows_past_the_limit_are_rejected(#[values(1, 2, 3, 4, 5, 6)] scalar: usize) {
    assert_eq!(announcing(scalar, (1 << 30) + 1), Some(AnnouncedTableSizes));
}

#[test]
fn a_proof_cut_short_is_rejected() {
    let (statement, proof) = &*HONEST;
    assert_eq!(statement.verdict(&proof[..BUS]), Some(ProofExhausted));
}

/// The verifier reads scalars from the front and openings from the back: a byte between them is read by neither.
#[test]
fn a_proof_with_a_byte_left_is_rejected() {
    let (statement, proof) = &*HONEST;
    let summary = verify(&statement.program, &statement.public_input, proof).expect("the honest proof verifies");
    let last = summary.read.scalars.last().expect("a proof has scalars").to_bytes();
    let at = proof
        .windows(SCALAR)
        .position(|bytes| bytes == last)
        .expect("the scalar is in the proof");
    let mut proof = proof.clone();
    proof.insert(at + SCALAR, 0);
    assert_eq!(statement.verdict(&proof), Some(ProofNotConsumed));
}

//! The initial memory tree holds zero under a public input word, and such a
//! word has one chain of accesses.

mod forgery;

use air::trace::{MerkleTable, Poseidon2Table};
use runner::RunResult;

use forgery::{
    FINAL, INITIAL, PROGRAM, Verdict, memory_leaves, program_leaves, prove_and_verify, push_tree,
};

/// A guest run that reads one public input word.
fn input_run() -> RunResult {
    prover::e2e::ensure_guest_built();
    let elf = std::fs::read(prover::e2e::guest_bin_dir().join("fib_input")).expect("fib_input elf");
    runner::run_with_input(&elf, &5_u32.to_le_bytes(), 1_000_000).expect("run")
}

/// Address of the first data word of the public input.
fn public_input_address(run: &RunResult) -> u32 {
    run.input_len_addr + 4
}

/// Row of the initial tree that opens the first public input data word.
fn public_input_row(run: &RunResult) -> usize {
    let address = public_input_address(run);
    let memory = &run.tracer.memory;
    (0..memory.addr.len())
        .find(|&row| memory.role[row] == INITIAL && memory.addr[row] == address)
        .expect("the public input word")
}

/// The row that only opens the leaves of a public input word carries a value,
/// so the initial root depends on a word the public input replaces.
#[test]
fn test_full_proof_rejects_a_nonzero_leaf_under_a_public_input_word() {
    let mut run = input_run();
    let program = program_leaves(&run.tracer);
    let finals = memory_leaves(&run.tracer, FINAL);
    let row = public_input_row(&run);
    run.tracer.memory.value_0[row] = 7;
    let initial = memory_leaves(&run.tracer, INITIAL);
    run.tracer.merkle = MerkleTable::new();
    run.tracer.poseidon2 = Poseidon2Table::new();
    push_tree(&mut run.tracer, &program, PROGRAM);
    run.roots.initial_rw = push_tree(&mut run.tracer, &initial, INITIAL);
    push_tree(&mut run.tracer, &finals, FINAL);

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::ConstraintsNotSatisfied);
}

/// The initial tree emits a second word at the address of a public input
/// word, and a row with `enabler = 0` consumes it without opening a leaf.
#[test]
fn test_full_proof_rejects_a_second_word_under_a_public_input_word_closed_by_a_disabled_row() {
    let mut run = input_run();
    let program = program_leaves(&run.tracer);
    let finals = memory_leaves(&run.tracer, FINAL);
    let address = public_input_address(&run);
    let row = public_input_row(&run);
    let memory = &mut run.tracer.memory;
    memory.multiplicity[row] = INITIAL;
    memory.value_0[row] = 7;
    memory.push_row(&[0, address, 0, 7, 0, 0, 0, FINAL, FINAL]);
    let initial = memory_leaves(&run.tracer, INITIAL);
    run.tracer.merkle = MerkleTable::new();
    run.tracer.poseidon2 = Poseidon2Table::new();
    push_tree(&mut run.tracer, &program, PROGRAM);
    run.roots.initial_rw = push_tree(&mut run.tracer, &initial, INITIAL);
    push_tree(&mut run.tracer, &finals, FINAL);

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::ConstraintsNotSatisfied);
}

/// A word that is zero at both ends is emitted by its final row and consumed
/// by its initial row, so the rows of each tree move the word the wrong way.
#[test]
fn test_full_proof_rejects_a_zero_word_emitted_by_its_final_row() {
    let mut run = input_run();
    let memory = &mut run.tracer.memory;
    let is_zero_word = |memory: &air::trace::MemoryTable, row: usize| {
        memory.value_0[row] + memory.value_1[row] + memory.value_2[row] + memory.value_3[row] == 0
    };
    let initial_row = (0..memory.addr.len())
        .find(|&row| {
            memory.multiplicity[row] == INITIAL
                && is_zero_word(memory, row)
                && (0..memory.addr.len()).any(|other| {
                    memory.addr[other] == memory.addr[row]
                        && memory.multiplicity[other] == FINAL
                        && memory.clock[other] == 0
                        && is_zero_word(memory, other)
                })
        })
        .expect("an untouched zero word");
    let address = memory.addr[initial_row];
    let final_row = (0..memory.addr.len())
        .find(|&row| memory.addr[row] == address && memory.multiplicity[row] == FINAL)
        .expect("the final row of the word");
    memory.multiplicity[initial_row] = FINAL;
    memory.multiplicity[final_row] = INITIAL;

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::ConstraintsNotSatisfied);
}

/// The input guest is accepted with its three trees rebuilt by the fixture.
#[test]
fn test_full_proof_accepts_the_input_guest_with_rebuilt_trees() {
    let mut run = input_run();
    let program = program_leaves(&run.tracer);
    let initial = memory_leaves(&run.tracer, INITIAL);
    let finals = memory_leaves(&run.tracer, FINAL);
    run.tracer.merkle = MerkleTable::new();
    run.tracer.poseidon2 = Poseidon2Table::new();
    push_tree(&mut run.tracer, &program, PROGRAM);
    push_tree(&mut run.tracer, &initial, INITIAL);
    push_tree(&mut run.tracer, &finals, FINAL);

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::Accepted);
}

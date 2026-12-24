//! The public final memory root must be the root of the memory the execution
//! leaves behind.

mod forgery;

use air::poseidon2::Poseidon2Digest;
use air::trace::{MerkleTable, Poseidon2Table};
use rstest::rstest;
use runner::RunResult;

use forgery::{
    FINAL, INITIAL, Leaf, PROGRAM, Verdict, guest_run, memory_leaves, program_leaves,
    prove_and_verify, push_tree,
};

/// A sibling that no memory row opens is free, so the final tree can hold a
/// word the execution never wrote.
#[test]
fn test_full_proof_rejects_a_final_root_that_differs_at_an_untouched_address() {
    let mut run = guest_run();
    let program = program_leaves(&run.tracer);
    let initial = memory_leaves(&run.tracer, INITIAL);
    let mut finals = memory_leaves(&run.tracer, FINAL);
    let untouched = initial
        .keys()
        .chain(finals.keys())
        .max()
        .expect("a committed memory word")
        + 1;
    finals.insert(
        untouched,
        Leaf {
            value: 1,
            openings: 0,
        },
    );
    run.tracer.merkle = MerkleTable::new();
    run.tracer.poseidon2 = Poseidon2Table::new();
    push_tree(&mut run.tracer, &program, PROGRAM);
    push_tree(&mut run.tracer, &initial, INITIAL);
    let forged_root = push_tree(&mut run.tracer, &finals, FINAL);
    run.roots.final_rw = forged_root;

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::LookupsDoNotCancel);
}

/// A memory row with `enabler = 0` consumes a final word without opening its
/// leaves, so the final tree can leave out a word the execution holds.
#[test]
fn test_full_proof_rejects_a_final_word_consumed_by_a_disabled_row() {
    let mut run = guest_run();
    let memory = &mut run.tracer.memory;
    let row = (0..memory.addr.len())
        .find(|&row| memory.multiplicity[row] == FINAL && memory.value_0[row] != 0)
        .expect("a nonzero final word");
    memory.enabler[row] = 0;
    let address = memory.addr[row];
    let program = program_leaves(&run.tracer);
    let initial = memory_leaves(&run.tracer, INITIAL);
    let mut finals = memory_leaves(&run.tracer, FINAL);
    for offset in 0..4 {
        finals.remove(&(address + offset));
    }
    run.tracer.merkle = MerkleTable::new();
    run.tracer.poseidon2 = Poseidon2Table::new();
    push_tree(&mut run.tracer, &program, PROGRAM);
    push_tree(&mut run.tracer, &initial, INITIAL);
    let forged_root = push_tree(&mut run.tracer, &finals, FINAL);
    run.roots.final_rw = forged_root;

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::ConstraintsNotSatisfied);
}

/// Both memory trees expose the same untouched leaf, with different values.
#[test]
fn test_full_proof_rejects_an_untouched_leaf_that_changes_between_the_trees() {
    let mut run = guest_run();
    let program = program_leaves(&run.tracer);
    let mut initial = memory_leaves(&run.tracer, INITIAL);
    let mut finals = memory_leaves(&run.tracer, FINAL);
    let untouched = finals.keys().max().expect("a committed memory word") + 1;
    let unopened = |value| Leaf { value, openings: 0 };
    initial.insert(untouched, unopened(0));
    finals.insert(untouched, unopened(1));
    run.tracer.merkle = MerkleTable::new();
    run.tracer.poseidon2 = Poseidon2Table::new();
    push_tree(&mut run.tracer, &program, PROGRAM);
    push_tree(&mut run.tracer, &initial, INITIAL);
    run.roots.final_rw = push_tree(&mut run.tracer, &finals, FINAL);

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::LookupsDoNotCancel);
}

/// The final tree holds a value under a public output word, whose leaves are zero.
#[test]
fn test_full_proof_rejects_a_nonzero_leaf_under_a_public_output_word() {
    let mut run = guest_run();
    let program = program_leaves(&run.tracer);
    let initial = memory_leaves(&run.tracer, INITIAL);
    let memory = &mut run.tracer.memory;
    let row = (0..memory.addr.len())
        .find(|&row| memory.role[row] == FINAL && memory.multiplicity[row] == 0)
        .expect("a public output word");
    memory.value_0[row] = 1;
    let finals = memory_leaves(&run.tracer, FINAL);
    run.tracer.merkle = MerkleTable::new();
    run.tracer.poseidon2 = Poseidon2Table::new();
    push_tree(&mut run.tracer, &program, PROGRAM);
    push_tree(&mut run.tracer, &initial, INITIAL);
    run.roots.final_rw = push_tree(&mut run.tracer, &finals, FINAL);

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::ConstraintsNotSatisfied);
}

/// The initial tree holds a word at the address of a public input word. Its
/// emission is consumed by a second final row of that address.
#[test]
fn test_full_proof_rejects_a_nonzero_initial_leaf_under_a_public_input_word() {
    prover::e2e::ensure_guest_built();
    let elf = std::fs::read(prover::e2e::guest_bin_dir().join("fib_input")).expect("fib_input elf");
    let mut run = runner::run_with_input(&elf, &5_u32.to_le_bytes(), 1_000_000).expect("run");
    let program = program_leaves(&run.tracer);
    let finals = memory_leaves(&run.tracer, FINAL);
    let address = run.input_len_addr + 4;
    let memory = &mut run.tracer.memory;
    let row = (0..memory.addr.len())
        .find(|&row| memory.role[row] == INITIAL && memory.addr[row] == address)
        .expect("the public input word");
    memory.multiplicity[row] = INITIAL;
    memory.value_0[row] = 7;
    memory.push(address, 0, 7, 0, 0, 0, FINAL, FINAL);
    let initial = memory_leaves(&run.tracer, INITIAL);
    run.tracer.merkle = MerkleTable::new();
    run.tracer.poseidon2 = Poseidon2Table::new();
    push_tree(&mut run.tracer, &program, PROGRAM);
    run.roots.initial_rw = push_tree(&mut run.tracer, &initial, INITIAL);
    push_tree(&mut run.tracer, &finals, FINAL);

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::LookupsDoNotCancel);
}

/// The fixture's tree builder agrees with the runner on an honest tree.
#[test]
fn test_rebuilt_program_tree_has_the_committed_root() {
    let mut run = guest_run();
    let committed = run.roots.program;
    let program = program_leaves(&run.tracer);

    let rebuilt = push_tree(&mut run.tracer, &program, PROGRAM);

    assert_eq!(rebuilt, committed);
}

#[rstest]
#[case::initial(INITIAL, |run: &RunResult| run.roots.initial_rw)]
#[case::last(FINAL, |run: &RunResult| run.roots.final_rw)]
fn test_a_rebuilt_memory_tree_has_the_committed_root(
    #[case] role: u32,
    #[case] committed: fn(&RunResult) -> Poseidon2Digest,
) {
    let mut run = guest_run();
    let leaves = memory_leaves(&run.tracer, role);

    let rebuilt = push_tree(&mut run.tracer, &leaves, role);

    assert_eq!(rebuilt, committed(&run));
}

/// The guest run is accepted with its three trees rebuilt by the fixture.
#[test]
fn test_full_proof_accepts_rebuilt_commitment_trees() {
    let mut run = guest_run();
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

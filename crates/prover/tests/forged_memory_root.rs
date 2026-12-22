//! The public final memory root must be the root of the memory the execution
//! leaves behind.

mod forgery;

use air::trace::{MerkleTable, Poseidon2Table};

use forgery::{
    FINAL, INITIAL, PROGRAM, Verdict, guest_run, memory_leaves, program_leaves, prove_and_verify,
    push_tree,
};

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

/// The fixture's tree builder agrees with the runner on an honest tree.
#[test]
fn test_rebuilt_program_tree_has_the_committed_root() {
    let mut run = guest_run();
    let committed = run.roots.program;
    let program = program_leaves(&run.tracer);

    let rebuilt = push_tree(&mut run.tracer, &program, PROGRAM);

    assert_eq!(rebuilt, committed);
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

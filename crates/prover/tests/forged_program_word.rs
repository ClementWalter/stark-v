//! An executed instruction must be a word of the committed program.
//!
//! Each test proves the guest with its last `addi` adding one more than the
//! committed immediate, which makes the public final register false. They
//! differ in how the forged program word reaches the `program_access` relation.
//!
//! The same run without a forgery is proven in `forged_access_chain`, and
//! with its trees rebuilt by the fixture in `forged_memory_root`.

mod forgery;

use air::poseidon2::poseidon2_traced_digest;
use air::trace::{MerkleTable, Poseidon2Table};

use forgery::{
    FINAL, INITIAL, Leaf, PROGRAM, Verdict, add_one_more, drop_one_fetch, guest_image, guest_run,
    leaf_digest, memory_leaves, merkle_row, program_leaves, prove_and_verify, push_tree,
};

/// A program row with `enabler = 0` opens no leaf and still emits its word.
#[test]
fn test_full_proof_rejects_a_program_word_emitted_by_a_disabled_row() {
    let mut run = guest_run();
    let pc = add_one_more(&mut run);
    let word = drop_one_fetch(&mut run.tracer, pc);
    let [opcode, rd, rs1, imm] = word;
    run.tracer
        .program
        .push_row(&[0, pc, opcode, rd, rs1, imm, 1]);

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::ConstraintsNotSatisfied);
}

/// Merkle rows whose parent claim no other row emits open any leaf under the program root.
#[test]
fn test_full_proof_rejects_a_program_word_opened_by_orphan_merkle_nodes() {
    let mut run = guest_run();
    let pc = add_one_more(&mut run);
    let word = drop_one_fetch(&mut run.tracer, pc);
    let [opcode, rd, rs1, imm] = word;
    run.tracer.program.push(pc, opcode, rd, rs1, imm, 1);
    for (index, pair) in [(pc, [opcode, rd]), (pc + 2, [rs1, imm])] {
        let children = pair.map(leaf_digest);
        let output = poseidon2_traced_digest(&mut run.tracer.poseidon2, children[0], children[1]);
        run.tracer.merkle.push_row(&merkle_row(
            1,
            index,
            air::MAX_TREE_HEIGHT - 1,
            children,
            output,
            [1, 1],
            PROGRAM,
        ));
    }

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::LookupsDoNotCancel);
}

/// Merkle rows with `enabler = 0` hash nothing and still emit leaf claims.
#[test]
fn test_full_proof_rejects_a_program_word_opened_by_disabled_merkle_rows() {
    let mut run = guest_run();
    let pc = add_one_more(&mut run);
    let word = drop_one_fetch(&mut run.tracer, pc);
    let [opcode, rd, rs1, imm] = word;
    run.tracer.program.push(pc, opcode, rd, rs1, imm, 1);
    for (index, pair) in [(pc, [opcode, rd]), (pc + 2, [rs1, imm])] {
        run.tracer.merkle.push_row(&merkle_row(
            0,
            index,
            air::MAX_TREE_HEIGHT - 1,
            pair.map(leaf_digest),
            [0; 16],
            [1, 1],
            PROGRAM,
        ));
    }

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::ConstraintsNotSatisfied);
}

/// The prover chooses the final memory tree, so it can hold the forged word
/// while the program root stays the honest one.
#[test]
fn test_full_proof_rejects_a_program_word_opened_from_the_final_memory_tree() {
    let mut run = guest_run();
    let pc = add_one_more(&mut run);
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
    let final_root = push_tree(&mut run.tracer, &finals, FINAL);
    run.roots.final_rw = final_root;
    run.tracer.program.push(pc, opcode, rd, rs1, imm, 1);

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::LookupsDoNotCancel);
}

/// The guest run is accepted with its memory trees rebuilt leaf by leaf.
#[test]
fn test_full_proof_accepts_memory_trees_that_list_the_image() {
    let mut run = guest_run();
    let image = guest_image();
    let program = program_leaves(&run.tracer);
    let initial = memory_leaves(&run.tracer, INITIAL).with_image(&image);
    let finals = memory_leaves(&run.tracer, FINAL).with_image(&image);
    run.tracer.merkle = MerkleTable::new();
    run.tracer.poseidon2 = Poseidon2Table::new();
    push_tree(&mut run.tracer, &program, PROGRAM);
    push_tree(&mut run.tracer, &initial, INITIAL);
    push_tree(&mut run.tracer, &finals, FINAL);

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::Accepted);
}

//! A program row must start on an instruction boundary.
//!
//! The committed program is a tree of decoded fields, four leaves per
//! instruction. A row two leaves further reads the end of one instruction and
//! the start of the next as one instruction.

mod forgery;

use air::trace::{MerkleTable, Poseidon2Table};

use forgery::{
    FINAL, INITIAL, PROGRAM, Verdict, guest_run, memory_leaves, program_leaves, prove_and_verify,
    push_tree,
};

/// Two consecutive instructions the guest never fetches lose their rows, and
/// one row opens the four leaves in the middle of them.
#[test]
fn test_full_proof_rejects_a_program_row_between_two_instructions() {
    let mut run = guest_run();
    let mut program = program_leaves(&run.tracer);
    let initial = memory_leaves(&run.tracer, INITIAL);
    let finals = memory_leaves(&run.tracer, FINAL);
    let table = &mut run.tracer.program;
    let first = (0..table.addr.len() - 1)
        .find(|&row| {
            table.addr[row + 1] == table.addr[row] + 4
                && table.multiplicity[row] == 0
                && table.multiplicity[row + 1] == 0
        })
        .expect("two consecutive instructions that are never fetched");
    let addr = table.addr[first];
    let straddling = [
        table.value_2[first],
        table.value_3[first],
        table.value_0[first + 1],
        table.value_1[first + 1],
    ];
    table.enabler[first] = 0;
    table.enabler[first + 1] = 0;
    for unopened in [addr, addr + 1, addr + 6, addr + 7] {
        program.get_mut(&unopened).expect("a program leaf").openings = 0;
    }
    let [opcode, a, b, c] = straddling;
    table.push(addr + 2, opcode, a, b, c, 0);
    run.tracer.merkle = MerkleTable::new();
    run.tracer.poseidon2 = Poseidon2Table::new();
    push_tree(&mut run.tracer, &program, PROGRAM);
    push_tree(&mut run.tracer, &initial, INITIAL);
    push_tree(&mut run.tracer, &finals, FINAL);

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::LookupsDoNotCancel);
}

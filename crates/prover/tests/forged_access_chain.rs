//! Every register and memory access must continue the one chain of earlier
//! accesses to its address.
//!
//! Each forgery detaches one access from that chain. The register and journal
//! forgeries then prove a public value the execution never produced. The load
//! and the COMMIT selector are only detached, and the initial memory word is
//! only moved in time. The last two tests prove the same runs without a
//! forgery.

mod forgery;

use air::trace::{Access, CLOCK_GAP_MAX_DELTA, MerkleTable, Poseidon2Table, access_timestamp};
use stwo::core::fields::m31::P;

use forgery::{
    FINAL, INITIAL, PROGRAM, Verdict, accessed_word, commit_guest_run, final_in_place_addi,
    guest_run, load_ending_its_word, memory_leaves, program_leaves, prove_and_verify, push_tree,
    trace_journal,
};

/// Clock-gap rows advance by a fixed step with no bound on where they start,
/// so enough of them wrap the field and hand a read back its own value.
#[test]
fn test_full_proof_rejects_a_register_read_closed_by_wrapping_clock_gaps() {
    let mut run = guest_run();
    let row = final_in_place_addi(&run);
    let table = &mut run.tracer.base_alu_imm;
    let register = table.rd_addr[row];
    let timestamp = access_timestamp(table.clock[row], 0);
    let honest_clock_prev = table.rs1_clock_prev[row];
    table.rs1_clock_prev[row] = (timestamp + P - P % CLOCK_GAP_MAX_DELTA) % P;
    table.rs1_prev_0[row] += 1;
    table.rs1_next_0[row] += 1;
    table.rd_value_0[row] += 1;
    table.rd_next_0[row] += 1;
    table.rd_clock_prev[row] = honest_clock_prev;
    let forged = table.rs1_next_0[row]
        | table.rs1_next_1[row] << 8
        | table.rs1_next_2[row] << 16
        | table.rs1_next_3[row] << 24;
    for step in 0..u64::from(P / CLOCK_GAP_MAX_DELTA) {
        let clock_prev =
            (u64::from(timestamp) + step * u64::from(CLOCK_GAP_MAX_DELTA)) % u64::from(P);
        run.tracer.clock_update.push(
            0,
            Access {
                addr: register,
                prev: forged,
                clock_prev: clock_prev as u32,
                next: forged,
            },
        );
    }
    run.final_regs[register as usize] += 1;

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::LookupsDoNotCancel);
}

/// A read whose previous clock is its own timestamp consumes its own emission,
/// so it can return a value the register never held.
#[test]
fn test_full_proof_rejects_a_register_read_linked_to_itself() {
    let mut run = guest_run();
    let row = final_in_place_addi(&run);
    let table = &mut run.tracer.base_alu_imm;
    let register = table.rd_addr[row] as usize;
    let honest_clock_prev = table.rs1_clock_prev[row];
    table.rs1_clock_prev[row] = access_timestamp(table.clock[row], 0);
    table.rs1_prev_0[row] += 1;
    table.rs1_next_0[row] += 1;
    table.rd_value_0[row] += 1;
    table.rd_next_0[row] += 1;
    table.rd_clock_prev[row] = honest_clock_prev;
    run.final_regs[register] += 1;

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::LookupsDoNotCancel);
}

/// A write whose previous clock is its own timestamp consumes its own emission,
/// so the register keeps the value it had before the instruction.
#[test]
fn test_full_proof_rejects_a_final_register_that_omits_its_last_write() {
    let mut run = guest_run();
    let row = final_in_place_addi(&run);
    let table = &mut run.tracer.base_alu_imm;
    let register = table.rd_addr[row] as usize;
    table.rd_clock_prev[row] = access_timestamp(table.clock[row], 1);
    // The chain ends at the read, the access before the detached write.
    run.tracer.reg_clock[register] = access_timestamp(table.clock[row], 0);
    table.rd_prev_0[row] = table.rd_next_0[row];
    table.rd_prev_1[row] = table.rd_next_1[row];
    table.rd_prev_2[row] = table.rd_next_2[row];
    table.rd_prev_3[row] = table.rd_next_3[row];
    run.final_regs[register] = table.rs1_next_0[row]
        | table.rs1_next_1[row] << 8
        | table.rs1_next_2[row] << 16
        | table.rs1_next_3[row] << 24;

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::LookupsDoNotCancel);
}

/// The COMMIT argument read consumes its own emission, so the journal absorbs
/// a word that `a0` never held.
#[test]
fn test_full_proof_rejects_a_committed_word_the_register_never_held() {
    let mut run = commit_guest_run();
    let program = program_leaves(&run.tracer);
    let initial = memory_leaves(&run.tracer, INITIAL);
    let finals = memory_leaves(&run.tracer, FINAL);
    run.tracer.merkle = MerkleTable::new();
    run.tracer.poseidon2 = Poseidon2Table::new();
    push_tree(&mut run.tracer, &program, PROGRAM);
    push_tree(&mut run.tracer, &initial, INITIAL);
    push_tree(&mut run.tracer, &finals, FINAL);
    let commit = &mut run.tracer.commit;
    let honest_clock_prev = commit.argument_clock_prev[0];
    let ecall_pc = commit.pc[0];
    commit.argument_clock_prev[0] = access_timestamp(commit.clock[0], 1);
    commit.argument_prev[0] ^= 1;
    commit.argument_next[0] ^= 1;
    trace_journal(&mut run);
    // The `lui a0` after the ECALL takes over the link the read left unused.
    let lui = &mut run.tracer.lui;
    let next_access = (0..lui.pc.len())
        .find(|&row| lui.pc[row] == ecall_pc + 4 && lui.rd_addr[row] == 10)
        .expect("the `lui a0` that follows the ECALL");
    lui.rd_clock_prev[next_access] = honest_clock_prev;

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::LookupsDoNotCancel);
}

/// The COMMIT selector read consumes its own emission, so the row no longer
/// shows that `a7` held the COMMIT identifier.
#[test]
fn test_full_proof_rejects_a_commit_selector_linked_to_itself() {
    let mut run = commit_guest_run();
    let commit = &mut run.tracer.commit;
    let selector = commit.selector_addr[0] as usize;
    let honest_clock_prev = commit.selector_clock_prev[0];
    commit.selector_clock_prev[0] = access_timestamp(commit.clock[0], 0);
    // No later instruction touches `a7`: the public end of its chain takes
    // over the link the read left unused.
    run.tracer.reg_clock[selector] = honest_clock_prev;

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::LookupsDoNotCancel);
}

/// A load whose previous clock is its own timestamp consumes its own emission,
/// so the word it returns need not be the one in memory.
#[test]
fn test_full_proof_rejects_a_load_linked_to_itself() {
    let mut run = guest_run();
    let (load, last) = load_ending_its_word(&run);
    let table = &mut run.tracer.load_store;
    let honest_clock_prev = table.source_clock_prev[load];
    table.source_clock_prev[load] = access_timestamp(table.clock[load], 1);
    // The final word takes over the link the load left unused.
    run.tracer.memory.clock[last] = honest_clock_prev;

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::LookupsDoNotCancel);
}

/// The initial word of a memory address may carry any clock, so it can join
/// the chain of its address after the execution has started.
#[test]
fn test_full_proof_rejects_an_initial_memory_word_dated_after_the_start() {
    let mut run = guest_run();
    let table = &run.tracer.load_store;
    let first_touch = (0..table.clock.len())
        .find(|&row| {
            let stores =
                table.opcode_sb_flag[row] + table.opcode_sh_flag[row] + table.opcode_sw_flag[row];
            let clock_prev = if stores == 1 {
                table.destination_clock_prev[row]
            } else {
                table.source_clock_prev[row]
            };
            clock_prev == 0 && table.clock[row] > 0
        })
        .expect("a first load or store of a memory word after clock 0");
    let address = accessed_word(&run, first_touch);
    let table = &mut run.tracer.load_store;
    if table.opcode_sb_flag[first_touch]
        + table.opcode_sh_flag[first_touch]
        + table.opcode_sw_flag[first_touch]
        == 1
    {
        table.destination_clock_prev[first_touch] = 1;
    } else {
        table.source_clock_prev[first_touch] = 1;
    }
    let memory = &mut run.tracer.memory;
    let initial_word = (0..memory.addr.len())
        .find(|&row| memory.addr[row] == address && memory.multiplicity[row] == INITIAL)
        .expect("the initial word of the touched address");
    memory.clock[initial_word] = 1;

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::ConstraintsNotSatisfied);
}

/// The guest run the register forgeries start from is accepted as it is.
#[test]
fn test_full_proof_accepts_the_guest_run() {
    let run = guest_run();

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::Accepted);
}

/// The COMMIT guest is accepted once the fixture has traced its trees and
/// its journal permutation again.
#[test]
fn test_full_proof_accepts_the_commit_guest_with_retraced_permutations() {
    let mut run = commit_guest_run();
    let program = program_leaves(&run.tracer);
    let initial = memory_leaves(&run.tracer, INITIAL);
    let finals = memory_leaves(&run.tracer, FINAL);
    run.tracer.merkle = MerkleTable::new();
    run.tracer.poseidon2 = Poseidon2Table::new();
    push_tree(&mut run.tracer, &program, PROGRAM);
    push_tree(&mut run.tracer, &initial, INITIAL);
    push_tree(&mut run.tracer, &finals, FINAL);
    trace_journal(&mut run);

    let verdict = prove_and_verify(run);

    assert_eq!(verdict, Verdict::Accepted);
}

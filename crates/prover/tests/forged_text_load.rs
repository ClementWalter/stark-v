//! The memory trees hold the code, so a load from the code region is proven
//! with the instruction word and with nothing else. The program tree alone
//! supplies the instructions, so a store there changes no instruction.

mod forgery;

use air::trace::{MerkleTable, Poseidon2Table};
use prover::PublicData;
use prover::e2e::{patchable_guest_elf, with_instruction};
use prover::program_binding::{ProgramBindingError, check_entry};
use rstest::rstest;
use runner::{
    Cpu, DecodedInst, Opcode, ProgramCommitment, RunResult, Tracer, execute, load_elf, run,
};

use forgery::{
    FINAL, INITIAL, Leaf, PROGRAM, Verdict, memory_leaves, program_leaves, prove_and_verify,
    push_tree,
};

/// `lw gp, 0x400(x0)`, which reads the first instruction of the guest.
const LOAD_CODE: u32 = 0x4000_2183;
/// `addi gp, x0, 0`
const CLEAR_GP: u32 = 0x0000_0193;
const CODE_ADDRESS: u32 = 0x400;

/// Address of the instruction that the fixtures replace.
fn patched_pc() -> u32 {
    load_elf(&patchable_guest_elf())
        .expect("guest ELF loads")
        .entry
        + 4
}

fn guest_with(word: u32) -> Vec<u8> {
    with_instruction(&patchable_guest_elf(), patched_pc(), word)
}

/// Leaves of the code region in the memory trees of a forged run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Code {
    /// The instruction words of the ELF.
    Committed,
    /// Zeros, which agree with the forged load.
    Zeroed,
}

/// Executes the guest whose second instruction is `word` on a memory that is
/// zero in the code region, and gives the accesses to it zero rows.
///
/// A load of zero from the code region leaves the machine where `CLEAR_GP`
/// does, so the run of that guest gives the rest of the witness.
fn run_on_zeroed_code(word: u32, leaves: Code) -> RunResult {
    let mut run = run(&guest_with(CLEAR_GP), 1_000_000).expect("guest halts");
    let code = load_elf(&guest_with(word)).expect("guest ELF loads");
    let mut zeroed = load_elf(&guest_with(word)).expect("guest ELF loads").memory;
    for address in (code.text_base..code.text_end).step_by(4) {
        zeroed.write_u32(address, 0);
    }
    let mut cpu = Cpu::new(code.entry, code.sp, code.gp);
    let mut tracer = Tracer::default();
    for _ in 0..run.cycles {
        let inst = DecodedInst::decode(code.memory.read_u32(cpu.pc)).expect("an instruction");
        tracer.clock += 1;
        execute(&mut cpu, &mut zeroed, &inst, &mut tracer).expect("the instruction executes");
    }
    std::mem::swap(&mut tracer.program, &mut run.tracer.program);
    std::mem::swap(&mut tracer.memory, &mut run.tracer.memory);
    if word == LOAD_CODE {
        let program = &mut tracer.program;
        let row = (0..program.addr.len())
            .find(|&row| program.addr[row] == patched_pc())
            .expect("the patched instruction");
        program.value_0[row] = Opcode::Lw as u32;
        program.value_1[row] = 0;
        program.value_2[row] = 3;
        program.value_3[row] = CODE_ADDRESS;
    }
    if let Some(&clock) = tracer.mem_clock.get(&CODE_ADDRESS) {
        let memory = &mut tracer.memory;
        memory.push(CODE_ADDRESS, 0, 0, 0, 0, 0, INITIAL, INITIAL);
        memory.push(CODE_ADDRESS, clock, 0, 0, 0, 0, FINAL, FINAL);
    }
    let program = program_leaves(&tracer);
    let mut initial = memory_leaves(&tracer, INITIAL);
    let mut finals = memory_leaves(&tracer, FINAL);
    if leaves == Code::Committed {
        let is_data = |address| (code.data_base..code.data_end).contains(&address);
        for address in code.memory.keys().filter(|address| !is_data(*address)) {
            for tree in [&mut initial, &mut finals] {
                let leaf = tree.entry(address).or_insert(Leaf {
                    value: 0,
                    openings: 0,
                });
                leaf.value = u32::from(code.memory.read_u8(address));
            }
        }
    }
    tracer.merkle = MerkleTable::new();
    tracer.poseidon2 = Poseidon2Table::new();
    run.roots.program = push_tree(&mut tracer, &program, PROGRAM);
    run.roots.initial_rw = push_tree(&mut tracer, &initial, INITIAL);
    run.roots.final_rw = push_tree(&mut tracer, &finals, FINAL);
    run.final_regs = cpu.regs();
    run.tracer = tracer;
    run
}

#[test]
fn test_full_proof_rejects_a_load_of_zero_from_committed_code() {
    let verdict = prove_and_verify(run_on_zeroed_code(LOAD_CODE, Code::Committed));
    assert_eq!(verdict, Verdict::LookupsDoNotCancel);
}

/// The replayed witness is sound when the guest leaves the code alone.
#[test]
fn test_full_proof_accepts_the_replay_without_a_load() {
    let verdict = prove_and_verify(run_on_zeroed_code(CLEAR_GP, Code::Committed));
    assert_eq!(verdict, Verdict::Accepted);
}

/// Address of the first instruction after the two that start with `gp`.
const LATER_INSTRUCTION: u32 = 0x408;
/// `sw x0, 0x408(x0)`
const STORE_INTO_CODE: u32 = 0x4000_2423;
const NOP: u32 = 0x0000_0013;

/// The run of a guest that clears its next instruction in data memory. The
/// runner refuses the store, and the machine goes on as after a `NOP`.
fn run_with_a_store_into_code() -> RunResult {
    let mut run = run(&guest_with(NOP), 1_000_000).expect("guest halts");
    let code = load_elf(&guest_with(STORE_INTO_CODE)).expect("guest ELF loads");
    let mut memory = load_elf(&guest_with(STORE_INTO_CODE))
        .expect("guest ELF loads")
        .memory;
    let mut cpu = Cpu::new(code.entry, code.sp, code.gp);
    let mut tracer = Tracer::default();
    for _ in 0..run.cycles {
        let inst = DecodedInst::decode(code.memory.read_u32(cpu.pc)).expect("an instruction");
        tracer.clock += 1;
        execute(&mut cpu, &mut memory, &inst, &mut tracer).expect("the instruction executes");
    }
    std::mem::swap(&mut tracer.program, &mut run.tracer.program);
    std::mem::swap(&mut tracer.memory, &mut run.tracer.memory);
    let program = &mut tracer.program;
    let row = (0..program.addr.len())
        .find(|&row| program.addr[row] == patched_pc())
        .expect("the patched instruction");
    program.value_0[row] = Opcode::Sw as u32;
    program.value_1[row] = 0;
    program.value_2[row] = 0;
    program.value_3[row] = LATER_INSTRUCTION;
    let [a, b, c, d] = code
        .memory
        .read_u32(LATER_INSTRUCTION)
        .to_le_bytes()
        .map(u32::from);
    let clock = tracer.mem_clock[&LATER_INSTRUCTION];
    let table = &mut tracer.memory;
    table.push(LATER_INSTRUCTION, 0, a, b, c, d, INITIAL, INITIAL);
    table.push(LATER_INSTRUCTION, clock, 0, 0, 0, 0, FINAL, FINAL);
    let program = program_leaves(&tracer);
    let mut initial = memory_leaves(&tracer, INITIAL);
    let mut finals = memory_leaves(&tracer, FINAL);
    for address in code.memory.keys() {
        let value = u32::from(code.memory.read_u8(address));
        for tree in [&mut initial, &mut finals] {
            tree.entry(address).or_insert(Leaf { value, openings: 0 });
        }
    }
    tracer.merkle = MerkleTable::new();
    tracer.poseidon2 = Poseidon2Table::new();
    run.roots.program = push_tree(&mut tracer, &program, PROGRAM);
    run.roots.initial_rw = push_tree(&mut tracer, &initial, INITIAL);
    run.roots.final_rw = push_tree(&mut tracer, &finals, FINAL);
    run.final_regs = cpu.regs();
    run.tracer = tracer;
    run
}

/// The cleared instruction still executes: the run ends in its halt state.
#[test]
fn a_store_into_the_code_changes_no_instruction() {
    let program =
        ProgramCommitment::from_elf(&guest_with(STORE_INTO_CODE)).expect("guest ELF is a program");
    let run = run_with_a_store_into_code();
    assert!(program.is_self_loop(run.final_pc, &run.final_regs));
}

#[test]
fn a_store_into_the_code_starts_from_the_initial_memory_of_the_elf() {
    let program =
        ProgramCommitment::from_elf(&guest_with(STORE_INTO_CODE)).expect("guest ELF is a program");
    let data = PublicData::new(&run_with_a_store_into_code()).expect("run has public data");
    assert_eq!(check_entry(&program, &data), Ok(()));
}

#[test]
fn test_full_proof_accepts_a_store_into_the_code() {
    let verdict = prove_and_verify(run_with_a_store_into_code());
    assert_eq!(verdict, Verdict::Accepted);
}

#[test]
fn test_full_proof_accepts_a_guest_that_reads_its_code() {
    let run = run(&guest_with(LOAD_CODE), 1_000_000).expect("guest halts");
    assert_eq!(prove_and_verify(run), Verdict::Accepted);
}

/// A verifier derives the initial memory from the ELF, so it refuses a run
/// whose code region is zero.
#[rstest]
#[case::committed(Code::Committed, Ok(()))]
#[case::zeroed(Code::Zeroed, Err(ProgramBindingError::InitialMemory))]
fn only_the_committed_code_is_the_initial_memory(
    #[case] leaves: Code,
    #[case] expected: Result<(), ProgramBindingError>,
) {
    let program =
        ProgramCommitment::from_elf(&guest_with(LOAD_CODE)).expect("guest ELF is a program");
    let data =
        PublicData::new(&run_on_zeroed_code(LOAD_CODE, leaves)).expect("run has public data");
    assert_eq!(check_entry(&program, &data), expected);
}

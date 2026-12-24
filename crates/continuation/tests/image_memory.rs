//! A guest reads any word the ELF loads, and zero everywhere else, and the
//! verifier derives the same memory from the ELF.

use continuation::{prove_segments, verify_execution};
use prover::e2e::{guest_loading, with_instruction};
use prover::{PcsConfig, preprocess};
use rstest::rstest;
use runner::{ProgramCommitment, RunResult, load_elf, run, run_segments_with_input};

// Page and offset of one word per region. No segment covers the gap or the heap.
const CODE: (u32, i32) = (0, 0x400);
const GAP: (u32, i32) = (0x1ef, 0);
const DATA: (u32, i32) = (0x200, 0);
const HEAP: (u32, i32) = (0x280, 0);

/// The word that holds the last loaded data byte.
fn last_data_word() -> (u32, i32) {
    let end = load_elf(&guest_loading(0x200, 0))
        .expect("guest ELF loads")
        .data_end;
    let offset = ((end - 1) & !3) - (DATA.0 << 12);
    (
        DATA.0,
        i32::try_from(offset).expect("the data fits one page"),
    )
}

fn run_loading((page, offset): (u32, i32)) -> RunResult {
    run(&guest_loading(page, offset), 1_000_000).expect("guest halts")
}

/// The middle and last segments read the same text word. Only the first
/// segment commits that word without opening it.
#[test]
fn opening_a_code_word_preserves_both_segment_boundaries() {
    let elf = guest_loading(CODE.0, CODE.1);
    let entry = load_elf(&elf).expect("guest ELF loads").entry;
    // lw x4, 0x400(x0) followed by the self-loop sentinel.
    let elf = with_instruction(&elf, entry + 16, 0x4000_2203);
    let elf = with_instruction(&elf, entry + 20, 0x0000_006f);
    let address = CODE.1 as u32;
    let code = load_elf(&elf)
        .expect("guest ELF loads")
        .memory
        .read_u32(address);
    let segments = run_segments_with_input(&elf, &[], Some(2), 10).expect("guest halts");
    let [first, middle, last] = segments.as_slice() else {
        panic!("expected three segments");
    };
    assert_eq!(
        (
            first.tracer.mem_clock.contains_key(&address),
            middle.tracer.mem_clock.contains_key(&address),
            last.tracer.mem_clock.contains_key(&address),
            middle.final_regs[3],
            last.final_regs[4],
            first.roots.final_rw,
            middle.roots.final_rw,
        ),
        (
            false,
            true,
            true,
            code,
            code,
            middle.roots.initial_rw,
            last.roots.initial_rw
        )
    );
}

#[rstest]
#[case::code(CODE)]
#[case::gap(GAP)]
#[case::data(DATA)]
#[case::last_data_word(last_data_word())]
#[case::heap(HEAP)]
fn a_load_returns_the_word_of_the_image(#[case] address: (u32, i32)) {
    let image = load_elf(&guest_loading(address.0, address.1))
        .expect("guest ELF loads")
        .memory;
    let word = image.read_u32((address.0 << 12).wrapping_add_signed(address.1));
    assert_eq!(run_loading(address).final_regs[3], word);
}

#[rstest]
#[case::code(CODE)]
#[case::gap(GAP)]
#[case::data(DATA)]
#[case::last_data_word(last_data_word())]
#[case::heap(HEAP)]
fn a_proven_load_is_accepted_for_its_elf(#[case] address: (u32, i32)) {
    let config = PcsConfig::default();
    let preprocessing = preprocess(config);
    let program = ProgramCommitment::from_elf(&guest_loading(address.0, address.1))
        .expect("guest ELF is a program");
    let run = run_loading(address);
    let halt_flag = run.halt_flag.clone();
    let proofs = prove_segments(vec![run], config, &preprocessing).expect("segment proves");
    let result = verify_execution(proofs, halt_flag.as_ref(), &program, config, &preprocessing);
    assert!(result.is_ok(), "{result:?}");
}

//! The length word of the input comes from the public input alone. A value that
//! the ELF loads there reaches neither the guest nor the initial memory tree.

use continuation::{ContinuationError, prove_segments, verify_execution};
use prover::e2e::{ensure_guest_built, guest_bin_dir};
use prover::program_binding::{ProgramBindingError, check_entry};
use prover::{PcsConfig, PublicData, preprocess};
use rstest::rstest;
use runner::{ProgramCommitment, RunResult, load_elf, run_with_input};

const INPUT: [u8; 5] = [7; 5];
/// File offsets of four bytes of the ELF identification: its magic number,
/// which is not zero, and its padding, which is.
const MAGIC: u32 = 0;
const PADDING: u32 = 8;

/// `input_len_echo`, which outputs its input length, with the segment that
/// maps the file header moved onto the length word. The segment loads the four
/// bytes at `offset` of the file.
fn elf_loading_the_length_word(offset: u32) -> Vec<u8> {
    const HEADER_SIZE: usize = 32;
    const LOAD: u32 = 1;

    ensure_guest_built();
    let mut elf = std::fs::read(guest_bin_dir().join("input_len_echo")).expect("guest ELF");
    let length_address = load_elf(&elf).expect("guest ELF loads").input_len_addr;
    let word =
        |elf: &[u8], at: usize| u32::from_le_bytes(elf[at..at + 4].try_into().expect("four bytes"));
    let headers = word(&elf, 28) as usize;
    let header = (headers..)
        .step_by(HEADER_SIZE)
        .take(usize::from(elf[44]))
        .find(|&at| word(&elf, at) == LOAD && word(&elf, at + 8) == 0)
        .expect("a segment maps the file header");
    // Fields: type, offset, virtual address, physical address, sizes.
    let fields = [LOAD, offset, length_address, length_address, 4, 4];
    for (at, field) in (header..).step_by(4).zip(fields) {
        elf[at..at + 4].copy_from_slice(&field.to_le_bytes());
    }
    elf
}

fn program(offset: u32) -> ProgramCommitment {
    ProgramCommitment::from_elf(&elf_loading_the_length_word(offset))
        .expect("guest ELF is a program")
}

fn run() -> RunResult {
    run_with_input(&elf_loading_the_length_word(MAGIC), &INPUT, 1_000_000).expect("guest halts")
}

#[rstest]
#[case::magic_number(MAGIC, 0x464c_457f)]
#[case::padding(PADDING, 0)]
fn the_elf_loads_the_length_word(#[case] offset: u32, #[case] expected: u32) {
    let loaded = load_elf(&elf_loading_the_length_word(offset)).expect("guest ELF loads");
    assert_eq!(loaded.memory.read_u32(loaded.input_len_addr), expected);
}

#[test]
fn the_initial_memory_does_not_depend_on_the_loaded_length_word() {
    assert_eq!(
        program(MAGIC).initial_rw_root,
        program(PADDING).initial_rw_root
    );
}

#[test]
fn the_guest_reads_the_length_of_the_public_input() {
    let output = run().output.expect("the guest has an output");
    assert_eq!(output, [5]);
}

#[test]
fn a_proof_with_the_public_length_is_accepted() {
    let config = PcsConfig::default();
    let preprocessing = preprocess(config);
    let run = run();
    let halt_flag = run.halt_flag.clone();
    let proofs = prove_segments(vec![run], config, &preprocessing).expect("segment proves");
    let result: Result<_, ContinuationError> = verify_execution(
        proofs,
        halt_flag.as_ref(),
        &program(MAGIC),
        config,
        &preprocessing,
    );
    assert!(result.is_ok(), "{result:?}");
}

/// A prover cannot leave the length word to the memory tree, or claim the one
/// that the ELF loads.
#[rstest]
#[case::no_length_word(|data: &mut PublicData| {
    data.io_entries.input_len = 0;
    data.io_entries.input_words.clear();
})]
#[case::loaded_length_word(|data: &mut PublicData| {
    data.io_entries.input_len = 0x464c_457f;
    data.io_entries.input_words[0] = 0x464c_457f;
})]
fn a_claim_without_the_public_length_is_refused(#[case] change: fn(&mut PublicData)) {
    let mut data = PublicData::new(&run()).expect("run has public data");
    change(&mut data);
    assert_eq!(
        check_entry(&program(MAGIC), &data),
        Err(ProgramBindingError::InputShape)
    );
}

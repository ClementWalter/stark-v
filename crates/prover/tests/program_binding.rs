//! Public data is accepted only for the program it claims to have executed.

use prover::PublicData;
use prover::e2e::{ensure_guest_built, guest_bin_dir, without_halt_flag_store};
use prover::program_binding::{
    HaltState, ProgramBindingError, check_entry, check_execution, check_halt, check_output,
};
use prover::public_data::OutputWord;
use rstest::{fixture, rstest};
use runner::{ProgramCommitment, RunResult, run_segments_with_input, run_with_input};

fn guest_elf(name: &str) -> Vec<u8> {
    ensure_guest_built();
    std::fs::read(guest_bin_dir().join(name)).expect("guest ELF is built")
}

fn public_data(name: &str, input: &[u8]) -> PublicData {
    let run = run_with_input(&guest_elf(name), input, 10_000_000).expect("guest halts");
    PublicData::new(&run).expect("run has public data")
}

fn commitment(name: &str) -> ProgramCommitment {
    ProgramCommitment::from_elf(&guest_elf(name)).expect("guest ELF is a program")
}

/// An honest execution whose input ends inside a word.
#[fixture]
fn honest() -> (ProgramCommitment, PublicData) {
    (
        commitment("fib_input"),
        public_data("fib_input", &[5, 0, 0, 0, 7]),
    )
}

#[rstest]
#[case::no_input("base_alu_reg_output", &[])]
#[case::static_data("sha2", &[])]
#[case::heap("heap_vec", &[])]
#[case::input("fib_input", &[5, 0, 0, 0])]
#[case::other_input("fib_input", &[10, 0, 0, 0])]
#[case::longer_input("fib_input", &[10, 0, 0, 0, 1, 2, 3])]
fn an_execution_starts_from_its_program(#[case] name: &str, #[case] input: &[u8]) {
    assert_eq!(
        check_entry(&commitment(name), &public_data(name, input)),
        Ok(())
    );
}

#[rstest]
#[case::no_input("base_alu_reg_output", &[])]
#[case::input("fib_input", &[5, 0, 0, 0])]
fn an_execution_fills_the_output_buffer(#[case] name: &str, #[case] input: &[u8]) {
    let data = public_data(name, input);
    assert_eq!(check_output(&commitment(name), &data.io_entries), Ok(()));
}

#[rstest]
#[case::program_root(|data: &mut PublicData| data.program_root.as_mut().unwrap()[7] ^= 1, ProgramBindingError::ProgramRoot)]
#[case::missing_program_root(|data: &mut PublicData| data.program_root = None, ProgramBindingError::ProgramRoot)]
#[case::initial_memory(|data: &mut PublicData| data.initial_rw_root.as_mut().unwrap()[0] ^= 1, ProgramBindingError::InitialMemory)]
#[case::missing_initial_memory(|data: &mut PublicData| data.initial_rw_root = None, ProgramBindingError::InitialMemory)]
#[case::initial_pc(|data: &mut PublicData| data.initial_pc += 4, ProgramBindingError::InitialPc)]
#[case::zero_register(|data: &mut PublicData| data.initial_regs[0] = 1, ProgramBindingError::InitialRegisters)]
#[case::register(|data: &mut PublicData| data.initial_regs[10] = 1, ProgramBindingError::InitialRegisters)]
#[case::journal(|data: &mut PublicData| data.initial_public_io_state[3] = 1, ProgramBindingError::InitialPublicIoState)]
#[case::input_address(|data: &mut PublicData| data.io_entries.input_len_addr += 4, ProgramBindingError::InputAddress)]
#[case::input_length(|data: &mut PublicData| data.io_entries.input_len += 4, ProgramBindingError::InputShape)]
#[case::extra_input_word(|data: &mut PublicData| data.io_entries.input_words.push(1), ProgramBindingError::InputShape)]
#[case::input_tail(|data: &mut PublicData| data.io_entries.input_words[2] |= 1 << 8, ProgramBindingError::InputShape)]
#[case::input_beyond_buffer(|data: &mut PublicData| {
    data.io_entries.input_words = runner::public_input_words(&[0; 0x20_0000]);
    data.io_entries.input_len = 0x20_0000;
}, ProgramBindingError::InputShape)]
#[case::length_word(|data: &mut PublicData| data.io_entries.input_words[0] = 4, ProgramBindingError::InputShape)]
#[case::no_length_word(|data: &mut PublicData| {
    data.io_entries.input_len = 0;
    data.io_entries.input_words.clear();
}, ProgramBindingError::InputShape)]
fn a_changed_entry_field_is_rejected(
    honest: (ProgramCommitment, PublicData),
    #[case] change: fn(&mut PublicData),
    #[case] expected: ProgramBindingError,
) {
    let (program, mut data) = honest;
    change(&mut data);
    assert_eq!(check_entry(&program, &data), Err(expected));
}

#[rstest]
#[case::length_address(|data: &mut PublicData| data.io_entries.output_len_addr += 4, ProgramBindingError::OutputAddress)]
#[case::data_address(|data: &mut PublicData| data.io_entries.output_data_addr += 4, ProgramBindingError::OutputAddress)]
#[case::length(|data: &mut PublicData| data.io_entries.output_len -= 1, ProgramBindingError::OutputShape)]
#[case::length_beyond_buffer(|data: &mut PublicData| data.io_entries.output_len = u32::MAX, ProgramBindingError::OutputShape)]
#[case::length_word(|data: &mut PublicData| data.io_entries.output_words[0].value += 1, ProgramBindingError::OutputShape)]
#[case::length_word_address(|data: &mut PublicData| data.io_entries.output_words[0].addr += 4, ProgramBindingError::OutputShape)]
#[case::no_words(|data: &mut PublicData| data.io_entries.output_words.clear(), ProgramBindingError::OutputShape)]
#[case::missing_data_word(|data: &mut PublicData| data.io_entries.output_words.truncate(1), ProgramBindingError::OutputShape)]
#[case::repeated_data_word(|data: &mut PublicData| {
    let last = data.io_entries.output_words.last().unwrap().clone();
    data.io_entries.output_words.push(last);
}, ProgramBindingError::OutputShape)]
#[case::data_word_address(|data: &mut PublicData| data.io_entries.output_words[1].addr += 4, ProgramBindingError::OutputShape)]
fn a_changed_output_field_is_rejected(
    honest: (ProgramCommitment, PublicData),
    #[case] change: fn(&mut PublicData),
    #[case] expected: ProgramBindingError,
) {
    let (program, mut data) = honest;
    change(&mut data);
    assert_eq!(check_output(&program, &data.io_entries), Err(expected));
}

/// The words and the length agree, so the size of the buffer alone decides.
#[rstest]
#[case::full(0, Ok(()))]
#[case::one_word_more(air::WORD_BYTES, Err(ProgramBindingError::OutputShape))]
fn an_output_fits_in_its_buffer(
    honest: (ProgramCommitment, PublicData),
    #[case] excess: u32,
    #[case] expected: Result<(), ProgramBindingError>,
) {
    let (program, mut data) = honest;
    let start = program.io.output_data_addr;
    let end = program.io.output_end_addr + excess;
    let io = &mut data.io_entries;
    io.output_len = end - start;
    io.output_words.truncate(1);
    io.output_words[0].value = io.output_len;
    io.output_words.extend(
        (start..end)
            .step_by(air::WORD_BYTES as usize)
            .map(|addr| OutputWord {
                addr,
                value: 0,
                clock: 0,
            }),
    );
    assert_eq!(check_output(&program, io), expected);
}

#[test]
fn another_program_is_rejected() {
    assert_eq!(
        check_entry(
            &commitment("base_alu_reg_output"),
            &public_data("lui_output", &[])
        ),
        Err(ProgramBindingError::ProgramRoot)
    );
}

const SUCCESS: HaltState = HaltState {
    flag_raised: true,
    self_loop: true,
};

const PANIC: HaltState = HaltState {
    flag_raised: false,
    self_loop: true,
};

fn run_elf(elf: &[u8]) -> RunResult {
    run_with_input(elf, &[], 100_000_000).expect("guest halts")
}

/// Every guest that returns an output ends with the flag up, on a self-loop.
#[rstest]
#[case::auipc_output("auipc_output")]
#[case::base_alu_imm_output("base_alu_imm_output")]
#[case::base_alu_reg_output("base_alu_reg_output")]
#[case::branch("branch")]
#[case::branch_eq_output("branch_eq_output")]
#[case::branch_lt_output("branch_lt_output")]
#[case::commit_once("commit_once")]
#[case::commit_twice("commit_twice")]
#[case::constant("constant")]
#[case::ecdsa("ecdsa")]
#[case::factorial("factorial")]
#[case::fib("fib")]
#[case::fib_input("fib_input")]
#[case::heap_vec("heap_vec")]
#[case::input_len_echo("input_len_echo")]
#[case::jal_output("jal_output")]
#[case::jalr_output("jalr_output")]
#[case::keccak("keccak")]
#[case::keccak_input("keccak_input")]
#[case::load_merge("load_merge")]
#[case::load_store_output("load_store_output")]
#[case::long_run("long_run")]
#[case::lt_imm_output("lt_imm_output")]
#[case::lt_reg_output("lt_reg_output")]
#[case::lui_output("lui_output")]
#[case::max_div("max_div")]
#[case::max_mul("max_mul")]
#[case::memory("memory")]
#[case::mul_output("mul_output")]
#[case::mul_output_many("mul_output_many")]
#[case::muldiv("muldiv")]
#[case::mulhu_alias("mulhu_alias")]
#[case::mulhu_no_alias("mulhu_no_alias")]
#[case::mulhu_output_many("mulhu_output_many")]
#[case::sha2("sha2")]
#[case::sha2_input("sha2_input")]
#[case::shifts_imm_output("shifts_imm_output")]
#[case::shifts_reg_output("shifts_reg_output")]
fn an_output_guest_ends_in_success(#[case] name: &str) {
    let run = run_elf(&guest_elf(name));
    assert_eq!(
        check_halt(
            &commitment(name),
            &PublicData::new(&run).expect("run has public data"),
            run.halt_flag.as_ref()
        ),
        Ok(SUCCESS)
    );
}

#[test]
fn a_panicking_guest_ends_in_a_bare_loop() {
    let elf = without_halt_flag_store(&guest_elf("lui_output"));
    let run = run_elf(&elf);
    let program = ProgramCommitment::from_elf(&elf).expect("patched ELF is a program");
    assert_eq!(
        check_halt(
            &program,
            &PublicData::new(&run).expect("run has public data"),
            run.halt_flag.as_ref()
        ),
        Ok(PANIC)
    );
}

#[test]
fn a_run_stopped_before_the_flag_store_is_rejected() {
    let run = run_elf(&without_halt_flag_store(&guest_elf("lui_output")));
    assert_eq!(
        check_halt(
            &commitment("lui_output"),
            &PublicData::new(&run).expect("run has public data"),
            run.halt_flag.as_ref()
        ),
        Err(ProgramBindingError::NotHalted)
    );
}

#[rstest]
#[case::missing_opening(|_: &mut PublicData, flag: &mut Option<runner::WordOpening>| *flag = None)]
#[case::zero_flag(|_: &mut PublicData, flag: &mut Option<runner::WordOpening>| flag.as_mut().unwrap().value = 0)]
#[case::other_value(|_: &mut PublicData, flag: &mut Option<runner::WordOpening>| flag.as_mut().unwrap().value = 2)]
#[case::other_memory(|data: &mut PublicData, _: &mut Option<runner::WordOpening>| data.final_rw_root.as_mut().unwrap()[0] ^= 1)]
#[case::missing_memory(|data: &mut PublicData, _: &mut Option<runner::WordOpening>| data.final_rw_root = None)]
fn a_flag_that_does_not_open_is_not_raised(
    #[case] change: fn(&mut PublicData, &mut Option<runner::WordOpening>),
) {
    let run = run_elf(&guest_elf("lui_output"));
    let (mut data, mut flag) = (
        PublicData::new(&run).expect("run has public data"),
        run.halt_flag.clone(),
    );
    change(&mut data, &mut flag);
    assert_eq!(
        check_halt(&commitment("lui_output"), &data, flag.as_ref()),
        Ok(PANIC)
    );
}

#[rstest]
#[case::outside_the_program(|_: &mut PublicData| 0x0020_0000)]
#[case::misaligned(|data: &mut PublicData| data.final_pc + 2)]
#[case::not_a_loop(|data: &mut PublicData| data.initial_pc)]
fn a_final_pc_that_can_move_is_not_halted(#[case] final_pc: fn(&mut PublicData) -> u32) {
    let mut data = public_data("lui_output", &[]);
    data.final_pc = final_pc(&mut data);
    assert_eq!(
        check_halt(&commitment("lui_output"), &data, None),
        Err(ProgramBindingError::NotHalted)
    );
}

/// An honest execution split in several segments.
#[fixture]
fn segments() -> (ProgramCommitment, Vec<RunResult>) {
    let elf = guest_elf("fib_input");
    let runs =
        run_segments_with_input(&elf, &[40, 0, 0, 0], Some(100), 10_000_000).expect("guest halts");
    assert!(runs.len() > 2, "the fixture needs a middle segment");
    (commitment("fib_input"), runs)
}

#[rstest]
fn a_segmented_execution_is_accepted(segments: (ProgramCommitment, Vec<RunResult>)) {
    let (program, runs) = segments;
    let data: Vec<_> = runs
        .iter()
        .map(|run| PublicData::new(run).expect("run has public data"))
        .collect();
    let flag = runs.last().and_then(|run| run.halt_flag.as_ref());
    assert_eq!(check_execution(&program, &data, flag), Ok(SUCCESS));
}

#[rstest]
#[case::no_segment(|data: &mut Vec<PublicData>| data.clear(), ProgramBindingError::NoSegment)]
#[case::missing_first(|data: &mut Vec<PublicData>| drop(data.remove(0)), ProgramBindingError::InitialMemory)]
#[case::missing_last(|data: &mut Vec<PublicData>| drop(data.pop()), ProgramBindingError::OutputShape)]
#[case::late_input(|data: &mut Vec<PublicData>| data[1].io_entries.input_words.push(7), ProgramBindingError::LateInput { segment: 1 })]
#[case::early_output(|data: &mut Vec<PublicData>| data[0].io_entries.output_len = 4, ProgramBindingError::EarlyOutput { segment: 0 })]
fn a_partial_execution_is_rejected(
    segments: (ProgramCommitment, Vec<RunResult>),
    #[case] change: fn(&mut Vec<PublicData>),
    #[case] expected: ProgramBindingError,
) {
    let (program, runs) = segments;
    let flag = runs.last().and_then(|run| run.halt_flag.as_ref());
    let mut data: Vec<_> = runs
        .iter()
        .map(|run| PublicData::new(run).expect("run has public data"))
        .collect();
    change(&mut data);
    assert_eq!(check_execution(&program, &data, flag), Err(expected));
}

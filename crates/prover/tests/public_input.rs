//! Honest use of the public input buffer has a valid proof.

use prover::e2e::{ensure_guest_built, guest_bin_dir};
use prover::{PcsConfig, preprocess, prove_rv32im, verify_rv32im};
use rstest::rstest;

#[rstest]
#[case::reads_all_its_input("fib_input", &[5, 0, 0, 0])]
#[case::reads_the_length_of_no_input("input_len_echo", &[])]
#[case::reads_the_length_of_one_byte("input_len_echo", &[7])]
#[case::reads_the_length_of_a_large_input("input_len_echo", &[0xa5; 4096])]
#[case::ignores_its_input("lui_output", &[1, 0, 0, 0])]
#[case::reads_past_its_input("fib_input", &[])]
fn an_honest_run_is_provable(#[case] guest: &str, #[case] input: &[u8]) {
    ensure_guest_built();
    let elf = std::fs::read(guest_bin_dir().join(guest)).expect("guest ELF is built");
    let run = runner::run_with_input(&elf, input, 10_000_000).expect("guest halts");
    let config = PcsConfig::default();
    let preprocessing = preprocess(config);
    let proof = prove_rv32im(run, config, &preprocessing).expect("segment proves");
    let verdict = verify_rv32im(proof, config, &preprocessing).map_err(|error| error.to_string());
    assert_eq!(verdict, Ok(()));
}

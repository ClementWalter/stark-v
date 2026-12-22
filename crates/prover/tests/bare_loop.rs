//! A run that stops on a bare `loop {}` has a valid proof.

use prover::e2e::{ensure_guest_built, guest_bin_dir, without_halt_flag_store};
use prover::{PcsConfig, preprocess, prove_rv32im, verify_rv32im};

#[test]
fn a_run_that_ends_on_a_bare_loop_is_provable() {
    ensure_guest_built();
    let guest = std::fs::read(guest_bin_dir().join("lui_output")).expect("guest ELF is built");
    let elf = without_halt_flag_store(&guest);
    let run = runner::run_with_input(&elf, &[], 10_000).expect("guest halts");
    let config = PcsConfig::default();
    let preprocessing = preprocess(config);
    let proof = prove_rv32im(run, config, &preprocessing).expect("segment proves");
    let verdict = verify_rv32im(proof, config, &preprocessing).map_err(|error| error.to_string());
    assert_eq!(verdict, Ok(()));
}

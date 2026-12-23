//! A proof verifies only against the program it was produced for.

use ere_zkvm_interface::{Input, ProofKind, zkVM};
use stark_v_sdk::{PcsConfig, StarkV, StarkVProgram};

fn guest(name: &str) -> StarkV {
    prover::e2e::ensure_guest_built();
    let elf_bytes = std::fs::read(prover::e2e::guest_bin_dir().join(name)).expect("guest elf");
    StarkV::new(StarkVProgram { elf_bytes }, PcsConfig::default())
}

#[test]
fn test_verify_rejects_a_proof_of_another_program() {
    let (_, proof, _) = guest("lui_output")
        .prove(&Input::new(), ProofKind::Compressed)
        .expect("prove");

    let verdict = guest("base_alu_reg_output").verify(&proof);

    assert!(verdict.is_err(), "a proof of another program was accepted");
}

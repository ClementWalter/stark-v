//! Only a guest that finished its output routine counts as a success.

use ere_zkvm_interface::{Input, ProofKind, zkVM};
use stark_v_sdk::{PcsConfig, StarkV, StarkVProgram};

fn guest(name: &str) -> StarkV {
    prover::e2e::ensure_guest_built();
    let elf_bytes = std::fs::read(prover::e2e::guest_bin_dir().join(name)).expect("guest ELF");
    StarkV::new(StarkVProgram { elf_bytes }, PcsConfig::default())
}

#[test]
fn an_honest_proof_returns_the_executed_output() {
    let vm = guest("lui_output");
    let (output, proof, _) = vm
        .prove(&Input::new(), ProofKind::Compressed)
        .expect("prove");
    assert_eq!(vm.verify(&proof).expect("verify"), output);
}

/// `lui` stops on a bare loop, as a panic does.
#[test]
fn a_bare_loop_is_an_execution_error() {
    assert!(guest("lui").execute(&Input::new()).is_err());
}

#[test]
fn a_bare_loop_is_a_proving_error() {
    assert!(
        guest("lui")
            .prove(&Input::new(), ProofKind::Compressed)
            .is_err()
    );
}

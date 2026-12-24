//! Real proofs are accepted only as one whole execution of the program.

use continuation::{verify_execution, verify_segments};
use prover::e2e::{ensure_guest_built, guest_bin_dir, without_halt_flag_store};
use prover::program_binding::{HaltState, VerifiedExecution};
use prover::{PcsConfig, Preprocessing, SegmentProof, preprocess, prove_rv32im};
use rstest::{fixture, rstest};
use runner::{ProgramCommitment, RunResult, WordOpening, run_segments_with_input, run_with_input};
use stwo::core::vcs_lifted::blake2_merkle::Blake2sMerkleHasher;

fn guest_elf(name: &str) -> Vec<u8> {
    ensure_guest_built();
    std::fs::read(guest_bin_dir().join(name)).expect("guest ELF is built")
}

struct Execution {
    program: ProgramCommitment,
    preprocessing: Preprocessing,
    halt_flag: Option<WordOpening>,
    proofs: Vec<SegmentProof<Blake2sMerkleHasher>>,
}

impl Execution {
    fn prove(elf: &[u8], runs: Vec<RunResult>) -> Self {
        let preprocessing = preprocess(PcsConfig::default());
        Self {
            program: ProgramCommitment::from_elf(elf).expect("guest ELF is a program"),
            halt_flag: runs.last().and_then(|run| run.halt_flag.clone()),
            proofs: runs
                .into_iter()
                .map(|run| {
                    prove_rv32im(run, PcsConfig::default(), &preprocessing).expect("segment proves")
                })
                .collect(),
            preprocessing,
        }
    }

    fn verify(self) -> Result<VerifiedExecution, String> {
        verify_execution(
            self.proofs,
            self.halt_flag.as_ref(),
            &self.program,
            PcsConfig::default(),
            &self.preprocessing,
        )
        .map_err(|error| error.to_string())
    }
}

/// `lui_output` cut right before the store that raises the halt flag.
#[fixture]
fn cut_before_the_flag() -> Execution {
    let elf = guest_elf("lui_output");
    let cycles = run_with_input(&elf, &[], 10_000)
        .expect("guest halts")
        .cycles;
    let runs =
        run_segments_with_input(&elf, &[], Some(cycles as u32 - 1), 10_000).expect("guest halts");
    assert_eq!(runs.len(), 2, "the flag store is alone in the last segment");
    Execution::prove(&elf, runs)
}

#[rstest]
fn all_segments_are_accepted(cut_before_the_flag: Execution) {
    assert_eq!(
        cut_before_the_flag.verify().map(|execution| execution.halt),
        Ok(HaltState {
            flag_raised: true,
            self_loop: true
        })
    );
}

#[rstest]
fn a_run_stopped_before_the_flag_store_is_rejected(mut cut_before_the_flag: Execution) {
    cut_before_the_flag.proofs.pop();
    assert_eq!(
        cut_before_the_flag.verify(),
        Err("public output words do not encode the claimed output length".to_owned())
    );
}

#[rstest]
fn segments_in_another_order_are_rejected(mut cut_before_the_flag: Execution) {
    cut_before_the_flag.proofs.reverse();
    let verdict = verify_segments(
        cut_before_the_flag.proofs,
        PcsConfig::default(),
        &cut_before_the_flag.preprocessing,
    );
    assert_eq!(
        verdict.map_err(|error| error.to_string()),
        Err(
            "segment boundary mismatch between segments 0 and 1: final_pc != initial_pc".to_owned()
        )
    );
}

#[rstest]
fn an_execution_with_an_invalid_proof_is_rejected(mut cut_before_the_flag: Execution) {
    let claim = &mut cut_before_the_flag.proofs[1].vm.interaction_claim;
    claim.shared_relation_sum = -claim.shared_relation_sum;
    assert_eq!(
        cut_before_the_flag.verify(),
        Err("VM shared-relation claim does not match its committed interactions.".to_owned())
    );
}

#[test]
fn a_panic_is_reported_as_a_bare_loop() {
    let elf = without_halt_flag_store(&guest_elf("lui_output"));
    let run = run_with_input(&elf, &[], 10_000).expect("guest halts");
    assert_eq!(
        Execution::prove(&elf, vec![run])
            .verify()
            .map(|execution| execution.halt),
        Ok(HaltState {
            flag_raised: false,
            self_loop: true
        })
    );
}

#[test]
fn the_final_journal_digest_is_returned() {
    let elf = guest_elf("commit_twice");
    let run = run_with_input(&elf, &[], 10_000_000).expect("guest halts");
    let journal = run.final_public_io_state;
    assert_eq!(
        Execution::prove(&elf, vec![run])
            .verify()
            .map(|execution| execution.final_public_io_state),
        Ok(journal)
    );
}

//! End-to-end proof generation and host verification for a segmented guest run.

use std::sync::OnceLock;

use air::poseidon2::poseidon2_traced_state;
use air::trace::Poseidon2Table;
use continuation::{ContinuationError, prove_segments, verify_segments};
use prover::VerificationError;
use prover::e2e::{ensure_guest_built, guest_bin_dir};
use prover::{Preprocessing, ProvingError, RunClaimError, SegmentProof};
use runner::run_segments_with_input;
use stwo::core::pcs::PcsConfig;
use stwo::core::vcs_lifted::blake2_merkle::Blake2sMerkleHasher;

#[test_log::test]
fn segmented_run_produces_a_valid_continuation() {
    ensure_guest_built();
    let elf_bytes = std::fs::read(guest_bin_dir().join("mulhu_alias"))
        .expect("the mulhu_alias guest binary is readable");
    let cycles = runner::run(&elf_bytes, 10_000_000)
        .expect("the mulhu_alias guest runs")
        .cycles;
    // Halving the cycle budget exercises at least one internal boundary while
    // keeping the proof count small enough for a focused integration test.
    let segment_cycles = u32::try_from(cycles / 2 + 1).expect("the cycle count fits in u32");
    let segments = run_segments_with_input(&elf_bytes, &[], Some(segment_cycles), 10_000_000)
        .expect("the segmented guest run succeeds");
    let config = PcsConfig::default();
    let preprocessing = prover::preprocess(config);
    let proofs = prove_segments(segments, config, &preprocessing).expect("segments prove");

    assert!(verify_segments(proofs, config, &preprocessing).is_ok());
}

#[test_log::test]
fn continuation_rejects_a_missing_poseidon2_tuple_set() {
    assert!(matches!(
        invalid_pairing_fixture().verify_missing(),
        Err(ContinuationError::Proof(
            VerificationError::SharedRelationMismatch
        ))
    ));
}

#[test_log::test]
fn continuation_rejects_an_extra_poseidon2_tuple() {
    assert!(matches!(
        invalid_pairing_fixture().verify_extra(),
        Err(ContinuationError::Proof(
            VerificationError::SharedRelationMismatch
        ))
    ));
}

#[test_log::test]
fn continuation_proving_rejects_re_paired_poseidon2_outputs() {
    assert!(std::panic::catch_unwind(prove_re_paired_outputs).is_err());
}

struct InvalidPairingFixture {
    config: PcsConfig,
    preprocessing: Preprocessing,
    missing: SegmentProof<Blake2sMerkleHasher>,
    extra: SegmentProof<Blake2sMerkleHasher>,
}

impl InvalidPairingFixture {
    fn verify_missing(&self) -> Result<(), ContinuationError> {
        verify_segments(vec![self.missing.clone()], self.config, &self.preprocessing)
    }

    fn verify_extra(&self) -> Result<(), ContinuationError> {
        verify_segments(vec![self.extra.clone()], self.config, &self.preprocessing)
    }
}

fn invalid_pairing_fixture() -> &'static InvalidPairingFixture {
    static FIXTURE: OnceLock<InvalidPairingFixture> = OnceLock::new();
    FIXTURE.get_or_init(build_invalid_pairing_fixture)
}

fn build_invalid_pairing_fixture() -> InvalidPairingFixture {
    ensure_guest_built();
    let elf_bytes = std::fs::read(guest_bin_dir().join("constant"))
        .expect("the constant guest binary is readable");
    let mut missing =
        runner::run(&elf_bytes, 10_000_000).expect("the constant guest runs for missing tuples");
    missing.tracer.poseidon2 = Poseidon2Table::new();
    let mut extra =
        runner::run(&elf_bytes, 10_000_000).expect("the constant guest runs for an extra tuple");
    poseidon2_traced_state(&mut extra.tracer.poseidon2, [123; 16], false, true);
    let config = PcsConfig::default();
    let preprocessing = prover::preprocess(config);
    let [missing, extra] = prove_segments(vec![missing, extra], config, &preprocessing)
        .expect("segments prove")
        .try_into()
        .expect("the two attack traces produce two constituent proof pairs");
    InvalidPairingFixture {
        config,
        preprocessing,
        missing,
        extra,
    }
}

fn prove_re_paired_outputs() {
    ensure_guest_built();
    let elf_bytes = std::fs::read(guest_bin_dir().join("constant"))
        .expect("the constant guest binary is readable");
    let mut segment =
        runner::run(&elf_bytes, 10_000_000).expect("the constant guest runs for re-paired outputs");
    swap_first_two_poseidon2_outputs(&mut segment.tracer.poseidon2);
    let config = PcsConfig::default();
    let preprocessing = prover::preprocess(config);
    let _ = prove_segments(vec![segment], config, &preprocessing).expect("segments prove");
}

fn swap_first_two_poseidon2_outputs(table: &mut Poseidon2Table) {
    // Pairing attacks change outputs without moving their input rows.
    table.poseidon2_t410.swap(0, 1);
    table.poseidon2_t411.swap(0, 1);
    table.poseidon2_t412.swap(0, 1);
    table.poseidon2_t413.swap(0, 1);
    table.poseidon2_t414.swap(0, 1);
    table.poseidon2_t415.swap(0, 1);
    table.poseidon2_t416.swap(0, 1);
    table.poseidon2_t417.swap(0, 1);
    table.poseidon2_t418.swap(0, 1);
    table.poseidon2_t419.swap(0, 1);
    table.poseidon2_t420.swap(0, 1);
    table.poseidon2_t421.swap(0, 1);
    table.poseidon2_t422.swap(0, 1);
    table.poseidon2_t423.swap(0, 1);
    table.poseidon2_t424.swap(0, 1);
    table.poseidon2_t425.swap(0, 1);
}

/// Runs the guest that echoes its input length in segments of one cycle, so
/// that the length word is carried memory when the guest reads it.
fn late_length_read() -> Vec<runner::RunResult> {
    ensure_guest_built();
    let elf = std::fs::read(guest_bin_dir().join("input_len_echo"))
        .expect("the input_len_echo guest binary is readable");
    run_segments_with_input(&elf, &[7; 5], Some(1), 10_000_000)
        .expect("the segmented guest run succeeds")
}

#[test]
fn the_length_word_is_first_read_after_the_first_segment() {
    let segments = late_length_read();
    let length_word = segments[0].input_len_addr;
    let reader = segments
        .iter()
        .position(|segment| segment.tracer.mem_clock.contains_key(&length_word));
    assert!(reader.is_some_and(|segment| segment > 0));
}

#[test_log::test]
fn a_length_word_read_in_a_later_segment_is_provable() {
    let config = PcsConfig::default();
    let preprocessing = prover::preprocess(config);
    let proofs =
        prove_segments(late_length_read(), config, &preprocessing).expect("segments prove");

    assert!(verify_segments(proofs, config, &preprocessing).is_ok());
}

/// Run of a guest that claims one more output word than it wrote.
fn unwritten_output() -> (runner::RunResult, u32) {
    ensure_guest_built();
    let elf = std::fs::read(guest_bin_dir().join("input_len_echo")).expect("guest ELF is built");
    let mut run = runner::run_with_input(&elf, &[7, 1], 1_000_000).expect("guest halts");
    let addr = run.output_data_addr + run.output_len.next_multiple_of(4);
    run.output_len += 4;
    run.output_words.push(runner::IoWord { addr, value: 0 });
    (run, addr)
}

#[test]
fn a_run_with_an_unwritten_output_word_is_refused() {
    let (run, addr) = unwritten_output();
    let config = PcsConfig::default();
    let error = prove_segments(vec![run], config, &prover::preprocess(config)).err();
    assert!(matches!(
        error,
        Some(ProvingError::PublicData(RunClaimError::UntouchedOutput { addr: refused })) if refused == addr
    ));
}

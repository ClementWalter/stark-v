//! Where a run is cut into segments, and the row budget each segment must fit.

use prover::e2e::{ensure_guest_built, guest_bin_dir};
use rstest::rstest;
use runner::{RunError, run_segments_by_capacity, run_segments_with_input};

#[test]
fn finalized_segment_cannot_exceed_capacity() {
    ensure_guest_built();

    let elf_path = guest_bin_dir().join("constant");
    let elf_bytes = std::fs::read(&elf_path)
        .unwrap_or_else(|error| panic!("failed to read {elf_path:?}: {error}"));

    let result = run_segments_by_capacity(&elf_bytes, &[], 64, 10_000);

    assert!(matches!(
        result,
        Err(RunError::FinalizedSegmentCapacityExceeded {
            rows,
            max_rows: 64,
            ..
        }) if rows > 64
    ));
}

fn mulhu_alias() -> Vec<u8> {
    ensure_guest_built();
    std::fs::read(guest_bin_dir().join("mulhu_alias")).expect("the guest binary is readable")
}

// The recursion tests prove trees over these cuts of the same guest.
#[rstest]
#[case::whole_run(None, &[72])]
#[case::output_store_before_the_budget(Some(64), &[55, 17])]
#[case::three(Some(37), &[37, 18, 17])]
#[case::four(Some(20), &[20, 20, 15, 17])]
#[case::eight(Some(8), &[8, 8, 8, 8, 8, 8, 7, 17])]
fn cycle_budget_cuts_the_run(#[case] segment_cycles: Option<u32>, #[case] expected: &[u64]) {
    let segments = run_segments_with_input(&mulhu_alias(), &[], segment_cycles, 10_000_000)
        .expect("the guest halts");
    let cycles: Vec<_> = segments.iter().map(|segment| segment.cycles).collect();
    assert_eq!(cycles, expected);
}

// No table reaches this budget: the cut is the one before the first output store.
#[test]
fn an_unreached_capacity_still_isolates_the_output_tail() {
    let segments = run_segments_by_capacity(&mulhu_alias(), &[], 1 << 11, 10_000_000)
        .expect("the guest halts");
    let cycles: Vec<_> = segments.iter().map(|segment| segment.cycles).collect();
    assert_eq!(cycles, [55, 17]);
}

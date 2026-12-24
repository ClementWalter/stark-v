//! The runner rejects stores into the read-only code region rather than
//! silently writing to a location that cannot affect what executes.

use prover::e2e::{ensure_guest_built, guest_bin_dir, guest_loading};
use rstest::rstest;
use runner::{MemoryFaultKind, RunError, run};

#[test]
fn test_store_into_text_faults() {
    ensure_guest_built();

    let elf_path = guest_bin_dir().join("store_into_text");
    let elf_bytes =
        std::fs::read(&elf_path).unwrap_or_else(|e| panic!("Failed to read {elf_path:?}: {e}"));

    let err = run(&elf_bytes, 10_000_000).expect_err("store into TEXT must fault");
    assert!(matches!(
        err,
        RunError::MemoryFault {
            kind: MemoryFaultKind::StoreIntoText,
            ..
        }
    ));
}

/// A row proves the base register and the address below 4 MiB.
#[rstest]
#[case::first_address(0x400, 0)]
#[case::base_above_an_address_in_range(0x400, -4)]
#[case::above_the_tree(0x40000, 0)]
#[case::last_page(0xfffff, 0)]
fn a_load_that_no_row_proves_faults(#[case] page: u32, #[case] offset: i32) {
    let result = run(&guest_loading(page, offset), 1_000_000);
    assert!(matches!(
        result,
        Err(RunError::MemoryFault {
            kind: MemoryFaultKind::OutOfRange,
            ..
        })
    ));
}

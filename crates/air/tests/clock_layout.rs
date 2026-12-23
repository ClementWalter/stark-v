//! Clock catch-up rows must round-trip through the generated AIR layout.

use air::trace::prover_columns::ClockUpdateColumns;
use air::trace::{Access, CLOCK_GAP_MAX_DELTA, ClockGapTable, MEMORY_SPACE};

#[test]
fn clock_gap_witness_preserves_named_values() {
    let mut table = ClockGapTable::new();
    let clock_prev = 3 * (CLOCK_GAP_MAX_DELTA + 1) + 7;
    let value = 0x1234_5678;
    table.push(
        MEMORY_SPACE,
        Access {
            addr: 24,
            prev: value,
            next: value,
            clock_prev,
        },
    );
    let row =
        ClockUpdateColumns::from_iter(table.into_columns().into_iter().map(|column| column[0]));
    assert_eq!(
        [
            row.enabler,
            row.addr_space,
            row.addr,
            row.clock_prev,
            row.clock_prev_high,
            row.value_0,
            row.value_1,
            row.value_2,
            row.value_3
        ],
        [1, MEMORY_SPACE, 24, clock_prev, 3, 0x78, 0x56, 0x34, 0x12]
    );
}

#[test]
fn test_clock_gap_columns_match_generated_layout() {
    // The commitment order is part of the frozen profile.
    assert_eq!(
        ClockUpdateColumns::<()>::NAMES,
        [
            "enabler",
            "addr_space",
            "addr",
            "clock_prev",
            "clock_prev_high",
            "value_0",
            "value_1",
            "value_2",
            "value_3",
        ]
    );
}

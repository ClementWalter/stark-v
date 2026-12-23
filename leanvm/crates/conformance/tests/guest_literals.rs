//! The numbers the aggregation guest spells out where the machine's declaration already states them.
//!
//! The guest is the reference's source, compiled unmodified. Its layout constants are placeholders the aggregation
//! crate fills from `verifier::layout`, but for these few, written as literals: each is compared with the declaration.

use rstest::rstest;
use verifier::layout::{self, machine};

/// The guest's source at the pinned commit.
const GUEST: &str = include_str!("../../../reference/guests/lean_ethereum.py");

/// The variables that index a lane of a state.
const LANE_BITS: usize = (machine::STATE_LANES as usize).next_power_of_two().trailing_zeros() as usize;

/// The number the guest assigns to `name` at its top level.
fn literal(name: &str) -> usize {
    let assignment = format!("{name} = ");
    let line = (GUEST.lines().find(|line| line.starts_with(&assignment))).expect("the guest defines the constant");
    let digits: String = (line[assignment.len()..].chars())
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().expect("the constant is a number")
}

#[rstest]
#[case::tuple_slots("N_TUPLE_SLOTS", machine::BUS_WIDTH)]
#[case::tuple_bits("N_TUPLE_BITS", layout::BUS_BITS)]
#[case::keccak_table("TABLE_KECCAK", layout::OP_KECCAK)]
#[case::keccak_lanes("KECCAK_LANES", machine::STATE_LANES as usize)]
#[case::bits_to_index_a_lane("KECCAK_LANE_BITS", LANE_BITS)]
#[case::bits_to_index_a_bit_of_a_lane("KECCAK_Z_BITS", layout::K_BITS.trailing_zeros() as usize)]
#[case::bus_trees("N_GKR_SIDES", verifier::N_BUS_TREES)]
fn a_guest_literal_is_the_declared_value(#[case] name: &str, #[case] declared: usize) {
    assert_eq!(literal(name), declared);
}

// The guest is also a program: its own hashes call KECCAK, and spell where the instruction reads and writes.

#[rstest]
fn the_guest_takes_a_streamed_value_where_the_declaration_reads_it(#[values("i", "ch")] index: &str) {
    // Value `index` of a stream starts at byte `VALUE_AT[0] + VALUE_BYTES * index`, `CELL_BYTES` bytes a cell.
    let (at, bytes, cell) = (machine::VALUE_AT[0], machine::VALUE_BYTES, machine::CELL_BYTES);
    let expression = format!("({at} + {bytes} * {index}) // {cell}");
    assert!(GUEST.contains(&expression), "{expression}");
}

#[rstest]
fn the_guest_counts_a_placed_writes_cells_as_declared(#[values(0, 2, 4, 6, 8, 10, 12, 14)] place: usize) {
    // `th_value` and `th_node` write `2 + place // 14` cells.
    assert_eq!(2 + place / 14, machine::PLACED_CELLS[place / 2] as usize);
}

#[test]
fn the_guest_writes_a_placed_value_into_that_many_cells() {
    assert!(GUEST.contains("out[at:at + 2 + place // 14]"));
}

#[test]
fn the_guest_reads_a_capacity_past_the_message_cells() {
    let cells = format!("cap=states[at + {}:at + KECCAK_STATE]", machine::KECCAK_READS);
    assert!(GUEST.contains(&cells), "{cells}");
}

#[test]
fn the_guest_steps_a_stream_by_the_rate() {
    // Block `b` of a stream starts at cell `RATE_LANES * b / 2`.
    let cell = format!("const({} * b // 2)", machine::RATE_LANES);
    assert!(GUEST.contains(&cell), "{cell}");
}

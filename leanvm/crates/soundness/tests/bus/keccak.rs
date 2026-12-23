//! `KECCAK`: every cell it reads and writes in every mode, and the virtual words its flushes carry.

use isa::KeccakFlags;
use rstest::rstest;
use soundness::Violation;
use soundness::Violation::{Memory, Word};
use soundness::fixtures::{STATE, TWO, keccak_run, placed};
use soundness::forgeries::{
    false_flag, false_input_word, false_output_word, kept_bytes_over_the_end, kept_bytes_over_the_start,
};
use soundness::keccak::{Step, read_address, write_address};
use std::collections::BTreeSet;
use verifier::E;

const ODD: KeccakFlags = KeccakFlags { in_odd: true, ..STATE };
const OUT_ODD: KeccakFlags = KeccakFlags { out_odd: true, ..STATE };
const VAL: KeccakFlags = KeccakFlags { val: true, ..STATE };

/// The violations of a run of `flags` whose cell `address` holds `value` in limb `limb`.
fn with_limb(flags: KeccakFlags, address: usize, limb: usize, value: u64) -> BTreeSet<Violation> {
    let mut machine = keccak_run(flags);
    let held = machine.memory[address];
    machine.memory[address] = match limb {
        0 => E::new(value, held.c1, held.c2),
        1 => E::new(held.c0, value, held.c2),
        _ => E::new(held.c0, held.c1, value),
    };
    machine.count_reads();
    machine.violations()
}

/// A nonzero word where the row reads another: the message cells, the capacity cells, then the slots, whose words
/// are zero without `val`.
#[rstest]
fn a_read_memory_does_not_hold_is_rejected(
    #[values(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16)] cell: usize,
    #[values(0, 1, 2)] limb: usize,
) {
    assert_eq!(with_limb(STATE, read_address(cell), limb, 1), BTreeSet::from([Memory]));
}

#[rstest]
fn a_write_memory_does_not_hold_is_rejected(
    #[values(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12)] cell: usize,
    #[values(0, 1, 2)] limb: usize,
) {
    assert_eq!(with_limb(STATE, write_address(cell), limb, 1), BTreeSet::from([Memory]));
}

/// Under `two` cells 0 and 1 are written, whatever flags gate the others.
#[rstest]
fn a_digest_memory_does_not_hold_is_rejected(#[values(0, 1)] cell: usize, #[values(0, 1)] limb: usize) {
    assert_eq!(with_limb(TWO, write_address(cell), limb, 1), BTreeSet::from([Memory]));
}

/// The third cell of a placed write is written at byte 14 alone.
#[rstest]
fn a_third_placed_cell_memory_does_not_hold_is_rejected(#[values(0, 1, 2)] limb: usize) {
    assert_eq!(
        with_limb(placed(14), write_address(2), limb, 1),
        BTreeSet::from([Memory])
    );
}

/// One limb of the message holds what the same input leaves there in the other layout. Cell 0's low limb and cell 8's
/// high one hold no lane in one layout and are the prover's `fill` there.
#[rstest]
#[case::odd_read_as_even(ODD, STATE)]
#[case::even_read_as_odd(STATE, ODD)]
fn a_message_limb_in_the_other_layout_is_rejected(
    #[case] flags: KeccakFlags,
    #[case] other: KeccakFlags,
    #[values(0, 1, 2, 3, 4, 5, 6, 7, 8)] cell: usize,
    #[values(0, 1)] limb: usize,
) {
    let value = Step::new(flags).with_flags(other).reads()[cell][limb];
    assert_eq!(
        with_limb(flags, read_address(cell), limb, value),
        BTreeSet::from([Memory])
    );
}

#[rstest]
#[case::odd_written_as_even(OUT_ODD, STATE)]
#[case::even_written_as_odd(STATE, OUT_ODD)]
fn a_state_limb_in_the_other_layout_is_rejected(
    #[case] flags: KeccakFlags,
    #[case] other: KeccakFlags,
    #[values(0, 1, 2, 3, 4, 5, 6, 7, 8)] cell: usize,
    #[values(0, 1)] limb: usize,
) {
    let value = Step::new(flags).with_flags(other).writes()[cell][limb];
    assert_eq!(
        with_limb(flags, write_address(cell), limb, value),
        BTreeSet::from([Memory])
    );
}

/// Under `val` a message limb over input bytes 42 to 81 keeps the bytes the value slots carry.
#[rstest]
#[case::lane_5(2, 1)]
#[case::lane_6(3, 0)]
#[case::lane_7(3, 1)]
#[case::lane_8(4, 0)]
#[case::lane_9(4, 1)]
#[case::lane_10(5, 0)]
fn a_message_limb_that_keeps_value_bytes_is_rejected(#[case] cell: usize, #[case] limb: usize) {
    let value = Step::new(STATE).reads()[cell][limb];
    assert_eq!(
        with_limb(VAL, read_address(cell), limb, value),
        BTreeSet::from([Memory])
    );
}

/// Without `val` the same limb is the whole lane.
#[rstest]
#[case::lane_5(2, 1)]
#[case::lane_6(3, 0)]
#[case::lane_7(3, 1)]
#[case::lane_8(4, 0)]
#[case::lane_9(4, 1)]
#[case::lane_10(5, 0)]
fn a_message_limb_without_its_value_bytes_is_rejected(#[case] cell: usize, #[case] limb: usize) {
    let value = Step::new(VAL).reads()[cell][limb];
    assert_eq!(
        with_limb(STATE, read_address(cell), limb, value),
        BTreeSet::from([Memory])
    );
}

/// Under `val` a slot's limb is zero where the input has value bytes.
#[rstest]
#[case::slot_0_0(13, 0)]
#[case::slot_0_1(13, 1)]
#[case::slot_1_0(14, 0)]
#[case::slot_2_0(15, 0)]
#[case::slot_2_1(15, 1)]
#[case::slot_3_0(16, 0)]
fn a_slot_limb_missing_under_val_is_rejected(#[case] cell: usize, #[case] limb: usize) {
    let value = Step::new(STATE).reads()[cell][limb];
    assert_eq!(
        with_limb(VAL, read_address(cell), limb, value),
        BTreeSet::from([Memory])
    );
}

/// Without `val` a slot holds a value.
#[rstest]
#[case::slot_0_0(13, 0)]
#[case::slot_0_1(13, 1)]
#[case::slot_1_0(14, 0)]
#[case::slot_2_0(15, 0)]
#[case::slot_2_1(15, 1)]
#[case::slot_3_0(16, 0)]
fn a_slot_limb_present_without_val_is_rejected(#[case] cell: usize, #[case] limb: usize) {
    let value = Step::new(VAL).reads()[cell][limb];
    assert_eq!(
        with_limb(STATE, read_address(cell), limb, value),
        BTreeSet::from([Memory])
    );
}

/// A placed write's limb holds the output lane at its index, what a write under `two` puts there. At byte 0 the first
/// two limbs are those lanes.
#[rstest]
#[case::byte_0_limb_2(0, 2)]
#[case::byte_0_limb_3(0, 3)]
#[case::byte_2_limb_0(2, 0)]
#[case::byte_2_limb_1(2, 1)]
#[case::byte_2_limb_2(2, 2)]
#[case::byte_2_limb_3(2, 3)]
#[case::byte_4_limb_0(4, 0)]
#[case::byte_4_limb_1(4, 1)]
#[case::byte_4_limb_2(4, 2)]
#[case::byte_4_limb_3(4, 3)]
#[case::byte_6_limb_0(6, 0)]
#[case::byte_6_limb_1(6, 1)]
#[case::byte_6_limb_2(6, 2)]
#[case::byte_6_limb_3(6, 3)]
#[case::byte_8_limb_0(8, 0)]
#[case::byte_8_limb_1(8, 1)]
#[case::byte_8_limb_2(8, 2)]
#[case::byte_8_limb_3(8, 3)]
#[case::byte_10_limb_0(10, 0)]
#[case::byte_10_limb_1(10, 1)]
#[case::byte_10_limb_2(10, 2)]
#[case::byte_10_limb_3(10, 3)]
#[case::byte_12_limb_0(12, 0)]
#[case::byte_12_limb_1(12, 1)]
#[case::byte_12_limb_2(12, 2)]
#[case::byte_12_limb_3(12, 3)]
#[case::byte_14_limb_0(14, 0)]
#[case::byte_14_limb_1(14, 1)]
#[case::byte_14_limb_2(14, 2)]
#[case::byte_14_limb_3(14, 3)]
#[case::byte_14_limb_4(14, 4)]
#[case::byte_14_limb_5(14, 5)]
fn a_placed_limb_that_ignores_its_byte_is_rejected(#[case] byte: u8, #[case] limb: usize) {
    let value = Step::new(TWO).output()[limb];
    let address = write_address(limb / 2);
    assert_eq!(
        with_limb(placed(byte), address, limb % 2, value),
        BTreeSet::from([Memory])
    );
}

/// The bytes of limb `limb` a value placed at `byte` covers.
fn value_mask(byte: u8, limb: usize) -> u64 {
    let covered = |b: usize| (usize::from(byte)..usize::from(byte) + 20).contains(&(8 * limb + b));
    u64::from_le_bytes(std::array::from_fn(|b| if covered(b) { 0xff } else { 0 }))
}

/// A placed write's limb holds zeros where the output's value belongs.
#[rstest]
#[case::byte_0_limb_0(0, 0)]
#[case::byte_0_limb_1(0, 1)]
#[case::byte_0_limb_2(0, 2)]
#[case::byte_2_limb_0(2, 0)]
#[case::byte_2_limb_1(2, 1)]
#[case::byte_2_limb_2(2, 2)]
#[case::byte_4_limb_0(4, 0)]
#[case::byte_4_limb_1(4, 1)]
#[case::byte_4_limb_2(4, 2)]
#[case::byte_6_limb_0(6, 0)]
#[case::byte_6_limb_1(6, 1)]
#[case::byte_6_limb_2(6, 2)]
#[case::byte_6_limb_3(6, 3)]
#[case::byte_8_limb_1(8, 1)]
#[case::byte_8_limb_2(8, 2)]
#[case::byte_8_limb_3(8, 3)]
#[case::byte_10_limb_1(10, 1)]
#[case::byte_10_limb_2(10, 2)]
#[case::byte_10_limb_3(10, 3)]
#[case::byte_12_limb_1(12, 1)]
#[case::byte_12_limb_2(12, 2)]
#[case::byte_12_limb_3(12, 3)]
#[case::byte_14_limb_1(14, 1)]
#[case::byte_14_limb_2(14, 2)]
#[case::byte_14_limb_3(14, 3)]
#[case::byte_14_limb_4(14, 4)]
fn a_placed_limb_without_the_value_is_rejected(#[case] byte: u8, #[case] limb: usize) {
    let value = Step::new(placed(byte)).writes()[limb / 2][limb % 2] & !value_mask(byte, limb);
    let address = write_address(limb / 2);
    assert_eq!(
        with_limb(placed(byte), address, limb % 2, value),
        BTreeSet::from([Memory])
    );
}

/// A placed write's limb holds zeros where the row claims to keep other bytes.
#[rstest]
#[case::byte_0_limb_2(0, 2)]
#[case::byte_2_limb_0(2, 0)]
#[case::byte_2_limb_2(2, 2)]
#[case::byte_4_limb_0(4, 0)]
#[case::byte_6_limb_0(6, 0)]
#[case::byte_6_limb_3(6, 3)]
#[case::byte_8_limb_3(8, 3)]
#[case::byte_10_limb_1(10, 1)]
#[case::byte_10_limb_3(10, 3)]
#[case::byte_12_limb_1(12, 1)]
#[case::byte_14_limb_1(14, 1)]
#[case::byte_14_limb_4(14, 4)]
fn a_placed_limb_without_its_kept_bytes_is_rejected(#[case] byte: u8, #[case] limb: usize) {
    let value = Step::new(placed(byte)).writes()[limb / 2][limb % 2] & value_mask(byte, limb);
    let address = write_address(limb / 2);
    assert_eq!(
        with_limb(placed(byte), address, limb % 2, value),
        BTreeSet::from([Memory])
    );
}

/// The bytes a placed write keeps below the value stop where the value starts.
#[rstest]
#[case::byte_2(2)]
#[case::byte_4(4)]
#[case::byte_6(6)]
#[case::byte_10(10)]
#[case::byte_12(12)]
#[case::byte_14(14)]
fn a_value_changed_by_the_bytes_kept_below_is_rejected(#[case] byte: u8) {
    assert_eq!(kept_bytes_over_the_start(byte).violations(), BTreeSet::from([Memory]));
}

/// The bytes a placed write keeps past the value start where the value ends.
#[rstest]
#[case::byte_0(0)]
#[case::byte_2(2)]
#[case::byte_6(6)]
#[case::byte_8(8)]
#[case::byte_10(10)]
#[case::byte_14(14)]
fn a_value_changed_by_the_bytes_kept_past_is_rejected(#[case] byte: u8) {
    assert_eq!(kept_bytes_over_the_end(byte).violations(), BTreeSet::from([Memory]));
}

/// A slot's second cell holds the value's last four bytes and zeros: here one bit past them, or its low limb again.
#[rstest]
#[case::slot_0(14)]
#[case::slot_1(16)]
fn a_slot_with_a_bit_past_its_value_is_rejected(#[case] cell: usize) {
    let value = Step::new(VAL).reads()[cell][0] | 1 << 32;
    assert_eq!(with_limb(VAL, read_address(cell), 0, value), BTreeSet::from([Memory]));
}

#[rstest]
#[case::slot_0(14)]
#[case::slot_1(16)]
fn a_slot_with_a_limb_past_its_value_is_rejected(#[case] cell: usize) {
    let value = Step::new(VAL).reads()[cell][0];
    assert_eq!(with_limb(VAL, read_address(cell), 1, value), BTreeSet::from([Memory]));
}

/// The bus takes each of these words as claimed: only its tie to the permutation rejects it.
#[rstest]
fn an_output_word_that_is_not_the_permutations_is_rejected(
    #[values(
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29,
        30, 31, 32, 33, 34, 35
    )]
    word: usize,
    #[values(1, 1 << 63)] mask: u64,
) {
    assert_eq!(false_output_word(word, mask).violations(), BTreeSet::from([Word]));
}

/// The row runs in a mode the program's flag word does not name.
#[rstest]
fn a_flag_that_is_not_the_programs_is_rejected(#[values(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12)] flag: usize) {
    assert_eq!(false_flag(flag).violations(), BTreeSet::from([Word]));
}

/// A gate that is no bit would step a count by another factor than `g`.
#[rstest]
fn a_flag_that_is_no_bit_is_rejected(#[values(2, 1 << 63)] mask: u64) {
    assert_eq!(false_input_word(4, mask).violations(), BTreeSet::from([Word]));
}

/// The eight value words, then the low parts of the bytes a placed write keeps.
#[rstest]
fn an_input_word_that_is_not_the_inputs_is_rejected(
    #[values(13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26)] word: usize,
    #[values(1, 1 << 63)] mask: u64,
) {
    assert_eq!(false_input_word(word, mask).violations(), BTreeSet::from([Word]));
}

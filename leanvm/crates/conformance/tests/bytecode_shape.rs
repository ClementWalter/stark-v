//! The programs our verifier accepts are the ones the pinned verifier accepts.

use rand::{Rng, SeedableRng, rngs::SmallRng};
use reference_verifier::{Bytecode as Pinned, layout as pinned};
use rstest::rstest;
use verifier::{Bytecode as Declared, KECCAK_BYTECODE_FLAG_SLOT};

const SLOTS: usize = 1 << pinned::BUS_BITS;
const OPCODE_SLOT: usize = 3;
/// A `KECCAK` that writes the whole state.
const STATE: u64 = 1 << pinned::KECCAK_FLAG_STATE;

/// A one-instruction bytecode: the opcode, `operands` random words, then `last`.
fn instruction(opcode: usize, operands: usize, last: u64) -> [u64; SLOTS] {
    let mut rng = SmallRng::seed_from_u64(0x9c35_d830 + opcode as u64);
    let mut words = [0; SLOTS];
    words[OPCODE_SLOT] = 1 << opcode;
    words[OPCODE_SLOT + 1..][..operands].fill_with(|| rng.random());
    words[OPCODE_SLOT + 1 + operands] = last;
    words
}

/// Whether ours then the pinned verifier accepts each bytecode.
fn accepted<T: AsRef<[u64]>>(bytecodes: &[T]) -> [Vec<bool>; 2] {
    [
        bytecodes
            .iter()
            .map(|words| Declared::new(words.as_ref()).is_ok())
            .collect(),
        bytecodes
            .iter()
            .map(|words| Pinned::new(words.as_ref()).is_ok())
            .collect(),
    ]
}

#[rstest]
#[case::xor(pinned::OP_XOR, 3, 0)]
#[case::mul(pinned::OP_MUL, 3, 0)]
#[case::set(pinned::OP_SET, 4, 0)]
#[case::deref(pinned::OP_DEREF, 3, 0)]
#[case::deref_pc(pinned::OP_DEREF, 3, 1)]
#[case::jump(pinned::OP_JUMP, 3, 0)]
#[case::keccak(pinned::OP_KECCAK, 10, STATE)]
fn a_valid_instruction_is_accepted(#[case] opcode: usize, #[case] operands: usize, #[case] last: u64) {
    assert_eq!(accepted(&[instruction(opcode, operands, last)]), [[true], [true]]);
}

/// Each slot in turn holds zero, one, two, three, a random word and all ones.
#[rstest]
#[case::xor(pinned::OP_XOR, 3, 0)]
#[case::mul(pinned::OP_MUL, 3, 0)]
#[case::set(pinned::OP_SET, 4, 0)]
#[case::deref(pinned::OP_DEREF, 3, 0)]
#[case::deref_pc(pinned::OP_DEREF, 3, 1)]
#[case::jump(pinned::OP_JUMP, 3, 0)]
#[case::keccak(pinned::OP_KECCAK, 10, STATE)]
fn a_changed_slot_is_judged_alike(#[case] opcode: usize, #[case] operands: usize, #[case] last: u64) {
    let valid = instruction(opcode, operands, last);
    let random = SmallRng::seed_from_u64(opcode as u64).random();
    let changed: Vec<_> = (0..SLOTS)
        .flat_map(|slot| {
            [0, 1, 2, 3, random, u64::MAX].map(|word| {
                let mut words = valid;
                words[slot] = word;
                words
            })
        })
        .collect();
    let [declared, reference] = accepted(&changed);
    assert_eq!(declared, reference);
}

/// Every word of the declared flags, or one bit past them beside a valid mode.
#[rstest]
#[case::flags((0..1 << pinned::KECCAK_FLAGS).collect())]
#[case::high_bits((pinned::KECCAK_FLAGS..64).map(|bit| STATE | 1 << bit).collect())]
fn a_flag_word_is_judged_alike(#[case] flags: Vec<u64>) {
    let bytecodes: Vec<_> = flags
        .into_iter()
        .map(|word| instruction(pinned::OP_KECCAK, 10, word))
        .collect();
    let [declared, reference] = accepted(&bytecodes);
    assert_eq!(declared, reference);
}

/// The opcode is the only nonzero slot in these stacked XOR instructions.
#[rstest]
#[case::control(0..0, true)]
#[case::first(0..1, false)]
#[case::middle(3..4, false)]
#[case::last(6..7, false)]
#[case::sentinel(7..8, false)]
#[case::padding(5..8, false)]
fn a_zero_word_is_not_an_instruction(#[case] rows: std::ops::Range<usize>, #[case] valid: bool) {
    let mut words = [0; 8 * SLOTS];
    let opcodes = &mut words[8 * OPCODE_SLOT..][..8];
    opcodes.fill(1 << pinned::OP_XOR);
    opcodes[rows].fill(0);
    assert_eq!(accepted(&[words]), [[valid], [valid]]);
}

/// Four `XOR`s, one of them with a word in a slot the tuple holds zero.
#[rstest]
fn a_bad_row_is_judged_alike(#[values(0, 1, 2, 3)] row: usize) {
    let words = instruction(pinned::OP_XOR, 3, 0);
    let mut stacked: Vec<u64> = words.iter().flat_map(|&word| [word; 4]).collect();
    stacked[4 * (SLOTS - 1) + row] = 1;
    assert_eq!(accepted(&[stacked]), [[false], [false]]);
}

/// `XOR`s cut or repeated to a length that is no program's.
#[rstest]
fn a_wrong_length_is_judged_alike(#[values(0, 1, SLOTS - 1, SLOTS + 1, 3 * SLOTS)] len: usize) {
    let rows = len.div_ceil(SLOTS);
    let words = instruction(pinned::OP_XOR, 3, 0);
    let mut stacked: Vec<u64> = words.iter().flat_map(|&word| vec![word; rows]).collect();
    stacked.truncate(len);
    assert_eq!(accepted(&[stacked]), [[false], [false]]);
}

#[test]
fn the_flag_word_keeps_its_slot() {
    assert_eq!(KECCAK_BYTECODE_FLAG_SLOT, reference_verifier::KECCAK_BYTECODE_FLAG_SLOT);
}

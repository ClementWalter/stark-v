//! Check the ordered windows used by the guest and the words seen by the witness.

use rand::{Rng, SeedableRng, rngs::SmallRng};
use reference_verifier::{keccak as reference, layout as pinned};
use rstest::rstest;
use verifier::{keccak as declared, layout as local};

#[test]
fn virtual_word_windows() {
    macro_rules! windows {
        ($source:ident) => {{
            let fields = |w: &$source::Window| [w.slot, w.from, w.len, w.to];
            let inputs = (0..$source::INPUT_WORDS)
                .map(|i| $source::input_word_windows(i).iter().map(fields).collect::<Vec<_>>())
                .collect::<Vec<_>>();
            let outputs = (0..$source::OUTPUT_WORDS)
                .map(|i| $source::output_word_windows(i).iter().map(fields).collect::<Vec<_>>())
                .collect::<Vec<_>>();
            (inputs, outputs)
        }};
    }
    assert_eq!(windows!(declared), windows!(reference));
}

#[rstest]
#[case::zero(0)]
#[case::alternating(0xaaaa_aaaa_aaaa_aaaa)]
#[case::ones(u64::MAX)]
fn virtual_word_values(#[case] flags: u64) {
    let mut rng = SmallRng::seed_from_u64(flags);
    let lanes = std::array::from_fn(|_| rng.random());
    let (b, a) = rng.random();
    assert_eq!(
        (
            declared::input_words(&lanes, flags, b, a),
            declared::output_words(&lanes),
        ),
        (
            reference::input_words(&lanes, flags, b, a),
            reference::output_words(&lanes),
        ),
    );
}

#[rstest]
fn state_lane_columns(#[values(false, true)] odd: bool) {
    assert_eq!(local::keccak_cell_lanes(odd), pinned::keccak_cell_lanes(odd));
}

#[rstest]
fn placed_write_columns(#[values(0, 1, 2, 3, 4, 5, 6, 7)] place: usize) {
    // At a selected placement the state limb cancels. Only the ISA's window and fill terms remain.
    let mut rng = SmallRng::seed_from_u64(0x9c35_d830 + place as u64);
    let table = &local::tables()[local::OP_KECCAK];
    let mut row: Vec<_> = (0..table.columns.len())
        .map(|_| verifier::E::new(rng.random(), 0, 0))
        .collect();
    row[pinned::KECCAK_INW..pinned::KECCAK_INW + pinned::KECCAK_FLAGS].fill(verifier::E::ZERO);
    row[pinned::KECCAK_INW + pinned::KECCAK_FLAG_PLACE + place] = verifier::E::ONE;
    let cells = pinned::placed_cells(2 * place);
    let writes = &table.flushes.pull()[2 + pinned::KECCAK_READ_CELLS..];
    let actual: Vec<_> = writes[..cells]
        .iter()
        .flat_map(|tuple| &tuple[3..5])
        .map(|form| form.evaluate(&row))
        .collect();
    let expected: Vec<_> = (0..2 * cells)
        .map(|limb| {
            pinned::keccak_place_limb(place, limb)
                .map(|i| row[i])
                .sum::<verifier::E>()
        })
        .collect();
    assert_eq!(actual, expected);
}

//! Compare ordered guest inputs and native evaluations across distinct verifier crates.

use rand::{Rng, SeedableRng, rngs::SmallRng};
use rstest::rstest;

type Word = [u64; 3];

#[test]
fn public_input_lines_follow_the_guests_claim_order() {
    use reference_verifier::layout::{MEMORY_0, MEMORY_1, MEMORY_2};

    // Distinct limbs detect both swapped words and swapped columns.
    let lines = verifier::layout::public_input_lines([[11, 12], [21, 22]]);
    assert_eq!(lines, [(MEMORY_0, [11, 21]), (MEMORY_1, [12, 22]), (MEMORY_2, [0, 0])]);
}

#[test]
fn public_input_challenge_varies_the_low_address_bit() {
    assert_eq!(verifier::layout::PUBLIC_AXIS, 0);
}

#[derive(Debug, PartialEq, Eq)]
struct Coordinate {
    terms: Vec<(Vec<usize>, Word)>,
    evaluations: Vec<Word>,
}

#[derive(Debug, PartialEq, Eq)]
struct Table {
    opcode: usize,
    columns: Vec<String>,
    padding: Vec<Word>,
    sides: [Vec<Vec<Coordinate>>; 2],
}

// The field and form types belong to separate packages. Compare their public data.
macro_rules! snapshot {
    ($function:ident, $package:ident) => {
        fn $function(table: &$package::layout::Table, samples: &[Vec<Word>]) -> Table {
            use $package::{E, layout::Form};

            let word = |x: E| [x.c0, x.c1, x.c2];
            let points: Vec<Vec<E>> = samples
                .iter()
                .map(|row| row.iter().map(|&[a, b, c]| E::new(a, b, c)).collect())
                .collect();
            let coordinate = |form: &Form| Coordinate {
                terms: form
                    .terms()
                    .filter(|&(_, coefficient)| coefficient != E::ZERO)
                    .map(|(m, c)| (m.to_vec(), word(c)))
                    .collect(),
                evaluations: points.iter().map(|row| word(form.evaluate(row))).collect(),
            };
            Table {
                opcode: table.opcode,
                columns: table.columns.clone(),
                padding: table.padding.iter().copied().map(word).collect(),
                sides: [table.flushes.push(), table.flushes.pull()].map(|side| {
                    side.iter()
                        .map(|tuple| tuple.iter().map(coordinate).collect())
                        .collect()
                }),
            }
        }
    };
}

snapshot!(declared, verifier);
snapshot!(reference, reference_verifier);

#[rstest]
#[case::xor(reference_verifier::layout::OP_XOR)]
#[case::mul_native(reference_verifier::layout::OP_MUL)]
#[case::set_constant(reference_verifier::layout::OP_SET)]
#[case::deref(reference_verifier::layout::OP_DEREF)]
#[case::keccak(reference_verifier::layout::OP_KECCAK)]
#[case::jump(reference_verifier::layout::OP_JUMP)]
fn ordered_layout_and_evaluations(#[case] opcode: usize) {
    let expected = &reference_verifier::layout::tables()[opcode];
    let actual = &verifier::layout::tables()[opcode];
    let mut rng = SmallRng::seed_from_u64(0x9c35_d830 + opcode as u64);
    let samples: Vec<Vec<Word>> = (0..32)
        .map(|_| (0..expected.columns.len()).map(|_| rng.random()).collect())
        .collect();
    assert_eq!(declared(actual, &samples), reference(expected, &samples));
}

macro_rules! compare_constants {
    ($($name:ident),+ $(,)?) => {
        #[rstest]
        $(#[case(verifier::layout::$name, reference_verifier::layout::$name)])+
        fn scalar_constants(#[case] actual: usize, #[case] expected: usize) {
            assert_eq!(actual, expected);
        }
    };
}

compare_constants!(
    BUS_BITS,
    NUM_GLOBAL_COLUMNS,
    MEMORY_0,
    MEMORY_1,
    MEMORY_2,
    MEMORY_FINAL_COUNTERS,
    BYTECODE_FINAL_COUNTERS,
    QKECCAK,
    K_BITS,
    KECCAK_DEPTH,
    KECCAK_MIN_STEPS_LOG,
    MAX_TABLE_LOG,
    MIN_LOG_MEMORY,
    MAX_LOG_MEMORY,
    MAX_LOG_BYTECODE,
    MIN_STACKED_LOG,
    MAX_STACKED_LOG,
    OP_XOR,
    OP_MUL,
    OP_SET,
    OP_DEREF,
    OP_JUMP,
    OP_KECCAK,
    N_TABLES,
    KECCAK_READS,
    KECCAK_CAP_CELLS,
    KECCAK_STATE_CELLS,
    KECCAK_SLOT_CELLS,
    KECCAK_READ_CELLS,
    KECCAK_FLAG_IN_ODD,
    KECCAK_FLAG_OUT_ODD,
    KECCAK_FLAG_VAL,
    KECCAK_FLAG_STATE,
    KECCAK_FLAG_TWO,
    KECCAK_FLAG_PLACE,
    KECCAK_FLAGS,
    KECCAK_FLAG_COL,
    KECCAK_PART_B_COL,
    KECCAK_PART_A_COL,
    KECCAK_FILL_COL,
    KECCAK_FILL_B_COL,
    KECCAK_FILL_A_COL,
    KECCAK_IN,
    KECCAK_OUT,
    KECCAK_INW,
    KECCAK_CNT,
    KECCAK_COUNTS,
    QKECCAK_SLOTS,
    QKECCAK_SPARE,
    N_COLUMNS,
);

use reference_verifier::layout as pinned;
use verifier::layout as local;

#[rstest]
#[case::widths(local::TABLE_WIDTHS, pinned::TABLE_WIDTHS)]
#[case::bases(local::GLOBAL_COLUMN_BASES, pinned::GLOBAL_COLUMN_BASES)]
#[case::floors(local::TABLE_LOG_FLOORS, pinned::TABLE_LOG_FLOORS)]
fn table_geometry(#[case] actual: [usize; pinned::N_TABLES], #[case] expected: [usize; pinned::N_TABLES]) {
    assert_eq!(actual, expected);
}

#[test]
fn keccak_columns() {
    let mut columns = 0..pinned::N_COLUMNS;
    assert!(columns.all(|i| {
        local::qkeccak_slot(i) == pinned::qkeccak_slot(i)
            && local::keccak_column(i).map(|c| c.is_virtual()) == pinned::keccak_column(i).map(|c| c.is_virtual())
    }));
}

#[rstest]
#[case::minimum(0)]
#[case::typical(19)]
#[case::maximum(pinned::MAX_LOG_BYTECODE)]
fn guest_kappas(#[case] log: usize) {
    assert_eq!(
        (
            local::column_kappa_sources(log),
            local::block_kappa_sources(log),
            local::min_execution_stacked_log(log),
        ),
        (
            pinned::column_kappa_sources(log),
            pinned::block_kappa_sources(log),
            pinned::min_execution_stacked_log(log),
        ),
    );
}

#[rstest]
#[case::minimum(1, 0, [0; pinned::N_TABLES])]
#[case::unequal(20, 17, [1, 255, 256, 257, 512, 513])]
#[case::equal(12, 12, [4096; pinned::N_TABLES])]
fn placements(#[case] memory: usize, #[case] bytecode: usize, #[case] rows: [u64; pinned::N_TABLES]) {
    macro_rules! stack {
        ($layout:ident) => {{
            let heights = $layout::table_log_heights(&rows);
            let (columns, log, lanes) = $layout::stacked_placements(memory, bytecode, &heights);
            let positions = columns
                .into_iter()
                .map(|column| column.map(|p| (p.variables, p.index)))
                .collect::<Vec<_>>();
            (heights, positions, log, lanes)
        }};
    }
    assert_eq!(stack!(local), stack!(pinned));
}

//! The data `define_binary_air!` emits for a machine small enough to check by
//! hand, one language feature a case.

use machine::{BOUNDARIES, Coordinate, Extent, Form, Kind, SHARED, Source, TABLES, Term, Window};
use rstest::rstest;

mod machine {
    binary_air_macros::define_binary_air! {
        bus 16;
        relation state(pc, fp) = 0;
        relation memory(address, count, v0, v1, v2) = 1;
        relation bytecode(pc, count, opcode, ..) = 2;
        constraints = 3;

        const LANES = [0, 1, -1];
        const FLAGS = 2;

        shared {
            mem: [3] over memory;
            mem_final over memory;
            bytecode_final over bytecode;
            carrier over hash * 32;
        }

        boundary one { emit state(1, 1); consume state(last_pc, 1); }
        boundary bytecode {
            emit bytecode(index, 1, program);
            consume bytecode(index, bytecode_final, program);
        }

        inline fn product(a: [felt; 3], b: [felt; 3]) {
            return map(k, 0..3, sum(i, 0..3, sum(j, 0..3,
                if (i + j == k) || (i + j == k + 3) || (i + j == k + 2 && k > 0) {
                    a[i] * b[j]
                } else {
                    0
                }
            )));
        }

        table xor = 0 from trace.xor as Op::Xor { .. },
              mul = 1 from trace.mul as Op::Mul { .. } {
            columns {
                fp = 0;
                a: [3] = 0;
                b: [3] = 0;
                cnt: count = 0;
            }
            let c = if opcode == 1 { product(a, b) } else { map(k, 0..3, a[k] + b[k]) };
            access(cnt) memory(fp * g ** 2, c[0], c[1], c[2]);
        }

        table hash = 2 from trace.hash as Op::Hash { .. } {
            min_log_rows = 9;
            columns {
                r#in: [25] in carrier[0] = 0;
                in carrier[25..] { pc = 0; flags = 0; rest: [5] = 0; }
                cnt: [2] count = 0;
                permute output = keccak_f(r#in);
                virtual flag: [FLAGS] = |k| bits(flags, k..k + 1);
                virtual high = bits(output[1], 32..64) + (bits(output[2], 0..32) << 32);
            }
            access(cnt[0]) bytecode(pc, tag, flags);
            access(cnt[1], flag[0] + flag[1]) memory(pc, word(bits(output[1], 32..64) + (bits(output[2], 0..32) << 32)), 0, 0);
            assert flags == pc;
            assert word(bits(output[1], 32..64) + (bits(output[2], 0..32) << 32)) == pc;
            constrain sum(l, 0..25, r#in[l]) + sum(k, 0..5, rest[k]);
        }
    }
}

fn term(monomial: &'static [usize], coefficient: u64) -> Term {
    Term {
        monomial,
        coefficient,
    }
}

const PC: usize = machine::hash::PC;
const FLAGS: usize = machine::hash::FLAGS;
const CNT: usize = machine::hash::CNT;
const FLAG: usize = machine::hash::FLAG;
const CARRIER: usize = machine::shared::CARRIER;

#[rstest]
#[case::separator(TABLES[0].push[0][0], vec![term(&[], 2)])]
#[case::power_binds_tighter_than_product(TABLES[0].push[0][1], vec![term(&[0], 4)])]
#[case::pushed_count(TABLES[0].push[0][2], vec![term(&[7], 2)])]
#[case::pulled_count(TABLES[0].pull[0][2], vec![term(&[7], 1)])]
#[case::sum(TABLES[0].push[0][3], vec![term(&[1], 1), term(&[4], 1)])]
#[case::low_product(TABLES[1].push[0][3], vec![term(&[1, 4], 1), term(&[2, 6], 1), term(&[3, 5], 1)])]
#[case::high_product(TABLES[1].push[0][5], vec![term(&[1, 6], 1), term(&[2, 5], 1), term(&[3, 4], 1), term(&[3, 6], 1)])]
#[case::opcode_tag(TABLES[2].push[0][3], vec![term(&[], 4)])]
#[case::gated_count(TABLES[2].push[1][2], vec![term(&[CNT + 1], 1), term(&[CNT + 1, FLAG], 3), term(&[CNT + 1, FLAG + 1], 3)])]
#[case::word_by_its_bits(TABLES[2].push[1][3], vec![term(&[machine::hash::HIGH], 1)])]
#[case::zero(TABLES[2].push[1][4], vec![])]
#[case::constraint_separator(TABLES[2].push[2][0], vec![term(&[], 8)])]
#[case::equality(TABLES[2].push[2][1], vec![term(&[PC], 1), term(&[FLAGS], 1)])]
#[case::output_word_in_the_body(TABLES[2].push[2][2], vec![term(&[PC], 1), term(&[machine::hash::HIGH], 1)])]
#[case::constraint_pull(TABLES[2].pull[2][1], vec![])]
fn a_coordinate_is(#[case] form: Form, #[case] expected: Vec<Term>) {
    assert_eq!(form, expected);
}

#[rstest]
#[case::array_in_slots(3, "in_3", Kind::Slot { carrier: CARRIER, slot: 3 }, false)]
#[case::riding(PC, "pc", Kind::Slot { carrier: CARRIER, slot: 25 }, false)]
#[case::count(CNT + 1, "cnt_1", Kind::Committed, true)]
#[case::word(FLAG, "flag_0", Kind::Virtual, false)]
fn a_column_is(#[case] index: usize, #[case] name: &str, #[case] kind: Kind, #[case] count: bool) {
    let column = TABLES[2].columns[index];
    assert_eq!(
        (column.name, column.kind, column.count),
        (name, kind, count)
    );
}

#[test]
fn a_word_keeps_its_windows() {
    let window = |source, from, len, to| Window {
        source,
        from,
        len,
        to,
    };
    assert_eq!(
        TABLES[2].words[2].windows,
        [
            window(Source::Output(1), 32, 32, 0),
            window(Source::Output(2), 0, 32, 32)
        ]
    );
}

#[rstest]
#[case::constant(0, 1, Coordinate::Constant(1))]
#[case::end(0, 1, Coordinate::LastPc)]
#[case::index(1, 1, Coordinate::Index)]
#[case::shared(1, 2, Coordinate::Shared(machine::shared::BYTECODE_FINAL))]
#[case::program(1, 3, Coordinate::Program(3))]
#[case::last_slot(1, 15, Coordinate::Program(15))]
fn a_boundary_holds(#[case] boundary: usize, #[case] slot: usize, #[case] coordinate: Coordinate) {
    let boundary = BOUNDARIES[boundary];
    assert!(boundary.push[slot] == coordinate || boundary.pull[slot] == coordinate);
}

#[rstest]
#[case::an_array(machine::shared::MEM, Extent::Memory)]
#[case::a_table(CARRIER, Extent::Table(machine::hash::OPCODE))]
fn a_shared_column_spans(#[case] column: usize, #[case] extent: Extent) {
    assert_eq!(SHARED[column].extent, extent);
}

#[test]
fn a_static_array_is_exported() {
    assert_eq!(machine::LANES, [0, 1, -1]);
}

#[test]
fn a_table_keeps_its_least_height() {
    assert_eq!(TABLES[2].min_log_rows, 9);
}

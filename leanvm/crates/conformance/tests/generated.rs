//! Check generated constants before the verifier turns them into runtime tables.

use rand::{Rng, SeedableRng, rngs::SmallRng};
use reference_verifier::{E, layout as pinned};
use rstest::rstest;
use verifier::layout::machine::{Form, Kind, TABLES};

fn evaluate(form: Form, point: &[E]) -> E {
    form.iter()
        .map(|term| {
            let coefficient = E::new(term.coefficient, 0, 0);
            term.monomial.iter().fold(coefficient, |value, &i| value * point[i])
        })
        .sum()
}

#[rstest]
#[case::xor(pinned::OP_XOR)]
#[case::mul_native(pinned::OP_MUL)]
#[case::jump(pinned::OP_JUMP)]
#[case::set_constant(pinned::OP_SET)]
#[case::deref(pinned::OP_DEREF)]
#[case::keccak(pinned::OP_KECCAK)]
fn generated_coordinates(#[case] opcode: usize) {
    let source = &TABLES[opcode];
    let expected = &pinned::tables()[opcode];
    let mut rng = SmallRng::seed_from_u64(0x9c35_d830 + opcode as u64);
    let points: Vec<Vec<E>> = (0..32)
        .map(|_| {
            expected
                .columns
                .iter()
                .map(|_| E::new(rng.random(), rng.random(), rng.random()))
                .collect()
        })
        .collect();
    let actual = [source.push, source.pull].map(|tuples| {
        tuples
            .iter()
            .map(|tuple| {
                tuple
                    .iter()
                    .map(|&form| {
                        let terms: Vec<_> = form
                            .iter()
                            .map(|term| (term.monomial.to_vec(), E::new(term.coefficient, 0, 0)))
                            .collect();
                        let values: Vec<_> = points.iter().map(|point| evaluate(form, point)).collect();
                        (terms, values)
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    });
    let reference = [expected.flushes.push(), expected.flushes.pull()].map(|tuples| {
        tuples
            .iter()
            .map(|tuple| {
                tuple
                    .iter()
                    .map(|form| {
                        let terms: Vec<_> = form
                            .terms()
                            .filter(|&(_, c)| c != E::ZERO)
                            .map(|(monomial, c)| (monomial.to_vec(), c))
                            .collect();
                        let values: Vec<_> = points.iter().map(|point| form.evaluate(point)).collect();
                        (terms, values)
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(actual, reference);
}

#[test]
fn generated_column_roles() {
    let actual: Vec<_> = TABLES
        .iter()
        .map(|table| {
            let columns: Vec<_> = table.columns.iter().map(|c| (c.name, c.count, c.kind)).collect();
            (table.opcode, table.min_log_rows, columns)
        })
        .collect();
    let tables = pinned::tables();
    let expected: Vec<_> = tables
        .iter()
        .map(|table| {
            let columns: Vec<_> = table
                .columns
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let global = pinned::GLOBAL_COLUMN_BASES[table.opcode] + i;
                    let kind = match pinned::keccak_column(global) {
                        None => Kind::Committed,
                        Some(pinned::KeccakColumn::Slot(slot)) => Kind::Slot {
                            carrier: pinned::QKECCAK,
                            slot,
                        },
                        Some(pinned::KeccakColumn::Virtual) => Kind::Virtual,
                    };
                    (name.as_str(), name.starts_with("cnt"), kind)
                })
                .collect();
            (table.opcode, pinned::TABLE_LOG_FLOORS[table.opcode], columns)
        })
        .collect();
    assert_eq!(actual, expected);
}

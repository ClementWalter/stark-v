//! Render decimal tokens without changing the guest compiler's input grammar.

use verifier::layout::{self, machine};

pub const TEMPLATE: &str = include_str!("../../reference/guests/lean_ethereum.py");

fn replace(source: &mut String, anchor: &str, count: usize, value: String) {
    // A changed upstream expression must never silently bypass rendering.
    assert_eq!(source.matches(anchor).count(), count, "guest anchor {anchor}");
    *source = source.replace(anchor, &value);
}

#[derive(Clone, Copy)]
struct Geometry {
    sides: usize,
    tuple_bits: usize,
    slots: usize,
    table: usize,
    lanes: usize,
    z_bits: usize,
    lane_bits: usize,
    at: i64,
    bytes: i64,
    cell: i64,
    placed: &'static [i64],
    reads: i64,
    rate: i64,
}

const DECLARED: Geometry = Geometry {
    sides: verifier::N_BUS_TREES,
    tuple_bits: layout::BUS_BITS,
    slots: machine::BUS_WIDTH,
    table: layout::OP_KECCAK,
    lanes: machine::STATE_LANES as usize,
    z_bits: layout::K_BITS.ilog2() as usize,
    lane_bits: (machine::STATE_LANES as usize).next_power_of_two().ilog2() as usize,
    at: machine::VALUE_AT[0],
    bytes: machine::VALUE_BYTES,
    cell: machine::CELL_BYTES,
    placed: &machine::PLACED_CELLS,
    reads: machine::KECCAK_READS,
    rate: machine::RATE_LANES,
};

pub fn source() -> String {
    render(TEMPLATE, DECLARED)
}

fn render(template: &str, geometry: Geometry) -> String {
    let mut guest = template.to_owned();
    for (name, value) in [
        ("N_GKR_SIDES", geometry.sides),
        ("N_TUPLE_BITS", geometry.tuple_bits),
        ("N_TUPLE_SLOTS", geometry.slots),
        ("TABLE_KECCAK", geometry.table),
        ("KECCAK_LANES", geometry.lanes),
        ("KECCAK_Z_BITS", geometry.z_bits),
        ("KECCAK_LANE_BITS", geometry.lane_bits),
    ] {
        let prefix = format!("\n{name} = ");
        let (_, tail) = template.split_once(&prefix).expect("missing guest assignment");
        let line = tail.lines().next().expect("missing guest literal");
        let digits = line.split('#').next().unwrap().trim_end();
        assert!(
            !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()),
            "expected decimal guest literal for {name}"
        );
        assert_eq!(template.matches(&prefix).count(), 1, "{name}");
        replace(&mut guest, &format!("{prefix}{digits}"), 1, format!("{prefix}{value}"));
    }

    let (at, bytes, cell) = (geometry.at, geometry.bytes, geometry.cell);
    for index in ["i", "ch"] {
        for op in ["//", "%"] {
            replace(
                &mut guest,
                &format!("(42 + 20 * {index}) {op} 16"),
                1,
                format!("({at} + {bytes} * {index}) {op} {cell}"),
            );
        }
    }

    // The guest encodes the cell count with one division over even offsets.
    let cells = geometry.placed;
    let base = cells[0];
    let divisor = 2 * cells.iter().position(|&n| n != base).expect("placement threshold");
    for (index, &count) in cells.iter().enumerate() {
        assert_eq!(count as usize, base as usize + 2 * index / divisor);
    }
    replace(
        &mut guest,
        "out[at:at + 2 + place // 14]",
        3,
        format!("out[at:at + {base} + place // {divisor}]"),
    );
    replace(
        &mut guest,
        "cap=states[at + 9:at + KECCAK_STATE]",
        2,
        format!("cap=states[at + {}:at + KECCAK_STATE]", geometry.reads),
    );
    let lanes = cell as usize * 8 / layout::K_BITS;
    replace(
        &mut guest,
        "const(17 * b // 2)",
        1,
        format!("const({} * b // {lanes})", geometry.rate),
    );
    guest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "expected decimal guest literal")]
    fn trailing_expression_fails() {
        let template = TEMPLATE.replace("N_TUPLE_SLOTS = 16", "N_TUPLE_SLOTS = 16 + 1");
        render(&template, DECLARED);
    }

    #[test]
    fn source_is_byte_identical() {
        assert_eq!(source(), TEMPLATE);
    }

    #[rstest::rstest]
    #[case::trees(Geometry { sides: 4, ..DECLARED }, "N_GKR_SIDES = 4")]
    #[case::bits(Geometry { tuple_bits: 6, ..DECLARED }, "N_TUPLE_BITS = 6")]
    #[case::slots(Geometry { slots: 32, ..DECLARED }, "N_TUPLE_SLOTS = 32")]
    #[case::table(Geometry { table: 7, ..DECLARED }, "TABLE_KECCAK = 7")]
    #[case::lanes(Geometry { lanes: 24, ..DECLARED }, "KECCAK_LANES = 24")]
    #[case::z(Geometry { z_bits: 7, ..DECLARED }, "KECCAK_Z_BITS = 7")]
    #[case::lane_bits(Geometry { lane_bits: 6, ..DECLARED }, "KECCAK_LANE_BITS = 6")]
    #[case::offset(Geometry { at: 44, ..DECLARED }, "(44 + 20 * i) // 16")]
    #[case::bytes(Geometry { bytes: 22, ..DECLARED }, "(42 + 22 * ch) % 16")]
    #[case::cell(Geometry { cell: 24, ..DECLARED }, "(42 + 20 * ch) // 24")]
    #[case::placed(Geometry { placed: &[2, 2, 2, 2, 2, 2, 3, 3], ..DECLARED }, "out[at:at + 2 + place // 12]")]
    #[case::capacity(Geometry { reads: 8, ..DECLARED }, "cap=states[at + 8:at + KECCAK_STATE]")]
    #[case::rate(Geometry { rate: 15, ..DECLARED }, "const(15 * b // 2)")]
    fn sensitivity(#[case] geometry: Geometry, #[case] expression: &str) {
        assert!(render(TEMPLATE, geometry).contains(expression) && !TEMPLATE.contains(expression));
    }

    #[test]
    #[should_panic(expected = "guest anchor")]
    fn missing_stream_anchor_fails() {
        render(&TEMPLATE.replace("17 * b", "b * 17"), DECLARED);
    }

    #[test]
    #[should_panic(expected = "guest anchor")]
    fn duplicate_stream_anchor_fails() {
        render(&format!("{TEMPLATE}\nconst(17 * b // 2)"), DECLARED);
    }
}

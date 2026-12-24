//! Render decimal tokens without changing the guest compiler's input grammar.

use verifier::layout::{self, machine};

pub const TEMPLATE: &str = include_str!("../../reference/guests/lean_ethereum.py");

fn replace(source: &mut String, anchor: &str, count: usize, value: String) {
    // A changed upstream expression must never silently bypass rendering.
    assert_eq!(source.matches(anchor).count(), count, "guest anchor {anchor}");
    *source = source.replace(anchor, &value);
}

pub fn source() -> String {
    render(TEMPLATE, machine::BUS_WIDTH)
}

fn render(template: &str, width: usize) -> String {
    let mut guest = template.to_owned();
    for (name, value) in [
        ("N_GKR_SIDES", verifier::N_BUS_TREES),
        ("N_TUPLE_BITS", width.ilog2() as usize),
        ("N_TUPLE_SLOTS", width),
        ("TABLE_KECCAK", layout::OP_KECCAK),
        ("KECCAK_LANES", machine::STATE_LANES as usize),
        ("KECCAK_Z_BITS", layout::K_BITS.ilog2() as usize),
        ("KECCAK_LANE_BITS", (machine::STATE_LANES as usize).next_power_of_two().ilog2() as usize),
    ] {
        let prefix = format!("\n{name} = ");
        let (_, tail) = template.split_once(&prefix).expect("missing guest assignment");
        let digits = tail.split_whitespace().next().unwrap();
        digits.parse::<usize>().expect("expected decimal guest literal");
        assert_eq!(template.matches(&prefix).count(), 1, "{name}");
        replace(&mut guest, &format!("{prefix}{digits}"), 1, format!("{prefix}{value}"));
    }

    let (at, bytes, cell) = (machine::VALUE_AT[0], machine::VALUE_BYTES, machine::CELL_BYTES);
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
    let cells = machine::PLACED_CELLS;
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
        format!("cap=states[at + {}:at + KECCAK_STATE]", machine::KECCAK_READS),
    );
    let lanes = cell as usize * 8 / layout::K_BITS;
    replace(
        &mut guest,
        "const(17 * b // 2)",
        1,
        format!("const({} * b // {lanes})", machine::RATE_LANES),
    );
    guest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_is_byte_identical() {
        assert_eq!(source(), TEMPLATE);
    }

    #[test]
    fn a_wider_bus_changes_the_guest() {
        let width = machine::BUS_WIDTH * 2;
        assert!(render(TEMPLATE, width).contains(&format!("\nN_TUPLE_SLOTS = {width}\n")));
    }

    #[test]
    #[should_panic(expected = "guest anchor")]
    fn missing_stream_anchor_fails() {
        render(&TEMPLATE.replace("17 * b", "b * 17"), machine::BUS_WIDTH);
    }

    #[test]
    #[should_panic(expected = "guest anchor")]
    fn duplicate_stream_anchor_fails() {
        render(&format!("{TEMPLATE}\nconst(17 * b // 2)"), machine::BUS_WIDTH);
    }
}

//! Preprocessed lookup tables for zkVM AIR constraints.
//!
//! Each table is constant across executions and is committed before the main
//! trace during proving. Multiplicity counters are driven from trace lookup
//! entries whose relation names appear in the `preprocessed` section of
//! [`crate::relations`].

pub mod bitwise;
pub mod range_check_20;
pub mod range_check_8_11;
pub mod range_check_8_8;
pub mod range_check_8_8_4;
pub mod range_check_m31;

// Macro-generated code (`relations!` here, `components!` and the e2e harness
// in the prover) resolves the trait and aggregates through
// `<crate>::preprocessed::…` so the same expansion works in any crate that
// exposes a `preprocessed` module of this shape. The prover satisfies that
// contract by re-exporting this module wholesale; this re-export is what
// brings the macro-generated types into the shape.
pub use crate::relations::{Counter, Counters, PreProcessedTrace, PreprocessedTable};

#[cfg(test)]
mod tests {
    use super::*;
    use stwo::core::fields::m31::M31;
    use stwo::prover::backend::simd::m31::PackedM31;

    /// One past the last value of the 20-bit table.
    const OUTSIDE: u32 = 1 << 20;

    fn packed(value: u32) -> PackedM31 {
        PackedM31::broadcast(M31::from(value))
    }

    #[test]
    fn a_value_inside_the_table_is_counted_in_its_row() {
        let mut counter = Counter::<range_check_20::Table>::new();
        counter.register(packed(1), &[packed(OUTSIDE - 1)]);
        // Every one of the 16 SIMD lanes registers the value once.
        assert_eq!(counter.counts[OUTSIDE as usize - 1], 16);
    }

    #[test]
    fn a_value_outside_the_table_is_counted_in_no_row() {
        let mut counter = Counter::<range_check_20::Table>::new();
        counter.register(packed(1), &[packed(OUTSIDE)]);
        assert!(counter.counts.iter().all(|&count| count == 0));
    }
}

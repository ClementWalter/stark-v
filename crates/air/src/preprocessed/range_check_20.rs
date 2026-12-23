//! Range check table for values in [0, 2^20).
//!
//! Single column containing values [0, 1, 2, ..., 2^20 - 1].
//! Used for range checking clock differences and other bounded values.

/// Range check 20-bit table.
pub struct Table;

#[cfg(test)]
mod tests {
    use stwo::prover::backend::Column;
    use stwo::prover::backend::simd::m31::PackedM31;

    use super::Table;
    use crate::preprocessed::PreprocessedTable;

    /// Test that gen_columns[index(values)] == values for all valid indices.
    #[allow(clippy::needless_range_loop)]
    #[test]
    fn test_index_roundtrip() {
        let columns = Table::gen_columns();
        let col_value = columns[0].values.to_cpu();

        for index in 0..col_value.len() {
            let v = col_value[index];

            let packed_v = PackedM31::broadcast(v);
            let values = [packed_v];

            let computed_indices = Table::index(&values);

            assert_eq!(
                computed_indices[0], index as u32,
                "index mismatch at idx {index}"
            );
        }
    }
}

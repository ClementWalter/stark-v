//! Transposition of typed fixed rows into the preprocessed trace.
//!
//! `define_air_fns!` generates one `<Fn>FixedRow` per component from the same
//! declaration that names its preprocessed columns, so a schedule never states
//! a column position.

use simd::AlignedVec;
use stwo::core::ColumnVec;
use stwo::core::fields::m31::BaseField;
use stwo::core::poly::circle::CanonicCoset;
use stwo::prover::backend::simd::SimdBackend;
use stwo::prover::backend::simd::column::BaseColumn;
use stwo::prover::poly::BitReversedOrder;
use stwo::prover::poly::circle::CircleEvaluation;

/// A trace column must hold a full SIMD vector.
pub(crate) const MIN_LOG_SIZE: u32 = stwo::prover::backend::simd::m31::LOG_N_LANES;
/// The trace must fit on a canonical circle domain.
pub(crate) const MAX_LOG_SIZE: u32 = stwo::core::poly::circle::MAX_CIRCLE_DOMAIN_LOG_SIZE;

/// Columns of a fixed schedule in declaration order, zero-padded to `log_size`.
///
/// # Panics
///
/// Panics if the schedule holds more than `2^log_size` rows.
pub fn fixed_columns<Row: Into<[u32; N]>, const N: usize>(
    rows: impl IntoIterator<Item = Row>,
    log_size: u32,
) -> ColumnVec<CircleEvaluation<SimdBackend, BaseField, BitReversedOrder>> {
    let size = 1_usize << log_size;
    let mut columns: [AlignedVec<u32>; N] = core::array::from_fn(|_| {
        let mut column = AlignedVec::with_capacity(size);
        column.resize(size, 0);
        column
    });
    for (index, row) in rows.into_iter().enumerate() {
        for (column, value) in columns.iter_mut().zip(row.into()) {
            column[index] = value;
        }
    }
    let domain = CanonicCoset::new(log_size).circle_domain();
    columns
        .into_iter()
        .map(|column| CircleEvaluation::new(domain, BaseColumn::from(column)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(rows: &[[u32; 2]], log_size: u32) -> Vec<Vec<u32>> {
        fixed_columns(rows.iter().copied(), log_size)
            .into_iter()
            .map(|column| {
                column
                    .values
                    .into_cpu_vec()
                    .into_iter()
                    .map(|value| value.0)
                    .collect()
            })
            .collect()
    }

    #[test]
    fn rows_are_transposed_and_zero_padded() {
        let mut first = vec![0; 16];
        first[..2].copy_from_slice(&[1, 3]);
        let mut second = vec![0; 16];
        second[..2].copy_from_slice(&[2, 4]);
        assert_eq!(values(&[[1, 2], [3, 4]], 4), [first, second]);
    }

    #[test]
    #[should_panic]
    fn rows_beyond_the_domain_are_rejected() {
        values(&[[1, 2]; 17], 4);
    }
}

//! Felt-defined RV32IM opcode components.

pub mod auipc;
pub mod base_alu_imm;
pub mod base_alu_reg;
pub mod branch_eq;
pub mod branch_lt;
pub mod div;
pub mod jal;
pub mod jalr;
pub mod load_store;
pub mod lt_imm;
pub mod lt_reg;
pub mod lui;
pub mod mul;
pub mod mulh;
pub mod shifts_imm;
pub mod shifts_reg;

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use stwo::core::fields::m31::BaseField;

    use crate::trace::access_timestamp;
    use crate::trace::prover_columns::{BaseAluRegColumns, LoadStoreColumns};

    const CLOCK: u32 = 7;

    /// Timestamps of the memory tuples a row emits or consumes at its own clock.
    fn emitted_timestamps(entries: Vec<(BaseField, Vec<BaseField>)>) -> Vec<u32> {
        const MEMORY_ACCESS_ARITY: usize = 7;
        entries
            .into_iter()
            .map(|(_, tuple)| tuple)
            .filter(|tuple| tuple.len() == MEMORY_ACCESS_ARITY && tuple[2].0 != 0)
            .map(|tuple| tuple[2].0)
            .collect()
    }

    fn row(names: &[&str]) -> Vec<BaseField> {
        names
            .iter()
            .map(|name| BaseField::from(if *name == "clock" { CLOCK } else { 0 }))
            .collect()
    }

    #[rstest]
    #[case::register_operands(
        BaseAluRegColumns::from_iter(row(BaseAluRegColumns::<()>::NAMES)).evaluation().1
    )]
    #[case::load_store(
        LoadStoreColumns::from_iter(row(LoadStoreColumns::<()>::NAMES)).evaluation().1
    )]
    fn accesses_follow_operand_order(#[case] entries: Vec<(BaseField, Vec<BaseField>)>) {
        assert_eq!(
            emitted_timestamps(entries),
            [0, 1, 2].map(|slot| access_timestamp(CLOCK, slot))
        );
    }
}

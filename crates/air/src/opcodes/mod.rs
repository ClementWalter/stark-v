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

    use crate::relations::relation_types::memory_access;
    use crate::trace::prover_columns::{
        AuipcColumns, BaseAluRegColumns, JalrColumns, LoadStoreColumns,
    };
    use crate::trace::{MEMORY_SPACE, REGISTER_SPACE, access_timestamp};

    const CLOCK: u32 = 7;

    /// Timestamps of the memory tuples a row emits or consumes at its own clock.
    fn emitted_timestamps(entries: Vec<(BaseField, Vec<BaseField>)>) -> Vec<u32> {
        entries
            .into_iter()
            .map(|(_, tuple)| tuple)
            .filter(|tuple| tuple.len() == memory_access::ARITY && tuple[2].0 != 0)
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

    // Load/store uses boolean selectors directly as tags for dynamic word accesses.
    #[rstest]
    #[case::load("opcode_lw_flag", [REGISTER_SPACE, MEMORY_SPACE, REGISTER_SPACE])]
    #[case::store("opcode_sw_flag", [REGISTER_SPACE, REGISTER_SPACE, MEMORY_SPACE])]
    fn word_access_spaces_follow_the_instruction(#[case] flag: &str, #[case] expected: [u32; 3]) {
        let columns = LoadStoreColumns::<()>::NAMES.iter().map(|name| {
            BaseField::from(match *name {
                "clock" => CLOCK,
                "enabler" => 1,
                field => u32::from(field == flag),
            })
        });
        let (_, entries) = LoadStoreColumns::from_iter(columns).evaluation();
        let spaces = entries
            .into_iter()
            .filter(|(_, tuple)| tuple.len() == memory_access::ARITY && tuple[2].0 != 0)
            .map(|(_, tuple)| tuple[0].0)
            .collect::<Vec<_>>();
        assert_eq!(spaces, expected);
    }

    #[test]
    fn auipc_looks_up_its_value_as_two_halves_in_the_program() {
        let columns = AuipcColumns::<()>::NAMES.iter().map(|name| match *name {
            "enabler" => BaseField::from(1),
            "value_0" => BaseField::from(0x11),
            "value_1" => BaseField::from(0x22),
            "value_2" => BaseField::from(0x33),
            "value_3" => BaseField::from(0x44),
            _ => BaseField::from(0),
        });
        let (_, entries) = AuipcColumns::from_iter(columns).evaluation();
        let opcode = crate::instructions::Opcode::Auipc as u32;
        assert!(entries.contains(&(
            -BaseField::from(1),
            [0, opcode, 0, 0x2211, 0x4433].map(BaseField::from).to_vec()
        )));
    }

    /// The byte table holds the lookup for a top byte of 63, not for 64.
    #[test]
    fn a_jump_looks_up_four_times_the_top_byte_of_its_base() {
        let columns = JalrColumns::<()>::NAMES.iter().map(|name| match *name {
            "enabler" => BaseField::from(1),
            "rs1_next_0" => BaseField::from(9),
            "rs1_next_3" => BaseField::from(63),
            _ => BaseField::from(0),
        });
        let (_, entries) = JalrColumns::from_iter(columns).evaluation();
        assert!(entries.contains(&(
            -BaseField::from(1),
            vec![BaseField::from(4 * 63), BaseField::from(9)]
        )));
    }
}

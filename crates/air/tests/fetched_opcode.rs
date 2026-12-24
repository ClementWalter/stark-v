//! Every instruction row fetches its own opcode, and none has the number zero,
//! which is what the program table holds where there is no instruction.

use air::instructions::Opcode;
use air::trace::prover_columns::{
    AuipcColumns, BaseAluImmColumns, BaseAluRegColumns, BranchEqColumns, BranchLtColumns,
    DivColumns, JalColumns, JalrColumns, LoadStoreColumns, LtImmColumns, LtRegColumns, LuiColumns,
    MulColumns, MulhColumns, ShiftsImmColumns, ShiftsRegColumns,
};
use rstest::rstest;
use stwo::core::fields::m31::M31;

/// Opcode that a row fetches when `flag` is its only nonzero cell.
macro_rules! fetched_opcode {
    ($columns:ident, $flag:literal) => {{
        let cells = $columns::<()>::NAMES
            .iter()
            .map(|name| M31::from(u32::from(*name == $flag)));
        let (_, entries) = $columns::from_iter(cells).evaluation();
        // After the call tuple, only `program_access` has five values.
        let fetch = entries.iter().skip(1).find(|(_, tuple)| tuple.len() == 5);
        fetch.expect("an instruction row fetches").1[1].0
    }};
}

#[rstest]
#[case::auipc(fetched_opcode!(AuipcColumns, "enabler"), Opcode::Auipc)]
#[case::addi(fetched_opcode!(BaseAluImmColumns, "opcode_add_flag"), Opcode::Addi)]
#[case::xori(fetched_opcode!(BaseAluImmColumns, "opcode_xor_flag"), Opcode::Xori)]
#[case::ori(fetched_opcode!(BaseAluImmColumns, "opcode_or_flag"), Opcode::Ori)]
#[case::andi(fetched_opcode!(BaseAluImmColumns, "opcode_and_flag"), Opcode::Andi)]
#[case::add(fetched_opcode!(BaseAluRegColumns, "opcode_add_flag"), Opcode::Add)]
#[case::sub(fetched_opcode!(BaseAluRegColumns, "opcode_sub_flag"), Opcode::Sub)]
#[case::xor(fetched_opcode!(BaseAluRegColumns, "opcode_xor_flag"), Opcode::Xor)]
#[case::or(fetched_opcode!(BaseAluRegColumns, "opcode_or_flag"), Opcode::Or)]
#[case::and(fetched_opcode!(BaseAluRegColumns, "opcode_and_flag"), Opcode::And)]
#[case::beq(fetched_opcode!(BranchEqColumns, "opcode_beq_flag"), Opcode::Beq)]
#[case::bne(fetched_opcode!(BranchEqColumns, "opcode_bne_flag"), Opcode::Bne)]
#[case::blt(fetched_opcode!(BranchLtColumns, "opcode_blt_flag"), Opcode::Blt)]
#[case::bltu(fetched_opcode!(BranchLtColumns, "opcode_bltu_flag"), Opcode::Bltu)]
#[case::bge(fetched_opcode!(BranchLtColumns, "opcode_bge_flag"), Opcode::Bge)]
#[case::bgeu(fetched_opcode!(BranchLtColumns, "opcode_bgeu_flag"), Opcode::Bgeu)]
#[case::div(fetched_opcode!(DivColumns, "opcode_div_flag"), Opcode::Div)]
#[case::divu(fetched_opcode!(DivColumns, "opcode_divu_flag"), Opcode::Divu)]
#[case::rem(fetched_opcode!(DivColumns, "opcode_rem_flag"), Opcode::Rem)]
#[case::remu(fetched_opcode!(DivColumns, "opcode_remu_flag"), Opcode::Remu)]
#[case::jal(fetched_opcode!(JalColumns, "enabler"), Opcode::Jal)]
#[case::jalr(fetched_opcode!(JalrColumns, "enabler"), Opcode::Jalr)]
#[case::lb(fetched_opcode!(LoadStoreColumns, "opcode_lb_flag"), Opcode::Lb)]
#[case::lh(fetched_opcode!(LoadStoreColumns, "opcode_lh_flag"), Opcode::Lh)]
#[case::lbu(fetched_opcode!(LoadStoreColumns, "opcode_lbu_flag"), Opcode::Lbu)]
#[case::lhu(fetched_opcode!(LoadStoreColumns, "opcode_lhu_flag"), Opcode::Lhu)]
#[case::lw(fetched_opcode!(LoadStoreColumns, "opcode_lw_flag"), Opcode::Lw)]
#[case::sb(fetched_opcode!(LoadStoreColumns, "opcode_sb_flag"), Opcode::Sb)]
#[case::sh(fetched_opcode!(LoadStoreColumns, "opcode_sh_flag"), Opcode::Sh)]
#[case::sw(fetched_opcode!(LoadStoreColumns, "opcode_sw_flag"), Opcode::Sw)]
#[case::slti(fetched_opcode!(LtImmColumns, "opcode_slti_flag"), Opcode::Slti)]
#[case::sltiu(fetched_opcode!(LtImmColumns, "opcode_sltiu_flag"), Opcode::Sltiu)]
#[case::slt(fetched_opcode!(LtRegColumns, "opcode_slt_flag"), Opcode::Slt)]
#[case::sltu(fetched_opcode!(LtRegColumns, "opcode_sltu_flag"), Opcode::Sltu)]
#[case::lui(fetched_opcode!(LuiColumns, "enabler"), Opcode::Lui)]
#[case::mul(fetched_opcode!(MulColumns, "enabler"), Opcode::Mul)]
#[case::mulh(fetched_opcode!(MulhColumns, "opcode_mulh_flag"), Opcode::Mulh)]
#[case::mulhsu(fetched_opcode!(MulhColumns, "opcode_mulhsu_flag"), Opcode::Mulhsu)]
#[case::mulhu(fetched_opcode!(MulhColumns, "opcode_mulhu_flag"), Opcode::Mulhu)]
#[case::slli(fetched_opcode!(ShiftsImmColumns, "opcode_sll_flag"), Opcode::Slli)]
#[case::srli(fetched_opcode!(ShiftsImmColumns, "opcode_srl_flag"), Opcode::Srli)]
#[case::srai(fetched_opcode!(ShiftsImmColumns, "opcode_sra_flag"), Opcode::Srai)]
#[case::sll(fetched_opcode!(ShiftsRegColumns, "opcode_sll_flag"), Opcode::Sll)]
#[case::srl(fetched_opcode!(ShiftsRegColumns, "opcode_srl_flag"), Opcode::Srl)]
#[case::sra(fetched_opcode!(ShiftsRegColumns, "opcode_sra_flag"), Opcode::Sra)]
fn a_row_fetches_its_opcode(#[case] fetched: u32, #[case] opcode: Opcode) {
    assert_eq!(fetched, opcode as u32);
}

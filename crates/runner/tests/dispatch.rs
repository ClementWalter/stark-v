//! Check the runner's opcode routes against the program lookup in each generated row.

use air::instructions::{COMMIT_SYSCALL_ID, SYSCALL_ID_REGISTER};
use air::relations::relation_types::program_access;
use air::trace::prover_columns::*;
use runner::{Cpu, DecodedInst, Memory, Opcode, Tracer, execute};
use stwo::core::fields::m31::BaseField;

macro_rules! row {
    ($table:expr, $columns:ident) => {
        $columns::from_iter($table.into_columns().into_iter().map(|column| {
            BaseField::from(
                *column
                    .first()
                    .expect("instruction reached the expected family"),
            )
        }))
    };
}

// The exhaustive match makes a new opcode require a case.
macro_rules! dispatch_cases {
    ($($table:ident: $columns:ident => [$($op:ident),+]),+ $(,)?) => {
        #[rstest::rstest]
        fn dispatched_row_fetches_the_executed_opcode(
            #[values($($(Opcode::$op,)+)+ Opcode::Ecall)] opcode: Opcode,
        ) {
            let mut cpu = Cpu::new(0x1000, 0, 0);
            cpu.set_reg(1, 0x2000);
            cpu.set_reg(2, 3);
            cpu.set_reg(SYSCALL_ID_REGISTER, COMMIT_SYSCALL_ID);
            let inst = DecodedInst { opcode, rd: 3, rs1: 1, rs2: 2, imm: 0 };
            let mut tracer = Tracer { clock: 1, ..Tracer::default() };
            execute(&mut cpu, &mut Memory::new(), &inst, &mut tracer).expect("instruction executes");

            let entries = match opcode {
                Opcode::Ecall => row!(tracer.commit, CommitColumns).lookup_entries(),
                // Felt functions emit their activation before the instruction lookups.
                $($(Opcode::$op)|+ => row!(tracer.$table, $columns)
                    .evaluation().1.into_iter().skip(1).collect(),)+
            };
            let fetched = entries.into_iter()
                .filter(|(_, tuple)| tuple.len() == program_access::ARITY)
                .map(|(weight, tuple)| (weight, tuple[0].0, tuple[1].0))
                .collect::<Vec<_>>();
            assert_eq!(fetched, vec![(-BaseField::from(1), 0x1000, opcode as u32)]);
        }
    };
}

dispatch_cases! {
    auipc: AuipcColumns => [Auipc],
    base_alu_imm: BaseAluImmColumns => [Addi, Xori, Ori, Andi],
    base_alu_reg: BaseAluRegColumns => [Add, Sub, Xor, Or, And],
    branch_eq: BranchEqColumns => [Beq, Bne],
    branch_lt: BranchLtColumns => [Blt, Bge, Bltu, Bgeu],
    div: DivColumns => [Div, Divu, Rem, Remu],
    jal: JalColumns => [Jal],
    jalr: JalrColumns => [Jalr],
    load_store: LoadStoreColumns => [Lb, Lh, Lw, Lbu, Lhu, Sb, Sh, Sw],
    lt_imm: LtImmColumns => [Slti, Sltiu],
    lt_reg: LtRegColumns => [Slt, Sltu],
    lui: LuiColumns => [Lui],
    mul: MulColumns => [Mul],
    mulh: MulhColumns => [Mulh, Mulhsu, Mulhu],
    shifts_imm: ShiftsImmColumns => [Slli, Srli, Srai],
    shifts_reg: ShiftsRegColumns => [Sll, Srl, Sra],
}

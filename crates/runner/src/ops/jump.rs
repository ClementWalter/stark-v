//! Jump operations.
//!
//! This file contains:
//! - decode adapters for felt-defined JAL and JALR

use air::JUMP_ADDRESS_LIMIT;
use air::opcodes::jal::jal_fill;
use air::opcodes::jalr::jalr_fill;
use stwo::core::fields::m31::BaseField;

use super::utils::imm_to_felt;
use crate::trace::Tracer;
use crate::{Cpu, DecodedInst, MachineState, Memory, RunError};

// =============================================================================
// JAL
// =============================================================================

pub fn jal(cpu: &mut Cpu, memory: &mut Memory, inst: &DecodedInst, tracer: &mut Tracer) {
    // Decoding stays host-side; the generated function owns state mutation and tracing.
    let args = [
        BaseField::from_u32_unchecked(tracer.clock),
        BaseField::from_u32_unchecked(cpu.pc),
        BaseField::from_u32_unchecked(u32::from(inst.rd)),
        BaseField::from_u32_unchecked(imm_to_felt(inst.imm)),
    ];
    let [next_pc] = {
        let mut state = MachineState::new(cpu, memory);
        jal_fill(&mut state, tracer, args, [])
    };
    cpu.pc = next_pc.0;
}

// =============================================================================
// JALR
// =============================================================================

/// Fails when the base or the target is an address the AIR cannot jump with.
pub fn jalr(
    cpu: &mut Cpu,
    memory: &mut Memory,
    inst: &DecodedInst,
    tracer: &mut Tracer,
) -> Result<(), RunError> {
    let base = cpu.reg(inst.rs1);
    let target = base.wrapping_add(inst.imm as u32);
    if base.max(target) >= JUMP_ADDRESS_LIMIT {
        return Err(RunError::JumpOutOfRange { pc: cpu.pc, target });
    }
    // Decoding stays host-side; the generated function owns state mutation and tracing.
    let args = [
        BaseField::from_u32_unchecked(tracer.clock),
        BaseField::from_u32_unchecked(cpu.pc),
        BaseField::from_u32_unchecked(u32::from(inst.rd)),
        BaseField::from_u32_unchecked(u32::from(inst.rs1)),
        BaseField::from_u32_unchecked(imm_to_felt(inst.imm)),
    ];
    let [next_pc] = {
        let mut state = MachineState::new(cpu, memory);
        jalr_fill(&mut state, tracer, args, [])
    };
    cpu.pc = next_pc.0;
    Ok(())
}

#[cfg(test)]
mod tests {
    use air::instructions::Opcode;

    use super::*;

    #[test]
    fn jal_generated_execution_writes_the_link() {
        let mut cpu = Cpu::new(0x1000, 0, 0);
        let mut memory = Memory::new();
        let inst = DecodedInst {
            opcode: Opcode::Jal,
            rd: 5,
            rs1: 0,
            rs2: 0,
            imm: 0x20,
        };
        let mut tracer = Tracer {
            clock: 1,
            ..Default::default()
        };

        jal(&mut cpu, &mut memory, &inst, &mut tracer);

        assert_eq!(cpu.reg(5), 0x1004);
    }

    #[test]
    fn jal_generated_execution_returns_the_target() {
        let mut cpu = Cpu::new(0x1000, 0, 0);
        let mut memory = Memory::new();
        let inst = DecodedInst {
            opcode: Opcode::Jal,
            rd: 5,
            rs1: 0,
            rs2: 0,
            imm: 0x20,
        };
        let mut tracer = Tracer {
            clock: 1,
            ..Default::default()
        };

        jal(&mut cpu, &mut memory, &inst, &mut tracer);

        assert_eq!(cpu.pc, 0x1020);
    }

    #[test]
    fn jalr_generated_execution_clears_the_target_lsb() {
        let mut cpu = Cpu::new(0x1000, 0, 0);
        cpu.set_reg(6, 0x2001);
        let mut memory = Memory::new();
        let inst = DecodedInst {
            opcode: Opcode::Jalr,
            rd: 5,
            rs1: 6,
            rs2: 0,
            imm: 2,
        };
        let mut tracer = Tracer {
            clock: 1,
            ..Default::default()
        };

        jalr(&mut cpu, &mut memory, &inst, &mut tracer).expect("jump inside the address range");

        assert_eq!(cpu.pc, 0x2002);
    }

    #[test]
    fn jalr_generated_execution_writes_the_link() {
        let mut cpu = Cpu::new(0x1000, 0, 0);
        cpu.set_reg(6, 0x2000);
        let mut memory = Memory::new();
        let inst = DecodedInst {
            opcode: Opcode::Jalr,
            rd: 5,
            rs1: 6,
            rs2: 0,
            imm: 0,
        };
        let mut tracer = Tracer {
            clock: 1,
            ..Default::default()
        };

        jalr(&mut cpu, &mut memory, &inst, &mut tracer).expect("jump inside the address range");

        assert_eq!(cpu.reg(5), 0x1004);
    }

    #[test]
    fn jalr_generated_execution_reads_before_an_aliasing_link_write() {
        let mut cpu = Cpu::new(0x1000, 0, 0);
        cpu.set_reg(5, 0x2001);
        let mut memory = Memory::new();
        let inst = DecodedInst {
            opcode: Opcode::Jalr,
            rd: 5,
            rs1: 5,
            rs2: 0,
            imm: 0,
        };
        let mut tracer = Tracer {
            clock: 1,
            ..Default::default()
        };

        jalr(&mut cpu, &mut memory, &inst, &mut tracer).expect("jump inside the address range");

        assert_eq!(cpu.pc, 0x2000);
    }

    /// In the field, `0x7FFF_FFFE + 4` is address 2 and `0 - 4` is `p - 4`.
    #[rstest::rstest]
    #[case::base_near_the_field_modulus(0x7FFF_FFFE, 4, 0x8000_0002)]
    #[case::first_base_past_the_limit(JUMP_ADDRESS_LIMIT, -4, JUMP_ADDRESS_LIMIT - 4)]
    #[case::negative_target(0, -4, 0xFFFF_FFFC)]
    fn jalr_refuses_an_address_the_field_cannot_hold(
        #[case] base: u32,
        #[case] imm: i32,
        #[case] expected: u32,
    ) {
        let mut cpu = Cpu::new(0x1000, 0, 0);
        cpu.set_reg(6, base);
        let mut memory = Memory::new();
        let inst = DecodedInst {
            opcode: Opcode::Jalr,
            rd: 5,
            rs1: 6,
            rs2: 0,
            imm,
        };
        let mut tracer = Tracer {
            clock: 1,
            ..Default::default()
        };

        assert!(matches!(
            jalr(&mut cpu, &mut memory, &inst, &mut tracer),
            Err(RunError::JumpOutOfRange { pc: 0x1000, target }) if target == expected
        ));
    }
}

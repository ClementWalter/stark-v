//! Add-upper-immediate-to-PC execution, witness generation, and AIR constraints.

stwo_macros::define_air_fns! {
    max_degree: 3,
    embedded: [],
    embedded_component: true,
    logup_batch: 2,
    embedded_dynamic_component: true,
    vm_access: {
        state: crate::vm::MachineState,
        tracer: crate::trace::Tracer,
    },

    relation memory_access(7);
    relation program_access(5);
    relation registers_state(2);
    relation range_check_8_8(2);
    relation range_check_20(1);

    // The committed program holds the 32-bit sum of the address and the
    // immediate as two 16-bit halves.
    fn auipc(clock, pc, rd_addr, value_0, value_1, value_2, value_3) {
        consume program_access(
            pc,
            constant(crate::instructions::Opcode::Auipc as u32),
            rd_addr,
            value_0 + 256 * value_1,
            value_2 + 256 * value_3,
        );
        consume range_check_8_8(value_0, value_1);
        consume range_check_8_8(value_2, value_3);
        consume registers_state(pc, clock);
        emit registers_state(pc + 4, clock + 1);
        write_reg rd(clock, rd_addr, [value_0, value_1, value_2, value_3]);
        return pc + 4;
    }
}

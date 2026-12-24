//! Unified zkVM AIR schema: relations, preprocessed lookups, and trace tables.

stwo_macros::define_air! {
    relations: {
        registers_state: pc, clock;
        memory_access: addr_space, addr, clock, limb_0, limb_1, limb_2, limb_3;
        program_access: addr, value_0, value_1, value_2, value_3;
        merkle: index, depth,
            value_0, value_1, value_2, value_3, value_4, value_5, value_6, value_7,
            role;
        poseidon2: state0, state1, state2, state3, state4, state5, state6, state7,
            state8, state9, state10, state11, state12, state13, state14, state15;
        poseidon2_io: in0, in1, in2, in3, in4, in5, in6, in7,
            in8, in9, in10, in11, in12, in13, in14, in15,
            out0, out1, out2, out3, out4, out5, out6, out7,
            out8, out9, out10, out11, out12, out13, out14, out15;
        journal: step, clock, state0, state1, state2, state3, state4, state5, state6, state7;
    }
    preprocessed: {
        bitwise: limb_0, limb_1, result, id;
        #[cartesian(20)]
        range_check_20: value;
        #[cartesian(8, 11)]
        range_check_8_11: limb_0, limb_1;
        #[cartesian(8, 8, 4)]
        range_check_8_8_4: limb_0, limb_1, limb_2;
        #[cartesian(8, 8)]
        range_check_8_8: limb_0, limb_1;
        range_check_m31: lsl, msl;
    }
    clock_gap: {
        bound_by: range_check_20,
        high_bound_by: range_check_8_8,
        relation: memory_access,
    }
    // Fn-DSL tables folded into the `Tracer` (defined via `define_air_fns!`).
    // The component router assigns each table to a constituent proof.
    external: {
        auipc: crate::opcodes::auipc,
        base_alu_imm: crate::opcodes::base_alu_imm,
        base_alu_reg: crate::opcodes::base_alu_reg,
        branch_eq: crate::opcodes::branch_eq,
        branch_lt: crate::opcodes::branch_lt,
        div: crate::opcodes::div,
        jal: crate::opcodes::jal,
        jalr: crate::opcodes::jalr,
        load_store: crate::opcodes::load_store,
        lt_imm: crate::opcodes::lt_imm,
        lt_reg: crate::opcodes::lt_reg,
        mul: crate::opcodes::mul,
        mulh: crate::opcodes::mulh,
        poseidon2: crate::poseidon2,
        shifts_imm: crate::opcodes::shifts_imm,
        shifts_reg: crate::opcodes::shifts_reg,
        lui: crate::opcodes::lui,
    }
    trace: {

        // ==========================================================================
        // COMMIT syscall
        // ==========================================================================
        commit: {
            committed: {
                clock, pc, selector, argument, journal_step, journal_prev_clock,
                journal_prev_0, journal_prev_1, journal_prev_2, journal_prev_3,
                journal_prev_4, journal_prev_5, journal_prev_6, journal_prev_7,
                journal_next_0, journal_next_1, journal_next_2, journal_next_3,
                journal_next_4, journal_next_5, journal_next_6, journal_next_7,
                journal_next_8, journal_next_9, journal_next_10, journal_next_11,
                journal_next_12, journal_next_13, journal_next_14, journal_next_15,
            },
            derived: {
                pc_next: pc + 4,
                clock_next: clock + 1,
                // The two reads take the first two access slots of the cycle.
                selector_timestamp: constant(crate::schema::trace::ACCESS_SLOTS) * clock,
                argument_timestamp: selector_timestamp + 1,
                selector_clock_diff_minus_one: selector_timestamp - selector_clock_prev - 1,
                argument_clock_diff_minus_one: argument_timestamp - argument_clock_prev - 1,
                journal_step_next: journal_step + 1,
                journal_clock_diff_minus_one: clock - journal_prev_clock - 1,
            },
            constraints: {
                // The shared ECALL instruction is a COMMIT only when a7 selects it.
                enabler * (selector_addr - constant(crate::instructions::SYSCALL_ID_REGISTER as u32)),
                enabler * (selector_next_0 - constant(crate::instructions::COMMIT_SYSCALL_ID)),
                enabler * selector_next_1,
                enabler * selector_next_2,
                enabler * selector_next_3,
                // Selector and argument accesses are reads, not hidden writes.
                enabler * (selector_prev_0 - selector_next_0),
                enabler * (selector_prev_1 - selector_next_1),
                enabler * (selector_prev_2 - selector_next_2),
                enabler * (selector_prev_3 - selector_next_3),
                enabler * (
                    argument_addr
                        - constant(crate::instructions::SYSCALL_ARGUMENT_REGISTER as u32)
                ),
                enabler * (argument_prev_0 - argument_next_0),
                enabler * (argument_prev_1 - argument_next_1),
                enabler * (argument_prev_2 - argument_next_2),
                enabler * (argument_prev_3 - argument_next_3),
            },
            lookups: {
                -enabler * program_access(
                    pc, constant(crate::instructions::Opcode::Ecall as u32), 0, 0, 0,
                ),
                -enabler * registers_state(pc, clock),
                enabler * registers_state(pc_next, clock_next),
                // Read a7 to authenticate the syscall selector.
                -enabler * memory_access(
                    constant(crate::trace::REGISTER_SPACE), selector_addr, selector_clock_prev,
                    selector_prev_0, selector_prev_1, selector_prev_2, selector_prev_3,
                ),
                enabler * memory_access(
                    constant(crate::trace::REGISTER_SPACE), selector_addr, selector_timestamp,
                    selector_next_0, selector_next_1, selector_next_2, selector_next_3,
                ),
                -enabler * range_check_20(selector_clock_diff_minus_one),
                // Read a0 to bind the committed word to the register file.
                -enabler * memory_access(
                    constant(crate::trace::REGISTER_SPACE), argument_addr, argument_clock_prev,
                    argument_prev_0, argument_prev_1, argument_prev_2, argument_prev_3,
                ),
                enabler * memory_access(
                    constant(crate::trace::REGISTER_SPACE), argument_addr, argument_timestamp,
                    argument_next_0, argument_next_1, argument_next_2, argument_next_3,
                ),
                -enabler * range_check_20(argument_clock_diff_minus_one),
                // Journal ordinals follow execution order, so valid COMMIT
                // rows cannot choose an independent ordering.
                -enabler * range_check_20(journal_step),
                -enabler * range_check_20(journal_prev_clock),
                -enabler * range_check_20(clock),
                -enabler * range_check_20(journal_clock_diff_minus_one),
                // The committed word is absorbed as four bytes after the
                // previous digest under a journal-specific domain word.
                -enabler * poseidon2_io(
                    journal_prev_0, journal_prev_1, journal_prev_2, journal_prev_3,
                    journal_prev_4, journal_prev_5, journal_prev_6, journal_prev_7,
                    argument_next_0, argument_next_1, argument_next_2, argument_next_3,
                    constant(crate::instructions::COMMIT_HASH_DOMAIN), 0, 0, 0,
                    journal_next_0, journal_next_1, journal_next_2, journal_next_3,
                    journal_next_4, journal_next_5, journal_next_6, journal_next_7,
                    journal_next_8, journal_next_9, journal_next_10, journal_next_11,
                    journal_next_12, journal_next_13, journal_next_14, journal_next_15,
                ),
                -enabler * journal(
                    journal_step, journal_prev_clock,
                    journal_prev_0, journal_prev_1, journal_prev_2, journal_prev_3,
                    journal_prev_4, journal_prev_5, journal_prev_6, journal_prev_7,
                ),
                enabler * journal(
                    journal_step_next, clock,
                    journal_next_0, journal_next_1, journal_next_2, journal_next_3,
                    journal_next_4, journal_next_5, journal_next_6, journal_next_7,
                ),
            },
        },

        // ==========================================================================
        // Program commitment table
        // ==========================================================================
        program: {
            committed: {
                addr, value_0, value_1, value_2, value_3, multiplicity,
            },
            constraints: {
                // Only a row that opens its leaves supplies instructions.
                multiplicity * (1 - enabler),
            },
            lookups: {
                // Emit each fetched instruction `multiplicity` times (consumed by
                // the opcode components' program accesses).
                multiplicity * program_access(addr, value_0, value_1, value_2, value_3),
                // An instruction starts at a multiple of four below
                // PROGRAM_ADDRESS_LIMIT: any other address leaves the range.
                -enabler * range_check_20(addr * inv(4)),
                // The four instruction limbs are leaves of the program
                // commitment tree at consecutive indices.
                -enabler * merkle(
                    addr, constant(crate::MAX_TREE_HEIGHT - 1),
                    value_0, 0, 0, 0, 0, 0, 0, 0, constant(crate::trees::PROGRAM_ROLE),
                ),
                -enabler * merkle(
                    addr + 1, constant(crate::MAX_TREE_HEIGHT - 1),
                    value_1, 0, 0, 0, 0, 0, 0, 0, constant(crate::trees::PROGRAM_ROLE),
                ),
                -enabler * merkle(
                    addr + 2, constant(crate::MAX_TREE_HEIGHT - 1),
                    value_2, 0, 0, 0, 0, 0, 0, 0, constant(crate::trees::PROGRAM_ROLE),
                ),
                -enabler * merkle(
                    addr + 3, constant(crate::MAX_TREE_HEIGHT - 1),
                    value_3, 0, 0, 0, 0, 0, 0, 0, constant(crate::trees::PROGRAM_ROLE),
                ),
            },
        },

        // ==========================================================================
        // Memory commitment table (initial/final)
        // ==========================================================================
        memory: {
            committed: {
                addr, clock,
                value_0, value_1, value_2, value_3,
                multiplicity, role,
            },
            constraints: {
                // An enabled row opens a word of the initial (role 1) or final
                // (role -1) tree. A disabled row has role 0.
                role * role - enabler,
                // A row emits an initial word, consumes a final one, or only
                // opens its leaves.
                multiplicity * (multiplicity - role),
                // A row that only opens its leaves stands for a public input
                // or output word, whose leaves are zero.
                (role - multiplicity) * value_0,
                (role - multiplicity) * value_1,
                (role - multiplicity) * value_2,
                (role - multiplicity) * value_3,
                // Initial words are emitted at clock zero.
                multiplicity * (role + 1) * clock,
            },
            lookups: {
                // Committed memory words are bytes.
                - enabler * range_check_8_8(value_0, value_1),
                - enabler * range_check_8_8(value_2, value_3),
                // Anchor the boundary memory state: +1 emits the
                // initial value, -1 consumes the final one.
                multiplicity * memory_access(
                    constant(crate::trace::MEMORY_SPACE), addr, clock,
                    value_0, value_1, value_2, value_3,
                ),
                // The four word limbs are leaves of the row's memory tree.
                -enabler * merkle(
                    addr, constant(crate::MAX_TREE_HEIGHT - 1),
                    value_0, 0, 0, 0, 0, 0, 0, 0, role,
                ),
                -enabler * merkle(
                    addr + 1, constant(crate::MAX_TREE_HEIGHT - 1),
                    value_1, 0, 0, 0, 0, 0, 0, 0, role,
                ),
                -enabler * merkle(
                    addr + 2, constant(crate::MAX_TREE_HEIGHT - 1),
                    value_2, 0, 0, 0, 0, 0, 0, 0, role,
                ),
                -enabler * merkle(
                    addr + 3, constant(crate::MAX_TREE_HEIGHT - 1),
                    value_3, 0, 0, 0, 0, 0, 0, 0, role,
                ),
            },
        },

        // ==========================================================================
        // Merkle tree nodes
        // ==========================================================================
        merkle: {
            committed: {
                index, depth,
                lhs_0, lhs_1, lhs_2, lhs_3, lhs_4, lhs_5, lhs_6, lhs_7,
                rhs_0, rhs_1, rhs_2, rhs_3, rhs_4, rhs_5, rhs_6, rhs_7,
                cur_0, cur_1, cur_2, cur_3, cur_4, cur_5, cur_6, cur_7,
                output_8, output_9, output_10, output_11,
                output_12, output_13, output_14, output_15,
                lhs_mult, rhs_mult, role,
            },
            constraints: {
                // An enabled row emits each child claim at most once, and a
                // disabled row emits none.
                lhs_mult * (enabler - lhs_mult),
                rhs_mult * (enabler - rhs_mult),
                // Which tree the node belongs to: 0 is the program, 1 the
                // initial memory, -1 the final memory.
                role * (role * role - 1),
            },
            lookups: {
                // Every row consumes its parent claim, so each child claim
                // descends from a public root (index halves, depth decreases
                // toward the root).
                lhs_mult * merkle(
                    index, depth,
                    lhs_0, lhs_1, lhs_2, lhs_3, lhs_4, lhs_5, lhs_6, lhs_7,
                    role,
                ),
                rhs_mult * merkle(
                    index + 1, depth,
                    rhs_0, rhs_1, rhs_2, rhs_3, rhs_4, rhs_5, rhs_6, rhs_7,
                    role,
                ),
                -enabler * merkle(
                    index * inv(2), depth - 1,
                    cur_0, cur_1, cur_2, cur_3, cur_4, cur_5, cur_6, cur_7,
                    role,
                ),
                // A child that no row opens is reported under its own role: added
                // by the initial tree, removed by the final one. The two trees
                // therefore skip the same subtrees with the same digests.
                role * (enabler - lhs_mult) * merkle(
                    index, depth,
                    lhs_0, lhs_1, lhs_2, lhs_3, lhs_4, lhs_5, lhs_6, lhs_7,
                    constant(crate::trees::UNOPENED_ROLE),
                ),
                role * (enabler - rhs_mult) * merkle(
                    index + 1, depth,
                    rhs_0, rhs_1, rhs_2, rhs_3, rhs_4, rhs_5, rhs_6, rhs_7,
                    constant(crate::trees::UNOPENED_ROLE),
                ),
                // Bind both children and the complete permutation output in
                // one relation entry so no output limb can be spliced from a
                // different Poseidon2 call.
                -enabler * poseidon2_io(
                    lhs_0, lhs_1, lhs_2, lhs_3, lhs_4, lhs_5, lhs_6, lhs_7,
                    rhs_0, rhs_1, rhs_2, rhs_3, rhs_4, rhs_5, rhs_6, rhs_7,
                    cur_0, cur_1, cur_2, cur_3, cur_4, cur_5, cur_6, cur_7,
                    output_8, output_9, output_10, output_11,
                    output_12, output_13, output_14, output_15,
                ),
            },
        },

    }
}

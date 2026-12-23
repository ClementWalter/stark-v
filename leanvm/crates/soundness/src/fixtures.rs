//! One honest run per instruction: the instruction at pc 0 in frame 0, then the jump to the end. Cells 10 to 12 are
//! the instruction's own, 22 a `DEREF`'s target.

use crate::keccak::{Step, op};
use crate::{Machine, exit, g};
use isa::{DerefMode, KeccakFlags, Op};
use verifier::E;

pub const XOR: Op = Op::Xor { a: 10, b: 11, c: 12 };
pub const MUL: Op = Op::Mul { a: 10, b: 11, c: 12 };
pub const SET: Op = Op::Set {
    o: 10,
    k: E::new(5, 6, 7),
};
pub const JUMP: Op = Op::Jump { oc: 10, od: 11, of: 12 };

pub const fn deref(mode: DerefMode) -> Op {
    Op::Deref {
        o1: 10,
        o2: 2,
        o3: 11,
        mode,
    }
}

pub const NO_FLAGS: KeccakFlags = KeccakFlags {
    in_odd: false,
    out_odd: false,
    val: false,
    state: false,
    two: false,
    place: None,
};
pub const STATE: KeccakFlags = KeccakFlags {
    state: true,
    ..NO_FLAGS
};
pub const TWO: KeccakFlags = KeccakFlags { two: true, ..NO_FLAGS };

pub const fn placed(byte: u8) -> KeccakFlags {
    KeccakFlags {
        place: Some(byte),
        ..NO_FLAGS
    }
}

/// Write the cells `op` asserts, for its execution at pc 0 in frame 0.
fn satisfy(machine: &mut Machine, op: Op) {
    let memory = &mut machine.memory;
    match op {
        Op::Xor { .. } => memory[12] = memory[10] + memory[11],
        Op::Mul { .. } => memory[12] = memory[10] * memory[11],
        Op::Set { k, .. } => memory[10] = k,
        Op::Deref { mode, .. } => {
            memory[10] = g(20);
            memory[22] = match mode {
                DerefMode::Cell => memory[11],
                DerefMode::Pc => g(2),
                DerefMode::Fp => E::ONE,
            };
        }
        // Not taken.
        Op::Jump { .. } => (memory[10], memory[11], memory[12]) = (E::ZERO, g(3), g(5)),
        Op::Keccak { .. } => panic!("a KECCAK run is keccak_run's"),
    }
}

/// `op` at pc 0, not yet executed, then exits at pcs 1 and 2 and the end at pc 3.
pub fn program(op: Op) -> Machine {
    let mut machine = Machine::new(&[op, exit(), exit(), exit()]);
    satisfy(&mut machine, op);
    machine
}

/// `executed` where the program states `stated`, an instruction of the same operands. Where a `JUMP` is executed the
/// exits are too, so the program states them as `XOR`s: no opcode but the stated ones then needs a table.
pub fn run_as(executed: Op, stated: Op) -> Machine {
    let stated_exit = match (executed, exit()) {
        (Op::Jump { .. }, Op::Jump { oc, od, of }) => Op::Xor { a: oc, b: od, c: of },
        (_, exit) => exit,
    };
    let ops = [executed, exit(), exit(), exit()];
    let mut machine = Machine::executing(&ops, &[stated, stated_exit, stated_exit, stated_exit]);
    satisfy(&mut machine, executed);
    machine.visit(0, 0);
    machine.visit(1, 0);
    machine.count_reads();
    machine
}

/// `op` executed honestly.
pub fn run(op: Op) -> Machine {
    let mut machine = program(op);
    machine.visit(0, 0);
    machine.visit(1, 0);
    machine.count_reads();
    machine
}

/// A `KECCAK` of `flags` executed honestly.
pub fn keccak_run(flags: KeccakFlags) -> Machine {
    let mut machine = Machine::new(&[op(flags), exit(), exit(), exit()]);
    machine.visit_keccak(0, &Step::new(flags));
    machine.visit(1, 0);
    machine.count_reads();
    machine
}

/// A `JUMP` alone on `cells`, its condition, destination and frame: the run ends at pc 1 in frame 0 whatever they say.
pub fn last_jump(cells: [E; 3]) -> Machine {
    let mut machine = Machine::new(&[JUMP, exit()]);
    machine.memory[10..13].copy_from_slice(&cells);
    machine.visit(0, 0);
    machine.count_reads();
    machine
}

/// A `JUMP` on zero, the only row of its run: a rule of `JUMP`'s own then touches no exit.
pub fn lone_jump() -> Machine {
    last_jump([E::ZERO, g(3), g(5)])
}

/// `op` executed honestly `times` times, at pcs 0 on: the memory is write-once, so each execution asserts the same.
pub fn repeated_run(op: Op, times: usize) -> Machine {
    let mut ops = vec![op; times];
    ops.resize((times + 2).next_power_of_two(), exit());
    let mut machine = Machine::new(&ops);
    satisfy(&mut machine, op);
    for pc in 0..=times {
        machine.visit(pc, 0);
    }
    machine.count_reads();
    machine
}

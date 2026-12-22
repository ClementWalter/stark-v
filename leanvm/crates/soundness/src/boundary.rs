//! The flushes no table owns: the first and last state, and the seed and final count of every memory cell and
//! instruction.

use verifier::layout::{
    BUS_BITS, BYTECODE_FINAL_COUNTERS, MEMORY_0, MEMORY_1, MEMORY_2, MEMORY_FINAL_COUNTERS, SEP_BYTECODE, SEP_MEM,
    SEP_STATE,
};

/// How many rows a boundary flushes.
#[derive(Clone, Copy)]
pub enum Extent {
    One,
    Memory,
    Bytecode,
}

/// A boundary tuple's coordinate at row `i`.
#[derive(Clone, Copy)]
pub enum Coordinate {
    Constant(u64),
    /// `g^i`.
    Index,
    /// The program's last pc.
    LastPc,
    /// Row `i` of a global column.
    Shared(usize),
    /// Slot `s` of instruction `i`.
    Program(usize),
}

/// One boundary: what each of its rows pushes and pulls.
pub struct Boundary {
    pub extent: Extent,
    pub push: Vec<Coordinate>,
    pub pull: Vec<Coordinate>,
}

/// The boundaries, in the bus's order: state, memory, bytecode.
pub fn boundaries() -> [Boundary; 3] {
    use Coordinate::{Constant, Index, LastPc, Program, Shared};
    let one = Constant(1);
    let memory = |count| {
        let cell = [MEMORY_0, MEMORY_1, MEMORY_2].map(Shared);
        [Constant(SEP_MEM.c0), Index, count].into_iter().chain(cell).collect()
    };
    let bytecode = |count| {
        let instruction = (3..1 << BUS_BITS).map(Program);
        [Constant(SEP_BYTECODE.c0), Index, count]
            .into_iter()
            .chain(instruction)
            .collect()
    };
    [
        Boundary {
            extent: Extent::One,
            push: vec![Constant(SEP_STATE.c0), one, one],
            pull: vec![Constant(SEP_STATE.c0), LastPc, one],
        },
        Boundary {
            extent: Extent::Memory,
            push: memory(one),
            pull: memory(Shared(MEMORY_FINAL_COUNTERS)),
        },
        Boundary {
            extent: Extent::Bytecode,
            push: bytecode(one),
            pull: bytecode(Shared(BYTECODE_FINAL_COUNTERS)),
        },
    ]
}

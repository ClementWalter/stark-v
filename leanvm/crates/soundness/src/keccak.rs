//! A `KECCAK` step as the instruction's description has it: the cells it reads and writes, and its row's words, stated
//! apart from `verifier::keccak`.

use crate::keccak_model::{Flags, cell_lanes, input_bytes, le, message_limb, placed_cells, slot_cells, value, writes};
use isa::{KeccakFlags, Op};

/// The first cell of each operand of [`op`], in the bytecode's order.
const OFFSETS: [(&str, usize); 10] = [
    ("o_m0", 10),
    ("o_m1", 12),
    ("o_m2", 14),
    ("o_m3", 16),
    ("o_tail", 20),
    ("o_b8", 30),
    ("o_cap", 40),
    ("o_out", 50),
    ("o_x0", 70),
    ("o_x1", 3),
];

/// The instruction every [`Step`] executes, under `flags`. `g^3`, its last offset, is also the flag word `state`.
pub fn op(flags: KeccakFlags) -> Op {
    let at = |k: usize| OFFSETS[k].1 as u32;
    Op::Keccak {
        m: [at(0), at(1), at(2), at(3)],
        tail: at(4),
        b8: at(5),
        cap: at(6),
        out: at(7),
        x: [at(8), at(9)],
        flags,
    }
}

/// The address of read `cell`: nine message cells, four capacity cells, then the value slots' four.
pub fn read_address(cell: usize) -> usize {
    let (operand, step) = match cell {
        0..4 => (cell, 0),
        4..8 => (4, cell - 4),
        8 => (5, 0),
        9..13 => (6, cell - 9),
        _ => (8 + (cell - 13) / 2, (cell - 13) % 2),
    };
    OFFSETS[operand].1 + step
}

/// The address of written cell `cell`.
pub fn write_address(cell: usize) -> usize {
    OFFSETS[7].1 + cell
}

/// One permutation: its flags, its input, and the words of memory it keeps.
#[derive(Clone)]
pub struct Step {
    pub flags: KeccakFlags,
    pub input: [u64; 25],
    /// The read limb that holds no lane.
    fill: u64,
    /// The limbs a placed write finds in its cells.
    prior: [u64; 6],
}

impl Step {
    /// A step of `flags` on arbitrary words.
    pub fn new(flags: KeccakFlags) -> Self {
        let mut rng = crate::keccak_model::Rng(0x0123_4567_89ab_cdef);
        Self {
            flags,
            input: std::array::from_fn(|_| rng.next()),
            fill: rng.next(),
            prior: std::array::from_fn(|_| rng.next()),
        }
    }

    /// The same step under other flags.
    pub fn with_flags(&self, flags: KeccakFlags) -> Self {
        Self { flags, ..self.clone() }
    }

    fn word(&self) -> u64 {
        self.flags.word().expect("the flags of a program")
    }

    /// The flags as the instruction's description reads them, which must find them valid too.
    fn model(&self) -> Flags {
        let word = self.word();
        assert!(Flags::valid(word), "flag word {word:#x} names no mode");
        Flags::of(word)
    }

    pub fn output(&self) -> [u64; 25] {
        let mut state = self.input;
        keccak256::keccak_f(&mut state);
        state
    }

    pub(crate) fn offsets(&self) -> [(&'static str, usize); 10] {
        OFFSETS
    }

    /// The seventeen cells read, by [`read_address`].
    pub fn reads(&self) -> [[u64; 2]; 17] {
        let slots = slot_cells(self.model(), &self.input);
        std::array::from_fn(|cell| match cell {
            0..9 => {
                let (low, high) = cell_lanes(self.model().odd, cell);
                [low, high].map(|lane| message_limb(self.model(), &self.input, lane, self.fill))
            }
            9..13 => [self.input[2 * cell - 1], self.input[2 * cell]],
            _ => slots[cell - 13],
        })
    }

    /// The cells written, by [`write_address`].
    pub fn writes(&self) -> Vec<[u64; 2]> {
        let written = writes(self.model(), &self.output(), self.prior);
        written.into_iter().map(|(_, cell)| cell).collect()
    }

    pub(crate) fn cells(&self) -> Vec<(usize, [u64; 2])> {
        let reads = self
            .reads()
            .into_iter()
            .enumerate()
            .map(|(k, cell)| (read_address(k), cell));
        let writes = self
            .writes()
            .into_iter()
            .enumerate()
            .map(|(k, cell)| (write_address(k), cell));
        reads.chain(writes).collect()
    }

    /// The flag word and the kept words, by column.
    pub(crate) fn fills(&self) -> [(&'static str, u64); 6] {
        let [fill_b, part_b, part_a, fill_a] = self.placed();
        [
            ("F", self.word()),
            ("fill", self.fill),
            ("fill_b", fill_b),
            ("part_b", part_b),
            ("part_a", part_a),
            ("fill_a", fill_a),
        ]
    }

    /// A placed write's `fill_b`, `part_b`, `part_a` and `fill_a`: of the bytes it keeps, the whole limb below the
    /// value, those of the limb the value starts in, those of the limb it ends in, and the whole limb past it.
    fn placed(&self) -> [u64; 4] {
        let mut fills = [0; 4];
        let Some(start) = self.model().place else {
            return fills;
        };
        let end = start + 20;
        for (k, &limb) in self.prior[..2 * placed_cells(start)].iter().enumerate() {
            let bytes = limb.to_le_bytes();
            let kept = |keep: &dyn Fn(usize) -> bool| {
                let byte = |j: usize| if keep(8 * k + j) { bytes[j] } else { 0 };
                u64::from_le_bytes(std::array::from_fn(byte))
            };
            let (from, to) = (8 * k, 8 * k + 8);
            if to <= start {
                fills[0] = limb;
            } else if from >= end {
                fills[3] = limb;
            } else {
                fills[1] |= kept(&|b| b < start);
                fills[2] |= kept(&|b| b >= end);
            }
        }
        fills
    }

    /// The output words: the 25 lanes, the value's bytes 16 to 19, then its windows at ten byte offsets.
    pub(crate) fn output_words(&self) -> Vec<u64> {
        let output = self.output();
        let value = value(&output);
        let window = |start: i32| {
            let byte = |b: usize| usize::try_from(start + b as i32).ok().and_then(|at| value.get(at));
            u64::from_le_bytes(std::array::from_fn(|b| byte(b).copied().unwrap_or(0)))
        };
        let windows = [16, -6, -4, -2, 2, 4, 6, 10, 12, 14, 18].map(window);
        output.into_iter().chain(windows).collect()
    }

    /// The input words: the thirteen flags, the value bytes of lanes 5 and 10 in place, the two slots' limbs, then
    /// the low 2, 4 and 6 bytes of `part_b` and of `part_a`.
    pub(crate) fn input_words(&self) -> Vec<u64> {
        let bytes = input_bytes(&self.input);
        let [_, part_b, part_a, _] = self.placed();
        let flags = (0..13).map(|k| self.word() >> k & 1);
        let run = |from: usize, to: usize| le(&bytes[from..to]);
        let values = [
            run(42, 48) << 16,
            run(80, 82),
            run(42, 50),
            run(50, 58),
            run(58, 62),
            run(62, 70),
            run(70, 78),
            run(78, 82),
        ];
        let low = |word: u64| [16, 32, 48].map(|bits| word & ((1 << bits) - 1));
        flags.chain(values).chain(low(part_b)).chain(low(part_a)).collect()
    }
}

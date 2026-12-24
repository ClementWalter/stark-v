//! Execution tests for the pinned ISA and its matching declaration.
//!
//! Adapted from leanVM's `crates/prover/lean_vm_core/src/cpu/mod.rs` at commit 9c35d83.
//! Copyright (c) 2026 leanEthereum (its LICENSE-MIT).
//! Copyright 2026 Succinct Labs, Benedikt Bunz, and William Wang (its LICENSE-APACHE).

use super::*;

/// `SET` of a prover word.
fn set(o: u32, k: F192) -> Op {
    Op::Set { o, k: to_scalar(&k) }
}

/// A K-embedded immediate (extension limbs zero).
fn w(x: u64) -> F192 {
    F192::from(F64(x))
}

/// A hand-assembled program: no hints, no debug information, started at `(pc, fp) = (0, 0)`. Straight-line
/// programs that never change the frame pointer and touch only the first `main_frame` cells need no
/// allocation. It halts on reaching the final state `(g^{len-1}, g^0)`, the last slot in main's frame
/// (§sec:state).
fn from_bytecode(prog: Vec<Op>, main_frame: u32) -> Program {
    Program::from(isa::CompiledProgram {
        prog,
        hints: Default::default(),
        main_frame,
        fn_ranges: Vec::new(),
        src_lines: Vec::new(),
    })
}

/// A `KECCAK` with no values, its slots cells 19 and 21, zero cells.
fn keccak(m: [u32; 4], tail: u32, b8: u32, cap: u32, out: u32, flags: isa::KeccakFlags) -> Op {
    Op::Keccak {
        m,
        tail,
        b8,
        cap,
        out,
        x: [19, 21],
        flags,
    }
}

/// A two-block hash through the state in memory, then a duplex step from that state. The message is 200 bytes in
/// cells 2..19, padded, and cells 19..23 are a zero run. The first block (even, capacity the zero run) writes its
/// state at 30..43 in the odd layout, nine `XOR`s add the second block's cells to its rate (cells 50..59), and the
/// second block (odd, capacity cells 39..43) writes the digest at 60 and 61. The duplex step reads cells 2..10 and
/// 38 as its rate, 39..43 as its capacity, and writes its state at 62..75.
fn sponge_program() -> (Program, Vec<u8>) {
    use primitives::hash::{PAD_FIRST, PAD_LAST};
    let msg: Vec<u8> = (0..200u32).map(|i| (i * 7 + 3) as u8).collect();
    let mut padded = msg.clone();
    padded.resize(272, 0);
    padded[200] ^= PAD_FIRST;
    padded[271] ^= PAD_LAST;
    let cells = cells_of(&padded);
    let mut prog: Vec<Op> = cells
        .into_iter()
        .enumerate()
        .map(|(i, c)| set(2 + i as u32, c))
        .collect();
    prog.extend((19..23).map(|c| set(c, F192::ZERO)));
    let flags = isa::KeccakFlags::default();
    let first = isa::KeccakFlags {
        state: true,
        out_odd: true,
        ..flags
    };
    prog.push(keccak([2, 3, 4, 5], 6, 10, 19, 30, first));
    prog.extend((0..9).map(|c| Op::Xor {
        a: 30 + c,
        b: 10 + c,
        c: 50 + c,
    }));
    let second = isa::KeccakFlags {
        in_odd: true,
        two: true,
        ..flags
    };
    prog.push(keccak([50, 51, 52, 53], 54, 58, 39, 60, second));
    let duplex = isa::KeccakFlags { state: true, ..flags };
    prog.push(keccak([2, 3, 4, 5], 6, 38, 39, 62, duplex));
    while prog.len() < 63 {
        prog.push(set(100 + prog.len() as u32, F192::ONE));
    }
    prog.push(Op::Xor { a: 0, b: 0, c: 0 }); // sentinel
    (from_bytecode(prog, 200), msg)
}

/// A message hashed over two blocks through the state in memory is its Keccak-256, the duplex step writes the
/// permutation of the state its cells give, and the proof verifies. A row whose capacity is not its cells' is
/// refused.
#[test]
fn keccak_rows_hash_through_memory() {
    let pi = [w(7), w(11)];
    let (program, msg) = sponge_program();
    let exec = execute(&program, &[], pi).unwrap();
    let digest: Vec<u8> = [exec.mem.word(60), exec.mem.word(61)]
        .iter()
        .flat_map(|c| [c.c0, c.c1])
        .flat_map(u64::to_le_bytes)
        .collect();
    assert_eq!(digest, primitives::hash::hash(&msg).to_vec());
    // The duplex step's state, from its cells in the even layout: cells 2..10, 38, then 39..43.
    let even = verifier::layout::keccak_cell_lanes(false);
    let mut state = [0u64; primitives::hash::STATE_LANES];
    for (c, &(lo, hi)) in even.iter().enumerate() {
        let word = exec.mem.word(match c {
            0..8 => 2 + c,
            8 => 38,
            _ => 30 + c,
        });
        state[lo.unwrap()] = word.c0;
        if let Some(hi) = hi {
            state[hi] = word.c1;
        }
    }
    primitives::hash::keccak_f(&mut state);
    for (c, &(lo, hi)) in even.iter().enumerate() {
        let limb = |lane: Option<usize>| lane.map_or(0, |l| state[l]);
        assert_eq!(
            exec.mem.word(62 + c),
            F192::new(limb(lo), limb(hi), 0),
            "state cell {c}"
        );
    }
    let (proof, _) = prove(&program, &[], pi, crate::pcs::TEST_LOG_INV_RATE).unwrap();
    verify(&program, &pi, &proof).expect("a two-block hash verifies");
    // The second block's input with a capacity bit flipped, its digest that input's.
    let (mut exec, mut blocks) = run(&program, pi);
    blocks.0[1][20] ^= 1;
    let mut out = blocks.0[1];
    primitives::hash::keccak_f(&mut out);
    exec.mem.cell_mut(60).word = F192::new(out[0], out[1], 0);
    exec.mem.cell_mut(61).word = F192::new(out[2], out[3], 0);
    assert!(refused(&program, exec, blocks, pi), "a capacity off its cells verifies");
}

/// The prover refuses the run (its bus does not balance), or the verifier its proof.
fn refused(program: &Program, exec: Execution, blocks: crate::keccak::Blocks, pi: [F192; 2]) -> bool {
    let prove =
        std::panic::AssertUnwindSafe(|| prove_execution(program, exec, blocks, pi, crate::pcs::TEST_LOG_INV_RATE));
    std::panic::catch_unwind(prove).map_or(true, |proved| {
        proved.map_or(true, |(proof, _)| verify(program, &pi, &proof).is_err())
    })
}

/// A run of `program` and the lanes its `KECCAK` steps read.
fn run(program: &Program, pi: [F192; 2]) -> (Execution, crate::keccak::Blocks) {
    let mut blocks = crate::keccak::Blocks::default();
    let exec = execute::execute_with(program, &[], pi, &mut blocks.0).unwrap();
    (exec, blocks)
}

/// A `KECCAK` cell is two lanes in its low limbs: a read cell with a nonzero top limb is refused.
#[test]
fn keccak_refuses_a_top_limb() {
    let mut prog = sponge_program().0.prog.clone();
    let Op::Set { o, k } = prog[0] else {
        unreachable!("the program opens with the message's first cell")
    };
    prog[0] = Op::Set {
        o,
        k: verifier::E::new(k.c0, k.c1, 1),
    };
    let err = execute(&from_bytecode(prog, 200), &[], [w(7), w(11)])
        .err()
        .expect("the run must fail");
    assert_eq!(err.fault, Fault::KeccakInput { cell: o }, "{err}");
}

/// Keccak-256 of `input`, its first 20 bytes.
fn th(input: &[u8]) -> [u8; 20] {
    primitives::hash::hash(input)[..20].try_into().unwrap()
}

/// `msg` padded to one block, then eight zero bytes.
fn padded(msg: &[u8]) -> [u8; 144] {
    let mut b = [0u8; 144];
    b[..msg.len()].copy_from_slice(msg);
    b[msg.len()] ^= primitives::hash::PAD_FIRST;
    b[primitives::hash::RATE - 1] ^= primitives::hash::PAD_LAST;
    b
}

/// Eight bytes from `at`, little endian.
fn limb(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// The nine message cells holding the block `block` in the even layout, cell `c` its bytes `16c..16c + 16`, the
/// limb with no lane `fill`.
fn message_cells(block: &[u8; 144], fill: u64) -> [F192; 9] {
    std::array::from_fn(|c| match c {
        8 => F192::new(limb(block, 128), fill, 0),
        c => F192::new(limb(block, 16 * c), limb(block, 16 * c + 8), 0),
    })
}

/// The message cells of a row under `val`: `block`'s, zero at the values' bytes 42..82.
fn val_message_cells(block: &[u8; 144], fill: u64) -> [F192; 9] {
    let mut b = *block;
    b[42..82].fill(0);
    message_cells(&b, fill)
}

/// Cells holding `bytes`, 16 to a cell.
fn cells_of(bytes: &[u8]) -> Vec<F192> {
    bytes.chunks(16).map(|c| F192::new(limb(c, 0), limb(c, 8), 0)).collect()
}

/// A value slot holding `v`: its bytes at 0.., zeros to byte 32.
fn slot(v: &[u8]) -> Vec<F192> {
    let mut b = [0u8; 32];
    b[..v.len()].copy_from_slice(v);
    cells_of(&b)
}

/// Rows reading values: two chain steps, each reading its value from a slot and byte 62's padding from a second,
/// the first's value hinted and the second's the first's output, each placing its value at byte 0 of a fresh slot;
/// a node reading a sibling and the second step's output, placing its value at byte 6 of two fresh cells; and an
/// even row without values placing its value at byte 14 of three cells holding other bytes. Each writes its
/// Keccak-256, and the proof verifies. An input bit a slot's read pins, flipped, does not verify.
#[test]
fn value_and_placed_rows_prove() {
    let pi = [w(7), w(11)];
    let bytes = |n: usize, seed: u32| -> Vec<u8> { (0..n as u32).map(|i| (i * seed + 5) as u8).collect() };
    // `P`, then the address fields.
    let prefix = |tag: u8| [&bytes(41, 13)[..], &[tag]].concat();
    let (x0, sib, around) = (bytes(20, 29), bytes(20, 31), bytes(48, 37));
    let s1 = th(&[&prefix(1)[..], &x0].concat());
    let s2 = th(&[&prefix(2)[..], &s1].concat());
    let node = th(&[&prefix(3)[..], &sib, &s2].concat());
    let even_msg = bytes(120, 41);
    let even = th(&even_msg);
    let step = |tag: u8, x: &[u8]| val_message_cells(&padded(&[&prefix(tag)[..], x].concat()), 0x5a5a);
    let (c1, c2) = (step(1, &x0), step(2, &s1));
    let c3 = val_message_cells(&padded(&[&prefix(3)[..], &sib, &s2].concat()), 0x5a5a);
    let c4 = message_cells(&padded(&even_msg), 0xdead);
    // A step's message cells hold no value byte and no padding there, byte 62's in its second slot; a node's tail
    // holds byte 82's padding.
    assert!(c1[3..8].iter().all(|c| c.is_zero()) && c1[2].c1 == limb(&[&prefix(1)[40..], &[0; 6]].concat(), 0));
    assert_eq!(c3[5], F192::new(1 << 16, 0, 0));
    let mut at6 = vec![0; 32];
    at6[6..26].copy_from_slice(&node);
    let mut at14 = around.clone();
    at14[14..34].copy_from_slice(&even);
    // Rows at message cells 120, 140, 160 and 180; the capacity and the even row's slots zero cells from 12.
    let mut prog: Vec<Op> = (12..20).map(|c| set(c, F192::ZERO)).collect();
    for (cells, at) in [(&c1, 120), (&c2, 140), (&c3, 160), (&c4, 180)] {
        prog.extend(cells.iter().zip(at..).map(|(&c, o)| set(o, c)));
    }
    let slots = [
        (slot(&x0), 40),
        (slot(&[0x01]), 42),
        (slot(&sib), 50),
        (cells_of(&at14), 100),
    ];
    for (cells, at) in slots {
        prog.extend(cells.into_iter().zip(at..).map(|(c, o)| set(o, c)));
    }
    let row = |at: u32, x: [u32; 2], out, flags| Op::Keccak {
        m: [at, at + 1, at + 2, at + 3],
        tail: at + 4,
        b8: at + 8,
        cap: 12,
        out,
        x,
        flags,
    };
    let placed = |val, place| isa::KeccakFlags {
        val,
        place: Some(place),
        ..Default::default()
    };
    prog.extend([
        row(120, [40, 42], 46, placed(true, 0)),
        row(140, [46, 42], 60, placed(true, 0)),
        row(160, [50, 60], 82, placed(true, 6)),
        row(180, [16, 18], 100, placed(false, 14)),
    ]);
    while prog.len() < 63 {
        prog.push(set(200 + prog.len() as u32, F192::ONE));
    }
    prog.push(Op::Xor { a: 0, b: 0, c: 0 }); // sentinel
    let program = from_bytecode(prog, 400);
    let exec = execute(&program, &[], pi).unwrap();
    let cells = |at: usize, n: usize| (at..at + n).map(|c| exec.mem.word(c)).collect::<Vec<_>>();
    assert_eq!(cells(46, 2), slot(&s1), "a chain step's value into a fresh slot");
    assert_eq!(cells(60, 2), slot(&s2), "the next step's value from the first's");
    assert_eq!(cells(82, 2), cells_of(&at6), "a node at byte 6");
    assert_eq!(
        cells(100, 3),
        cells_of(&at14),
        "an even row at byte 14, over three cells"
    );
    let (proof, _) = prove(&program, &[], pi, crate::pcs::TEST_LOG_INV_RATE).unwrap();
    verify(&program, &pi, &proof).expect("the rows verify");
    // The node's input with bit 0 of lane 9 flipped, its write that input's output: the slot `x1`'s read pins it.
    let (mut exec, mut blocks) = run(&program, pi);
    blocks.0[2][9] ^= 1;
    let mut out = blocks.0[2];
    primitives::hash::keccak_f(&mut out);
    let value: Vec<u8> = out[..3].iter().flat_map(|l| l.to_le_bytes()).collect();
    at6[6..26].copy_from_slice(&value[..20]);
    for (k, c) in cells_of(&at6).into_iter().enumerate() {
        exec.mem.cell_mut(82 + k).word = c;
    }
    assert!(refused(&program, exec, blocks, pi), "a node off its slot verifies");
}

/// The last slot in a frame other than main's is an ordinary slot: the machine halts in the
/// final STATE, so this program reaches the last slot at `fp = g`, executes the JUMP there,
/// and halts on landing back in main's frame. Its five rows are exactly the walk the state
/// bus balances (§sec:state), so the verifier accepts the run the prover proves.
#[test]
fn halts_in_the_final_state() {
    let pi = [w(7), w(11)];
    let (last_pc, other_fp) = (F192::from(g_pow(7)), F192::from(g_pow(1)));
    let fill = Op::Xor { a: 0, b: 0, c: 0 };
    // The last slot is reached at `fp = g`, which is not main's, so it runs like any other.
    let program = |last| {
        let code = vec![
            set(2, F192::ONE),                // the jump condition, and main's fp
            set(3, last_pc),                  // the last slot's pc
            set(4, other_fp),                 // a frame pointer other than main's
            Op::Jump { oc: 2, od: 3, of: 4 }, // -> (g^7, g)
            fill,
            fill,
            fill,
            last, // at fp = g it reads cells 2, 3, 2, so -> (g^7, g^0): the final state
        ];
        from_bytecode(code, 8)
    };

    let jumping = program(Op::Jump { oc: 1, od: 2, of: 1 });
    let exec = execute(&jumping, &[], pi).expect("the run halts in the final state");
    assert_eq!(exec.cycles, 5, "three SETs and both JUMPs, the last slot's included");
    assert_eq!(
        exec.trace.row_counts(),
        [0, 0, 3, 0, 2, 0],
        "XOR, MUL, SET, DEREF, JUMP, KECCAK"
    );
    let (proof, _) = prove(&jumping, &[], pi, crate::pcs::TEST_LOG_INV_RATE).unwrap();
    verify(&jumping, &pi, &proof).expect("the verifier accepts the run");

    // With the compiler's SET in the last slot the run has nowhere to go from there, its
    // successor g^8 being no bytecode address.
    let err = execute(&program(set(5, F192::ONE)), &[], pi)
        .err()
        .expect("the run must fail");
    assert!(matches!(err.fault, Fault::HaltOutsideMain { fp: 1 }), "{err}");
}

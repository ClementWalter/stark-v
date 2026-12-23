//! The pinned ISA encodes operands independently from the declared bus tuples.

use rand::{Rng, SeedableRng, rngs::SmallRng};
use reference_isa::{CompiledProgram, DerefMode, KeccakFlags, KeccakOp, Op, Program, g_pow};
use rstest::rstest;
use verifier::{E, layout};

fn instruction(opcode: usize, mode: DerefMode) -> Op {
    let mut rng = SmallRng::seed_from_u64(0x9c35_d830 + opcode as u64);
    let [a, b, c] = rng.random();
    match opcode {
        layout::OP_XOR => Op::Xor { a, b, c },
        layout::OP_MUL => Op::Mul { a, b, c },
        layout::OP_SET => Op::Set {
            o: a,
            k: reference_verifier::E::new(rng.random(), rng.random(), rng.random()),
        },
        layout::OP_DEREF => Op::Deref {
            o1: a,
            o2: b,
            o3: c,
            mode,
        },
        layout::OP_JUMP => Op::Jump { oc: a, od: b, of: c },
        layout::OP_KECCAK => Op::Keccak {
            m: rng.random(),
            tail: a,
            b8: b,
            cap: c,
            out: rng.random(),
            x: rng.random(),
            flags: KeccakFlags {
                state: true,
                val: true,
                out_odd: true,
                ..Default::default()
            },
        },
        _ => unreachable!(),
    }
}

// Bind inputs by their names, independently of column positions and bytecode slot order.
fn row(table: &layout::Table, op: Op) -> Vec<E> {
    let mut values = vec![E::ZERO; table.columns.len()];
    let mut set = |name: &str, value| {
        let i = table.columns.iter().position(|column| column == name).unwrap();
        values[i] = E::new(value, 0, 0);
    };
    set("pc", g_pow(0));
    set("fp", g_pow(23));
    set("cnt_bc", g_pow(17));
    match op {
        Op::Xor { a, b, c } | Op::Mul { a, b, c } => {
            set("o_a", g_pow(a));
            set("o_b", g_pow(b));
            set("o_c", g_pow(c));
        }
        Op::Set { o, k } => {
            set("o", g_pow(o));
            set("k_0", k.c0);
            set("k_1", k.c1);
            set("k_2", k.c2);
        }
        Op::Deref { o1, o2, o3, mode } => {
            set("o1", g_pow(o1));
            set("o2", g_pow(o2));
            set("o3", g_pow(o3));
            set("f_pc", u64::from(mode.f_pc()));
            set("f_fp", u64::from(mode.f_fp()));
        }
        Op::Jump { oc, od, of } => {
            set("o_c", g_pow(oc));
            set("o_d", g_pow(od));
            set("o_f", g_pow(of));
        }
        Op::Keccak {
            m,
            tail,
            b8,
            cap,
            out,
            x,
            flags,
        } => {
            for (i, offset) in m.into_iter().enumerate() {
                set(&format!("o_m{i}"), g_pow(offset));
            }
            set("o_tail", g_pow(tail));
            set("o_b8", g_pow(b8));
            set("o_cap", g_pow(cap));
            set("o_out", g_pow(out));
            set("o_x0", g_pow(x[0]));
            set("o_x1", g_pow(x[1]));
            set("F", flags.word().unwrap());
        }
    }
    values
}

#[rstest]
#[case::xor(layout::OP_XOR, DerefMode::Cell)]
#[case::mul(layout::OP_MUL, DerefMode::Cell)]
#[case::set(layout::OP_SET, DerefMode::Cell)]
#[case::cell(layout::OP_DEREF, DerefMode::Cell)]
#[case::pc(layout::OP_DEREF, DerefMode::Pc)]
#[case::fp(layout::OP_DEREF, DerefMode::Fp)]
#[case::jump(layout::OP_JUMP, DerefMode::Cell)]
#[case::keccak(layout::OP_KECCAK, DerefMode::Cell)]
fn bytecode_slots(#[case] opcode: usize, #[case] mode: DerefMode) {
    let op = instruction(opcode, mode);
    let program = Program::from(CompiledProgram {
        prog: vec![op],
        hints: Default::default(),
        main_frame: 0,
        fn_ranges: vec![],
        src_lines: vec![],
    });
    let table = &layout::tables()[opcode];
    let values = row(table, op);
    let sides = [table.flushes.pull(), table.flushes.push()];
    let actual = sides.map(|side| {
        let mut tuple = side[1].iter().map(|form| form.evaluate(&values)).collect::<Vec<_>>();
        tuple.resize(tuple.len().max(1 << layout::BUS_BITS), E::ZERO);
        tuple
    });
    let expected = [17, 18].map(|count| {
        let mut slots: Vec<_> = program.stacked_bytecode().iter().map(|&v| E::new(v, 0, 0)).collect();
        slots[..3].copy_from_slice(&[layout::SEP_BYTECODE, E::ONE, E::new(g_pow(count), 0, 0)]);
        slots
    });
    assert_eq!(actual, expected);
}

#[test]
fn keccak_memory_addresses() {
    let op = instruction(layout::OP_KECCAK, DerefMode::Cell);
    let instruction = KeccakOp::of(&op);
    let table = &layout::tables()[layout::OP_KECCAK];
    let values = row(table, op);
    let expected: Vec<_> = (0..layout::KECCAK_READ_CELLS)
        .map(|cell| instruction.cell_parts(cell))
        .chain((0..instruction.flags.written()).map(|i| (instruction.out(), i as u32)))
        .map(|(offset, step)| (layout::SEP_MEM, layout::gpow(23 + u64::from(offset) + u64::from(step))))
        .collect();
    let actual = [table.flushes.pull(), table.flushes.push()].map(|side| {
        side[2..]
            .iter()
            .map(|tuple| (tuple[0].evaluate(&values), tuple[1].evaluate(&values)))
            .collect::<Vec<_>>()
    });
    assert_eq!(actual, [expected.clone(), expected]);
}

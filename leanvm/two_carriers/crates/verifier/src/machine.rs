//! leanVM's machine with a second table that permutes and rides a shared column: `SET`.
//!
//! `SET` writes the permutation of its immediate, not the immediate. The rest is `leanvm/crates/verifier`'s declaration,
//! word for word, which the conformance tests check.
//!
//! Every table, column, bus tuple and constraint of the machine is in the text below and nowhere else. A backend
//! compiles it: `binary_air_macros::define_binary_air` gives the verifier its columns, tuples, words and boundaries
//! (`layout::machine`), `binary_air_macros::define_binary_fill` gives the prover its witness.
//!
//! The machine is leanVM's, as `crates/verifier/src/layout.rs` and `keccak.rs` describe it at commit 9c35d83.
//! Copyright (c) 2026 leanEthereum (its LICENSE-MIT).
//! Copyright 2026 Succinct Labs, Benedikt Bunz, and William Wang (its LICENSE-APACHE).

/// The declaration, handed to `$backend`.
#[macro_export]
macro_rules! machine {
    ($backend:path) => {
        $backend! {
            bus 16;

            relation state(pc, fp) = 0;
            relation memory(address, count, v0, v1, v2) = 1;
            relation bytecode(pc, count, opcode, ..) = 2;
            constraints = 3;
            relation blank(l0, l1, l2, l3, l4, l5, l6, l7, l8, l9, l10) = 4;

            // Keccak-f[1600]: 25 lanes of 64 bits, 24 rounds. A step's state is committed every KECCAK_DEPTH
            // rounds but the output: lane l of the state after KECCAK_DEPTH * m rounds is slot 25 m + l of
            // q_keccak.
            const STATE_LANES = 25;
            const KECCAK_DEPTH = 12;
            const QKECCAK_SLOTS = STATE_LANES * (24 / KECCAK_DEPTH);

            // A state in memory is thirteen cells of two limbs, sixteen bytes: nine for the rate, four for the
            // capacity. Limb 2 c + h of the state is limb h of cell c.
            const CELL_BYTES = 16;
            const KECCAK_READS = 9;
            const KECCAK_CAP_CELLS = 4;
            const KECCAK_STATE_CELLS = KECCAK_READS + KECCAK_CAP_CELLS;
            // The lane each limb holds, -1 for none. The rate, lanes 0..17, starts at limb 0 in the even layout
            // and at limb 1 in the odd one. The capacity, lanes 17..25, sits in limbs 18..26 in both.
            const RATE_LANES = 17;
            const EVEN_LANES = map(
                k,
                0..2 * KECCAK_STATE_CELLS,
                if k < RATE_LANES { k } else if k == RATE_LANES { -1 } else { k - 1 }
            );
            const ODD_LANES = map(k, 0..2 * KECCAK_STATE_CELLS, k - 1);

            // A value is the output's first 20 bytes. A value slot is two cells holding one at its bytes 0..20.
            // Under `val`, input bytes VALUE_AT[s].. are slot s's value.
            const VALUE_BYTES = 20;
            const VALUE_AT = [42, 42 + VALUE_BYTES];
            const VALUE_END = VALUE_AT[1] + VALUE_BYTES;
            const KECCAK_SLOT_CELLS = 4;
            const KECCAK_READ_CELLS = KECCAK_STATE_CELLS + KECCAK_SLOT_CELLS;

            // The flags, bit k of the flag word F: the message cells' layout, the written state's, the value
            // slots read, then the write mode, exactly one: the state, its first two cells, or the value placed at
            // byte 2 c of the cells written, c below 8.
            const KECCAK_FLAG_IN_ODD = 0;
            const KECCAK_FLAG_OUT_ODD = 1;
            const KECCAK_FLAG_VAL = 2;
            const KECCAK_FLAG_STATE = 3;
            const KECCAK_FLAG_TWO = 4;
            const KECCAK_FLAG_PLACE = 5;
            const KECCAK_PLACES = 8;
            const KECCAK_FLAGS = KECCAK_FLAG_PLACE + KECCAK_PLACES;
            // The cells a write placed at byte 2 c writes: those holding its 20 bytes.
            const PLACED_CELLS = map(c, 0..KECCAK_PLACES, (2 * c + VALUE_BYTES + CELL_BYTES - 1) / CELL_BYTES);

            // The output words past the 25 lanes and the piece: the value's bytes [s, s + 8) for each of these s.
            // Limb k of a write placed at byte o holds the value's bytes from 8 k - o; s = 0, 8 and 16 are lanes 0
            // and 1 and the piece.
            const WINDOW_OFFSETS = [-6, -4, -2, 2, 4, 6, 10, 12, 14, 18];
            const OUTPUT_WORDS = STATE_LANES + 1 + 10;
            // The input words holding value bytes, as [from, to, at]: input bytes [from, to) at byte `at` of the
            // word. The value bytes of the two lanes the values start and end in, where the lanes hold them, then
            // the limbs of slot 0's value and of slot 1's.
            const VALUE_WORDS = [
                [VALUE_AT[0], VALUE_AT[0] / 8 * 8 + 8, VALUE_AT[0] % 8],
                [VALUE_END / 8 * 8, VALUE_END, 0],
                [VALUE_AT[0], VALUE_AT[0] + 8, 0],
                [VALUE_AT[0] + 8, VALUE_AT[0] + 16, 0],
                [VALUE_AT[0] + 16, VALUE_AT[1], 0],
                [VALUE_AT[1], VALUE_AT[1] + 8, 0],
                [VALUE_AT[1] + 8, VALUE_AT[1] + 16, 0],
                [VALUE_AT[1] + 16, VALUE_END, 0],
            ];
            // The input words: the flags, the value words, then the low 16, 32 and 48 bits of part_b and of
            // part_a.
            const IW_PART_LO = KECCAK_FLAGS + 8;
            const INPUT_WORDS = IW_PART_LO + 6;
            const KECCAK_COUNTS = KECCAK_READ_CELLS + KECCAK_STATE_CELLS;

            // The memory image, three limbs a cell, and how often each cell and each instruction was read. The
            // Keccak reduction writes q_keccak.
            shared {
                mem: [3] over memory = cell.word.to_limbs().map(F64);
                mem_final over memory = ctx.g_at(cell.count);
                bytecode_final over bytecode = ctx.g_at(count);
                q_keccak over keccak * 64;
                q_set over set * 64;
            }

            // Each public word fills two limbs of its cell and fixes the third to zero.
            public_input mem[0..2] = [low, high, zero];

            // The execution starts at pc 0 and ends at the program's last instruction, in frame 0.
            boundary one {
                emit state(1, 1);
                consume state(last_pc, 1);
            }
            // Every cell is seeded at count 1 and retired at its final count.
            boundary memory {
                emit memory(index, 1, mem[0], mem[1], mem[2]);
                consume memory(index, mem_final, mem[0], mem[1], mem[2]);
            }
            boundary bytecode {
                emit bytecode(index, 1, program);
                consume bytecode(index, bytecode_final, program);
            }

            // The product of two words of E = K[y] / (y^3 + y + 1), limb by limb.
            inline fn ext_mul(a[3], b[3]) {
                // c[k] is the coefficient of y^k before reduction: y^3 = y + 1, y^4 = y^2 + y.
                let c = map(k, 0..5, sum(i, 0..3, sum(j, 0..3, if i + j == k { a[i] * b[j] } else { 0 })));
                return [c[0] + c[3], c[1] + c[3] + c[4], c[2] + c[4]];
            }

            // `a`, or `b` where the flag is 1.
            inline fn pick(flag, a, b) {
                return a + flag * (a + b);
            }

            // Word `lane` of `lanes`, or `missing` for none.
            inline fn lane_or(lanes, lane, missing) {
                return if lane < 0 { missing } else { lanes[lane] };
            }

            // Bytes [from, to) of the state `lanes`, at most two lanes' worth, from byte `at` of a word.
            inline fn bytes(lanes[25], from, to, at) {
                let lane = from / 8;
                let cut = min(to, 8 * lane + 8);
                let head = (bits(lanes[lane], 8 * (from - 8 * lane)..8 * (cut - 8 * lane)) << (8 * at));
                let tail = if cut < to {
                    (bits(lanes[lane + 1], 0..8 * (to - cut)) << (8 * (at + cut - from)))
                } else {
                    0
                };
                return head + tail;
            }

            // The value's bytes [s, s + 8) at the same bytes of a word, a byte outside the value zero.
            inline fn value_window(output[25], s) {
                return bytes(output, max(s, 0), min(s + 8, VALUE_BYTES), max(-s, 0));
            }

            // The value bytes lane `lane` of the input holds, where it holds them: the bytes a message cell
            // leaves zero under `val`.
            inline fn lane_value_bytes(lanes[25], lane) {
                let from = max(8 * lane, VALUE_AT[0]);
                return bytes(lanes, from, min(8 * lane + 8, VALUE_END), from % 8);
            }

            // Limb `k` of a state read from memory: its lane in the layout `in_odd` names, `fill` where the
            // layout has none, less under `val` the value bytes of its lane, which the value slots give.
            inline fn read_limb(lanes[25], in_odd, val, fill, k) {
                let lane = pick(in_odd, lane_or(lanes, EVEN_LANES[k], fill), lane_or(lanes, ODD_LANES[k], fill));
                return lane + if EVEN_LANES[k] < 0 { 0 } else { val * word(lane_value_bytes(lanes, EVEN_LANES[k])) };
            }

            // Limb `j` of cell `k` of the two value slots: slot k / 2's value from its byte 0, zero past it.
            inline fn slot_limb(lanes[25], k, j) {
                let from = VALUE_AT[k / 2] + CELL_BYTES * (k % 2) + 8 * j;
                return word(bytes(lanes, from, min(from + 8, VALUE_AT[k / 2] + VALUE_BYTES), 0));
            }

            // Limb `k` of the cells a write placed at byte `o` writes: the value's bytes there, and around them
            // the cells' own. A limb wholly below the value is fill_b and one wholly past it fill_a. A limb the
            // value starts in keeps part_b's bytes below it, one it ends in part_a's bytes past it.
            inline fn placed_limb(output[25], part_b, part_a, fill_b, fill_a, o, k) {
                let below = max(o - 8 * k, 0);
                let past = max(8 * k + 8 - (o + VALUE_BYTES), 0);
                return if below >= 8 {
                    fill_b
                } else if past >= 8 {
                    fill_a
                } else {
                    word(value_window(output, 8 * k - o))
                        + word(bits(part_b, 0..8 * below))
                        + if past > 0 { part_a + word(bits(part_a, 0..8 * (8 - past))) } else { 0 }
                };
            }

            // Limb `k` of the cells written: output lane k in the layout `out_odd` names, zero where the layout
            // has none; under a placed write, which the even layout alone allows, `placed_limb` instead.
            inline fn write_limb(out[36], output[25], out_odd, place[8], part_b, part_a, fill_b, fill_a, k) {
                let lane = pick(out_odd, lane_or(out, EVEN_LANES[k], 0), lane_or(out, ODD_LANES[k], 0));
                return lane + sum(c, 0..KECCAK_PLACES, if k < 2 * PLACED_CELLS[c] {
                    place[c] * (out[k] + placed_limb(output, part_b, part_a, fill_b, fill_a, 2 * c, k))
                } else { 0 });
            }

            // XOR and MUL_NATIVE: cell c is a + b, or a * b in E. The result is no column: its tuple carries it.
            table xor = 0 from trace.xor as Op::Xor { a, b, c }, mul = 1 from trace.mul as Op::Mul { a, b, c } {
                columns {
                    pc = ctx.g_at(row.pc);
                    fp = ctx.g_at(row.fp);
                    o_a = ctx.g_at(a);
                    o_b = ctx.g_at(b);
                    o_c = ctx.g_at(c);
                    va: [3] = ctx.limbs(row.fp + a);
                    vb: [3] = ctx.limbs(row.fp + b);
                    cnt_a: count = ctx.g_at(row.ra);
                    cnt_b: count = ctx.g_at(row.rb);
                    cnt_c: count = ctx.g_at(row.rc);
                    cnt_bc: count = ctx.g_at(row.bytecode_read);
                }
                emit state(g * pc, fp);
                consume state(pc, fp);
                access(cnt_bc) bytecode(pc, tag, o_a, o_b, o_c, 0, 0);
                access(cnt_a) memory(fp * o_a, va[0], va[1], va[2]);
                access(cnt_b) memory(fp * o_b, vb[0], vb[1], vb[2]);
                let vc = if opcode == 1 { ext_mul(va, vb) } else { map(i, 0..3, va[i] + vb[i]) };
                access(cnt_c) memory(fp * o_c, vc[0], vc[1], vc[2]);
            }

            // SET: cell o is the first two lanes, then half a lane of the immediate, of the permutation of the
            // immediate, whose limbs ride the bytecode tuple.
            table set = 2 from trace.set as Op::Set { o: offset, .. } {
                min_log_rows = 9;
                columns {
                    // The slots between these carry nothing.
                    pc in q_set[QKECCAK_SLOTS] = ctx.g_at(row.pc);
                    fp = ctx.g_at(row.fp);
                    o in q_set[63] = ctx.g_at(offset);
                    lanes: [STATE_LANES] in q_set[0] = ctx.keccak_input(row_index);
                    permute output = keccak_f(lanes);
                    virtual out: [STATE_LANES] = |w| bits(output[w], 0..64);
                    virtual low = bits(lanes[0], 0..32);
                    cnt: count = ctx.g_at(row.r);
                    cnt_bc: count = ctx.g_at(row.bytecode_read);
                }
                emit state(g * pc, fp);
                consume state(pc, fp);
                access(cnt_bc) bytecode(pc, tag, o, lanes[0], lanes[1], lanes[2], 0);
                access(cnt) memory(fp * o, out[0], out[1], low);
                // The immediate fills three lanes: the others are zero.
                for half in 0..2 {
                    let l = map(k, 0..11, lanes[3 + 11 * half + k]);
                    emit blank(l[0], l[1], l[2], l[3], l[4], l[5], l[6], l[7], l[8], l[9], l[10]);
                    consume blank(0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
                }
            }

            // DEREF: the cell at `ptr * o2` is cell o3, or under f_pc the return address g^2 pc, or under f_fp
            // the frame. The pointer is one limb: its read carries zeros above it.
            table deref = 3 from trace.deref as Op::Deref { o1: a1, o2: a2, o3: a3, mode } {
                columns {
                    pc = ctx.g_at(row.pc);
                    fp = ctx.g_at(row.fp);
                    o1 = ctx.g_at(a1);
                    o2 = ctx.g_at(a2);
                    o3 = ctx.g_at(a3);
                    f_pc = F64(u64::from(mode.f_pc()));
                    f_fp = F64(u64::from(mode.f_fp()));
                    ptr = ctx.limbs(row.fp + a1)[0];
                    v3: [3] = ctx.limbs(row.fp + a3);
                    cnt_ptr: count = ctx.g_at(row.r1);
                    cnt_target: count = ctx.g_at(row.r2);
                    cnt_local: count = ctx.g_at(row.r3);
                    cnt_bc: count = ctx.g_at(row.bytecode_read);
                }
                program ones(f_pc[1..64], f_fp[1..64]) in 0..=0;
                program ones(f_pc[0], f_fp[0]) in 0..=1;
                emit state(g * pc, fp);
                consume state(pc, fp);
                access(cnt_bc) bytecode(pc, tag, o1, o2, o3, f_pc, f_fp);
                access(cnt_ptr) memory(fp * o1, ptr, 0, 0);
                let keep = 1 + f_pc + f_fp;
                access(cnt_target) memory(
                    ptr * o2,
                    keep * v3[0] + g ** 2 * f_pc * pc + f_fp * fp,
                    keep * v3[1],
                    keep * v3[2]
                );
                access(cnt_local) memory(fp * o3, v3[0], v3[1], v3[2]);
            }

            // JUMP: to (v_pc, v_fp) where the condition is nonzero, else to the next instruction. The three
            // cells are one limb each. `b` is the condition's indicator and `w` its inverse, which pins it.
            table jump = 4 from trace.jump as Op::Jump { oc, od, of } {
                columns {
                    pc = ctx.g_at(row.pc);
                    fp = ctx.g_at(row.fp);
                    o_c = ctx.g_at(oc);
                    o_d = ctx.g_at(od);
                    o_f = ctx.g_at(of);
                    v_cond = ctx.limbs(row.fp + oc)[0];
                    v_pc = ctx.limbs(row.fp + od)[0];
                    v_fp = ctx.limbs(row.fp + of)[0];
                    cnt_c: count = ctx.g_at(row.rc);
                    cnt_d: count = ctx.g_at(row.rd);
                    cnt_f: count = ctx.g_at(row.rf);
                    cnt_bc: count = ctx.g_at(row.bytecode_read);
                    w = inverse(v_cond);
                    b = F64(u64::from(!v_cond.is_zero()));
                }
                emit state(pick(b, g * pc, v_pc), pick(b, fp, v_fp));
                consume state(pc, fp);
                access(cnt_bc) bytecode(pc, tag, o_c, o_d, o_f, 0, 0);
                access(cnt_c) memory(fp * o_c, v_cond, 0, 0);
                access(cnt_d) memory(fp * o_d, v_pc, 0, 0);
                access(cnt_f) memory(fp * o_f, v_fp, 0, 0);
                // A nonzero condition gives b = 1 by the second, a zero one b = 0 by the first.
                constrain b + v_cond * w;
                constrain v_cond * (b + 1);
            }

            // KECCAK: the permutation of the state thirteen cells give, written back whole, as its first two
            // cells, or as a 20-byte value placed in two or three cells.
            table keccak = 5 from trace.keccak as Op::Keccak { m, tail, b8, cap, out: out_at, x, flags } {
                min_log_rows = 9;
                columns {
                    // The spare slots of q_keccak, past the committed states, carry these.
                    in q_keccak[QKECCAK_SLOTS..] {
                        pc = ctx.g_at(row.pc);
                        fp = ctx.g_at(row.fp);
                        F = F64(flags.word().expect("a program's flags encode"));
                        part_b = F64(row.placed[1]);
                        part_a = F64(row.placed[2]);
                        o_m0 = ctx.g_at(m[0]);
                        o_m1 = ctx.g_at(m[1]);
                        o_m2 = ctx.g_at(m[2]);
                        o_m3 = ctx.g_at(m[3]);
                        o_tail = ctx.g_at(tail);
                        o_b8 = ctx.g_at(b8);
                        o_cap = ctx.g_at(cap);
                        o_out = ctx.g_at(out_at);
                        o_x0 = ctx.g_at(x[0]);
                    }
                    o_x1 = ctx.g_at(x[1]);
                    fill = F64(row.fill);
                    fill_b = F64(row.placed[0]);
                    fill_a = F64(row.placed[3]);
                    // The state permuted: the first committed state, which the Keccak reduction writes.
                    r#in: [STATE_LANES] in q_keccak[0] = ctx.keccak_input(row_index);
                    permute output = keccak_f(r#in);
                    // The output's lanes, the piece (the value's bytes 16..20), then its other windows.
                    virtual out: [OUTPUT_WORDS] = |w| if w < STATE_LANES {
                        bits(output[w], 0..64)
                    } else if w == STATE_LANES {
                        value_window(output, 16)
                    } else {
                        value_window(output, WINDOW_OFFSETS[w - STATE_LANES - 1])
                    };
                    // The flags, the value words, then the low 16, 32 and 48 bits of part_b and of part_a.
                    virtual inw: [INPUT_WORDS] = |v| if v < KECCAK_FLAGS {
                        bits(F, v..v + 1)
                    } else if v < IW_PART_LO {
                        bytes(
                            r#in,
                            VALUE_WORDS[v - KECCAK_FLAGS][0],
                            VALUE_WORDS[v - KECCAK_FLAGS][1],
                            VALUE_WORDS[v - KECCAK_FLAGS][2]
                        )
                    } else if v < IW_PART_LO + 3 {
                        bits(part_b, 0..16 * (v - IW_PART_LO + 1))
                    } else {
                        bits(part_a, 0..16 * (v - IW_PART_LO - 2))
                    };
                    // A count per cell read (the message's, the capacity's, the value slots') then written.
                    cnt: [KECCAK_COUNTS] count = row.r.map(|count| ctx.g_at(count));
                    cnt_bc: count = ctx.g_at(row.bytecode_read);
                }
                program ones(F[KECCAK_FLAGS..64]) in 0..=0;
                program ones(F[KECCAK_FLAG_STATE..KECCAK_FLAGS]) in 1..=1;
                // An odd output requires the state mode.
                program ones(F[KECCAK_FLAG_OUT_ODD], F[KECCAK_FLAG_TWO..KECCAK_FLAGS]) in 0..=1;
                program ones(F[KECCAK_FLAG_IN_ODD], F[KECCAK_FLAG_VAL]) in 0..=1;
                let in_odd = inw[KECCAK_FLAG_IN_ODD];
                let out_odd = inw[KECCAK_FLAG_OUT_ODD];
                let val = inw[KECCAK_FLAG_VAL];
                let state = inw[KECCAK_FLAG_STATE];
                let place = map(c, 0..KECCAK_PLACES, inw[KECCAK_FLAG_PLACE + c]);

                emit state(g * pc, fp);
                consume state(pc, fp);
                access(cnt_bc) bytecode(pc, tag, o_m0, o_m1, o_m2, o_m3, o_tail, o_b8, o_cap, o_out, o_x0, o_x1, F);

                // The message cells: four addressed one by one, four in a row from o_tail, then o_b8.
                let o_m = [o_m0, o_m1, o_m2, o_m3];
                for cell in 0..4 {
                    access(cnt[cell]) memory(
                        fp * o_m[cell],
                        read_limb(r#in, in_odd, val, fill, 2 * cell),
                        read_limb(r#in, in_odd, val, fill, 2 * cell + 1),
                        0
                    );
                }
                for cell in 4..8 {
                    access(cnt[cell]) memory(
                        g ** (cell - 4) * fp * o_tail,
                        read_limb(r#in, in_odd, val, fill, 2 * cell),
                        read_limb(r#in, in_odd, val, fill, 2 * cell + 1),
                        0
                    );
                }
                access(cnt[8]) memory(
                    fp * o_b8,
                    read_limb(r#in, in_odd, val, fill, 16),
                    read_limb(r#in, in_odd, val, fill, 17),
                    0
                );
                // The capacity cells, in a row from o_cap.
                for cell in 9..13 {
                    access(cnt[cell]) memory(
                        g ** (cell - KECCAK_READS) * fp * o_cap,
                        read_limb(r#in, in_odd, val, fill, 2 * cell),
                        read_limb(r#in, in_odd, val, fill, 2 * cell + 1),
                        0
                    );
                }
                // The two value slots' cells, read on every row: `val` only scales what they must hold.
                let o_x = [o_x0, o_x1];
                for k in 0..4 {
                    access(cnt[KECCAK_STATE_CELLS + k]) memory(
                        g ** (k % 2) * fp * o_x[k / 2],
                        val * slot_limb(r#in, k, 0),
                        val * slot_limb(r#in, k, 1),
                        0
                    );
                }
                // The cells written, in a row from o_out: the first two on every row, the others under `state`,
                // the third also under a placed write of three cells.
                for cell in 0..13 {
                    access(
                        cnt[KECCAK_READ_CELLS + cell],
                        if cell < 2 { 1 } else {
                            state + sum(c, 0..KECCAK_PLACES, if cell < PLACED_CELLS[c] { place[c] } else { 0 })
                        }
                    ) memory(
                        g ** cell * fp * o_out,
                        write_limb(out, output, out_odd, place, part_b, part_a, fill_b, fill_a, 2 * cell),
                        write_limb(out, output, out_odd, place, part_b, part_a, fill_b, fill_a, 2 * cell + 1),
                        0
                    );
                }
            }
        }
    };
}

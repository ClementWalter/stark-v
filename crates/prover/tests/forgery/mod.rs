//! Fixtures for forged-witness tests: the guest runs the forgeries start
//! from, the instruction they tamper with, a sparse commitment-tree builder
//! that follows the runner's node layout, and the verdict of a proof attempt.
//!
//! A forgery counts as rejected only when a polynomial constraint fails or
//! the lookups do not cancel. Any other failure means the fixture built a
//! malformed witness, which shows nothing about soundness.

// Each test binary uses its own subset of these fixtures.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

use air::poseidon2::{
    DIGEST_WORDS, Poseidon2Digest, poseidon2_default_hashes, poseidon2_traced_digest,
};
use air::trace::{Tracer, access_timestamp};
use prover::{PcsConfig, VerificationError, preprocess, prove_rv32im, verify_rv32im};
use runner::RunResult;
use stwo::core::fields::m31::P;

/// Multiplicity of a memory row that consumes a final word.
pub const FINAL: u32 = P - 1;
/// Multiplicity of a memory row that emits an initial word.
pub const INITIAL: u32 = 1;

/// A leaf of a sparse commitment tree and how many table rows open it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Leaf {
    pub value: u32,
    pub openings: u32,
}

/// Leaves by tree index (a byte address).
pub type Leaves = BTreeMap<u32, Leaf>;

/// How proving a run with the stock prover and verifying the proof ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The verifier accepted the proof.
    Accepted,
    /// The prover found a polynomial constraint that the witness breaks.
    ConstraintsNotSatisfied,
    /// The verifier found that the lookups do not cancel.
    LookupsDoNotCancel,
    /// Any other failure, with its message.
    Malformed(String),
}

impl Verdict {
    /// Whether the proof system refused the witness.
    pub fn is_rejection(&self) -> bool {
        matches!(
            self,
            Self::ConstraintsNotSatisfied | Self::LookupsDoNotCancel
        )
    }
}

/// Proves `run` and verifies the proof.
pub fn prove_and_verify(run: RunResult) -> Verdict {
    let preprocessing = preprocess(PcsConfig::default());
    let attempt = catch_unwind(AssertUnwindSafe(|| {
        let proof = prove_rv32im(run, PcsConfig::default(), &preprocessing);
        verify_rv32im(proof, PcsConfig::default(), &preprocessing)
    }));
    match attempt {
        Ok(Ok(())) => Verdict::Accepted,
        Ok(Err(VerificationError::SharedRelationMismatch)) => Verdict::LookupsDoNotCancel,
        Ok(Err(error)) => Verdict::Malformed(error.to_string()),
        Err(panic) => {
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
                .unwrap_or_default();
            // The prover reports a broken constraint by panicking with this name.
            if message.contains("ConstraintsNotSatisfied") {
                Verdict::ConstraintsNotSatisfied
            } else {
                Verdict::Malformed(message)
            }
        }
    }
}

/// Runs a guest that ends with an in-place `addi` and never calls COMMIT, so
/// every Poseidon2 row of the run belongs to a commitment tree.
pub fn guest_run() -> RunResult {
    prover::e2e::ensure_guest_built();
    let elf = std::fs::read(prover::e2e::guest_bin_dir().join("base_alu_reg_output"))
        .expect("base_alu_reg_output elf");
    runner::run(&elf, 1_000_000).expect("run")
}

/// Runs a guest that calls COMMIT once on `a0`.
pub fn commit_guest_run() -> RunResult {
    prover::e2e::ensure_guest_built();
    let elf =
        std::fs::read(prover::e2e::guest_bin_dir().join("commit_once")).expect("commit_once elf");
    runner::run(&elf, 1_000_000).expect("run")
}

/// Traces the journal permutation of the first COMMIT row from the word the
/// row reads, and makes its digest the row's next state and the public one.
pub fn trace_journal(run: &mut RunResult) {
    let commit = &mut run.tracer.commit;
    let journal_prev = [
        commit.journal_prev_0[0],
        commit.journal_prev_1[0],
        commit.journal_prev_2[0],
        commit.journal_prev_3[0],
        commit.journal_prev_4[0],
        commit.journal_prev_5[0],
        commit.journal_prev_6[0],
        commit.journal_prev_7[0],
    ];
    let [byte_0, byte_1, byte_2, byte_3] = commit.argument_next[0].to_le_bytes().map(u32::from);
    let absorbed = [
        byte_0,
        byte_1,
        byte_2,
        byte_3,
        air::instructions::COMMIT_HASH_DOMAIN,
        0,
        0,
        0,
    ];
    let journal_next = poseidon2_traced_digest(&mut run.tracer.poseidon2, journal_prev, absorbed);
    let journal_next_columns = [
        &mut commit.journal_next_0,
        &mut commit.journal_next_1,
        &mut commit.journal_next_2,
        &mut commit.journal_next_3,
        &mut commit.journal_next_4,
        &mut commit.journal_next_5,
        &mut commit.journal_next_6,
        &mut commit.journal_next_7,
        &mut commit.journal_next_8,
        &mut commit.journal_next_9,
        &mut commit.journal_next_10,
        &mut commit.journal_next_11,
        &mut commit.journal_next_12,
        &mut commit.journal_next_13,
        &mut commit.journal_next_14,
        &mut commit.journal_next_15,
    ];
    for (column, word) in journal_next_columns.into_iter().zip(journal_next) {
        column[0] = word;
    }
    run.final_public_io_state
        .copy_from_slice(&journal_next[..8]);
}

/// Memory word that a load or store row accesses.
pub fn accessed_word(run: &RunResult, row: usize) -> u32 {
    let table = &run.tracer.load_store;
    let base = table.rs1_next_0[row]
        | table.rs1_next_1[row] << 8
        | table.rs1_next_2[row] << 16
        | table.rs1_next_3[row] << 24;
    let effective = (u64::from(base) + u64::from(table.imm_felt[row])) % u64::from(P);
    effective as u32 & !3
}

/// A load that is the last access of its memory word, with the row of that
/// word among the final memory words.
pub fn load_ending_its_word(run: &RunResult) -> (usize, usize) {
    let table = &run.tracer.load_store;
    let memory = &run.tracer.memory;
    (0..table.clock.len())
        .filter(|&row| {
            table.opcode_sb_flag[row] + table.opcode_sh_flag[row] + table.opcode_sw_flag[row] == 0
        })
        .find_map(|row| {
            let word = accessed_word(run, row);
            (0..memory.addr.len())
                .find(|&last| {
                    memory.addr[last] == word
                        && memory.multiplicity[last] == FINAL
                        && memory.clock[last] == access_timestamp(table.clock[row], 1)
                })
                .map(|last| (row, last))
        })
        .expect("a load that is the last access of its memory word")
}

/// Row of the last `addi rd, rd, imm` whose result is the final value of `rd`,
/// that changes the low limb of `rd`, and whose low limbs can each grow by one
/// without a carry.
pub fn final_in_place_addi(run: &RunResult) -> usize {
    let table = &run.tracer.base_alu_imm;
    (0..table.clock.len())
        .rev()
        .find(|&row| {
            let register = table.rd_addr[row] as usize;
            table.opcode_add_flag[row] == 1
                && register != 0
                && table.rs1_addr[row] == table.rd_addr[row]
                && run.tracer.reg_clock[register] == access_timestamp(table.clock[row], 1)
                && table.imm_0[row] > 0
                && table.imm_0[row] < 255
                && table.rs1_prev_0[row] < 255
                && table.rd_value_0[row] < 255
        })
        .expect("a final in-place `addi`")
}

/// Makes the final in-place `addi` add one more than its immediate, so the
/// public final register is off by one, and returns the instruction's pc.
pub fn add_one_more(run: &mut RunResult) -> u32 {
    let row = final_in_place_addi(run);
    let table = &mut run.tracer.base_alu_imm;
    table.imm_0[row] += 1;
    table.rd_value_0[row] += 1;
    table.rd_next_0[row] += 1;
    run.final_regs[table.rd_addr[row] as usize] += 1;
    table.pc[row]
}

/// Takes one fetch away from the committed word at `pc` and returns that
/// word with its immediate raised by one.
pub fn drop_one_fetch(tracer: &mut Tracer, pc: u32) -> [u32; 4] {
    let program = &mut tracer.program;
    let row = (0..program.addr.len())
        .find(|&row| program.addr[row] == pc)
        .expect("the committed word");
    program.multiplicity[row] -= 1;
    [
        program.value_0[row],
        program.value_1[row],
        program.value_2[row],
        program.value_3[row] + 1,
    ]
}

/// Root tag carried by the program rows.
pub fn program_root(tracer: &Tracer) -> Poseidon2Digest {
    let program = &tracer.program;
    [
        program.root_0[0],
        program.root_1[0],
        program.root_2[0],
        program.root_3[0],
        program.root_4[0],
        program.root_5[0],
        program.root_6[0],
        program.root_7[0],
    ]
}

/// The leaves opened by the program rows.
pub fn program_leaves(tracer: &Tracer) -> Leaves {
    let program = &tracer.program;
    let mut leaves = Leaves::new();
    for row in 0..program.addr.len() {
        let word = [
            program.value_0[row],
            program.value_1[row],
            program.value_2[row],
            program.value_3[row],
        ];
        for (offset, value) in word.into_iter().enumerate() {
            leaves.insert(
                program.addr[row] + offset as u32,
                Leaf { value, openings: 1 },
            );
        }
    }
    leaves
}

/// The leaves opened by the memory rows of one multiplicity.
pub fn memory_leaves(tracer: &Tracer, multiplicity: u32) -> Leaves {
    let memory = &tracer.memory;
    let mut leaves = Leaves::new();
    for row in 0..memory.addr.len() {
        if memory.multiplicity[row] != multiplicity {
            continue;
        }
        let word = [
            memory.value_0[row],
            memory.value_1[row],
            memory.value_2[row],
            memory.value_3[row],
        ];
        for (offset, value) in word.into_iter().enumerate() {
            leaves.insert(
                memory.addr[row] + offset as u32,
                Leaf { value, openings: 1 },
            );
        }
    }
    leaves
}

/// Tags the memory rows of one multiplicity with `root`.
pub fn set_memory_root(tracer: &mut Tracer, multiplicity: u32, root: Poseidon2Digest) {
    let memory = &mut tracer.memory;
    for row in 0..memory.addr.len() {
        if memory.multiplicity[row] != multiplicity {
            continue;
        }
        memory.root_0[row] = root[0];
        memory.root_1[row] = root[1];
        memory.root_2[row] = root[2];
        memory.root_3[row] = root[3];
        memory.root_4[row] = root[4];
        memory.root_5[row] = root[5];
        memory.root_6[row] = root[6];
        memory.root_7[row] = root[7];
    }
}

/// Digest of a scalar leaf.
pub fn leaf_digest(value: u32) -> Poseidon2Digest {
    let mut digest = [0; DIGEST_WORDS];
    digest[0] = value;
    digest
}

/// One Merkle table row: the pair at `index`, its traced hash, the three
/// claim multiplicities `[left, right, parent]`, and the root tag.
pub fn merkle_row(
    enabler: u32,
    index: u32,
    depth: u32,
    children: [Poseidon2Digest; 2],
    output: [u32; 2 * DIGEST_WORDS],
    multiplicities: [u32; 3],
    root: Poseidon2Digest,
) -> Vec<u32> {
    let mut row = vec![enabler, index, depth];
    row.extend(children[0]);
    row.extend(children[1]);
    row.extend(output);
    row.extend(multiplicities);
    row.extend(root);
    row
}

/// Hashes the sparse tree over `leaves`, appends its node rows (tagged with
/// its own root) and their permutations to the tracer, and returns the root.
pub fn push_tree(tracer: &mut Tracer, leaves: &Leaves) -> Poseidon2Digest {
    let defaults = poseidon2_default_hashes();
    let mut level: BTreeMap<u32, (Poseidon2Digest, u32)> = leaves
        .iter()
        .map(|(&index, leaf)| (index, (leaf_digest(leaf.value), leaf.openings)))
        .collect();
    let mut nodes = Vec::new();
    for depth in (1..air::MAX_TREE_HEIGHT).rev() {
        let absent = (defaults[depth as usize], 0);
        let mut parents = BTreeMap::new();
        for &index in level.keys() {
            let left_index = index & !1;
            if parents.contains_key(&(left_index >> 1)) {
                continue;
            }
            let (left, left_openings) = level.get(&left_index).copied().unwrap_or(absent);
            let (right, right_openings) = level.get(&(left_index | 1)).copied().unwrap_or(absent);
            let output = poseidon2_traced_digest(&mut tracer.poseidon2, left, right);
            let parent: Poseidon2Digest = core::array::from_fn(|word| output[word]);
            nodes.push((
                left_index,
                depth,
                [left, right],
                output,
                [left_openings, right_openings, 1],
            ));
            parents.insert(left_index >> 1, (parent, 1));
        }
        level = parents;
    }
    let root = level[&0].0;
    for (index, depth, children, output, multiplicities) in nodes {
        tracer.merkle.push_row(&merkle_row(
            1,
            index,
            depth,
            children,
            output,
            multiplicities,
            root,
        ));
    }
    root
}

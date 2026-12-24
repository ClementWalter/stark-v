//! Program and memory commitment trace construction.

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thiserror::Error;

use crate::MAX_TREE_HEIGHT;
use crate::Memory;
use crate::ops::utils::M31_P;
use crate::poseidon2::{
    DIGEST_WORDS, Poseidon2Digest, poseidon2_default_hashes, poseidon2_hash_digest,
    poseidon2_traced_digest,
};
use crate::program::{ProgramRow, decode_program};
use crate::trace::{MemoryTable, MerkleTable, Poseidon2Table, ProgramTable, Tracer};
use air::trees::{FINAL_MEMORY_ROLE, INITIAL_MEMORY_ROLE, PROGRAM_ROLE};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MemoryLayout {
    pub program_base: u32,
    pub program_end: u32,
    pub data_base: u32,
    pub data_end: u32,
    pub stack_bottom: u32,
    pub stack_top: u32,
    pub io_base: u32,
    pub io_end: u32,
    pub input_base: u32,
    pub input_end: u32,
    pub output_len_addr: u32,
    pub output_data_addr: u32,
    pub output_base: u32,
    pub output_end: u32,
}

impl MemoryLayout {
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        program_base: u32,
        program_end: u32,
        data_base: u32,
        data_end: u32,
        stack_bottom: u32,
        stack_top: u32,
        io_base: u32,
        io_end: u32,
        input_base: u32,
        input_end: u32,
        output_len_addr: u32,
        output_data_addr: u32,
        output_base: u32,
        output_end: u32,
    ) -> Self {
        Self {
            program_base,
            program_end,
            data_base,
            data_end,
            stack_bottom,
            stack_top,
            io_base,
            io_end,
            input_base,
            input_end,
            output_len_addr,
            output_data_addr,
            output_base,
            output_end,
        }
    }

    /// `input_len` is the byte length of the public input. The rest of the
    /// input buffer is ordinary memory.
    pub(crate) fn from_loaded(loaded: &crate::elf::LoadedElf, input_len: u32) -> Self {
        let mut io_base = loaded
            .halt_flag_addr
            .min(loaded.input_len_addr)
            .min(loaded.output_len_addr)
            .min(loaded.output_data_addr);
        let mut io_end = loaded
            .output_end_addr
            .max(loaded.output_data_addr)
            .max(loaded.output_len_addr)
            .max(loaded.halt_flag_addr)
            .saturating_add(1);
        if loaded.input_start_addr < loaded.input_end_addr {
            io_base = io_base.min(loaded.input_start_addr);
            io_end = io_end.max(loaded.input_end_addr);
        }

        Self {
            program_base: loaded.text_base,
            program_end: loaded.text_end,
            data_base: loaded.data_base,
            data_end: loaded.data_end,
            stack_bottom: loaded.stack_bottom,
            stack_top: loaded.sp,
            io_base,
            io_end,
            input_base: loaded.input_len_addr,
            input_end: loaded.input_start_addr + input_len.next_multiple_of(air::WORD_BYTES),
            output_len_addr: loaded.output_len_addr,
            output_data_addr: loaded.output_data_addr,
            output_base: loaded.output_len_addr,
            output_end: loaded.output_end_addr,
        }
    }

    /// Whether `addr` belongs to the length word or the data of the input.
    pub(crate) fn is_input_addr(&self, addr: u32) -> bool {
        addr >= self.input_base && addr < self.input_end
    }

    pub(crate) fn is_public_output_addr(&self, addr: u32, output_len: u32) -> bool {
        let len_addr = air::word_base(self.output_len_addr);
        if addr == len_addr {
            return true;
        }
        crate::output_word_range(self.output_data_addr, output_len).contains(&addr)
    }

    pub(crate) fn is_rw_addr(&self, addr: u32) -> bool {
        (addr >= self.data_base && addr < self.data_end)
            || (addr >= self.stack_bottom && addr < self.stack_top)
            || (addr >= self.io_base && addr < self.io_end)
    }
}

#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum CommitmentError {
    #[error("Failed to decode instruction at PC=0x{pc:08x} (word=0x{word:08x})")]
    DecodeFailure { pc: u32, word: u32 },
    #[error(
        "Code at 0x{base:08x}..0x{end:08x} is not word-aligned below 0x{:08x}",
        air::PROGRAM_ADDRESS_LIMIT
    )]
    UnsupportedCodeRange { base: u32, end: u32 },
}

/// Roots of the three commitment trees of a segment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CommitmentRoots {
    pub program: Poseidon2Digest,
    pub initial_rw: Poseidon2Digest,
    pub final_rw: Poseidon2Digest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MerkleValue {
    pub value: Poseidon2Digest,
    pub multiplicity: u32,
}

impl MerkleValue {
    /// Represent a scalar program or memory byte as a domain-fixed Merkle leaf.
    pub fn leaf(value: u32, multiplicity: u32) -> Self {
        let mut digest = [0; DIGEST_WORDS];
        digest[0] = value;
        Self {
            value: digest,
            multiplicity,
        }
    }

    /// Carry a digest produced by an internal Merkle node.
    pub fn digest(value: Poseidon2Digest, multiplicity: u32) -> Self {
        Self {
            value,
            multiplicity,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeData {
    pub index: u32,
    pub depth: u32,
    pub left: MerkleValue,
    pub right: MerkleValue,
    pub cur: Poseidon2Digest,
    /// The second half of the permutation output completes the atomic hash call.
    pub output_tail: Poseidon2Digest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MemoryCommitmentEntry {
    addr: u32,
    initial_word: u32,
    final_word: u32,
    final_clock: u32,
    /// The word is a public input, so its initial leaves are zero.
    public_input: bool,
    /// The word is a public output, so its final leaves are zero.
    public_output: bool,
}

impl MemoryCommitmentEntry {
    /// Word held by the initial tree.
    fn initial_leaf_word(self) -> u32 {
        if self.public_input {
            0
        } else {
            self.initial_word
        }
    }

    /// Word held by the final tree.
    fn final_leaf_word(self) -> u32 {
        if self.public_output {
            0
        } else {
            self.final_word
        }
    }
}

/// First address past the leaves of a tree.
pub(crate) const TREE_ADDRESS_LIMIT: u32 = 1 << (MAX_TREE_HEIGHT - 1);

// Every accessed word has leaves.
const _: () = assert!(air::MEMORY_ADDRESS_LIMIT <= TREE_ADDRESS_LIMIT);

/// `openings` is the number of memory rows that open the word.
pub(crate) fn insert_word_leaves(
    leaves: &mut FxHashMap<u32, MerkleValue>,
    addr: u32,
    word: u32,
    openings: u32,
) {
    let bytes = word.to_le_bytes();
    for limb in 0..air::WORD_BYTES {
        leaves.insert(
            addr + limb,
            MerkleValue::leaf(bytes[limb as usize] as u32, openings),
        );
    }
}

pub(crate) fn collect_program_leaves(program_rows: &[ProgramRow]) -> FxHashMap<u32, MerkleValue> {
    let mut leaves = FxHashMap::default();
    for row in program_rows {
        for limb in 0..air::WORD_BYTES {
            leaves.insert(
                row.addr + limb,
                MerkleValue::leaf(row.values[limb as usize], 1),
            );
        }
    }
    leaves
}

/// Root of the sparse tree over `leaves`, with a row for the root and for each
/// node above an opened leaf. The rest is hashed outside the trace.
pub fn build_partial_merkle_tree(
    leaves: &FxHashMap<u32, MerkleValue>,
    poseidon2: &mut Poseidon2Table,
) -> (Vec<NodeData>, Poseidon2Digest) {
    let leaf_depth = MAX_TREE_HEIGHT - 1;
    let defaults = poseidon2_default_hashes();
    if leaves.is_empty() {
        // The public root claim still needs a row that consumes it.
        let child = MerkleValue::digest(defaults[1], 0);
        let output = poseidon2_traced_digest(poseidon2, child.value, child.value);
        let root = core::array::from_fn(|word| output[word]);
        let node = NodeData {
            index: 0,
            depth: 1,
            left: child,
            right: child,
            cur: root,
            output_tail: core::array::from_fn(|word| output[DIGEST_WORDS + word]),
        };
        return (vec![node], root);
    }

    let mut nodes = Vec::new();
    let mut current: FxHashMap<u32, MerkleValue> = leaves.clone();

    for depth in (1..=leaf_depth).rev() {
        let mut next: FxHashMap<u32, MerkleValue> = FxHashMap::default();
        let mut indices: Vec<u32> = current.keys().copied().collect();
        indices.sort_unstable();
        let mut processed = std::collections::HashSet::new();

        for &index in &indices {
            if processed.contains(&index) {
                continue;
            }

            let sibling_index = index ^ 1;
            let (left_index, right_index) = if index.is_multiple_of(2) {
                (index, sibling_index)
            } else {
                (sibling_index, index)
            };

            let left = current
                .get(&left_index)
                .copied()
                .unwrap_or_else(|| MerkleValue::digest(defaults[depth as usize], 0));
            let right = current
                .get(&right_index)
                .copied()
                .unwrap_or_else(|| MerkleValue::digest(defaults[depth as usize], 0));

            processed.insert(left_index);
            processed.insert(right_index);
            // The public root claim needs a row that consumes it.
            if depth > 1 && left.multiplicity + right.multiplicity == 0 {
                let cur = poseidon2_hash_digest(left.value, right.value);
                next.insert(left_index >> 1, MerkleValue::digest(cur, 0));
                continue;
            }

            let output = poseidon2_traced_digest(poseidon2, left.value, right.value);
            let cur = core::array::from_fn(|word| output[word]);
            let output_tail = core::array::from_fn(|word| output[DIGEST_WORDS + word]);

            nodes.push(NodeData {
                index: left_index,
                depth,
                left,
                right,
                cur,
                output_tail,
            });

            next.insert(left_index >> 1, MerkleValue::digest(cur, 1));
        }

        current = next;
    }

    let root = current
        .get(&0)
        .expect("a non-empty tree produces a root")
        .value;
    (nodes, root)
}

/// Merkle path of one aligned memory word.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordOpening {
    pub value: u32,
    /// Siblings from the word's node up to the root's children.
    siblings: Vec<Poseidon2Digest>,
}

/// Depth of the node whose four leaves are the bytes of one word.
const WORD_DEPTH: u32 = MAX_TREE_HEIGHT - 1 - air::WORD_BYTES.ilog2();

impl WordOpening {
    pub(crate) fn from_nodes(nodes: &[NodeData], addr: u32, value: u32) -> Option<Self> {
        let by_position: FxHashMap<(u32, u32), &NodeData> = nodes
            .iter()
            .map(|node| ((node.depth, node.index), node))
            .collect();
        let mut index = addr / air::WORD_BYTES;
        let mut siblings = Vec::with_capacity(WORD_DEPTH as usize);
        for depth in (1..=WORD_DEPTH).rev() {
            let node = by_position.get(&(depth, index & !1))?;
            siblings.push(if index & 1 == 0 {
                node.right.value
            } else {
                node.left.value
            });
            index >>= 1;
        }
        Some(Self { value, siblings })
    }

    /// Whether the word at `addr` is `self.value` in the tree under `root`.
    pub fn opens(&self, addr: u32, root: &Poseidon2Digest) -> bool {
        let is_canonical = self.siblings.iter().flatten().all(|word| *word < M31_P);
        if !addr.is_multiple_of(air::WORD_BYTES)
            || addr >= TREE_ADDRESS_LIMIT
            || self.siblings.len() != WORD_DEPTH as usize
            || !is_canonical
        {
            return false;
        }
        let [a, b, c, d] = self
            .value
            .to_le_bytes()
            .map(|byte| MerkleValue::leaf(u32::from(byte), 1).value);
        let word = poseidon2_hash_digest(poseidon2_hash_digest(a, b), poseidon2_hash_digest(c, d));
        let (_, opened) =
            self.siblings
                .iter()
                .fold((addr / air::WORD_BYTES, word), |(index, node), sibling| {
                    let parent = if index & 1 == 0 {
                        poseidon2_hash_digest(node, *sibling)
                    } else {
                        poseidon2_hash_digest(*sibling, node)
                    };
                    (index >> 1, parent)
                });
        opened == *root
    }
}

fn collect_memory_commitment(
    tracer: &Tracer,
    memory: &Memory,
    layout: &MemoryLayout,
    role: SegmentRole,
) -> (
    Vec<MemoryCommitmentEntry>,
    FxHashMap<u32, MerkleValue>,
    FxHashMap<u32, MerkleValue>,
) {
    let output_len = memory.read_u32(layout.output_len_addr);
    let mut entries = Vec::new();
    let mut rw_initial_leaves: FxHashMap<u32, MerkleValue> = FxHashMap::default();
    let mut rw_final_leaves: FxHashMap<u32, MerkleValue> = FxHashMap::default();

    // The other words, such as the code, are committed but not opened.
    let mut mem_addrs = BTreeSet::new();
    for addr in memory.keys() {
        if layout.is_rw_addr(addr) {
            mem_addrs.insert(air::word_base(addr));
        } else if addr < TREE_ADDRESS_LIMIT {
            let word_addr = air::word_base(addr);
            let word = memory.read_u32(word_addr);
            insert_word_leaves(&mut rw_initial_leaves, word_addr, word, 0);
            insert_word_leaves(&mut rw_final_leaves, word_addr, word, 0);
        }
    }
    mem_addrs.extend(tracer.mem_clock.keys());

    for addr in mem_addrs {
        let is_input = role.is_first && layout.is_input_addr(addr);
        let is_public_output = role.is_last && layout.is_public_output_addr(addr, output_len);
        let final_clock = tracer.mem_clock.get(&addr).copied().unwrap_or(0);
        let final_word = memory.read_u32(addr);
        let initial_word = tracer.mem_initial.get(&addr).copied().unwrap_or(final_word);

        let entry = MemoryCommitmentEntry {
            addr,
            initial_word,
            final_word,
            final_clock,
            public_input: is_input,
            public_output: is_public_output,
        };
        // Both trees open the same words, so they skip the same subtrees.
        insert_word_leaves(&mut rw_initial_leaves, addr, entry.initial_leaf_word(), 1);
        insert_word_leaves(&mut rw_final_leaves, addr, entry.final_leaf_word(), 1);
        entries.push(entry);
    }

    (entries, rw_initial_leaves, rw_final_leaves)
}

fn push_memory_rows(table: &mut MemoryTable, entries: &[MemoryCommitmentEntry]) {
    for entry in entries {
        // Public terms emit the input words and consume the output words, so
        // their rows only open leaves.
        let initial_multiplicity = if entry.public_input {
            0
        } else {
            INITIAL_MEMORY_ROLE
        };
        let [a, b, c, d] = entry.initial_leaf_word().to_le_bytes().map(u32::from);
        table.push(
            entry.addr,
            0,
            a,
            b,
            c,
            d,
            initial_multiplicity,
            INITIAL_MEMORY_ROLE,
        );

        let final_multiplicity = if entry.public_output {
            0
        } else {
            FINAL_MEMORY_ROLE
        };
        let [a, b, c, d] = entry.final_leaf_word().to_le_bytes().map(u32::from);
        table.push(
            entry.addr,
            entry.final_clock,
            a,
            b,
            c,
            d,
            final_multiplicity,
            FINAL_MEMORY_ROLE,
        );
    }
}

fn push_program_rows(
    table: &mut ProgramTable,
    program_rows: &[ProgramRow],
    program_reads: &FxHashMap<u32, u32>,
) {
    for row in program_rows {
        let read_count = program_reads.get(&row.addr).copied().unwrap_or(0);
        table.push(
            row.addr,
            row.values[0],
            row.values[1],
            row.values[2],
            row.values[3],
            read_count,
        );
    }
}

fn push_merkle_nodes(nodes: Vec<NodeData>, role: u32, table: &mut MerkleTable) {
    for node in nodes {
        table.push(
            node.index,
            node.depth,
            node.left.value[0],
            node.left.value[1],
            node.left.value[2],
            node.left.value[3],
            node.left.value[4],
            node.left.value[5],
            node.left.value[6],
            node.left.value[7],
            node.right.value[0],
            node.right.value[1],
            node.right.value[2],
            node.right.value[3],
            node.right.value[4],
            node.right.value[5],
            node.right.value[6],
            node.right.value[7],
            node.cur[0],
            node.cur[1],
            node.cur[2],
            node.cur[3],
            node.cur[4],
            node.cur[5],
            node.cur[6],
            node.cur[7],
            node.output_tail[0],
            node.output_tail[1],
            node.output_tail[2],
            node.output_tail[3],
            node.output_tail[4],
            node.output_tail[5],
            node.output_tail[6],
            node.output_tail[7],
            node.left.multiplicity,
            node.right.multiplicity,
            role,
        );
    }
}

/// Position of a segment within a (possibly segmented) execution.
///
/// Input words are anchored via public-data LogUp emission only in the first
/// segment, and public outputs are consumed via LogUp only in the last; in
/// every other segment the IO regions are ordinary read-write memory anchored
/// by the Merkle roots, so consecutive segments chain on
/// `final_rw_root(k) == initial_rw_root(k + 1)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentRole {
    pub is_first: bool,
    pub is_last: bool,
}

impl SegmentRole {
    /// A non-segmented execution: single segment, both first and last.
    pub fn single() -> Self {
        Self {
            is_first: true,
            is_last: true,
        }
    }
}

pub(crate) fn finalize_commitments_with_role(
    tracer: &mut Tracer,
    memory: &Memory,
    layout: &MemoryLayout,
    role: SegmentRole,
    halt_flag_addr: u32,
) -> Result<(CommitmentRoots, Option<WordOpening>), CommitmentError> {
    // Create trace tables
    tracer.program = ProgramTable::new();
    tracer.memory = MemoryTable::new();
    tracer.merkle = MerkleTable::new();
    // Execution-time journal permutations share this constituent table with
    // commitment hashing, so finalization appends rather than resets it.

    // Create program leaves
    let program_rows = decode_program(memory, layout)?;
    let program_leaves = collect_program_leaves(&program_rows);

    // Create memory leaves
    let (mem_entries, rw_initial_leaves, rw_final_leaves) =
        collect_memory_commitment(tracer, memory, layout, role);

    // Build Merkle trees and Poseidon2 trace
    let (program_nodes, program_root) =
        build_partial_merkle_tree(&program_leaves, &mut tracer.poseidon2);
    let (rw_initial_nodes, rw_initial_root) =
        build_partial_merkle_tree(&rw_initial_leaves, &mut tracer.poseidon2);
    let (rw_final_nodes, rw_final_root) =
        build_partial_merkle_tree(&rw_final_leaves, &mut tracer.poseidon2);
    let halt_flag = WordOpening::from_nodes(
        &rw_final_nodes,
        halt_flag_addr,
        memory.read_u32(halt_flag_addr),
    );

    // Create memory trace
    push_memory_rows(&mut tracer.memory, &mem_entries);

    // Create program trace
    push_program_rows(&mut tracer.program, &program_rows, &tracer.program_reads);

    // Create Merkle tree trace
    push_merkle_nodes(rw_initial_nodes, INITIAL_MEMORY_ROLE, &mut tracer.merkle);
    push_merkle_nodes(rw_final_nodes, FINAL_MEMORY_ROLE, &mut tracer.merkle);
    push_merkle_nodes(program_nodes, PROGRAM_ROLE, &mut tracer.merkle);

    let roots = CommitmentRoots {
        program: program_root,
        initial_rw: rw_initial_root,
        final_rw: rw_final_root,
    };
    Ok((roots, halt_flag))
}

#[cfg(test)]
pub(crate) fn finalize_commitments(
    tracer: &mut Tracer,
    memory: &Memory,
    layout: &MemoryLayout,
) -> Result<CommitmentRoots, CommitmentError> {
    finalize_commitments_with_role(tracer, memory, layout, SegmentRole::single(), 0)
        .map(|(roots, _)| roots)
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::Memory;
    use crate::poseidon2::{poseidon2_hash, poseidon2_hash_digest};
    use crate::{InstCache, RunError, RunResult, execute, instructions, io, load_elf};

    const OPENED_ADDR: u32 = 0x0011_0004;

    /// Tree of two adjacent words and the opening of the second.
    fn opened_word(value: u32) -> (WordOpening, Poseidon2Digest) {
        let mut leaves = FxHashMap::default();
        insert_word_leaves(&mut leaves, OPENED_ADDR - 4, 7, 1);
        insert_word_leaves(&mut leaves, OPENED_ADDR, value, 1);
        let (nodes, root) = build_partial_merkle_tree(&leaves, &mut Poseidon2Table::new());
        let opening =
            WordOpening::from_nodes(&nodes, OPENED_ADDR, value).expect("the tree has the word");
        (opening, root)
    }

    #[rstest]
    #[case::zero(0)]
    #[case::one(1)]
    #[case::all_bytes(0x8765_4321)]
    fn a_word_opens_at_its_address(#[case] value: u32) {
        let (opening, root) = opened_word(value);
        assert!(opening.opens(OPENED_ADDR, &root));
    }

    #[rstest]
    #[case::adjacent(OPENED_ADDR - 4)]
    #[case::next_word(OPENED_ADDR + 4)]
    #[case::misaligned(OPENED_ADDR + 1)]
    #[case::outside_the_tree(OPENED_ADDR | 1 << 30)]
    fn a_word_does_not_open_elsewhere(#[case] addr: u32) {
        let (opening, root) = opened_word(1);
        assert!(!opening.opens(addr, &root));
    }

    #[rstest]
    #[case::value(|opening: &mut WordOpening| opening.value = 2)]
    #[case::wrong_sibling(|opening: &mut WordOpening| opening.siblings[27][7] ^= 1)]
    #[case::short_path(|opening: &mut WordOpening| opening.siblings.truncate(27))]
    #[case::long_path(|opening: &mut WordOpening| opening.siblings.push([0; DIGEST_WORDS]))]
    #[case::non_canonical_sibling(|opening: &mut WordOpening| opening.siblings[0][0] += M31_P)]
    fn a_changed_opening_is_rejected(#[case] change: fn(&mut WordOpening)) {
        let (mut opening, root) = opened_word(1);
        change(&mut opening);
        assert!(!opening.opens(OPENED_ADDR, &root));
    }

    fn run_with_tracer_for_test(
        elf_bytes: &[u8],
        max_cycles: u64,
        mut tracer: Tracer,
    ) -> Result<RunResult, RunError> {
        let loaded = load_elf(elf_bytes)?;
        let layout = MemoryLayout::from_loaded(&loaded, 0);

        let mut cpu = crate::Cpu::new(loaded.entry, loaded.sp, loaded.gp);
        let initial_pc = cpu.pc;
        let initial_regs = cpu.regs();
        let initial_public_io_state = cpu.public_io_state();
        let mut mem = loaded.memory;
        let mut cache: InstCache = InstCache::default();

        loop {
            if mem.read_u32(loaded.halt_flag_addr) != 0 {
                let output_len = mem.read_u32(loaded.output_len_addr);
                let output = io::read_output(
                    &mem,
                    loaded.output_len_addr,
                    loaded.output_data_addr,
                    loaded.output_end_addr,
                );
                let output_words = crate::collect_output_words(
                    &mem,
                    loaded.output_len_addr,
                    loaded.output_data_addr,
                    output_len,
                );
                let roots = super::finalize_commitments(&mut tracer, &mem, &layout)?;
                return Ok(RunResult {
                    halt_flag: None,
                    cycles: tracer.clock as u64,
                    initial_pc,
                    final_pc: cpu.pc,
                    initial_regs,
                    final_regs: cpu.regs(),
                    initial_public_io_state,
                    final_public_io_state: cpu.public_io_state(),
                    journal_count: u32::try_from(tracer.commit.len())
                        .expect("COMMIT trace length exceeds u32"),
                    journal_last_clock: tracer.commit.clock.last().copied().unwrap_or(0),
                    output,
                    input: Vec::new(),
                    input_len_addr: loaded.input_len_addr,
                    input_words: vec![0],
                    output_len,
                    output_len_addr: loaded.output_len_addr,
                    output_data_addr: loaded.output_data_addr,
                    output_end_addr: loaded.output_end_addr,
                    output_words,
                    roots,
                    tracer,
                });
            }

            let prev_pc = cpu.pc;
            let inst = crate::get_or_decode(&mut cache, &mem, cpu.pc)
                .ok_or(RunError::InvalidInstruction { pc: cpu.pc })?;
            tracer.trace_instr_access(cpu.pc);

            let is_self_loop = match inst.opcode {
                instructions::Opcode::Jal if inst.rd == 0 && inst.imm == 0 => true,
                instructions::Opcode::Jalr if inst.rd == 0 => {
                    let target = cpu.reg(inst.rs1).wrapping_add(inst.imm as u32) & !1;
                    target == cpu.pc
                }
                _ => false,
            };
            if is_self_loop {
                let output_len = mem.read_u32(loaded.output_len_addr);
                let output = io::read_output(
                    &mem,
                    loaded.output_len_addr,
                    loaded.output_data_addr,
                    loaded.output_end_addr,
                );
                let output_words = crate::collect_output_words(
                    &mem,
                    loaded.output_len_addr,
                    loaded.output_data_addr,
                    output_len,
                );
                let roots = super::finalize_commitments(&mut tracer, &mem, &layout)?;
                return Ok(RunResult {
                    halt_flag: None,
                    cycles: tracer.clock as u64,
                    initial_pc,
                    final_pc: cpu.pc,
                    initial_regs,
                    final_regs: cpu.regs(),
                    initial_public_io_state,
                    final_public_io_state: cpu.public_io_state(),
                    journal_count: u32::try_from(tracer.commit.len())
                        .expect("COMMIT trace length exceeds u32"),
                    journal_last_clock: tracer.commit.clock.last().copied().unwrap_or(0),
                    output,
                    input: Vec::new(),
                    input_len_addr: loaded.input_len_addr,
                    input_words: vec![0],
                    output_len,
                    output_len_addr: loaded.output_len_addr,
                    output_data_addr: loaded.output_data_addr,
                    output_end_addr: loaded.output_end_addr,
                    output_words,
                    roots,
                    tracer,
                });
            }

            tracer.clock += 1;
            execute(&mut cpu, &mut mem, &inst, &mut tracer)?;

            if cpu.pc == prev_pc {
                let output_len = mem.read_u32(loaded.output_len_addr);
                let output = io::read_output(
                    &mem,
                    loaded.output_len_addr,
                    loaded.output_data_addr,
                    loaded.output_end_addr,
                );
                let output_words = crate::collect_output_words(
                    &mem,
                    loaded.output_len_addr,
                    loaded.output_data_addr,
                    output_len,
                );
                let roots = super::finalize_commitments(&mut tracer, &mem, &layout)?;
                return Ok(RunResult {
                    halt_flag: None,
                    cycles: tracer.clock as u64,
                    initial_pc,
                    final_pc: prev_pc,
                    initial_regs,
                    final_regs: cpu.regs(),
                    initial_public_io_state,
                    final_public_io_state: cpu.public_io_state(),
                    journal_count: u32::try_from(tracer.commit.len())
                        .expect("COMMIT trace length exceeds u32"),
                    journal_last_clock: tracer.commit.clock.last().copied().unwrap_or(0),
                    output,
                    input: Vec::new(),
                    input_len_addr: loaded.input_len_addr,
                    input_words: vec![0],
                    output_len,
                    output_len_addr: loaded.output_len_addr,
                    output_data_addr: loaded.output_data_addr,
                    output_end_addr: loaded.output_end_addr,
                    output_words,
                    roots,
                    tracer,
                });
            }

            if tracer.clock as u64 > max_cycles {
                return Err(RunError::MaxCyclesExceeded {
                    cycles: tracer.clock as u64,
                    max: max_cycles,
                });
            }
        }
    }

    #[test]
    fn test_commitment_decode_failure() {
        let layout = MemoryLayout::new(
            0x1000, 0x2000, 0x3000, 0x4000, 0x5000, 0x6000, 0x7000, 0x8000, 0x7000, 0x7000, 0x7000,
            0x7004, 0x7000, 0x7000,
        );
        let mut mem = Memory::new();
        mem.write_u32(layout.program_base, 0xFFFF_FFFF);
        let mut tracer = Tracer::default();
        let err = super::finalize_commitments(&mut tracer, &mem, &layout).unwrap_err();
        assert_eq!(
            err,
            CommitmentError::DecodeFailure {
                pc: layout.program_base,
                word: 0xFFFF_FFFF
            }
        );
    }

    #[test]
    fn single_leaf_root_matches_full_width_path_recomputation() {
        let leaf = MerkleValue::leaf(7, 1);
        let mut leaves = FxHashMap::default();
        leaves.insert(0, leaf);
        let mut table = Poseidon2Table::new();
        let (_, actual) = build_partial_merkle_tree(&leaves, &mut table);

        let defaults = poseidon2_default_hashes();
        let mut expected = leaf.value;
        for depth in (1..MAX_TREE_HEIGHT).rev() {
            expected = poseidon2_hash_digest(expected, defaults[depth as usize]);
        }

        assert_eq!(actual, expected);
    }

    /// Rows and root of a tree with one opened word and one with `openings`.
    fn tree_with_a_second_word(openings: u32) -> (usize, Poseidon2Digest) {
        let mut leaves = FxHashMap::default();
        insert_word_leaves(&mut leaves, 0x400, 0x8765_4321, openings);
        insert_word_leaves(&mut leaves, OPENED_ADDR, 7, 1);
        let mut table = Poseidon2Table::new();
        let (nodes, root) = build_partial_merkle_tree(&leaves, &mut table);
        (nodes.len(), root)
    }

    #[test]
    fn an_unopened_word_counts_in_the_root() {
        assert_eq!(tree_with_a_second_word(0).1, tree_with_a_second_word(1).1);
    }

    #[test]
    fn an_unopened_word_has_no_row() {
        // One path, plus the second node at the depth of the byte pairs.
        assert_eq!(tree_with_a_second_word(0).0, MAX_TREE_HEIGHT as usize);
    }

    #[test]
    fn a_tree_that_opens_no_word_has_a_root_row() {
        let mut leaves = FxHashMap::default();
        insert_word_leaves(&mut leaves, OPENED_ADDR, 7, 0);
        let (nodes, _) = build_partial_merkle_tree(&leaves, &mut Poseidon2Table::new());
        assert_eq!(nodes.len(), 1);
    }

    #[test]
    fn merkle_node_preserves_the_permutation_output_tail() {
        let leaf = MerkleValue::leaf(7, 1);
        let mut leaves = FxHashMap::default();
        leaves.insert(0, leaf);
        let mut table = Poseidon2Table::new();
        let (nodes, _) = build_partial_merkle_tree(&leaves, &mut table);

        let output = poseidon2_hash(
            leaf.value,
            poseidon2_default_hashes()[(MAX_TREE_HEIGHT - 1) as usize],
        );
        let expected = core::array::from_fn(|word| output[DIGEST_WORDS + word]);

        assert_eq!(nodes[0].output_tail, expected);
    }

    #[test]
    fn merkle_hash_rows_use_atomic_poseidon_io_mode() {
        let mut leaves = FxHashMap::default();
        leaves.insert(0, MerkleValue::leaf(7, 1));
        let mut table = Poseidon2Table::new();
        let _ = build_partial_merkle_tree(&leaves, &mut table);

        assert!(table.io.iter().all(|&flag| flag == 1));
    }

    #[test]
    fn test_commitment_traces_non_empty() {
        prover::e2e::ensure_guest_built();
        let elf_path = prover::e2e::guest_bin_dir().join("memory");
        let elf_bytes = std::fs::read(&elf_path)
            .unwrap_or_else(|e| panic!("Failed to read ELF {elf_path:?}: {e}"));

        let result =
            run_with_tracer_for_test(&elf_bytes, 10_000_000, Tracer::with_max_clock_diff(1))
                .expect("Run failed");
        let tracer = result.tracer;

        assert!(!tracer.program.is_empty());
        assert!(!tracer.merkle.is_empty());
        assert!(!tracer.poseidon2.is_empty());
        assert!(!tracer.clock_update.is_empty());
    }
}

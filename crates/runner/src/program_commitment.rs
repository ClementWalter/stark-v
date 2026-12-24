//! Verifier-side commitment to an ELF: its starting state and its halt states.
//!
//! Everything here comes from the ELF alone, never from a run or a proof.

use rustc_hash::FxHashMap;
use thiserror::Error;

use crate::commitment::{
    CommitmentError, MemoryLayout, MerkleValue, TREE_ADDRESS_LIMIT, WordOpening,
    build_partial_merkle_tree, collect_program_leaves, insert_word_leaves,
};
use crate::elf::{ElfError, LoadedElf, load_elf};
use crate::poseidon2::Poseidon2Digest;
use crate::program::decode_program;
use crate::trace::Poseidon2Table;
use crate::{Cpu, DecodedInst, Memory, Opcode, Tracer, execute};

/// Addresses of the host-visible regions declared by the ELF's linker symbols.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoLayout {
    /// Input length word; the data starts at the next word.
    pub input_len_addr: u32,
    /// End of the input buffer (exclusive).
    pub input_end: u32,
    pub output_len_addr: u32,
    pub output_data_addr: u32,
    /// End of the output buffer (exclusive).
    pub output_end_addr: u32,
    pub halt_flag_addr: u32,
}

/// The ELF cannot be committed as a program.
#[derive(Debug, Error)]
pub enum ProgramCommitmentError {
    #[error(transparent)]
    Elf(#[from] ElfError),
    #[error(transparent)]
    Commitment(#[from] CommitmentError),
    #[error("__halt_flag at 0x{addr:08x} is not word-aligned")]
    MisalignedHaltFlag { addr: u32 },
    #[error("__halt_flag at 0x{addr:08x} lies inside the public input or output")]
    PublicHaltFlag { addr: u32 },
    #[error("the ELF initializes its input buffer at 0x{addr:08x}")]
    InitializedInput { addr: u32 },
    #[error("the ELF loads memory at 0x{addr:08x}, outside the committed addresses")]
    UncommittedMemory { addr: u32 },
}

/// The state every execution of one ELF starts from.
#[derive(Clone, Debug)]
pub struct ProgramCommitment {
    pub program_root: Poseidon2Digest,
    /// Read-write memory before the first cycle, input length word as zero.
    pub initial_rw_root: Poseidon2Digest,
    pub initial_pc: u32,
    pub initial_regs: [u32; 32],
    pub initial_public_io_state: Poseidon2Digest,
    pub io: IoLayout,
    text: FxHashMap<u32, DecodedInst>,
}

impl ProgramCommitment {
    pub fn from_elf(elf_bytes: &[u8]) -> Result<Self, ProgramCommitmentError> {
        let loaded = load_elf(elf_bytes)?;
        let io = IoLayout {
            input_len_addr: loaded.input_len_addr,
            input_end: loaded.input_end_addr,
            output_len_addr: loaded.output_len_addr,
            output_data_addr: loaded.output_data_addr,
            output_end_addr: loaded.output_end_addr,
            halt_flag_addr: loaded.halt_flag_addr,
        };
        check_io_memory(&loaded)?;
        check_committed_memory(&loaded.memory)?;
        let layout = MemoryLayout::from_loaded(&loaded, 0);
        let program_rows = decode_program(&loaded.memory, &layout)?;
        let text = program_rows
            .iter()
            .filter_map(|row| {
                DecodedInst::decode(loaded.memory.read_u32(row.addr)).map(|inst| (row.addr, inst))
            })
            .collect();
        let cpu = Cpu::new(loaded.entry, loaded.sp, loaded.gp);
        // The trace of these hashes has no reader: only the roots are kept.
        let mut hashes = Poseidon2Table::new();
        let (_, program_root) =
            build_partial_merkle_tree(&collect_program_leaves(&program_rows), &mut hashes);
        let (_, initial_rw_root) =
            build_partial_merkle_tree(&initial_rw_leaves(&loaded, &layout), &mut hashes);
        Ok(Self {
            program_root,
            initial_rw_root,
            initial_pc: cpu.pc,
            initial_regs: cpu.regs(),
            initial_public_io_state: cpu.public_io_state(),
            io,
            text,
        })
    }

    /// Whether `final_rw_root` holds a raised halt flag.
    pub fn halt_flag_is_raised(
        &self,
        final_rw_root: &Poseidon2Digest,
        opening: &WordOpening,
    ) -> bool {
        opening.value != 0 && opening.opens(self.io.halt_flag_addr, final_rw_root)
    }

    /// Whether the machine can never leave `(pc, regs)`.
    ///
    /// Only pure control flow qualifies, so memory and the journal cannot
    /// change either.
    pub fn is_self_loop(&self, pc: u32, regs: &[u32; 32]) -> bool {
        let Some(inst) = self.text.get(&pc) else {
            return false;
        };
        let is_control_flow = matches!(
            inst.opcode,
            Opcode::Jal
                | Opcode::Jalr
                | Opcode::Beq
                | Opcode::Bne
                | Opcode::Blt
                | Opcode::Bge
                | Opcode::Bltu
                | Opcode::Bgeu
        );
        if !is_control_flow || !pc.is_multiple_of(air::WORD_BYTES) {
            return false;
        }
        let mut cpu = Cpu::new(pc, 0, 0);
        for (register, value) in (0_u8..).zip(regs) {
            cpu.set_reg(register, *value);
        }
        execute(
            &mut cpu,
            &mut Memory::default(),
            inst,
            &mut Tracer::default(),
        )
        .is_ok()
            && cpu.pc == pc
            && cpu.regs() == *regs
    }
}

/// The halt flag is opened as one word, outside the public input and output:
/// there the input, or a guest's own output, would raise it. The input buffer
/// starts at zero, or the initial memory would depend on how much of it the
/// input covers.
fn check_io_memory(loaded: &LoadedElf) -> Result<(), ProgramCommitmentError> {
    let addr = loaded.halt_flag_addr;
    if !addr.is_multiple_of(air::WORD_BYTES) {
        return Err(ProgramCommitmentError::MisalignedHaltFlag { addr });
    }
    let is_public = [
        (loaded.input_len_addr, loaded.input_end_addr),
        (loaded.output_len_addr, loaded.output_end_addr),
    ]
    .into_iter()
    .any(|(start, end)| addr < end && addr.saturating_add(air::WORD_BYTES) > start);
    if is_public {
        return Err(ProgramCommitmentError::PublicHaltFlag { addr });
    }
    let buffer = loaded.input_start_addr..loaded.input_end_addr;
    match loaded
        .memory
        .keys()
        .filter(|addr| buffer.contains(addr) && loaded.memory.read_u8(*addr) != 0)
        .min()
    {
        Some(addr) => Err(ProgramCommitmentError::InitializedInput { addr }),
        None => Ok(()),
    }
}

/// A tree has no leaf at the limit or above it.
fn check_committed_memory(memory: &Memory) -> Result<(), ProgramCommitmentError> {
    match memory.keys().find(|addr| *addr >= TREE_ADDRESS_LIMIT) {
        Some(addr) => Err(ProgramCommitmentError::UncommittedMemory { addr }),
        None => Ok(()),
    }
}

/// Every byte the ELF loads, code included: a guest can read its own code.
/// The verifier keeps only the root, so no memory row opens these leaves.
fn initial_rw_leaves(loaded: &LoadedElf, layout: &MemoryLayout) -> FxHashMap<u32, MerkleValue> {
    let mut leaves = FxHashMap::default();
    for addr in loaded.memory.keys() {
        let word_addr = air::word_base(addr);
        if !layout.is_input_addr(word_addr) {
            insert_word_leaves(&mut leaves, word_addr, loaded.memory.read_u32(word_addr), 0);
        }
    }
    leaves
}

#[cfg(test)]
mod tests {
    use rstest::{fixture, rstest};

    use super::*;

    /// Program whose input buffer spans two words.
    #[fixture]
    fn loaded() -> LoadedElf {
        LoadedElf {
            entry: 0x400,
            sp: 0x4000,
            gp: 0,
            memory: Memory::default(),
            text_base: 0x400,
            text_end: 0x800,
            data_base: 0x1000,
            data_end: 0x1000,
            stack_bottom: 0x3000,
            halt_flag_addr: 0x200c,
            output_len_addr: 0x2010,
            output_data_addr: 0x2014,
            output_end_addr: 0x2020,
            input_start_addr: 0x2004,
            input_end_addr: 0x200c,
            input_len_addr: 0x2000,
        }
    }

    #[rstest]
    #[case::nothing(|_: &mut LoadedElf| ())]
    #[case::zero_in_the_input_buffer(|loaded: &mut LoadedElf| loaded.memory.write_u8(0x2004, 0))]
    #[case::initial_input_length(|loaded: &mut LoadedElf| loaded.memory.write_u8(0x2003, 1))]
    #[case::initial_halt_flag(|loaded: &mut LoadedElf| loaded.memory.write_u8(0x200c, 1))]
    fn io_memory_outside_the_input_data_may_be_initialized(
        mut loaded: LoadedElf,
        #[case] change: fn(&mut LoadedElf),
    ) {
        change(&mut loaded);
        assert!(check_io_memory(&loaded).is_ok());
    }

    #[rstest]
    #[case::halt_flag(
        |loaded: &mut LoadedElf| loaded.halt_flag_addr += 2,
        "__halt_flag at 0x0000200e is not word-aligned"
    )]
    #[case::first_input_byte(
        |loaded: &mut LoadedElf| loaded.memory.write_u8(0x2004, 1),
        "the ELF initializes its input buffer at 0x00002004"
    )]
    #[case::last_input_byte(
        |loaded: &mut LoadedElf| loaded.memory.write_u8(0x200b, 1),
        "the ELF initializes its input buffer at 0x0000200b"
    )]
    fn an_unsupported_io_memory_is_refused(
        mut loaded: LoadedElf,
        #[case] change: fn(&mut LoadedElf),
        #[case] expected: &str,
    ) {
        change(&mut loaded);
        let error = check_io_memory(&loaded).expect_err("the IO memory is unsupported");
        assert_eq!(error.to_string(), expected);
    }

    #[rstest]
    #[case::input_length_word(0x2000)]
    #[case::input_data(0x2008)]
    #[case::output_length_word(0x2010)]
    #[case::output_data(0x2014)]
    fn a_halt_flag_inside_the_public_io_is_refused(mut loaded: LoadedElf, #[case] addr: u32) {
        loaded.halt_flag_addr = addr;
        assert!(matches!(
            check_io_memory(&loaded),
            Err(ProgramCommitmentError::PublicHaltFlag { addr: refused }) if refused == addr
        ));
    }

    /// The last input byte shares its word with the flag.
    #[rstest]
    fn a_halt_flag_in_a_partly_used_input_word_is_refused(mut loaded: LoadedElf) {
        loaded.input_end_addr = 0x200d;
        assert!(matches!(
            check_io_memory(&loaded),
            Err(ProgramCommitmentError::PublicHaltFlag { addr: 0x200c })
        ));
    }

    #[rstest]
    #[case::before_the_input(0x1ffc)]
    #[case::between_input_and_output(0x200c)]
    #[case::after_the_output(0x2020)]
    fn a_halt_flag_next_to_the_public_io_is_accepted(mut loaded: LoadedElf, #[case] addr: u32) {
        loaded.halt_flag_addr = addr;
        assert!(check_io_memory(&loaded).is_ok());
    }

    fn initial_root(loaded: &LoadedElf) -> Poseidon2Digest {
        let layout = MemoryLayout::from_loaded(loaded, 0);
        let leaves = initial_rw_leaves(loaded, &layout);
        build_partial_merkle_tree(&leaves, &mut Poseidon2Table::new()).1
    }

    /// Each byte that the ELF loads is bound, and each other byte is bound to
    /// zero: loading a byte there gives another root.
    #[rstest]
    #[case::null_page(0)]
    #[case::code(0x400)]
    #[case::last_code_byte(0x7ff)]
    #[case::after_the_code(0x800)]
    #[case::before_the_data(0xfff)]
    #[case::first_data_byte(0x1000)]
    #[case::inside_a_data_word(0x1002)]
    #[case::last_data_byte(0x1104)]
    #[case::rest_of_the_last_data_word(0x1105)]
    #[case::after_the_data(0x1108)]
    #[case::halt_flag(0x200c)]
    #[case::output(0x2014)]
    #[case::stack(0x3000)]
    #[case::after_the_stack(0x4000)]
    #[case::last_leaf(TREE_ADDRESS_LIMIT - 1)]
    fn the_initial_root_binds_every_byte(mut loaded: LoadedElf, #[case] addr: u32) {
        loaded.data_end = 0x1105;
        let before = initial_root(&loaded);
        loaded.memory.write_u8(addr, 1);
        assert_ne!(initial_root(&loaded), before);
    }

    /// Zero-filled memory has the leaves of memory that is not loaded.
    #[rstest]
    fn zeroed_data_keeps_the_initial_root(mut loaded: LoadedElf) {
        let before = initial_root(&loaded);
        loaded.memory.write_u32(0x1000, 0);
        assert_eq!(initial_root(&loaded), before);
    }

    #[rstest]
    fn memory_above_the_leaves_is_refused(mut loaded: LoadedElf) {
        loaded.memory.write_u8(TREE_ADDRESS_LIMIT, 0);
        assert!(matches!(
            check_committed_memory(&loaded.memory),
            Err(ProgramCommitmentError::UncommittedMemory {
                addr: TREE_ADDRESS_LIMIT
            })
        ));
    }

    const LOOP_PC: u32 = 0x400;

    /// Commitment of a program that holds `word` at `LOOP_PC`.
    fn program_with(word: u32) -> ProgramCommitment {
        let instruction = DecodedInst::decode(word).expect("the word is an instruction");
        ProgramCommitment {
            program_root: [0; 8],
            initial_rw_root: [0; 8],
            initial_pc: LOOP_PC,
            initial_regs: [0; 32],
            initial_public_io_state: [0; 8],
            io: IoLayout {
                input_len_addr: 0x2000,
                input_end: 0x200c,
                output_len_addr: 0x2010,
                output_data_addr: 0x2014,
                output_end_addr: 0x2020,
                halt_flag_addr: 0x200c,
            },
            text: [(LOOP_PC, instruction)].into_iter().collect(),
        }
    }

    fn registers(x1: u32, x2: u32) -> [u32; 32] {
        let mut registers = [0; 32];
        (registers[1], registers[2]) = (x1, x2);
        registers
    }

    #[rstest]
    // jal x0, 0
    #[case::jump_to_itself(0x0000_006f, registers(0, 0), true)]
    // jal x0, 8
    #[case::jump_elsewhere(0x0080_006f, registers(0, 0), false)]
    // beq x1, x2, 0
    #[case::taken_branch_to_itself(0x0020_8063, registers(7, 7), true)]
    #[case::branch_falling_through(0x0020_8063, registers(7, 8), false)]
    // jalr x0, 0(x1)
    #[case::indirect_jump_to_itself(0x0000_8067, registers(LOOP_PC, 0), true)]
    #[case::indirect_jump_elsewhere(0x0000_8067, registers(LOOP_PC + 4, 0), false)]
    // jalr x1, 0(x1): the next step jumps to the link address.
    #[case::linking_jump_that_moves_its_base(0x0000_80e7, registers(LOOP_PC, 0), false)]
    // addi x0, x0, 0
    #[case::not_a_jump(0x0000_0013, registers(0, 0), false)]
    fn only_a_state_that_cannot_change_is_a_self_loop(
        #[case] word: u32,
        #[case] registers: [u32; 32],
        #[case] expected: bool,
    ) {
        assert_eq!(
            program_with(word).is_self_loop(LOOP_PC, &registers),
            expected
        );
    }

    #[rstest]
    #[case::lowered(0, false)]
    #[case::raised(1, true)]
    #[case::another_nonzero_value(0x100, true)]
    fn a_flag_that_opens_is_raised_only_when_nonzero(#[case] value: u32, #[case] expected: bool) {
        let program = program_with(0x0000_006f);
        let flag = program.io.halt_flag_addr;
        let mut leaves = FxHashMap::default();
        insert_word_leaves(&mut leaves, flag, value, 1);
        let (nodes, root) = build_partial_merkle_tree(&leaves, &mut Poseidon2Table::new());
        let opening = WordOpening::from_nodes(&nodes, flag, value).expect("the tree has the word");
        assert_eq!(program.halt_flag_is_raised(&root, &opening), expected);
    }
}

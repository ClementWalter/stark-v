//! Shared AIR schema for the stark-v zkVM.
//!
//! Trace table definitions, LogUp relation metadata, preprocessed lookup tables,
//! and the Poseidon2 permutation live here so the runner can fill traces and
//! the prover can prove them from the same source.

#![feature(allocator_api)]

// Generated dynamic components use the same owner path in this crate and its consumers.
extern crate self as air;

#[macro_use]
mod schema;
pub use schema::relations;

pub mod clock;
pub mod digest;
pub mod instructions;
pub mod opcodes;
pub mod poseidon2;
pub mod preprocessed;
pub mod relation_eval;
pub mod trees;

#[macro_use]
pub mod trace;
pub mod vm;

/// Maximum binary Merkle tree height for memory and proof commitments.
///
/// Addresses are M31 field elements, so a binary tree over the address space
/// has at most 31 levels. Leaf depth in trace lookups is
/// `MAX_TREE_HEIGHT - 1` because depth counts edges from the root to a leaf
/// index.
pub const MAX_TREE_HEIGHT: u32 = 31;

/// RV32 words set the address stride for instructions and public I/O.
pub const WORD_BYTES: u32 = u32::BITS / u8::BITS;

/// Memory accesses and public claims identify a word by its first byte.
pub const fn word_base(address: u32) -> u32 {
    address & !(WORD_BYTES - 1)
}

/// First address past the ones a program row can hold: `range_check_20` looks
/// up the word index of an instruction.
pub const PROGRAM_ADDRESS_LIMIT: u32 = WORD_BYTES
    << <preprocessed::range_check_20::Table as preprocessed::PreprocessedTable>::LOG_SIZE;

/// First address past the ones a load or a store can use, as the base register
/// and as the accessed address: `range_check_20` looks up both word indices.
pub const MEMORY_ADDRESS_LIMIT: u32 = WORD_BYTES
    << <preprocessed::range_check_20::Table as preprocessed::PreprocessedTable>::LOG_SIZE;

/// Bound on a jump base and on the final program counter. Below it, adding a
/// 12-bit offset gives the same address in the field as in 32-bit arithmetic,
/// or a negative one, which the field places above this bound.
pub const JUMP_ADDRESS_LIMIT: u32 = 1 << 30;

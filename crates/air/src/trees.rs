//! Roles that separate the commitment trees sharing the `merkle` relation.

use stwo::core::fields::m31::P;

/// Role of the program tree.
pub const PROGRAM_ROLE: u32 = 0;
/// Role of the initial memory tree, also the multiplicity of its words.
pub const INITIAL_MEMORY_ROLE: u32 = 1;
/// Role of the final memory tree (-1), also the multiplicity of its words.
pub const FINAL_MEMORY_ROLE: u32 = P - 1;
/// Role under which the memory trees compare the subtrees that no row opens.
/// No tree has it.
pub const UNOPENED_ROLE: u32 = 2;

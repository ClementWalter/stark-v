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

#[cfg(test)]
mod tests {
    use stwo::core::fields::m31::M31;

    use super::*;

    // Unopened children cancel between memory trees and contribute nothing for programs.
    #[rstest::rstest]
    #[case::program(PROGRAM_ROLE, 0)]
    #[case::initial(INITIAL_MEMORY_ROLE, 1)]
    #[case::final_memory(FINAL_MEMORY_ROLE, -1)]
    fn role_is_the_signed_multiplicity(#[case] role: u32, #[case] sign: i32) {
        assert_eq!(M31::from_u32_unchecked(role), M31::from(sign));
    }
}

//! Utility functions and structs for ops modules.

pub use stwo::core::fields::m31::P as M31_P;

/// Convert a signed i32 immediate to its M31 field representation.
/// Uses canonical reduction modulo P to safely handle edge cases like i32::MIN.
#[inline]
pub fn imm_to_felt(imm: i32) -> u32 {
    (imm as i64).rem_euclid(M31_P as i64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_immediate_matches_field_negation() {
        let one = stwo::core::fields::m31::BaseField::from(1_u32);
        assert_eq!(imm_to_felt(-1), (-one).0);
    }
}

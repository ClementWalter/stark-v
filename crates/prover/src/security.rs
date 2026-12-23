//! PCS parameters of the proofs that need security.
//!
//! The SDK and the recursion profile both take them from here.

use stwo::core::fri::FriConfig;
use stwo::core::pcs::PcsConfig;

/// Proof-of-work bits before the FRI queries (~65ms on M3).
pub const PCS_POW_BITS: u32 = 16;
/// The FRI rate is one half.
pub const FRI_LOG_BLOWUP_FACTOR: u32 = 1;
/// Number of FRI queries.
pub const FRI_QUERY_COUNT: usize = 193;
/// Every full FRI layer folds sixteen evaluations at once.
pub const FRI_FOLD_STEP: u32 = 4;
/// The last FRI polynomial is constant.
pub const FRI_LOG_LAST_LAYER_DEGREE_BOUND: u32 = 0;

/// The PCS configuration for proofs that need security.
///
/// # Proven security
///
/// The level is that of the weakest phase, in the unique decoding regime over
/// QM31 with rate 1/2, computed with soundcalc:
///
/// | Proof                          | Queries | Batching | Folding | Level |
/// | ------------------------------ | ------- | -------- | ------- | ----- |
/// | VM segment, largest table 2^20 | 96      | 94       | 105     | 94    |
/// | Recursion proof, 2^22 rows     | 96      | 91       | 103     | 91    |
///
/// A recursive root thus has 91 bits. Batching combines the opened values with
/// powers of one challenge, 2022 terms for the VM and 2507 for recursion. The
/// challenge is drawn before the proof of work, so neither that nor more
/// queries raise its figure.
///
/// Out-of-domain sampling and constraint composition are above these levels,
/// and so is LogUp by a crude count. The figures assume that the hash is a
/// random oracle and that the Reed-Solomon bounds hold for STWO's circle FRI
/// with lifted columns.
///
/// Only the recursion profile fixes the table sizes. The native verifier
/// accepts tables up to 2^29 rows, and each doubling of the largest table costs
/// one bit: 92 bits at 2^22 rows, 85 at 2^29.
///
/// References:
///   - BCHKS25 (Improved FRI bounds): <https://eprint.iacr.org/2025/2055>
///   - Fenzi & Sanso (small-field soundness): <https://eprint.iacr.org/2025/2197>
///   - Ethereum soundcalc: <https://github.com/ethereum/soundcalc>
pub fn secure_pcs_config() -> PcsConfig {
    PcsConfig {
        pow_bits: PCS_POW_BITS,
        fri_config: FriConfig::new(
            FRI_LOG_LAST_LAYER_DEGREE_BOUND,
            FRI_LOG_BLOWUP_FACTOR,
            FRI_QUERY_COUNT,
            FRI_FOLD_STEP,
        ),
        // Every tree is lifted to its largest column.
        min_lifting_log_size: 0,
    }
}

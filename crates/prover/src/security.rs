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
/// The FRI query phase has 96 proven bits in the unique decoding regime:
/// `PCS_POW_BITS + FRI_QUERY_COUNT * log2(4/3)`. This is the figure of that
/// phase alone, not of a whole proof. The batching of the columns, the folding
/// rounds, the constraint and lookup arguments and the hash function each have
/// their own.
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

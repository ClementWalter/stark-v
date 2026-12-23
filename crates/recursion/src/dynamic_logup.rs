//! LogUp finalization shared by native and circuit-valued claimed sums.
//!
//! The recursive verifier receives a child's claimed sum as a circuit wire,
//! while the existing recorder embeds a native secure-field value. The proxy
//! preserves STWO's fraction batching and constraint order for both forms.

use stwo::core::Fraction;

use crate::recorder::Rec;

/// LogUp state whose cumulative-sum shift is a circuit value.
pub(crate) struct CircuitLogup {
    pub(crate) interaction: usize,
    pub(crate) cumsum_shift: Rec,
    pub(crate) fracs: Vec<Fraction<Rec, Rec>>,
    pub(crate) is_finalized: bool,
}

impl CircuitLogup {
    pub(crate) fn new(interaction: usize, cumsum_shift: Rec) -> Self {
        Self {
            interaction,
            cumsum_shift,
            fracs: Vec::new(),
            is_finalized: true,
        }
    }
}

impl Drop for CircuitLogup {
    fn drop(&mut self) {
        assert!(self.is_finalized, "CircuitLogup was not finalized");
    }
}

macro_rules! recursion_logup_proxy {
    () => {
        fn write_logup_frac(&mut self, fraction: stwo::core::Fraction<Self::EF, Self::EF>) {
            if self.logup.fracs.is_empty() {
                self.logup.is_finalized = false;
            }
            self.logup.fracs.push(fraction);
        }

        fn finalize_logup_batched(&mut self, batch_size: usize) {
            assert!(!self.logup.is_finalized, "LogUp was already finalized");
            let fracs = core::mem::take(&mut self.logup.fracs);
            let interaction = self.logup.interaction;
            let cumsum_shift = self.logup.cumsum_shift.clone();

            let mut batches = fracs.chunks(batch_size);
            let last_batch = batches.next_back().expect("LogUp requires a fraction");

            let mut previous_column_sum = <Self::EF as num_traits::Zero>::zero();
            // Summing a batch right before its mask fixes the recorded gate order.
            for batch in batches {
                let fraction: stwo::core::Fraction<Self::EF, Self::EF> =
                    batch.iter().cloned().sum();
                let [current_sum] = self.next_extension_interaction_mask(interaction, [0]);
                let difference = current_sum.clone() - previous_column_sum.clone();
                previous_column_sum = current_sum;
                self.add_constraint(difference * fraction.denominator - fraction.numerator);
            }

            let fraction: stwo::core::Fraction<Self::EF, Self::EF> =
                last_batch.iter().cloned().sum();
            let [previous_row_sum, current_sum] =
                self.next_extension_interaction_mask(interaction, [-1, 0]);
            let difference = current_sum - previous_row_sum - previous_column_sum;
            self.add_constraint(
                (difference + cumsum_shift) * fraction.denominator - fraction.numerator,
            );
            self.logup.is_finalized = true;
        }

        fn finalize_logup(&mut self) {
            self.finalize_logup_batched(1)
        }

        fn finalize_logup_in_pairs(&mut self) {
            self.finalize_logup_batched(2)
        }
    };
}

pub(crate) use recursion_logup_proxy;

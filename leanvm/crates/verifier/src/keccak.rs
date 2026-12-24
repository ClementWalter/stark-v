//! Keccak, by GKR over its rounds: a claim on the permutation's output, `depth` layers down to one opening of the
//! committed states.
//!
//! The claim on the output weighs its bits. The VM's weighs the words a table makes of them ([`word_claims`]): KECCAK's
//! are the 25 lanes, the piece of its bytes 16 to 19, then the value windows a placed write writes.
//!
//! A claim is a weighted sum of the bits of one state per segment: the weight of bit `j` of instance `i` of pack `y`
//! in segment `m` is `eq(point, (y, m)) * weights[j] * mu[i]`. A pack is sixteen consecutive steps.
//!
//! The words are the declaration's (`layout::machine`). The reduction is leanVM's `crates/verifier/src/keccak.rs` at
//! commit 9c35d83.
//! Copyright (c) 2026 leanEthereum (its LICENSE-MIT).
//! Copyright 2026 Succinct Labs, Benedikt Bunz, and William Wang (its LICENSE-APACHE).

use std::ops::{Add, AddAssign};

use crate::field::{E, K, powers};
pub use crate::hash::STATE_LANES;
use crate::hash::{KECCAK_PI, KECCAK_RC, KECCAK_RHO, ROUNDS};
use crate::layout::machine::{self, Kind, Source};
use crate::layout::{
    K_BITS, KECCAK_FLAG_COL, KECCAK_INW, KECCAK_OUT, KECCAK_PART_A_COL, KECCAK_PART_B_COL, N_TABLES, OP_KECCAK,
    QKECCAK_SLOTS, QKECCAK_SPARE, state_carrier,
};
use crate::multilinear::{dot, eq_eval, eq_kernel, log2_ceil, multilinear_eval, poly_eval};
use crate::transcript::{Transcript, sumcheck};
use crate::{VerifierError, require};

const PACK_BITS: usize = 4;
pub const PACK: usize = 1 << PACK_BITS;
pub const EMBED_BITS: usize = 24;
pub const PRODUCT_BITS: usize = 2 * EMBED_BITS - 1;
/// The state's bit positions: `j = z + 64 * (x + 5 * y)` is bit `z` of lane `x + 5 * y`.
pub const BITS: usize = 64 * STATE_LANES;
/// The variables of the cube a bit position embeds in, `z` low, then the lane.
pub const LOCAL_BITS: usize = 11;
/// The variables of a lane's index.
pub const LANE_BITS: usize = 5;
/// A value's bytes: the output's first 20, lanes 0 and 1 then the piece. A value slot holds them at its bytes 0..20, in
/// its first cell's two limbs and its second cell's low 32 bits.
pub const VALUE_BYTES: usize = machine::VALUE_BYTES as usize;
/// Under `val`, the value slot `x_s` gives input bytes `VALUE_AT[s]..VALUE_AT[s] + VALUE_BYTES`, one run over both
/// cells, after a hash's 20-byte parameter and 22-byte address.
pub const VALUE_AT: [usize; 2] = [machine::VALUE_AT[0] as usize, machine::VALUE_AT[1] as usize];

/// A word's run of bits: `len` bits of `slot` (a lane, or a committed slot of q_keccak) from bit `from`, placed at bit
/// `to` of the word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub slot: usize,
    pub from: usize,
    pub len: usize,
    pub to: usize,
}

/// Whether a word is made of the permutation's output, and not of columns its input's carrier holds.
const fn is_output(word: &machine::Word) -> bool {
    matches!(word.windows[0].source, Source::Output(_))
}

/// The position of table `table`'s first word among every table's, the tables in order.
const fn first_word(table: usize) -> usize {
    let (mut first, mut t) = (0, 0);
    while t < table {
        first += machine::TABLES[t].words.len();
        t += 1;
    }
    first
}

const N_WORDS: usize = first_word(N_TABLES);

/// KECCAK's words: the output words, then the input words.
const KECCAK_WORDS: &[machine::Word] = machine::TABLES[OP_KECCAK].words;
/// KECCAK's words made of the permutation's output.
pub const OUTPUT_WORDS: usize = {
    let mut n = 0;
    while n < KECCAK_WORDS.len() && is_output(&KECCAK_WORDS[n]) {
        n += 1;
    }
    n
};
/// KECCAK's input words: those made of columns q_keccak's slots carry.
pub const INPUT_WORDS: usize = KECCAK_WORDS.len() - OUTPUT_WORDS;

const fn whole_lane(word: &machine::Word, lane: usize) -> bool {
    matches!(
        word.windows,
        [machine::Window { source: Source::Output(l), from: 0, len: 64, to: 0 }] if *l == lane
    )
}

// The committed middle state uses the output weights, so every lane needs its own word.
const fn covers_state(words: &[machine::Word]) -> bool {
    let mut lane = 0;
    while lane < STATE_LANES {
        let mut w = 0;
        while w < words.len() && !whole_lane(&words[w], lane) {
            w += 1;
        }
        if w == words.len() {
            return false;
        }
        lane += 1;
    }
    true
}

const _: () = {
    let mut table = 0;
    while table < N_TABLES {
        if state_carrier(table).is_some() {
            assert!(covers_state(machine::TABLES[table].words));
        }
        table += 1;
    }
};

// The reference's guest takes KECCAK's words' evaluations as two runs of columns, in the declared order.
const _: () = {
    assert!(OUTPUT_WORDS >= STATE_LANES);
    assert!(KECCAK_INW == KECCAK_OUT + OUTPUT_WORDS);
    let mut w = 0;
    while w < KECCAK_WORDS.len() {
        assert!(KECCAK_WORDS[w].column == KECCAK_OUT + w);
        if w < STATE_LANES {
            assert!(whole_lane(&KECCAK_WORDS[w], w));
        } else {
            assert!(is_output(&KECCAK_WORDS[w]) == (w < OUTPUT_WORDS));
        }
        w += 1;
    }
};

/// The slot that carries table `table`'s local column `column`, in the shared column that commits its states.
const fn slot_of(table: usize, column: usize) -> usize {
    match (machine::TABLES[table].columns[column].kind, state_carrier(table)) {
        (Kind::Slot { carrier, slot }, Some(states)) if carrier == states => slot,
        _ => panic!("the reduction's opening holds no slot with this column"),
    }
}

/// The most runs a declared word has.
const MAX_WINDOWS: usize = {
    let (mut most, mut table) = (0, 0);
    while table < N_TABLES {
        let words = machine::TABLES[table].words;
        let mut w = 0;
        while w < words.len() {
            if words[w].windows.len() > most {
                most = words[w].windows.len();
            }
            w += 1;
        }
        table += 1;
    }
    most
};

/// Every table's declared words, over the output's lanes or over the slots of the table's carrier.
struct WordWindows {
    windows: [[Window; MAX_WINDOWS]; N_WORDS],
    len: [usize; N_WORDS],
}

impl WordWindows {
    const fn declared() -> Self {
        let empty = Window {
            slot: 0,
            from: 0,
            len: 0,
            to: 0,
        };
        let mut all = Self {
            windows: [[empty; MAX_WINDOWS]; N_WORDS],
            len: [0; N_WORDS],
        };
        let mut table = 0;
        while table < N_TABLES {
            let words = machine::TABLES[table].words;
            let mut w = 0;
            while w < words.len() {
                let windows = words[w].windows;
                let at = first_word(table) + w;
                let mut k = 0;
                while k < windows.len() {
                    let machine::Window { source, from, len, to } = windows[k];
                    assert!(len <= 64 && from <= 64 - len && to <= 64 - len);
                    let slot = match source {
                        Source::Output(lane) if is_output(&words[w]) => lane,
                        Source::Column(column) if !is_output(&words[w]) => slot_of(table, column),
                        _ => panic!("a word reads the output or the committed slots, not both"),
                    };
                    all.windows[at][k] = Window { slot, from, len, to };
                    k += 1;
                }
                all.len[at] = windows.len();
                w += 1;
            }
            table += 1;
        }
        all
    }

    fn get(&self, table: usize, w: usize) -> &[Window] {
        let at = first_word(table) + w;
        &self.windows[at][..self.len[at]]
    }
}

static WINDOWS: WordWindows = WordWindows::declared();

/// Output word `w`'s windows over the output's lanes.
pub fn output_word_windows(w: usize) -> &'static [Window] {
    assert!(w < OUTPUT_WORDS);
    WINDOWS.get(OP_KECCAK, w)
}

/// The value of a word of windows over `slots`.
pub fn word_of<'a>(windows: impl IntoIterator<Item = &'a Window>, slots: impl Fn(usize) -> u64) -> u64 {
    windows.into_iter().fold(0, |acc, w| {
        let bits = slots(w.slot) >> w.from;
        let bits = if w.len < 64 { bits & ((1 << w.len) - 1) } else { bits };
        acc ^ bits << w.to
    })
}

/// A step's output words, as field words.
pub fn output_words(output: &[u64; STATE_LANES]) -> [u64; OUTPUT_WORDS] {
    std::array::from_fn(|w| word_of(output_word_windows(w), |l| output[l]))
}

/// q_keccak's slot holding the KECCAK flag word `F`, and the ones holding a placed write's partial fills `part_b` and
/// `part_a`.
pub const FLAG_SLOT: usize = slot_of(OP_KECCAK, KECCAK_FLAG_COL);
pub const PART_B_SLOT: usize = slot_of(OP_KECCAK, KECCAK_PART_B_COL);
pub const PART_A_SLOT: usize = slot_of(OP_KECCAK, KECCAK_PART_A_COL);

/// Input word `v`'s windows over q_keccak's slots.
pub fn input_word_windows(v: usize) -> &'static [Window] {
    WINDOWS.get(OP_KECCAK, OUTPUT_WORDS + v)
}

/// A row's input words, from its input lanes, its flag word and its partial fills `part_b` and `part_a`.
pub fn input_words(lanes: &[u64; STATE_LANES], flags: u64, part_b: u64, part_a: u64) -> [u64; INPUT_WORDS] {
    let slot = |s: usize| match s {
        FLAG_SLOT => flags,
        PART_B_SLOT => part_b,
        PART_A_SLOT => part_a,
        _ => lanes[s],
    };
    std::array::from_fn(|v| word_of(input_word_windows(v), slot))
}

/// Sixteen bits embed in a binary polynomial of degree at most 23, and a product of two embeddings projects to the
/// AND of what they embed: each unit vector's embedding, and per bit of the projection the product coefficients it is
/// the parity of.
pub const RMFE_EMBED: [u32; PACK] = [
    0x40c50b, 0x7f79f2, 0x4b4e0a, 0x72740c, 0x5357da, 0x1d1c9e, 0x04be6e, 0x785246, 0x097cdc, 0x109e7e, 0x1f1454,
    0x213cfc, 0x4cfcc8, 0x775770, 0x187386, 0x818a16,
];
pub const RMFE_PROJECT: [u64; PACK] = [
    0x1,
    0x7fffffffffff,
    0x274e9d3a74e9,
    0x1d3a74e9d3a7,
    0x65cb972e5cb9,
    0x5cb972e5cb97,
    0x6690aec7cd21,
    0x5d8f9a42bb1f,
    0x73485763e690,
    0x3750967c6ea1,
    0x12cf8dd4259f,
    0x1ba84b3e3750,
    0x0ad0c9f715a1,
    0x064fb8ad0c9f,
    0x456864fb8ad0,
    0x400000000000,
];

/// A batch: `2^log_steps` permutations, a state committed every `depth` rounds.
#[derive(Clone, Copy, Debug)]
pub struct KeccakShape {
    pub log_steps: usize,
    pub depth: usize,
}

impl KeccakShape {
    pub fn segments(&self) -> usize {
        ROUNDS / self.depth
    }

    fn pack_bits(&self) -> usize {
        self.log_steps - PACK_BITS
    }

    /// The slot index of q_keccak: lane `l` of the state segment `m` starts from is slot `25 m + l`.
    pub fn slot_bits(&self) -> usize {
        log2_ceil((STATE_LANES * self.segments()) as u64)
    }
}

struct Claim {
    value: E,
    mu: Vec<E>,      // the weight of each instance of a pack
    point: Vec<E>,   // a pack index, then a segment index
    weights: Vec<E>, // the weight of each bit position
}

/// The position `k` columns along from `j`, in the same row and slice.
#[inline]
pub fn along(j: usize, k: usize) -> usize {
    let (lane, z) = (j / 64, j % 64);
    64 * ((lane % 5 + k) % 5 + 5 * (lane / 5)) + z
}

/// The transpose of theta, rho, pi on weight vectors: `<w, L(a)> = <L^T(w), a>`.
pub fn linear_transpose<T: Copy + Default + Add<Output = T> + AddAssign>(w: &[T]) -> Vec<T> {
    assert_eq!(w.len(), BITS);
    let mut g = [T::default(); BITS]; // the weight each position of theta's output carries
    for lane in 0..STATE_LANES {
        for z in 0..64 {
            g[64 * lane + z] = w[64 * KECCAK_PI[lane] + (z + KECCAK_RHO[lane] as usize) % 64];
        }
    }
    let mut columns = [T::default(); 5 * 64];
    for (j, &weight) in g.iter().enumerate() {
        columns[64 * (j / 64 % 5) + j % 64] += weight;
    }
    (0..BITS)
        .map(|j| {
            let (x, z) = (j / 64 % 5, j % 64);
            g[j] + columns[64 * ((x + 1) % 5) + z] + columns[64 * ((x + 4) % 5) + (z + 1) % 64]
        })
        .collect()
}

/// The instance weights of a claim made at the polynomial point `s`: each unit vector's embedding at `s`.
fn instance_weights(s: E) -> Vec<E> {
    let mut powers = [E::ONE; EMBED_BITS];
    for b in 1..EMBED_BITS {
        powers[b] = powers[b - 1] * s;
    }
    RMFE_EMBED
        .iter()
        .map(|&e| (0..EMBED_BITS).filter(|b| e >> b & 1 == 1).map(|b| powers[b]).sum())
        .collect()
}

/// `x^61`, the first power of `x` of absolute trace one.
pub const POINT_OFFSET: E = E::new(1 << 61, 0, 0);
/// `1 / y = 1 + y^2`.
pub const Y_INV: E = E::new(1, 0, 1);

/// A layer's point `s = (t^2 + t + POINT_OFFSET) / y` from its challenge `t`, a 2-to-1 map. `y s` has absolute trace
/// one, while `y u` has trace zero for `u` in `K` or `GF(2^96)` (`y` has trace zero to both), which hold every proper
/// subfield of `E`. So `s` generates `E` and has a power basis.
pub fn layer_point(t: E) -> E {
    (t.square() + t + POINT_OFFSET) * Y_INV
}

/// A claim on the states `step` layers below the committed outputs becomes one on the states a layer further down.
fn verify_layer(
    transcript: &mut Transcript,
    shape: KeccakShape,
    step: usize,
    claim: &Claim,
) -> Result<Claim, VerifierError> {
    // 1] The product polynomial: the claim's weighted sum of the packs' unprojected chi.
    let product = transcript.next_scalars(PRODUCT_BITS)?;
    if transcript.checked() {
        let projected = (0..PRODUCT_BITS)
            .map(|c| {
                let functional = (0..PACK)
                    .filter(|&i| RMFE_PROJECT[i] >> c & 1 == 1)
                    .map(|i| claim.mu[i])
                    .sum::<E>();
                functional * product[c]
            })
            .sum::<E>();
        // iota flips known positions of lane 0 in every instance.
        let segments = eq_kernel(&claim.point[shape.pack_bits()..]);
        let mut iota = E::ZERO;
        for (segment, &weight) in segments.iter().enumerate().take(shape.segments()) {
            let constant = KECCAK_RC[shape.depth * (segment + 1) - step - 1];
            iota += weight
                * (0..64)
                    .filter(|z| constant >> z & 1 == 1)
                    .map(|z| claim.weights[z])
                    .sum::<E>();
        }
        require(
            projected + iota * claim.mu.iter().sum::<E>() == claim.value,
            VerifierError::KeccakProduct,
        )?;
    }

    // 2] At a random point a pack is one field element, and the polynomial's value a sumcheck claim.
    let s = layer_point(transcript.sample());
    let mu = instance_weights(s);
    let kappa = mu.iter().sum::<E>();
    let value = poly_eval(&product, s);

    // 3] The pack and the segment.
    let equalities: Vec<_> = claim.point.iter().copied().map(Some).collect();
    let (point, value) = sumcheck(transcript, value, 3, &equalities)?;

    // 4] The bit position: `sum_j w[j] (kappa T[j] + (kappa + T[j + 1]) T[j + 2])`, the weights one more multilinear factor.
    let (local, value) = sumcheck(transcript, value, 4, &[None; LOCAL_BITS])?;
    let t = transcript.next_scalars(3)?;
    // Position `j = 64 lane + z` splits the point in two, so `eq(local, j) = eq_z[z] * eq_lane[lane]`.
    let (eq_z, eq_lane) = (eq_kernel(&local[..6]), eq_kernel(&local[6..]));
    if transcript.checked() {
        let at_local = claim
            .weights
            .chunks(64)
            .zip(&eq_lane)
            .map(|(lane, &e)| e * dot(&eq_z, lane))
            .sum::<E>();
        require(
            at_local * (kappa * t[0] + (kappa + t[1]) * t[2]) == value,
            VerifierError::KeccakLayer,
        )?;
    }

    // 5] `t[k] = sum_j eq[j] T[j + k]`: one claim on the state before chi, then on the round's input through the linear map.
    // Position `j` is `k` columns along from `along(j, 5 - k)`, which moves the lane and keeps `z`.
    let beta = transcript.sample();
    let lane_weights: [E; STATE_LANES] = std::array::from_fn(|lane| {
        let shifted = |k| eq_lane[along(64 * lane, k) / 64];
        eq_lane[lane] + beta * (shifted(4) + beta * shifted(3))
    });
    let weights: Vec<E> = (0..BITS).map(|j| lane_weights[j / 64] * eq_z[j % 64]).collect();
    Ok(Claim {
        value: t[0] + beta * (t[1] + beta * t[2]),
        mu,
        point,
        weights: linear_transpose(&weights),
    })
}

/// The weight a claim puts on each slice at the slot point whose eq table is `slots`: the segment's eq times the
/// claim's position weight, on the slots of the states the claim speaks of. Segment `m` holds lane `l` at slot
/// `STATE_LANES * (first + m) + l`, for the first `count` segments.
fn slot_row(shape: KeccakShape, claim: &Claim, first: usize, count: usize, slots: &[E]) -> [E; 64] {
    let segments = eq_kernel(&claim.point[shape.pack_bits()..]);
    let mut row = [E::ZERO; 64];
    for segment in 0..count {
        for (lane, weights) in claim.weights.chunks(64).enumerate() {
            let scale = segments[segment] * slots[STATE_LANES * (first + segment) + lane];
            for (out, &w) in row.iter_mut().zip(weights) {
                *out += scale * w;
            }
        }
    }
    row
}

/// Add a word of `windows` scaled by `weight` to a claim's weights per `64 slot + bit`: bit `z` of a word weighs `x^z`.
fn add_word(weights: &mut [E], windows: &[Window], weight: E) {
    for win in windows {
        for z in 0..win.len {
            weights[64 * win.slot + win.from + z] += weight * K(1 << (win.to + z));
        }
    }
}

/// The bit weights of a claim combining KECCAK's output words by `words`.
pub fn output_weights(words: &[E]) -> Vec<E> {
    let mut weights = vec![E::ZERO; BITS];
    for (w, &weight) in words.iter().enumerate().take(OUTPUT_WORDS) {
        add_word(&mut weights, output_word_windows(w), weight);
    }
    weights
}

/// A table's claims on its words at one point, as the two claims the Keccak reduction takes: each its weights and its
/// value.
pub struct WordClaims {
    /// On the permutation's output, bit `j` being bit `j % 64` of lane `j / 64`.
    pub output: (Vec<E>, E),
    /// On the committed slots, bit `z` of slot `s` at `64 s + z`.
    pub input: (Vec<E>, E),
}

/// Batch the claims `values` holds for the words of table `table`, its columns' evaluations, by the powers of
/// `challenge` in the declared order (§sec:e2e-keccak).
pub fn word_claims(table: usize, challenge: E, values: &[E]) -> WordClaims {
    let mut claims = WordClaims {
        output: (vec![E::ZERO; BITS], E::ZERO),
        input: (vec![E::ZERO; 64 * (QKECCAK_SLOTS + QKECCAK_SPARE)], E::ZERO),
    };
    let words = machine::TABLES[table].words;
    for (w, (word, scale)) in words.iter().zip(powers(challenge, words.len())).enumerate() {
        let (weights, value) = if is_output(word) {
            &mut claims.output
        } else {
            &mut claims.input
        };
        add_word(weights, WINDOWS.get(table, w), scale);
        *value += scale * values[word.column];
    }
    claims
}

/// The weight a claim of these weights per slot and bit puts on each slice at the slot point whose eq table is `slots`.
fn slice_weights(weights: &[E], slots: &[E]) -> [E; 64] {
    std::array::from_fn(|z| weights.chunks(64).zip(slots).map(|(w, &s)| s * w[z]).sum())
}

/// The reduction: a claim on every segment's output at `instance`, `depth` layers down to the committed states, then
/// one opening of them. The last segment's output is the permutation's: `output` weighs its bits (bit `j` is bit
/// `j % 64` of lane `j / 64`) and `output_value` claims the weighted sum at `instance`. The other segments' outputs are
/// committed. `inputs` weighs the bits of the committed slots (bit `z` of slot `s` at `64 s + z`, none for no claim) and
/// `input_value` claims the weighted sum at `instance`, opened with the committed states. Returns the opening's point
/// and its 64 slices, the bits of the committed column there.
pub(crate) fn verify_keccak(
    transcript: &mut Transcript,
    shape: KeccakShape,
    instance: &[E],
    (output, output_value): (&[E], E),
    (inputs, input_value): (&[E], E),
) -> Result<(Vec<E>, Vec<E>), VerifierError> {
    // `replay_unchecked` reaches this with a child's announced shape, where the contract is an error and
    // never a panic. The pack bound is what keeps `pack_bits` below from underflowing.
    require(
        instance.len() == shape.log_steps
            && output.len() == BITS
            && (inputs.is_empty() || inputs.len() == 64 << shape.slot_bits())
            && shape.log_steps >= PACK_BITS,
        VerifierError::AnnouncedTableSizes,
    )?;
    // The first claim, at a random segment, is multilinear in it.
    let segment_bits = log2_ceil(shape.segments() as u64);
    let segment = transcript.samples(segment_bits);
    let point = [&instance[PACK_BITS..], &segment[..]].concat();
    let committed = transcript.next_scalar()?;
    let first = Claim {
        value: committed + eq_kernel(&segment)[shape.segments() - 1] * output_value,
        mu: eq_kernel(&instance[..PACK_BITS]),
        point,
        weights: output.to_vec(),
    };
    let mut claim = verify_layer(transcript, shape, 0, &first)?;
    for step in 1..shape.depth {
        claim = verify_layer(transcript, shape, step, &claim)?;
    }

    // Three claims on the committed column: the inputs' the layers leave, and at `instance` the committed outputs' and the input
    // words'. Batched by the powers of gamma, one sumcheck over the step then the slot, then the 64 slices there.
    let gamma = transcript.sample();
    let value = claim.value + gamma * (committed + gamma * input_value);
    let (at, value) = sumcheck(transcript, value, 3, &vec![None; shape.log_steps + shape.slot_bits()])?;
    let slices = transcript.next_scalars(K_BITS)?;
    if transcript.checked() {
        let (step, slot) = at.split_at(shape.log_steps);
        let slots = eq_kernel(slot);
        let (low, pack) = step.split_at(PACK_BITS);
        let on_inputs = multilinear_eval(&claim.mu, low)? * eq_eval(&claim.point[..shape.pack_bits()], pack);
        let on_instance = eq_eval(instance, step);
        let inputs_row = slot_row(shape, &claim, 0, shape.segments(), &slots);
        let committed_row = slot_row(shape, &first, 1, shape.segments() - 1, &slots);
        let words_row = slice_weights(inputs, &slots);
        let weights: Vec<E> = (0..K_BITS)
            .map(|z| on_inputs * inputs_row[z] + on_instance * gamma * (committed_row[z] + gamma * words_row[z]))
            .collect();
        require(dot(&weights, &slices) == value, VerifierError::KeccakOpening)?;
    }
    Ok((at, slices))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::random_e;

    #[rstest::rstest]
    #[case::complete(&KECCAK_WORDS[..STATE_LANES], true)]
    #[case::missing(&KECCAK_WORDS[1..STATE_LANES], false)]
    fn lane_coverage(#[case] words: &[machine::Word], #[case] expected: bool) {
        assert_eq!(covers_state(words), expected);
    }

    #[rstest::rstest]
    fn partial_lane(#[values(false, true)] split: bool) {
        let mut words = KECCAK_WORDS[..STATE_LANES].to_vec();
        words[0].windows = &[machine::Window {
            source: Source::Output(0),
            from: 0,
            len: 63,
            to: 0,
        }];
        if split {
            words.push(machine::Word {
                column: KECCAK_OUT + STATE_LANES,
                windows: &[machine::Window {
                    source: Source::Output(0),
                    from: 63,
                    len: 1,
                    to: 0,
                }],
            });
        }
        assert!(!covers_state(&words));
    }

    /// `v^(2^n)`.
    fn frobenius(v: E, n: usize) -> E {
        (0..n).fold(v, |v, _| v.square())
    }

    /// The dimension of the span of `elements` over GF(2).
    fn rank(elements: impl IntoIterator<Item = E>) -> usize {
        let bit = |v: &[u64; 3], i: usize| v[i / 64] >> (i % 64) & 1 == 1;
        // `rows[i]`, a reduced row whose highest bit is `i`.
        let mut rows: Vec<Option<[u64; 3]>> = vec![None; 192];
        for e in elements {
            let mut v = [e.c0, e.c1, e.c2];
            for i in (0..192).rev() {
                if bit(&v, i) {
                    match rows[i] {
                        Some(row) => (0..3).for_each(|k| v[k] ^= row[k]),
                        None => {
                            rows[i] = Some(v);
                            break;
                        }
                    }
                }
            }
        }
        rows.iter().flatten().count()
    }

    #[test]
    fn the_point_constants_have_their_traces() {
        let trace = |v: E| (0..192).map(|i| frobenius(v, i)).sum::<E>();
        assert_eq!(trace(POINT_OFFSET), E::ONE);
        assert!((0..61).all(|k| trace(E::new(1 << k, 0, 0)) == E::ZERO));
        let y = E::new(0, 1, 0);
        assert_eq!(y * Y_INV, E::ONE);
        assert_eq!(y + frobenius(y, 64) + frobenius(y, 128), E::ZERO);
        assert_eq!(y + frobenius(y, 96), E::ZERO);
    }

    /// For challenges in `K`, in `GF(2^96)` (norms `u^(2^96 + 1)`) and random ones.
    #[test]
    fn layer_points_generate() {
        let generates = |s: E| rank(powers(s, 192)) == 192;
        let mut random = random_e(2);
        let mut challenges = vec![E::ZERO, E::ONE, E::GEN, E::new(0, 1, 0), E::new(0, 0, 1)];
        for _ in 0..20 {
            let (u, v) = (random(), random());
            challenges.extend([E::new(u.c0, 0, 0), u * frobenius(u, 96), v]);
        }
        for t in challenges {
            assert!(generates(layer_point(t)), "{t:?}");
        }
    }

    fn carryless(a: u64, b: u64) -> u64 {
        (0..64).filter(|i| b >> i & 1 == 1).fold(0, |acc, i| acc ^ a << i)
    }

    /// A product of two embeddings projects to the AND of the bits they embed.
    #[test]
    fn the_embedding_projects_products_to_and() {
        let embed = |a: u16| {
            (0..PACK)
                .filter(|i| a >> i & 1 == 1)
                .fold(0, |acc, i| acc ^ RMFE_EMBED[i] as u64)
        };
        let project = |p: u64| {
            (0..PACK).fold(0u16, |acc, i| {
                acc | (((p & RMFE_PROJECT[i]).count_ones() & 1) as u16) << i
            })
        };
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..1000 {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let (a, b) = ((x >> 16) as u16, (x >> 40) as u16);
            assert_eq!(project(carryless(embed(a), embed(b))), a & b, "{a:#x} {b:#x}");
        }
    }
}

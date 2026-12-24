//! Checks the shape of a STARK proof before STWO reads it.
//!
//! STWO takes the numbers of commitments, columns, samples, queries and layers
//! of a proof as given: some are paired without a length check, others are
//! asserted, which aborts the process. The AIR and the trusted configuration
//! fix all of them, so every verifier calls [`verify_stark`], which compares
//! them and returns a typed error.

use std::collections::BTreeMap;

use stwo::core::air::{Component, Components};
use stwo::core::channel::{Channel, MerkleChannel};
use stwo::core::circle::CirclePoint;
use stwo::core::fields::m31::{BaseField, P};
use stwo::core::fields::qm31::{SECURE_EXTENSION_DEGREE, SecureField};
use stwo::core::fri::{CirclePolyDegreeBound, FriConfig, FriProof, FriVerifier};
use stwo::core::pcs::utils::prepare_preprocessed_query_positions;
use stwo::core::pcs::{CommitmentSchemeVerifier, TreeVec};
use stwo::core::poly::circle::MAX_CIRCLE_DOMAIN_LOG_SIZE;
use stwo::core::poly::line::LinePoly;
use stwo::core::proof::StarkProof;
use stwo::core::vcs_lifted::blake2_merkle::Blake2sMerkleHasher;
use stwo::core::vcs_lifted::merkle_hasher::MerkleHasherLifted;
use stwo::core::verifier::{
    COMPOSITION_LOG_SPLIT, PREPROCESSED_TRACE_IDX, VerificationError as StwoError, verify,
};
use thiserror::Error;

use crate::errors::VerificationError;

/// Columns of the composition tree: two halves of one secure polynomial.
const COMPOSITION_COLUMNS: usize = 2 * SECURE_EXTENSION_DEGREE;

/// A proof whose shape differs from the one its AIR fixes.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ProofShapeError {
    #[error("the proof uses another PCS configuration")]
    Config,
    #[error("a trace of 2^{log_size} rows does not fit the circle domain")]
    TraceSize { log_size: u32 },
    #[error("{actual} {field} instead of {expected}")]
    Count {
        field: &'static str,
        expected: usize,
        actual: usize,
    },
    #[error("tree {tree} has {actual} {field} instead of {expected}")]
    TreeCount {
        field: &'static str,
        tree: usize,
        expected: usize,
        actual: usize,
    },
    #[error("column {column} of tree {tree} has {actual} {field} instead of {expected}")]
    ColumnCount {
        field: &'static str,
        tree: usize,
        column: usize,
        expected: usize,
        actual: usize,
    },
    #[error("tree {tree} lists other column sizes than the AIR")]
    ColumnSizes { tree: usize },
    #[error("the last FRI polynomial states another length than its coefficients")]
    LastLayerLength,
    #[error("the {field} hold a word outside the field")]
    NonCanonical { field: &'static str },
    #[error("tree {tree} gives two values for one query position")]
    ConflictingValues { tree: usize },
}

/// Hasher whose hashes a verifier reads from a proof.
pub trait ProofHasher: MerkleHasherLifted {
    /// Whether `hash` has the one representation that the hasher produces.
    fn is_canonical_hash(hash: &Self::Hash) -> bool;
}

impl ProofHasher for Blake2sMerkleHasher {
    fn is_canonical_hash(_: &Self::Hash) -> bool {
        // Every byte string is a Blake2s hash.
        true
    }
}

/// Refuses a claimed trace size for which no evaluation domain exists.
pub fn check_trace_log_size(log_size: u32, fri: FriConfig) -> Result<(), ProofShapeError> {
    let largest = MAX_CIRCLE_DOMAIN_LOG_SIZE - fri.log_blowup_factor;
    if (1..=largest).contains(&log_size) {
        Ok(())
    } else {
        Err(ProofShapeError::TraceSize { log_size })
    }
}

/// Verifies a STARK proof whose traces are committed in `scheme`.
pub fn verify_stark<MC: MerkleChannel<H: ProofHasher>>(
    components: &[&dyn Component],
    channel: &mut MC::C,
    scheme: &mut CommitmentSchemeVerifier<MC>,
    proof: StarkProof<MC::H>,
) -> Result<(), VerificationError> {
    check_columns(components, scheme)?;
    check_openings(components, channel, scheme, &proof)?;
    Ok(verify(components, channel, scheme, proof)?)
}

/// Compares the columns of the committed trees with those of the components.
fn check_columns<MC: MerkleChannel>(
    components: &[&dyn Component],
    scheme: &CommitmentSchemeVerifier<MC>,
) -> Result<(), ProofShapeError> {
    let blowup = scheme.config.fri_config.log_blowup_factor;
    let fixed = &scheme.trees[PREPROCESSED_TRACE_IDX].column_log_sizes;
    check_fixed_columns(components, fixed, blowup)?;
    let bounds = TreeVec::concat_cols(components.iter().map(|part| part.trace_log_degree_bounds()));
    check_count("committed traces", bounds.len(), scheme.trees.len())?;
    for (tree, sizes) in bounds.iter().enumerate().skip(PREPROCESSED_TRACE_IDX + 1) {
        let expected = sizes.iter().map(|size| size + blowup);
        if !scheme.trees[tree]
            .column_log_sizes
            .iter()
            .copied()
            .eq(expected)
        {
            return Err(ProofShapeError::ColumnSizes { tree });
        }
    }
    Ok(())
}

/// Compares the size of each component with that of the fixed columns it reads.
pub(crate) fn check_fixed_columns(
    components: &[&dyn Component],
    fixed: &[u32],
    blowup: u32,
) -> Result<(), ProofShapeError> {
    for component in components {
        let bounds = component.trace_log_degree_bounds();
        let named = component.preprocessed_column_indices();
        let sizes = bounds[PREPROCESSED_TRACE_IDX].iter();
        if named
            .iter()
            .zip(sizes)
            .any(|(&index, &size)| fixed.get(index) != Some(&(size + blowup)))
        {
            return Err(ProofShapeError::ColumnSizes {
                tree: PREPROCESSED_TRACE_IDX,
            });
        }
    }
    Ok(())
}

/// Compares everything the proof opens with what the verifier asks for.
fn check_openings<MC: MerkleChannel<H: ProofHasher>>(
    components: &[&dyn Component],
    channel: &MC::C,
    scheme: &CommitmentSchemeVerifier<MC>,
    proof: &StarkProof<MC::H>,
) -> Result<(), VerificationError> {
    let config = scheme.config;
    if proof.config != config {
        return Err(ProofShapeError::Config.into());
    }
    let trees = scheme.trees.len() + 1;
    check_count("commitments", trees, proof.commitments.len())?;
    check_count("sampled trees", trees, proof.sampled_values.len())?;
    check_count("queried trees", trees, proof.queried_values.len())?;
    check_count("decommitments", trees, proof.decommitments.len())?;
    for (tree, committed) in scheme.trees.iter().enumerate() {
        check_tree_columns(tree, committed.column_log_sizes.len(), proof)?;
        // STWO reads no witness for a tree without layers.
        let witness = proof.decommitments[tree].hash_witness.len();
        if committed.height == 0 && witness != 0 {
            return Err(ProofShapeError::TreeCount {
                field: "decommitment hashes",
                tree,
                expected: 0,
                actual: witness,
            }
            .into());
        }
    }
    check_tree_columns(trees - 1, COMPOSITION_COLUMNS, proof)?;
    check_canonical_hashes(proof)?;

    let components = Components {
        components: components.to_vec(),
        n_preprocessed_columns: scheme.trees[PREPROCESSED_TRACE_IDX].column_log_sizes.len(),
    };
    let blowup = config.fri_config.log_blowup_factor;
    let split = components.composition_log_degree_bound() - COMPOSITION_LOG_SPLIT;
    if split + blowup > MAX_CIRCLE_DOMAIN_LOG_SIZE {
        return Err(ProofShapeError::TraceSize { log_size: split }.into());
    }

    // The steps of `verify` up to the query positions, on a copy of its channel.
    let mut channel = channel.clone();
    channel.draw_secure_felt();
    let mut composition = CommitmentSchemeVerifier::<MC>::new(config);
    composition.commit(
        proof.commitments[trees - 1],
        &[split; COMPOSITION_COLUMNS],
        &mut channel,
    );
    let height = composition.trees[0].height;
    let log_degree = height - blowup;
    let point = CirclePoint::<SecureField>::get_random_point(&mut channel);
    let mut points = components.mask_points(point, log_degree, false);
    points.push(vec![vec![point]; COMPOSITION_COLUMNS]);
    for (tree, columns) in points.iter().enumerate() {
        for (column, points) in columns.iter().enumerate() {
            let actual = proof.sampled_values[tree][column].len();
            check_column("samples", tree, column, points.len(), actual)?;
        }
    }
    check_fri_shape(config.fri_config, log_degree, &proof.fri_proof)?;
    check_canonical(proof)?;

    channel.mix_felts(&proof.sampled_values.clone().flatten_cols());
    channel.draw_secure_felt();
    let mut fri = FriVerifier::<MC>::commit(
        &mut channel,
        config.fri_config,
        proof.fri_proof.clone(),
        CirclePolyDegreeBound::new(log_degree),
    )
    .map_err(StwoError::from)?;
    if !channel.verify_pow_nonce(config.pow_bits, proof.proof_of_work) {
        return Err(StwoError::ProofOfWork.into());
    }
    channel.mix_u64(proof.proof_of_work);
    let positions = fri.sample_query_positions(&mut channel);
    let fixed_positions = prepare_preprocessed_query_positions(
        &positions,
        height,
        scheme.trees[PREPROCESSED_TRACE_IDX].height,
    );
    for (tree, columns) in proof.queried_values.iter().enumerate() {
        let positions = if tree == PREPROCESSED_TRACE_IDX {
            &fixed_positions
        } else {
            &positions
        };
        check_queried_values(tree, columns, positions)?;
    }
    Ok(())
}

fn check_count(field: &'static str, expected: usize, actual: usize) -> Result<(), ProofShapeError> {
    if actual == expected {
        Ok(())
    } else {
        Err(ProofShapeError::Count {
            field,
            expected,
            actual,
        })
    }
}

fn check_column(
    field: &'static str,
    tree: usize,
    column: usize,
    expected: usize,
    actual: usize,
) -> Result<(), ProofShapeError> {
    if actual == expected {
        Ok(())
    } else {
        Err(ProofShapeError::ColumnCount {
            field,
            tree,
            column,
            expected,
            actual,
        })
    }
}

fn check_tree_columns<H: MerkleHasherLifted>(
    tree: usize,
    expected: usize,
    proof: &StarkProof<H>,
) -> Result<(), ProofShapeError> {
    for (field, actual) in [
        ("sampled columns", proof.sampled_values[tree].len()),
        ("queried columns", proof.queried_values[tree].len()),
    ] {
        if actual != expected {
            return Err(ProofShapeError::TreeCount {
                field,
                tree,
                expected,
                actual,
            });
        }
    }
    Ok(())
}

/// Compares the layers and the last polynomial with the folding schedule.
fn check_fri_shape<H: MerkleHasherLifted>(
    config: FriConfig,
    log_degree: u32,
    proof: &FriProof<H>,
) -> Result<(), ProofShapeError> {
    let folded = log_degree
        .checked_sub(config.fold_step)
        .and_then(|line| line.checked_sub(config.log_last_layer_degree_bound))
        .ok_or(ProofShapeError::TraceSize {
            log_size: log_degree,
        })?;
    let layers = folded.div_ceil(config.fold_step) as usize;
    check_count("inner FRI layers", layers, proof.inner_layers.len())?;
    let coefficients: &[SecureField] = &proof.last_layer_poly;
    let expected = 1 << config.log_last_layer_degree_bound;
    check_count("last-layer coefficients", expected, coefficients.len())?;
    // The polynomial also carries its length as a separate word.
    if proof.last_layer_poly != LinePoly::new(coefficients.to_vec()) {
        return Err(ProofShapeError::LastLayerLength);
    }
    Ok(())
}

/// Checks every root and every witness hash. A caller whose channel accepts
/// only canonical roots runs this before it absorbs the first one.
pub fn check_canonical_hashes<H: ProofHasher>(
    proof: &StarkProof<H>,
) -> Result<(), ProofShapeError> {
    let fri = &proof.fri_proof;
    let layers = core::iter::once(&fri.first_layer).chain(&fri.inner_layers);
    let trees = proof.commitments.iter().chain(
        proof
            .decommitments
            .iter()
            .flat_map(|opening| &opening.hash_witness),
    );
    let mut hashes = trees.chain(layers.flat_map(|layer| {
        core::iter::once(&layer.commitment).chain(&layer.decommitment.hash_witness)
    }));
    if hashes.all(H::is_canonical_hash) {
        Ok(())
    } else {
        Err(ProofShapeError::NonCanonical { field: "hashes" })
    }
}

/// Deserialization accepts any `u32` as a field word.
fn check_canonical<H: MerkleHasherLifted>(proof: &StarkProof<H>) -> Result<(), ProofShapeError> {
    let fri = &proof.fri_proof;
    let layers = core::iter::once(&fri.first_layer).chain(&fri.inner_layers);
    let samples = proof.sampled_values.iter().flatten().flatten();
    let queried = proof.queried_values.iter().flatten().flatten();
    for (field, canonical) in [
        ("sampled values", samples.copied().all(is_canonical)),
        ("queried values", queried.copied().all(is_canonical_word)),
        (
            "FRI values",
            layers
                .flat_map(|layer| &layer.fri_witness)
                .chain(fri.last_layer_poly.iter())
                .copied()
                .all(is_canonical),
        ),
    ] {
        if !canonical {
            return Err(ProofShapeError::NonCanonical { field });
        }
    }
    Ok(())
}

fn is_canonical_word(word: BaseField) -> bool {
    word.0 < P
}

/// Whether all four words of `value` are below the field order.
pub fn is_canonical(value: SecureField) -> bool {
    value.to_m31_array().into_iter().all(is_canonical_word)
}

/// Every column answers each position once, and equal positions agree.
fn check_queried_values(
    tree: usize,
    columns: &[Vec<BaseField>],
    positions: &[usize],
) -> Result<(), ProofShapeError> {
    for (column, values) in columns.iter().enumerate() {
        check_column(
            "queried values",
            tree,
            column,
            positions.len(),
            values.len(),
        )?;
    }
    // Two queries can meet at one position of a fixed tree that is shorter.
    let mut first = BTreeMap::new();
    for (index, position) in positions.iter().enumerate() {
        let earlier = *first.entry(position).or_insert(index);
        if columns
            .iter()
            .any(|values| values[index] != values[earlier])
        {
            return Err(ProofShapeError::ConflictingValues { tree });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use num_traits::Zero;
    use rstest::rstest;
    use stwo::core::pcs::PcsConfig;
    use stwo::core::vcs_lifted::blake2_merkle::Blake2sMerkleChannel;
    use stwo_constraint_framework::TraceLocationAllocator;

    use super::*;
    use crate::components::{COMPONENT_COUNT, Claim, ClaimedSum, Components};
    use crate::relations::Relations;

    /// Verdict on trees that list the column sizes of the smallest VM layout
    /// after `change`.
    fn verdict_on_sizes(change: fn(&mut Vec<Vec<u32>>)) -> Result<(), ProofShapeError> {
        let components = Components::new(
            &Claim::with_trace_log_size(4),
            &mut TraceLocationAllocator::default(),
            Relations::dummy(),
            &ClaimedSum::from_component_values([SecureField::zero(); COMPONENT_COUNT]),
        );
        let components = components.verifiers();
        let bounds = components.iter().map(|part| part.trace_log_degree_bounds());
        let mut sizes = TreeVec::concat_cols(bounds).0;
        // Components can share a fixed column, which its tree lists once.
        let fixed = components.iter().flat_map(|part| {
            let sizes = part.trace_log_degree_bounds()[PREPROCESSED_TRACE_IDX].clone();
            part.preprocessed_column_indices().into_iter().zip(sizes)
        });
        sizes[PREPROCESSED_TRACE_IDX] = fixed.collect::<BTreeMap<_, _>>().into_values().collect();
        change(&mut sizes);
        let mut scheme =
            CommitmentSchemeVerifier::<Blake2sMerkleChannel>::new(PcsConfig::default());
        for sizes in &sizes {
            scheme.commit(Default::default(), sizes, &mut Default::default());
        }
        check_columns(&components, &scheme)
    }

    #[rstest]
    #[case::the_layout_itself(|_: &mut Vec<Vec<u32>>| (), Ok(()))]
    #[case::a_smaller_fixed_column(|sizes: &mut Vec<Vec<u32>>| sizes[0][0] -= 1, Err(ProofShapeError::ColumnSizes { tree: 0 }))]
    #[case::a_larger_main_column(|sizes: &mut Vec<Vec<u32>>| sizes[1][0] += 1, Err(ProofShapeError::ColumnSizes { tree: 1 }))]
    #[case::one_main_column_missing(|sizes: &mut Vec<Vec<u32>>| { sizes[1].pop(); }, Err(ProofShapeError::ColumnSizes { tree: 1 }))]
    #[case::no_interaction_tree(|sizes: &mut Vec<Vec<u32>>| { sizes.pop(); }, Err(ProofShapeError::Count { field: "committed traces", expected: 3, actual: 2 }))]
    fn committed_columns_match_the_components(
        #[case] change: fn(&mut Vec<Vec<u32>>),
        #[case] expected: Result<(), ProofShapeError>,
    ) {
        assert_eq!(verdict_on_sizes(change), expected);
    }

    #[rstest]
    #[case::equal([5, 6, 5], Ok(()))]
    #[case::different([5, 6, 7], Err(ProofShapeError::ConflictingValues { tree: 0 }))]
    fn queries_at_one_position_agree(
        #[case] values: [u32; 3],
        #[case] expected: Result<(), ProofShapeError>,
    ) {
        let column = values.map(BaseField::from_u32_unchecked).to_vec();
        assert_eq!(check_queried_values(0, &[column], &[2, 3, 2]), expected);
    }
}

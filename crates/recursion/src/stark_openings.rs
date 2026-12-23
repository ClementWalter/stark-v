//! Expansion of one native STARK proof into the fixed openings a verifier reads.
//!
//! STWO compresses duplicate query positions, shared Merkle siblings, and FRI
//! coset values in its ordinary proof. The prover auxiliary data retains the
//! authenticated expansion maps. This module is their only reader: it emits the
//! independent raw-query slots of every proof system the recursion AIR verifies,
//! with all geometry taken from that system's compiled program and proof shape.

use core::fmt;
use std::collections::BTreeSet;

use air::digest::{Digest8, M31Word};
use prover::poseidon2_channel::{Poseidon2M31Hash, Poseidon2M31MerkleHasher};
use stwo::core::pcs::PcsConfig;
use stwo::core::pcs::quotients::CommitmentSchemeProofAux;
use stwo::core::pcs::utils::prepare_preprocessed_query_positions;
use stwo::core::proof::StarkProof;

use crate::air_program::AirProgram;
use crate::protocol::{FixedProofShape, fri_packed_leaf_log_size};
use crate::wire::{
    FixedStarkProofWire, FriLayerWire, FriQueryWire, MerklePathWire, Qm31Wire, WireError,
};

type NodeMaps = [hashbrown::HashMap<usize, Poseidon2M31Hash>];

/// The verifier-owned description of one proof system.
pub(crate) struct StarkOpeningLayout<
    'a,
    Roster,
    const N_TABLES: usize,
    const N_COMMITMENTS: usize,
    const N_FRI_LAYERS: usize,
> {
    pub config: PcsConfig,
    pub program: &'a AirProgram<Roster>,
    pub shape: &'a FixedProofShape<N_TABLES, N_COMMITMENTS, N_FRI_LAYERS>,
}

/// The proof parts whose expansion does not depend on their proof system.
pub(crate) struct StarkOpeningSource<'a, const N_CLAIMED_SUMS: usize> {
    pub stark: &'a StarkProof<Poseidon2M31MerkleHasher>,
    pub aux: &'a CommitmentSchemeProofAux<Poseidon2M31MerkleHasher>,
    pub interaction_log_sizes: &'a [u32],
    pub claimed_sums: [Qm31Wire; N_CLAIMED_SUMS],
    pub interaction_pow: u64,
}

impl<Roster, const N_TABLES: usize, const N_COMMITMENTS: usize, const N_FRI_LAYERS: usize>
    StarkOpeningLayout<'_, Roster, N_TABLES, N_COMMITMENTS, N_FRI_LAYERS>
{
    /// Expands one proof into its fixed wire and checks the wire against the shape.
    #[inline(never)]
    pub(crate) fn expand<
        const N_CLAIMED_SUMS: usize,
        const N_SAMPLED_VALUES: usize,
        const N_QUERY_VALUES: usize,
        const N_TRACE_PATHS: usize,
        const N_QUERIES: usize,
        const FOLD_WIDTH: usize,
        const N_LAST_LAYER_COEFFICIENTS: usize,
        const MAX_MERKLE_DEPTH: usize,
    >(
        &self,
        source: StarkOpeningSource<'_, N_CLAIMED_SUMS>,
    ) -> Result<
        Box<
            FixedStarkProofWire<
                N_COMMITMENTS,
                N_CLAIMED_SUMS,
                N_SAMPLED_VALUES,
                N_QUERY_VALUES,
                N_TRACE_PATHS,
                N_FRI_LAYERS,
                N_QUERIES,
                FOLD_WIDTH,
                N_LAST_LAYER_COEFFICIENTS,
                MAX_MERKLE_DEPTH,
            >,
        >,
        StarkOpeningError,
    > {
        self.validate_topology::<N_CLAIMED_SUMS, N_QUERIES>(&source)?;
        let StarkOpeningSource {
            stark,
            aux,
            claimed_sums,
            interaction_pow,
            ..
        } = source;
        let raw_queries = &aux.unsorted_query_locations;
        let sorted_queries = BTreeSet::from_iter(raw_queries.iter().copied())
            .into_iter()
            .collect::<Vec<_>>();
        let commitments = stark
            .commitments
            .iter()
            .enumerate()
            .map(|(index, hash)| proof_digest("trace commitment", index, *hash))
            .collect::<Result<Vec<_>, _>>()?;
        let sampled_values = stark
            .sampled_values
            .iter()
            .flatten()
            .flatten()
            .copied()
            .map(Qm31Wire::from)
            .collect();
        let last_layer_coefficients = stark
            .fri_proof
            .last_layer_poly
            .iter()
            .copied()
            .map(Qm31Wire::from)
            .collect();

        let wire = Box::new(FixedStarkProofWire {
            commitments: fixed("trace commitments", commitments)?,
            claimed_sums,
            sampled_values: fixed("sampled values", sampled_values)?,
            queried_values: self.expand_queried_values(stark, raw_queries, &sorted_queries)?,
            trace_paths: self.expand_trace_paths(aux, raw_queries, &sorted_queries)?,
            fri_layers: self.expand_fri_layers(stark, aux, raw_queries)?,
            last_layer_coefficients: fixed("last-layer coefficients", last_layer_coefficients)?,
            interaction_pow,
            pcs_pow: stark.proof_of_work,
        });
        wire.validate_against_shape(self.shape)?;
        Ok(wire)
    }

    fn validate_topology<const N_CLAIMED_SUMS: usize, const N_QUERIES: usize>(
        &self,
        source: &StarkOpeningSource<'_, N_CLAIMED_SUMS>,
    ) -> Result<(), StarkOpeningError> {
        let StarkOpeningSource { stark, aux, .. } = source;
        if stark.config != self.config {
            return Err(StarkOpeningError::PcsConfigMismatch);
        }
        for (field, actual) in [
            ("trace commitments", stark.commitments.len()),
            ("trace decommitments", stark.decommitments.len()),
            ("trace auxiliary trees", aux.trace_decommitment.len()),
            ("queried-value trees", stark.queried_values.len()),
            ("sampled-value trees", stark.sampled_values.len()),
        ] {
            validate_count(field, N_COMMITMENTS, actual)?;
        }
        let raw_queries = &aux.unsorted_query_locations;
        validate_count("raw queries", N_QUERIES, raw_queries.len())?;
        let bound = 1_usize.checked_shl(self.lifting_log_size()).ok_or(
            StarkOpeningError::ArithmeticOverflow {
                field: "query domain size",
            },
        )?;
        if let Some((query, &raw)) = raw_queries
            .iter()
            .enumerate()
            .find(|(_, raw)| **raw >= bound)
        {
            return Err(StarkOpeningError::RawQueryOutOfRange { query, raw, bound });
        }

        let expected_logs = self.program.column_log_sizes();
        for (tree, logs) in expected_logs.iter().enumerate() {
            validate_count(
                "queried-value columns",
                logs.len(),
                stark.queried_values[tree].len(),
            )?;
            validate_count(
                "sampled-value columns",
                logs.len(),
                stark.sampled_values[tree].len(),
            )?;
        }
        if source.interaction_log_sizes != expected_logs[INTERACTION_TREE] {
            return Err(StarkOpeningError::InteractionLogSizeMismatch);
        }
        for (tree, counts) in self.expected_sample_counts().iter().enumerate() {
            for (column, &expected) in counts.iter().enumerate() {
                let actual = stark.sampled_values[tree][column].len();
                if actual != expected {
                    return Err(StarkOpeningError::SampleTopologyMismatch {
                        tree,
                        column,
                        expected,
                        actual,
                    });
                }
            }
        }
        validate_count(
            "FRI layers",
            N_FRI_LAYERS,
            1 + stark.fri_proof.inner_layers.len(),
        )?;
        validate_count(
            "FRI auxiliary layers",
            N_FRI_LAYERS,
            1 + aux.fri.inner_layers.len(),
        )
    }

    fn expected_sample_counts(&self) -> Vec<Vec<usize>> {
        let mut counts = self
            .program
            .column_log_sizes()
            .iter()
            .map(|tree| vec![0; tree.len()])
            .collect::<Vec<_>>();
        for coordinate in self.program.sample_coordinates() {
            let count = &mut counts[coordinate.tree][coordinate.column];
            *count = (*count).max(coordinate.point + 1);
        }
        counts
    }

    #[inline(never)]
    fn expand_queried_values<const N_QUERY_VALUES: usize>(
        &self,
        stark: &StarkProof<Poseidon2M31MerkleHasher>,
        raw_queries: &[usize],
        sorted_queries: &[usize],
    ) -> Result<Box<[M31Word; N_QUERY_VALUES]>, StarkOpeningError> {
        let mut values = Vec::with_capacity(N_QUERY_VALUES);
        for (tree, columns) in stark.queried_values.iter().enumerate() {
            let opened = self.tree_positions(tree, sorted_queries);
            let slots = self
                .tree_positions(tree, raw_queries)
                .into_iter()
                .map(|position| opened_slot("trace values", tree, &opened, position))
                .collect::<Result<Vec<_>, _>>()?;
            for column in columns {
                validate_count("queried values per column", opened.len(), column.len())?;
                values.extend(slots.iter().map(|&slot| M31Word::from(column[slot])));
            }
        }
        fixed_box("expanded queried values", values)
    }

    #[inline(never)]
    fn expand_trace_paths<const N_TRACE_PATHS: usize, const MAX_DEPTH: usize>(
        &self,
        aux: &CommitmentSchemeProofAux<Poseidon2M31MerkleHasher>,
        raw_queries: &[usize],
        sorted_queries: &[usize],
    ) -> Result<Box<[MerklePathWire<MAX_DEPTH>; N_TRACE_PATHS]>, StarkOpeningError> {
        let mut paths = Vec::with_capacity(N_TRACE_PATHS);
        for (tree, decommitment) in aux.trace_decommitment.iter().enumerate() {
            // A tree without columns has no positions, hence no path.
            let opened = self.tree_positions(tree, sorted_queries);
            for position in self.tree_positions(tree, raw_queries) {
                opened_slot("trace path", tree, &opened, position)?;
                paths.push(expand_merkle_path(
                    "trace path",
                    tree,
                    position,
                    0,
                    &decommitment.all_node_values,
                )?);
            }
        }
        fixed_box("expanded trace paths", paths)
    }

    #[inline(never)]
    fn expand_fri_layers<
        const N_QUERIES: usize,
        const FOLD_WIDTH: usize,
        const MAX_DEPTH: usize,
    >(
        &self,
        stark: &StarkProof<Poseidon2M31MerkleHasher>,
        aux: &CommitmentSchemeProofAux<Poseidon2M31MerkleHasher>,
        raw_queries: &[usize],
    ) -> Result<
        Box<[FriLayerWire<N_QUERIES, FOLD_WIDTH, MAX_DEPTH>; N_FRI_LAYERS]>,
        StarkOpeningError,
    > {
        let proofs =
            core::iter::once(&stark.fri_proof.first_layer).chain(&stark.fri_proof.inner_layers);
        let auxiliaries = core::iter::once(&aux.fri.first_layer).chain(&aux.fri.inner_layers);
        let mut layers = Vec::with_capacity(N_FRI_LAYERS);
        let mut folded = 0_u32;
        for (layer, ((proof, auxiliary), width)) in proofs
            .zip(auxiliaries)
            .zip(self.shape.fri_layer_fold_widths)
            .enumerate()
        {
            let width = width.as_u32();
            let fold_step = width.ilog2();
            let value_map = auxiliary
                .all_values
                .first()
                .ok_or(StarkOpeningError::MissingFriValueMap { layer })?;
            let queries = raw_queries
                .iter()
                .enumerate()
                .map(|(query, raw)| {
                    let subset = (raw >> folded) >> fold_step;
                    let subset_start = subset << fold_step;
                    let mut values = [Qm31Wire::ZERO; FOLD_WIDTH];
                    for (offset, slot) in values.iter_mut().enumerate().take(width as usize) {
                        let position = subset_start + offset;
                        let value =
                            value_map
                                .get(&position)
                                .ok_or(StarkOpeningError::FriValueMissing {
                                    layer,
                                    query,
                                    position,
                                })?;
                        *slot = Qm31Wire::from(*value);
                    }
                    // The verifier rebuilds the subset's own subtree, so its
                    // path starts at that subtree's root.
                    let path = expand_merkle_path(
                        "FRI path",
                        layer,
                        subset,
                        fold_step - fri_packed_leaf_log_size(fold_step),
                        &auxiliary.decommitment.all_node_values,
                    )?;
                    Ok(FriQueryWire::new(values, path))
                })
                .collect::<Result<Vec<_>, StarkOpeningError>>()?;
            let commitment = proof_digest("FRI commitment", layer, proof.commitment)?;
            layers.push(FriLayerWire::new(
                width,
                commitment,
                fixed_box("FRI queries", queries)?,
            )?);
            folded =
                folded
                    .checked_add(fold_step)
                    .ok_or(StarkOpeningError::ArithmeticOverflow {
                        field: "cumulative FRI folds",
                    })?;
        }
        fixed_box("expanded FRI layers", layers)
    }

    /// STWO lifts every tree to the domain of the last commitment.
    fn lifting_log_size(&self) -> u32 {
        self.shape.tree_heights[N_COMMITMENTS - 1].as_u32()
    }

    /// Maps lifted query positions, in order, to the leaves one tree opens.
    fn tree_positions(&self, tree: usize, queries: &[usize]) -> Vec<usize> {
        if tree == 0 {
            prepare_preprocessed_query_positions(
                queries,
                self.lifting_log_size(),
                self.shape.tree_heights[0].as_u32(),
            )
        } else {
            queries.to_vec()
        }
    }
}

const INTERACTION_TREE: usize = 2;

fn opened_slot(
    phase: &'static str,
    tree_or_layer: usize,
    opened: &[usize],
    position: usize,
) -> Result<usize, StarkOpeningError> {
    opened
        .binary_search(&position)
        .map_err(|_| StarkOpeningError::QueryPositionMissing {
            phase,
            tree_or_layer,
            position,
        })
}

fn expand_merkle_path<const MAX_DEPTH: usize>(
    phase: &'static str,
    tree_or_layer: usize,
    mut position: usize,
    skip_layers: u32,
    node_maps: &NodeMaps,
) -> Result<MerklePathWire<MAX_DEPTH>, StarkOpeningError> {
    let skip = skip_layers as usize;
    let active_depth =
        node_maps
            .len()
            .checked_sub(skip)
            .ok_or(StarkOpeningError::MerkleLayerMissing {
                phase,
                tree_or_layer,
                layer: skip,
            })?;
    if active_depth > MAX_DEPTH {
        return Err(count_mismatch("Merkle path depth", MAX_DEPTH, active_depth));
    }
    let mut siblings = [Digest8::ZERO; MAX_DEPTH];
    for (layer, (sibling, map)) in siblings.iter_mut().zip(&node_maps[skip..]).enumerate() {
        let layer = layer + skip;
        let sibling_position = position ^ 1;
        let hash = map
            .get(&sibling_position)
            .ok_or(StarkOpeningError::MerkleSiblingMissing {
                phase,
                tree_or_layer,
                layer,
                position: sibling_position,
            })?;
        *sibling = proof_digest(phase, layer, *hash)?;
        position >>= 1;
    }
    Ok(MerklePathWire::new(active_depth as u32, siblings)?)
}

fn proof_digest(
    field: &'static str,
    index: usize,
    hash: Poseidon2M31Hash,
) -> Result<Digest8, StarkOpeningError> {
    Digest8::try_from(hash.0).map_err(|error| StarkOpeningError::NonCanonicalProofDigest {
        field,
        index,
        value: error.value(),
    })
}

fn fixed<T, const N: usize>(
    field: &'static str,
    values: Vec<T>,
) -> Result<[T; N], StarkOpeningError> {
    values
        .try_into()
        .map_err(|values: Vec<T>| count_mismatch(field, N, values.len()))
}

fn fixed_box<T, const N: usize>(
    field: &'static str,
    values: Vec<T>,
) -> Result<Box<[T; N]>, StarkOpeningError> {
    values
        .into_boxed_slice()
        .try_into()
        .map_err(|values: Box<[T]>| count_mismatch(field, N, values.len()))
}

fn validate_count(
    field: &'static str,
    expected: usize,
    actual: usize,
) -> Result<(), StarkOpeningError> {
    if expected == actual {
        Ok(())
    } else {
        Err(count_mismatch(field, expected, actual))
    }
}

const fn count_mismatch(field: &'static str, expected: usize, actual: usize) -> StarkOpeningError {
    StarkOpeningError::CountMismatch {
        field,
        expected,
        actual,
    }
}

/// A native proof and its expansion data do not fill the fixed openings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StarkOpeningError {
    Wire(WireError),
    PcsConfigMismatch,
    InteractionLogSizeMismatch,
    NonCanonicalProofDigest {
        field: &'static str,
        index: usize,
        value: u32,
    },
    CountMismatch {
        field: &'static str,
        expected: usize,
        actual: usize,
    },
    SampleTopologyMismatch {
        tree: usize,
        column: usize,
        expected: usize,
        actual: usize,
    },
    RawQueryOutOfRange {
        query: usize,
        raw: usize,
        bound: usize,
    },
    QueryPositionMissing {
        phase: &'static str,
        tree_or_layer: usize,
        position: usize,
    },
    MissingFriValueMap {
        layer: usize,
    },
    FriValueMissing {
        layer: usize,
        query: usize,
        position: usize,
    },
    MerkleLayerMissing {
        phase: &'static str,
        tree_or_layer: usize,
        layer: usize,
    },
    MerkleSiblingMissing {
        phase: &'static str,
        tree_or_layer: usize,
        layer: usize,
        position: usize,
    },
    ArithmeticOverflow {
        field: &'static str,
    },
}

impl fmt::Display for StarkOpeningError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wire(error) => error.fmt(formatter),
            Self::PcsConfigMismatch => {
                formatter.write_str("PCS configuration differs from the frozen profile")
            }
            Self::InteractionLogSizeMismatch => {
                formatter.write_str("interaction log sizes differ from the frozen profile")
            }
            Self::NonCanonicalProofDigest {
                field,
                index,
                value,
            } => write!(
                formatter,
                "{field} {index} contains non-canonical limb 0x{value:08x}"
            ),
            Self::CountMismatch {
                field,
                expected,
                actual,
            } => write!(formatter, "found {actual} {field}, expected {expected}"),
            Self::SampleTopologyMismatch {
                tree,
                column,
                expected,
                actual,
            } => write!(
                formatter,
                "sample tree {tree} column {column} has {actual} points, expected {expected}"
            ),
            Self::RawQueryOutOfRange { query, raw, bound } => write!(
                formatter,
                "raw query {query} is {raw}, outside domain bound {bound}"
            ),
            Self::QueryPositionMissing {
                phase,
                tree_or_layer,
                position,
            } => write!(
                formatter,
                "{phase} {tree_or_layer} lacks query position {position}"
            ),
            Self::MissingFriValueMap { layer } => {
                write!(formatter, "FRI layer {layer} has no value expansion map")
            }
            Self::FriValueMissing {
                layer,
                query,
                position,
            } => write!(
                formatter,
                "FRI layer {layer} query {query} lacks position {position}"
            ),
            Self::MerkleLayerMissing {
                phase,
                tree_or_layer,
                layer,
            } => write!(
                formatter,
                "{phase} {tree_or_layer} lacks Merkle layer {layer}"
            ),
            Self::MerkleSiblingMissing {
                phase,
                tree_or_layer,
                layer,
                position,
            } => write!(
                formatter,
                "{phase} {tree_or_layer} layer {layer} lacks sibling {position}"
            ),
            Self::ArithmeticOverflow { field } => {
                write!(formatter, "{field} overflows its host representation")
            }
        }
    }
}

impl std::error::Error for StarkOpeningError {}

impl From<WireError> for StarkOpeningError {
    fn from(error: WireError) -> Self {
        Self::Wire(error)
    }
}

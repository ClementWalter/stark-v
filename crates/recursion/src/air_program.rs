//! Shared compiler for verifier-owned AIR composition programs.
//!
//! A verifier lane recomputes a child proof's composition value from its
//! sampled values. [`AirProgram`] owns everything about that computation that
//! does not depend on which roster is verified: STWO's flat sample order, the
//! circle offset of every sample, each component's mask, and the circuit
//! evaluator that runs a generated component over recorded wires. A roster
//! only supplies its components and how it visits them.

use core::fmt;
use std::collections::HashMap;

use air::relation_eval::{DynamicRelationEvalAtRow, DynamicRelationFrameworkEval};
use num_traits::{One, Zero};
use prover::relations::Relations;
use stwo::core::Fraction;
use stwo::core::air::Components as CoreComponents;
use stwo::core::circle::{CirclePoint, CirclePointIndex};
use stwo::core::fields::m31::BaseField;
use stwo::core::fields::qm31::{SECURE_EXTENSION_DEGREE, SecureField};
use stwo::core::pcs::TreeVec;
use stwo::core::poly::circle::{
    CanonicCoset, MAX_CIRCLE_DOMAIN_LOG_SIZE, MIN_CIRCLE_DOMAIN_LOG_SIZE,
};
use stwo::core::verifier::COMPOSITION_LOG_SPLIT;
use stwo_constraint_framework::preprocessed_columns::PreProcessedColumnId;
use stwo_constraint_framework::{
    EvalAtRow, FrameworkComponent, FrameworkEval, INTERACTION_TRACE_IDX, PREPROCESSED_TRACE_IDX,
};

use crate::air_expression_circuit::AirExpressionError;
use crate::dynamic_logup::CircuitLogup;
use crate::oods_circuit::{
    OodsCircuitError, OodsPointCircuit, combine_split_composition, coset_vanishing_inverse,
};
use crate::recorder::Rec;

/// Number of split-composition coordinate samples appended by STWO.
pub const COMPOSITION_SAMPLE_COUNT: usize = 2 * SECURE_EXTENSION_DEGREE;

/// One value in STWO's tree-major, column-major, point-major sample order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SampleCoordinate {
    pub tree: usize,
    pub column: usize,
    pub point: usize,
}

/// One component's fixed shape and the samples its mask reads.
///
/// `Sample` is a [`SampleCoordinate`] until the whole roster is known, then
/// the index of that coordinate in the flat sampled-value order.
#[derive(Clone, Debug)]
pub(crate) struct ComponentProgram<Sample = usize> {
    pub(crate) name: &'static str,
    pub(crate) log_size: u32,
    pub(crate) constraint_count: usize,
    pub(crate) sampled_mask: TreeVec<Vec<Vec<Sample>>>,
    pub(crate) mask_offsets: TreeVec<Vec<Vec<isize>>>,
    pub(crate) preprocessed_column_ids: Vec<PreProcessedColumnId>,
}

/// Verifier-owned component programs and exact STWO sample layout of one AIR.
///
/// `Roster` carries what is specific to the verified component set.
pub struct AirProgram<Roster> {
    pub(crate) roster: Roster,
    pub(crate) components: Vec<ComponentProgram>,
    column_log_sizes: TreeVec<Vec<u32>>,
    sample_coordinates: Vec<SampleCoordinate>,
    sample_point_offsets: Vec<CirclePointIndex>,
    composition_samples: [usize; COMPOSITION_SAMPLE_COUNT],
    max_log_degree_bound: u32,
    air_instruction_count: usize,
}

/// Per-proof wires every component evaluation reads.
pub(crate) struct CompositionInputs<'a> {
    pub(crate) sampled_values: &'a [Rec],
    pub(crate) claimed_sums: &'a [Rec],
    pub(crate) relation_parameters: &'a HashMap<String, Rec>,
    pub(crate) random_coefficient: Rec,
    pub(crate) denominator_inverse: Rec,
}

/// Computed and proof-claimed sides of the OODS composition assertion.
#[derive(Clone, Debug)]
pub struct AirEvaluation {
    pub air_value: Rec,
    pub claimed_value: Rec,
    pub equality: Rec,
}

impl<Roster> AirProgram<Roster> {
    /// Resolves compiled components against the layout STWO derives for them.
    ///
    /// Without a requested bound, the PCS lifts to the smallest degree that
    /// holds the split composition polynomial.
    pub(crate) fn compile(
        roster: Roster,
        components: Vec<ComponentProgram<SampleCoordinate>>,
        core_components: &CoreComponents<'_>,
        requested_max_log_degree_bound: Option<u32>,
    ) -> Result<Self, AirProgramError> {
        let composition_log_degree_bound = core_components.composition_log_degree_bound();
        let minimum = composition_log_degree_bound
            .checked_sub(COMPOSITION_LOG_SPLIT)
            .ok_or(AirProgramError::CompositionSplitUnderflow {
                composition_log_degree_bound,
            })?;
        let max_log_degree_bound = requested_max_log_degree_bound.unwrap_or(minimum);
        if !(minimum..=MAX_CIRCLE_DOMAIN_LOG_SIZE).contains(&max_log_degree_bound) {
            return Err(AirProgramError::MaxLogDegreeBoundOutOfRange {
                minimum,
                actual: max_log_degree_bound,
            });
        }

        let mut column_log_sizes = core_components.column_log_sizes();
        column_log_sizes.push(vec![max_log_degree_bound; COMPOSITION_SAMPLE_COUNT]);
        // Only the mask's shape is read, so any circle point serves.
        let layout_point = CirclePoint {
            x: SecureField::zero(),
            y: SecureField::one(),
        };
        let mut sample_points =
            core_components.mask_points(layout_point, max_log_degree_bound, false);
        sample_points.push(vec![vec![layout_point]; COMPOSITION_SAMPLE_COUNT]);
        let (sample_coordinates, sampled_indices) = index_sample_layout(&sample_points);
        let composition_tree = sample_points.len() - 1;
        let composition_samples =
            core::array::from_fn(|column| sampled_indices[composition_tree][column][0]);

        let components = components
            .into_iter()
            .map(|component| component.resolve(&sampled_indices))
            .collect::<Result<Vec<_>, _>>()?;
        let sample_point_offsets = resolve_sample_point_offsets(
            &components,
            sample_coordinates.len(),
            composition_samples,
            max_log_degree_bound,
        )?;
        let air_instruction_count = components
            .iter()
            .try_fold(0_usize, |count, component| {
                count.checked_add(component.constraint_count)
            })
            .ok_or(AirProgramError::AirInstructionCountOverflow)?;

        Ok(Self {
            roster,
            components,
            column_log_sizes,
            sample_coordinates,
            sample_point_offsets,
            composition_samples,
            max_log_degree_bound,
            air_instruction_count,
        })
    }

    pub fn sample_coordinates(&self) -> &[SampleCoordinate] {
        &self.sample_coordinates
    }

    /// Returns the base-circle shift from OODS for every sampled value.
    pub fn sample_point_offsets(&self) -> &[CirclePointIndex] {
        &self.sample_point_offsets
    }

    /// Returns every committed column degree in tree-major order.
    pub const fn column_log_sizes(&self) -> &TreeVec<Vec<u32>> {
        &self.column_log_sizes
    }

    pub const fn max_log_degree_bound(&self) -> u32 {
        self.max_log_degree_bound
    }

    pub const fn air_instruction_count(&self) -> usize {
        self.air_instruction_count
    }

    pub fn component_names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.components.iter().map(|component| component.name)
    }

    /// Checks one proof's composition value against `accumulate`'s result.
    ///
    /// `accumulate` folds every component's constraints in roster order.
    pub(crate) fn evaluate_composition(
        &self,
        sampled_values: &[Rec],
        claimed_sums: &[Rec],
        relation_parameters: &HashMap<String, Rec>,
        random_coefficient: Rec,
        oods_point: &OodsPointCircuit,
        accumulate: impl FnOnce(&CompositionInputs<'_>) -> Result<Rec, AirProgramError>,
    ) -> Result<AirEvaluation, AirProgramError> {
        if sampled_values.len() != self.sample_coordinates.len() {
            return Err(AirProgramError::SampledValueCountMismatch {
                expected: self.sample_coordinates.len(),
                actual: sampled_values.len(),
            });
        }
        if claimed_sums.len() != self.components.len() {
            return Err(AirProgramError::ClaimedSumCountMismatch {
                expected: self.components.len(),
                actual: claimed_sums.len(),
            });
        }
        let denominator_inverse = coset_vanishing_inverse(oods_point, self.max_log_degree_bound)?;
        let air_value = accumulate(&CompositionInputs {
            sampled_values,
            claimed_sums,
            relation_parameters,
            random_coefficient,
            denominator_inverse,
        })?;

        let left =
            core::array::from_fn(|index| sampled_values[self.composition_samples[index]].clone());
        let right = core::array::from_fn(|index| {
            sampled_values[self.composition_samples[SECURE_EXTENSION_DEGREE + index]].clone()
        });
        let claimed_value = combine_split_composition(
            left,
            right,
            oods_point.x.clone(),
            self.max_log_degree_bound,
        )?;
        let equality = air_value.clone() - claimed_value.clone();
        Ok(AirEvaluation {
            air_value,
            claimed_value,
            equality,
        })
    }
}

impl ComponentProgram<SampleCoordinate> {
    /// Maps a component's local mask to the trees its allocator placed it in.
    pub(crate) fn compile<E: FrameworkEval>(
        name: &'static str,
        component: &FrameworkComponent<E>,
        recorder: MaskConsumptionRecorder,
    ) -> Result<Self, AirProgramError> {
        let mut mask_offsets = recorder.mask_offsets();
        if mask_offsets.is_empty() {
            mask_offsets.push(Vec::new());
        }
        let mut sampled_mask = TreeVec::new(vec![Vec::new(); mask_offsets.len()]);
        for (interaction, columns) in mask_offsets.iter().enumerate() {
            let location = component
                .trace_locations()
                .iter()
                .find(|location| location.tree_index == interaction)
                .ok_or(AirProgramError::TraceLocationMissing {
                    component: name,
                    interaction,
                })?;
            if location.col_end - location.col_start != columns.len() {
                return Err(AirProgramError::TraceColumnCountMismatch {
                    component: name,
                    interaction,
                    expected: location.col_end - location.col_start,
                    actual: columns.len(),
                });
            }
            sampled_mask[interaction] = columns
                .iter()
                .enumerate()
                .map(|(local_column, offsets)| {
                    (0..offsets.len())
                        .map(|point| SampleCoordinate {
                            tree: interaction,
                            column: location.col_start + local_column,
                            point,
                        })
                        .collect()
                })
                .collect();
        }

        let preprocessed_columns = component.preprocessed_column_indices();
        if recorder.preprocessed_columns.len() != preprocessed_columns.len() {
            return Err(AirProgramError::ComponentPreprocessedLengthMismatch {
                component: name,
                formal: recorder.preprocessed_columns.len(),
                allocated: preprocessed_columns.len(),
            });
        }
        // Preprocessed columns are shared, so they sit at registry positions
        // instead of a component-local span.
        sampled_mask[PREPROCESSED_TRACE_IDX] = preprocessed_columns
            .iter()
            .map(|&column| {
                vec![SampleCoordinate {
                    tree: PREPROCESSED_TRACE_IDX,
                    column,
                    point: 0,
                }]
            })
            .collect();
        mask_offsets[PREPROCESSED_TRACE_IDX] = vec![vec![0]; preprocessed_columns.len()];

        Ok(Self {
            name,
            log_size: component.log_size(),
            constraint_count: recorder.constraint_count,
            sampled_mask,
            mask_offsets,
            preprocessed_column_ids: recorder.preprocessed_columns,
        })
    }

    fn resolve(
        self,
        sampled_indices: &TreeVec<Vec<Vec<usize>>>,
    ) -> Result<ComponentProgram, AirProgramError> {
        let sampled_mask = self
            .sampled_mask
            .0
            .into_iter()
            .map(|tree| {
                tree.into_iter()
                    .map(|column| {
                        column
                            .into_iter()
                            .map(|sample| sampled_index(sampled_indices, sample))
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ComponentProgram {
            name: self.name,
            log_size: self.log_size,
            constraint_count: self.constraint_count,
            sampled_mask: TreeVec::new(sampled_mask),
            mask_offsets: self.mask_offsets,
            preprocessed_column_ids: self.preprocessed_column_ids,
        })
    }
}

impl ComponentProgram {
    /// Folds this component's constraints by running its generated
    /// dynamic-relation evaluator over the proof's wires.
    pub(crate) fn accumulate_dynamic<E: DynamicRelationFrameworkEval>(
        &self,
        eval: &E,
        inputs: &CompositionInputs<'_>,
        claimed_sum: &Rec,
        accumulator: Rec,
    ) -> Result<Rec, AirProgramError> {
        eval.evaluate_dynamic_relations(CircuitPointEvaluator::new(
            self,
            inputs,
            claimed_sum,
            accumulator,
        ))
        .finish()
    }
}

/// Rejects table sizes outside the circle domains STWO can commit.
pub(crate) fn validate_component_log_sizes(
    names: &[&'static str],
    log_sizes: &[u32],
) -> Result<(), AirProgramError> {
    match names.iter().zip(log_sizes).find(|(_, log_size)| {
        !(MIN_CIRCLE_DOMAIN_LOG_SIZE..=MAX_CIRCLE_DOMAIN_LOG_SIZE).contains(log_size)
    }) {
        Some((&component, &log_size)) => Err(AirProgramError::ComponentLogSizeOutOfRange {
            component,
            log_size,
        }),
        None => Ok(()),
    }
}

fn index_sample_layout<T>(
    sample_points: &TreeVec<Vec<Vec<T>>>,
) -> (Vec<SampleCoordinate>, TreeVec<Vec<Vec<usize>>>) {
    let mut coordinates = Vec::new();
    let mut indices = Vec::with_capacity(sample_points.len());
    for (tree, columns) in sample_points.iter().enumerate() {
        let mut tree_indices = Vec::with_capacity(columns.len());
        for (column, points) in columns.iter().enumerate() {
            let mut column_indices = Vec::with_capacity(points.len());
            for point in 0..points.len() {
                column_indices.push(coordinates.len());
                coordinates.push(SampleCoordinate {
                    tree,
                    column,
                    point,
                });
            }
            tree_indices.push(column_indices);
        }
        indices.push(tree_indices);
    }
    (coordinates, TreeVec::new(indices))
}

fn sampled_index(
    sampled_indices: &TreeVec<Vec<Vec<usize>>>,
    SampleCoordinate {
        tree,
        column,
        point,
    }: SampleCoordinate,
) -> Result<usize, AirProgramError> {
    sampled_indices
        .get(tree)
        .and_then(|columns| columns.get(column))
        .and_then(|points| points.get(point))
        .copied()
        .ok_or(AirProgramError::SampleCoordinateOutOfRange {
            tree,
            column,
            point,
        })
}

fn resolve_sample_point_offsets(
    components: &[ComponentProgram],
    sample_count: usize,
    composition_samples: [usize; COMPOSITION_SAMPLE_COUNT],
    max_log_degree_bound: u32,
) -> Result<Vec<CirclePointIndex>, AirProgramError> {
    let trace_step = CanonicCoset::new(max_log_degree_bound).step_size();
    let mut offsets: Vec<Option<CirclePointIndex>> = vec![None; sample_count];
    // `compile` builds the samples from the offsets, so both share one shape.
    let samples = components.iter().flat_map(|component| {
        component
            .sampled_mask
            .iter()
            .flatten()
            .flatten()
            .zip(component.mask_offsets.iter().flatten().flatten())
    });
    for (&sample, &offset) in samples {
        let point_offset = signed_index_multiple(trace_step, offset);
        let existing = *offsets[sample].get_or_insert(point_offset);
        if existing != point_offset {
            return Err(AirProgramError::SamplePointOffsetConflict {
                sample,
                expected: existing.0,
                actual: point_offset.0,
            });
        }
    }
    for sample in composition_samples {
        offsets[sample] = Some(CirclePointIndex::zero());
    }
    offsets
        .into_iter()
        .enumerate()
        .map(|(sample, offset)| offset.ok_or(AirProgramError::SamplePointOffsetMissing { sample }))
        .collect()
}

fn signed_index_multiple(step: CirclePointIndex, multiplier: isize) -> CirclePointIndex {
    let magnitude = step * multiplier.unsigned_abs();
    if multiplier.is_negative() {
        -magnitude
    } else {
        magnitude
    }
}

/// Records the exact mask-consumption order of one component's `evaluate`.
///
/// `ExprEvaluator` indexes formal columns with a counter shared across all
/// interaction trees, so the circuit binding needs the interleaved call order
/// to map each formal column back to its tree position.
#[derive(Default)]
pub(crate) struct MaskConsumptionRecorder {
    pub(crate) consumption: Vec<(usize, Vec<isize>)>,
    pub(crate) preprocessed_columns: Vec<PreProcessedColumnId>,
    constraint_count: usize,
    open_fracs: usize,
}

impl MaskConsumptionRecorder {
    fn mask_offsets(&self) -> TreeVec<Vec<Vec<isize>>> {
        let mut offsets = TreeVec::new(vec![]);
        for (interaction, column) in &self.consumption {
            if offsets.len() <= *interaction {
                offsets.0.resize_with(interaction + 1, Vec::new);
            }
            offsets[*interaction].push(column.clone());
        }
        offsets
    }
}

impl EvalAtRow for MaskConsumptionRecorder {
    type F = BaseField;
    type EF = SecureField;

    fn next_interaction_mask<const N: usize>(
        &mut self,
        interaction: usize,
        offsets: [isize; N],
    ) -> [Self::F; N] {
        self.consumption.push((interaction, offsets.to_vec()));
        [BaseField::zero(); N]
    }

    fn get_preprocessed_column(&mut self, column: PreProcessedColumnId) -> Self::F {
        self.preprocessed_columns.push(column);
        BaseField::zero()
    }

    fn add_constraint<G>(&mut self, _constraint: G)
    where
        Self::EF: core::ops::Mul<G, Output = Self::EF> + From<G>,
    {
        self.constraint_count += 1;
    }

    fn combine_ef(_values: [Self::F; SECURE_EXTENSION_DEGREE]) -> Self::EF {
        SecureField::zero()
    }

    fn write_logup_frac(&mut self, _fraction: Fraction<Self::EF, Self::EF>) {
        self.open_fracs += 1;
    }

    fn finalize_logup_batched(&mut self, batching: &Vec<usize>) {
        assert_eq!(batching.len(), self.open_fracs);
        let last_batch = *batching.iter().max().expect("LogUp requires a fraction");
        for _ in 0..last_batch {
            self.next_extension_interaction_mask(INTERACTION_TRACE_IDX, [0]);
            self.constraint_count += 1;
        }
        self.next_extension_interaction_mask(INTERACTION_TRACE_IDX, [-1, 0]);
        self.constraint_count += 1;
        self.open_fracs = 0;
    }

    fn finalize_logup(&mut self) {
        let batches = (0..self.open_fracs).collect();
        self.finalize_logup_batched(&batches)
    }

    fn finalize_logup_in_pairs(&mut self) {
        let batches = (0..self.open_fracs).map(|index| index / 2).collect();
        self.finalize_logup_batched(&batches)
    }
}

/// Circuit-valued point evaluator for generated dynamic-relation components.
///
/// Masks are consumed in declaration order with offset validation, relation
/// tuples combine transcript-bound parameters looked up by name, and LogUp
/// reuses the shared proxy so native and circuit claimed sums follow one
/// constraint order.
struct CircuitPointEvaluator<'a> {
    program: &'a ComponentProgram,
    inputs: &'a CompositionInputs<'a>,
    column_index: Vec<usize>,
    accumulator: Rec,
    constraint_count: usize,
    error: Option<AirProgramError>,
    logup: CircuitLogup,
}

impl<'a> CircuitPointEvaluator<'a> {
    fn new(
        program: &'a ComponentProgram,
        inputs: &'a CompositionInputs<'a>,
        claimed_sum: &Rec,
        accumulator: Rec,
    ) -> Self {
        let column_size_inverse =
            BaseField::from_u32_unchecked(1_u32 << program.log_size).inverse();
        let cumsum_shift = claimed_sum.clone() * column_size_inverse;
        Self {
            program,
            inputs,
            column_index: vec![0; program.sampled_mask.len()],
            accumulator,
            constraint_count: 0,
            error: None,
            logup: CircuitLogup::new(INTERACTION_TRACE_IDX, cumsum_shift),
        }
    }

    fn finish(self) -> Result<Rec, AirProgramError> {
        let component = self.program.name;
        if let Some(error) = self.error {
            return Err(error);
        }
        if self.constraint_count != self.program.constraint_count {
            return Err(AirProgramError::DynamicConstraintCountMismatch {
                component,
                expected: self.program.constraint_count,
                actual: self.constraint_count,
            });
        }
        for (interaction, (&actual, columns)) in self
            .column_index
            .iter()
            .zip(self.program.sampled_mask.iter())
            .enumerate()
        {
            if actual != columns.len() {
                return Err(AirProgramError::ComponentMaskNotFullyConsumed {
                    component,
                    interaction,
                    expected: columns.len(),
                    actual,
                });
            }
        }
        Ok(self.accumulator)
    }

    fn read_mask<const N: usize>(
        &mut self,
        interaction: usize,
        offsets: [isize; N],
    ) -> Result<[Rec; N], AirProgramError> {
        let component = self.program.name;
        let column_index = self.column_index.get_mut(interaction).ok_or(
            AirProgramError::ComponentMaskInteractionMissing {
                component,
                interaction,
            },
        )?;
        let column = *column_index;
        *column_index += 1;
        let missing = || AirProgramError::ComponentMaskColumnMissing {
            component,
            interaction,
            column,
        };
        let expected = self.program.mask_offsets[interaction]
            .get(column)
            .ok_or_else(missing)?;
        if expected.as_slice() != offsets {
            return Err(AirProgramError::ComponentMaskOffsetMismatch {
                component,
                interaction,
                column,
                expected: expected.clone(),
                actual: offsets.to_vec(),
            });
        }
        let samples: &[usize; N] = self.program.sampled_mask[interaction]
            .get(column)
            .ok_or_else(missing)?
            .as_slice()
            .try_into()
            .map_err(|_| missing())?;
        Ok(samples.map(|sample| self.inputs.sampled_values[sample].clone()))
    }

    fn combine_named_relation(
        &self,
        relation: &'static str,
        values: &[Rec],
    ) -> Result<Rec, AirProgramError> {
        let descriptor = Relations::DESCRIPTORS
            .iter()
            .find(|descriptor| descriptor.name == relation)
            .ok_or_else(|| AirProgramError::RelationDescriptorMissing {
                name: relation.into(),
            })?;
        if values.len() > descriptor.size {
            return Err(AirProgramError::RelationArityExceeded {
                name: relation.into(),
                maximum: descriptor.size,
                actual: values.len(),
            });
        }
        let mut denominator = Rec::zero();
        for (index, value) in values.iter().enumerate() {
            let alpha_power = self.relation_parameter(format!("{relation}_alpha{index}"))?;
            denominator += value.clone() * alpha_power;
        }
        Ok(denominator - self.relation_parameter(format!("{relation}_z"))?)
    }

    fn relation_parameter(&self, name: String) -> Result<Rec, AirProgramError> {
        self.inputs
            .relation_parameters
            .get(&name)
            .cloned()
            .ok_or(AirProgramError::RelationParameterMissing { name })
    }
}

impl EvalAtRow for CircuitPointEvaluator<'_> {
    type F = Rec;
    type EF = Rec;

    fn next_interaction_mask<const N: usize>(
        &mut self,
        interaction: usize,
        offsets: [isize; N],
    ) -> [Self::F; N] {
        self.read_mask(interaction, offsets)
            .unwrap_or_else(|error| {
                self.error = Some(error);
                core::array::from_fn(|_| Rec::zero())
            })
    }

    fn add_constraint<G>(&mut self, constraint: G)
    where
        Self::EF: core::ops::Mul<G, Output = Self::EF> + From<G>,
    {
        self.constraint_count += 1;
        let constraint = Self::EF::from(constraint);
        let previous = <Rec as core::ops::Mul<Rec>>::mul(
            self.accumulator.clone(),
            self.inputs.random_coefficient.clone(),
        );
        let constraint =
            <Rec as core::ops::Mul<Rec>>::mul(self.inputs.denominator_inverse.clone(), constraint);
        self.accumulator = <Rec as core::ops::Add<Rec>>::add(previous, constraint);
    }

    fn combine_ef(values: [Self::F; SECURE_EXTENSION_DEGREE]) -> Self::EF {
        values
            .into_iter()
            .enumerate()
            .fold(Rec::zero(), |value, (index, limb)| {
                value + limb * secure_basis(index)
            })
    }

    crate::dynamic_logup::recursion_logup_proxy!();
}

impl DynamicRelationEvalAtRow for CircuitPointEvaluator<'_> {
    fn add_to_named_relation(
        &mut self,
        relation: &'static str,
        multiplicity: Self::EF,
        values: &[Self::F],
    ) {
        // An invalid term still enters LogUp so finalization sees every
        // fraction the component batches; `finish` reports the error.
        let denominator = self
            .combine_named_relation(relation, values)
            .unwrap_or_else(|error| {
                self.error = Some(error);
                Rec::one()
            });
        self.write_logup_frac(Fraction::new(multiplicity, denominator));
    }
}

fn secure_basis(index: usize) -> SecureField {
    SecureField::from_m31_array(core::array::from_fn(|limb| {
        BaseField::from(u32::from(limb == index))
    }))
}

/// Invalid fixed AIR profile, mask layout, or per-proof assignment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AirProgramError {
    ComponentLogSizeOutOfRange {
        component: &'static str,
        log_size: u32,
    },
    ComponentCountMismatch {
        expected: usize,
        actual: usize,
    },
    TraceLocationMissing {
        component: &'static str,
        interaction: usize,
    },
    TraceColumnCountMismatch {
        component: &'static str,
        interaction: usize,
        expected: usize,
        actual: usize,
    },
    ComponentPreprocessedLengthMismatch {
        component: &'static str,
        formal: usize,
        allocated: usize,
    },
    PreprocessedRegistryLengthMismatch {
        ids: usize,
        log_sizes: usize,
    },
    PreprocessedColumnOutOfRange {
        component: &'static str,
        column: usize,
    },
    PreprocessedLogSizeMismatch {
        component: &'static str,
        column: usize,
        expected: u32,
        actual: u32,
    },
    AirInstructionCountOverflow,
    CompositionSplitUnderflow {
        composition_log_degree_bound: u32,
    },
    MaxLogDegreeBoundOutOfRange {
        minimum: u32,
        actual: u32,
    },
    SampleCoordinateOutOfRange {
        tree: usize,
        column: usize,
        point: usize,
    },
    SamplePointOffsetConflict {
        sample: usize,
        expected: usize,
        actual: usize,
    },
    SamplePointOffsetMissing {
        sample: usize,
    },
    SampledValueCountMismatch {
        expected: usize,
        actual: usize,
    },
    ClaimedSumCountMismatch {
        expected: usize,
        actual: usize,
    },
    ComponentMaskInteractionMissing {
        component: &'static str,
        interaction: usize,
    },
    ComponentMaskColumnMissing {
        component: &'static str,
        interaction: usize,
        column: usize,
    },
    ComponentMaskOffsetMismatch {
        component: &'static str,
        interaction: usize,
        column: usize,
        expected: Vec<isize>,
        actual: Vec<isize>,
    },
    ComponentMaskNotFullyConsumed {
        component: &'static str,
        interaction: usize,
        expected: usize,
        actual: usize,
    },
    DynamicConstraintCountMismatch {
        component: &'static str,
        expected: usize,
        actual: usize,
    },
    RelationDescriptorMissing {
        name: String,
    },
    RelationArityExceeded {
        name: String,
        maximum: usize,
        actual: usize,
    },
    RelationParameterMissing {
        name: String,
    },
    Oods(OodsCircuitError),
    AirExpression(AirExpressionError),
}

impl From<OodsCircuitError> for AirProgramError {
    fn from(value: OodsCircuitError) -> Self {
        Self::Oods(value)
    }
}

impl From<AirExpressionError> for AirProgramError {
    fn from(value: AirExpressionError) -> Self {
        Self::AirExpression(value)
    }
}

impl fmt::Display for AirProgramError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for AirProgramError {}

//! Streaming VM AIR composition evaluation for recursion.
//!
//! The verifier visits macro-generated prover components in native composition
//! order and executes the dynamic-relation evaluator generated from the same
//! AIR declaration. [`crate::air_program`] owns the sample layout and circuit
//! evaluation; this module supplies the VM roster and the detached Poseidon2
//! component to it.

use std::collections::HashMap;

use air::relation_eval::DynamicRelationFrameworkEval;
use num_traits::Zero;
use prover::components::{
    COMPONENT_COUNT, COMPONENT_NAMES, Claim, ClaimedSum, ComponentVisitor, Components,
    DynamicRelationComponentVisitor,
};
use prover::relations::{PreProcessedTrace, RelationDescriptor, Relations};
use stwo::core::air::Components as CoreComponents;
use stwo::core::fields::qm31::SecureField;
use stwo_constraint_framework::{
    FrameworkComponent, FrameworkEval, PREPROCESSED_TRACE_IDX, TraceLocationAllocator,
};

use crate::air_program::{
    AirEvaluation, AirProgram, AirProgramError, ComponentProgram, CompositionInputs,
    MaskConsumptionRecorder, SampleCoordinate, validate_component_log_sizes,
};
use crate::oods_circuit::OodsPointCircuit;
use crate::recorder::Rec;

/// Number of VM component claims and interaction claimed sums.
pub const VM_AIR_COMPONENT_COUNT: usize = COMPONENT_COUNT;

/// The generated VM components at one fixed log-size profile.
pub struct VmRoster {
    component_log_sizes: [u32; VM_AIR_COMPONENT_COUNT],
}

/// Verifier-owned VM component program and exact STWO sample layout.
pub type VmAirProgram = AirProgram<VmRoster>;

impl VmAirProgram {
    /// Compiles one fixed component-log-size profile into a compact mask map.
    pub fn new(
        component_log_sizes: [u32; VM_AIR_COMPONENT_COUNT],
    ) -> Result<Self, AirProgramError> {
        Self::build(component_log_sizes, None)
    }

    /// Compiles a profile for an explicitly lifted PCS degree bound.
    pub fn new_with_max_log_degree_bound(
        component_log_sizes: [u32; VM_AIR_COMPONENT_COUNT],
        max_log_degree_bound: u32,
    ) -> Result<Self, AirProgramError> {
        Self::build(component_log_sizes, Some(max_log_degree_bound))
    }

    fn build(
        component_log_sizes: [u32; VM_AIR_COMPONENT_COUNT],
        requested_max_log_degree_bound: Option<u32>,
    ) -> Result<Self, AirProgramError> {
        validate_component_log_sizes(&COMPONENT_NAMES, &component_log_sizes)?;
        let preprocessed_ids = PreProcessedTrace::column_ids();
        let preprocessed_log_sizes = PreProcessedTrace::column_log_sizes();
        if preprocessed_ids.len() != preprocessed_log_sizes.len() {
            return Err(AirProgramError::PreprocessedRegistryLengthMismatch {
                ids: preprocessed_ids.len(),
                log_sizes: preprocessed_log_sizes.len(),
            });
        }
        let claim = Claim::from_component_log_sizes(component_log_sizes);
        let claimed_sums = zero_claimed_sums();
        let components = build_components(&claim, Relations::dummy(), &claimed_sums);

        let mut collector = ProgramCollector::default();
        components.visit_components(&claimed_sums, &mut collector);
        let programs = collector
            .components
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        if programs.len() != VM_AIR_COMPONENT_COUNT {
            return Err(AirProgramError::ComponentCountMismatch {
                expected: VM_AIR_COMPONENT_COUNT,
                actual: programs.len(),
            });
        }
        validate_preprocessed_log_sizes(&programs, &preprocessed_log_sizes)?;

        Self::compile(
            VmRoster {
                component_log_sizes,
            },
            programs,
            &CoreComponents {
                components: components.verifiers(),
                n_preprocessed_columns: preprocessed_ids.len(),
            },
            requested_max_log_degree_bound,
        )
    }

    /// Evaluates every VM component and the split-composition equality.
    pub fn evaluate(
        &self,
        sampled_values: &[Rec],
        claimed_sums: &[Rec],
        relation_parameters: &HashMap<String, Rec>,
        random_coefficient: Rec,
        oods_point: &OodsPointCircuit,
    ) -> Result<AirEvaluation, AirProgramError> {
        validate_relation_parameters(&Relations::DESCRIPTORS, relation_parameters)?;
        self.evaluate_composition(
            sampled_values,
            claimed_sums,
            relation_parameters,
            random_coefficient,
            oods_point,
            |inputs| {
                let claim = Claim::from_component_log_sizes(self.roster.component_log_sizes);
                let native_claimed_sums = zero_claimed_sums();
                let components = build_components(&claim, Relations::dummy(), &native_claimed_sums);
                let mut visitor = CircuitEvaluationVisitor {
                    programs: &self.components,
                    inputs,
                    accumulator: Ok(Rec::zero()),
                    visited: 0,
                };
                components.visit_dynamic_relation_components(&native_claimed_sums, &mut visitor);
                visitor.finish()
            },
        )
    }
}

/// The detached Poseidon2 component alone.
pub struct Poseidon2Roster;

/// Verifier-owned composition program for the detached Poseidon2 AIR.
pub type Poseidon2AirProgram = AirProgram<Poseidon2Roster>;

impl Poseidon2AirProgram {
    /// Compiles the direct DSL component at its frozen segment capacity.
    pub fn new(log_size: u32) -> Result<Self, AirProgramError> {
        const NAME: &str = "poseidon2";
        validate_component_log_sizes(&[NAME], &[log_size])?;
        let component = poseidon2_component(log_size);
        let recorder = (*component).evaluate(MaskConsumptionRecorder::default());
        let program = ComponentProgram::compile(NAME, &component, recorder)?;
        Self::compile(
            Poseidon2Roster,
            vec![program],
            &CoreComponents {
                components: vec![&component],
                n_preprocessed_columns: 0,
            },
            None,
        )
    }

    /// Evaluates the detached AIR and its split-composition equality.
    pub fn evaluate(
        &self,
        sampled_values: &[Rec],
        claimed_sum: Rec,
        relation_parameters: &HashMap<String, Rec>,
        random_coefficient: Rec,
        oods_point: &OodsPointCircuit,
    ) -> Result<AirEvaluation, AirProgramError> {
        validate_relation_parameters(&Relations::DESCRIPTORS, relation_parameters)?;
        self.evaluate_composition(
            sampled_values,
            core::slice::from_ref(&claimed_sum),
            relation_parameters,
            random_coefficient,
            oods_point,
            |inputs| {
                let program = &self.components[0];
                program.accumulate_dynamic(
                    &*poseidon2_component(program.log_size),
                    inputs,
                    &claimed_sum,
                    Rec::zero(),
                )
            },
        )
    }
}

fn poseidon2_component(log_size: u32) -> FrameworkComponent<air::poseidon2::component::air::Eval> {
    let mut allocator = TraceLocationAllocator::default();
    air::poseidon2::component::air::Component::new(
        &mut allocator,
        air::poseidon2::component::air::Eval {
            log_size,
            relations: Relations::dummy(),
        },
        SecureField::zero(),
    )
}

fn zero_claimed_sums() -> ClaimedSum {
    ClaimedSum::from_component_values([SecureField::zero(); VM_AIR_COMPONENT_COUNT])
}

pub(crate) fn build_components(
    claim: &Claim,
    relations: Relations,
    claimed_sums: &ClaimedSum,
) -> Components {
    let ids = PreProcessedTrace::column_ids();
    let mut allocator = TraceLocationAllocator::new_with_preprocessed_columns(&ids);
    Components::new(claim, &mut allocator, relations, claimed_sums)
}

#[derive(Default)]
struct ProgramCollector {
    components: Vec<Result<ComponentProgram<SampleCoordinate>, AirProgramError>>,
}

impl ComponentVisitor for ProgramCollector {
    fn visit<E: FrameworkEval>(
        &mut self,
        component: &FrameworkComponent<E>,
        _claimed_sum: SecureField,
    ) {
        let recorder = (**component).evaluate(MaskConsumptionRecorder::default());
        let name = COMPONENT_NAMES[self.components.len()];
        self.components
            .push(ComponentProgram::compile(name, component, recorder));
    }
}

fn validate_preprocessed_log_sizes(
    components: &[ComponentProgram<SampleCoordinate>],
    preprocessed_log_sizes: &[u32],
) -> Result<(), AirProgramError> {
    for program in components {
        let component = program.name;
        for &SampleCoordinate { column, .. } in program.sampled_mask[PREPROCESSED_TRACE_IDX]
            .iter()
            .flatten()
        {
            let expected = *preprocessed_log_sizes
                .get(column)
                .ok_or(AirProgramError::PreprocessedColumnOutOfRange { component, column })?;
            if program.log_size != expected {
                return Err(AirProgramError::PreprocessedLogSizeMismatch {
                    component,
                    column,
                    expected,
                    actual: program.log_size,
                });
            }
        }
    }
    Ok(())
}

fn validate_relation_parameters(
    descriptors: &[RelationDescriptor],
    parameters: &HashMap<String, Rec>,
) -> Result<(), AirProgramError> {
    for descriptor in descriptors {
        require_relation_parameter(parameters, &format!("{}_z", descriptor.name))?;
        for index in 0..descriptor.size {
            require_relation_parameter(parameters, &format!("{}_alpha{index}", descriptor.name))?;
        }
    }
    Ok(())
}

fn require_relation_parameter(
    parameters: &HashMap<String, Rec>,
    name: &str,
) -> Result<(), AirProgramError> {
    if parameters.contains_key(name) {
        Ok(())
    } else {
        Err(AirProgramError::RelationParameterMissing { name: name.into() })
    }
}

struct CircuitEvaluationVisitor<'a> {
    programs: &'a [ComponentProgram],
    inputs: &'a CompositionInputs<'a>,
    accumulator: Result<Rec, AirProgramError>,
    visited: usize,
}

impl CircuitEvaluationVisitor<'_> {
    fn finish(self) -> Result<Rec, AirProgramError> {
        if self.visited != self.programs.len() {
            return Err(AirProgramError::ComponentCountMismatch {
                expected: self.programs.len(),
                actual: self.visited,
            });
        }
        self.accumulator
    }
}

impl DynamicRelationComponentVisitor for CircuitEvaluationVisitor<'_> {
    fn visit<E>(&mut self, component: &FrameworkComponent<E>, _claimed_sum: SecureField)
    where
        E: FrameworkEval + DynamicRelationFrameworkEval,
    {
        let index = self.visited;
        self.visited += 1;
        // `finish` rejects a visit beyond the compiled roster.
        let (Some(program), Ok(accumulator)) = (self.programs.get(index), &self.accumulator) else {
            return;
        };
        self.accumulator = program.accumulate_dynamic(
            &**component,
            self.inputs,
            &self.inputs.claimed_sums[index],
            accumulator.clone(),
        );
    }
}

#[cfg(test)]
mod tests {
    use num_traits::One;
    use prover::poseidon2_channel::Poseidon2M31Channel;
    use stwo::core::channel::Channel;
    use stwo::core::circle::CirclePoint;
    use stwo::core::fields::m31::{BaseField, M31};
    use stwo::core::verifier::COMPOSITION_LOG_SPLIT;

    use super::*;
    use crate::air_program::COMPOSITION_SAMPLE_COUNT;
    use crate::air_relation_parameters::{RelationChallengeCircuit, bind_relation_parameters};
    use crate::oods_circuit::oods_point_from_seed;
    use crate::recorder::CircuitBuilder;
    use crate::test_fixtures::inflate_samples;

    fn component_log_sizes() -> [u32; VM_AIR_COMPONENT_COUNT] {
        core::array::from_fn(|index| match COMPONENT_NAMES[index] {
            "bitwise" => 18,
            "range_check_20" | "range_check_8_8_4" => 20,
            "range_check_8_11" => 19,
            "range_check_8_8" => 16,
            "range_check_m31" => 15,
            _ => 6,
        })
    }

    fn relation_parameters() -> HashMap<String, Rec> {
        let mut channel = Poseidon2M31Channel::default();
        let challenges = Relations::DESCRIPTORS
            .iter()
            .map(|_| {
                let [z, alpha] = channel
                    .draw_secure_felts(2)
                    .try_into()
                    .expect("each relation draw has z and alpha");
                RelationChallengeCircuit::new(
                    z.to_m31_array()
                        .into_iter()
                        .chain(alpha.to_m31_array())
                        .map(Rec::from)
                        .collect::<Vec<_>>()
                        .try_into()
                        .expect("two secure values have eight limbs"),
                )
            })
            .collect::<Vec<_>>();
        bind_relation_parameters(&Relations::DESCRIPTORS, &challenges)
            .expect("the generated registry owns every native draw")
    }

    #[test]
    fn generated_component_order_is_preserved() {
        let program = VmAirProgram::new(component_log_sizes()).expect("fixture profile is valid");
        assert_eq!(
            program.component_names().collect::<Vec<_>>(),
            COMPONENT_NAMES
        );
    }

    #[test]
    fn sample_layout_has_four_commitment_trees() {
        let program = VmAirProgram::new(component_log_sizes()).expect("fixture profile is valid");
        assert_eq!(
            program
                .sample_coordinates()
                .iter()
                .map(|coordinate| coordinate.tree)
                .max(),
            Some(3)
        );
    }

    #[test]
    fn sample_point_offsets_match_stwo_mask_geometry() {
        let log_sizes = component_log_sizes();
        let claim = Claim::from_component_log_sizes(log_sizes);
        let components = build_components(&claim, Relations::dummy(), &zero_claimed_sums());
        let core_components = CoreComponents {
            components: components.verifiers(),
            n_preprocessed_columns: PreProcessedTrace::column_ids().len(),
        };
        let program = VmAirProgram::new(log_sizes).expect("fixture profile is valid");
        let seed = SecureField::from_m31_array([
            M31::from(11),
            M31::from(13),
            M31::from(17),
            M31::from(19),
        ]);
        let oods = oods_point_from_seed(Rec::from(seed)).expect("fixture seed maps to the circle");
        let point = CirclePoint {
            x: oods.x.value(),
            y: oods.y.value(),
        };
        let mut native = core_components.mask_points(point, program.max_log_degree_bound(), false);
        native.push(vec![vec![point]; COMPOSITION_SAMPLE_COUNT]);
        let native = native
            .iter()
            .flatten()
            .flatten()
            .copied()
            .collect::<Vec<_>>();
        let reconstructed = program
            .sample_point_offsets()
            .iter()
            .map(|offset| point + offset.to_point().into_ef())
            .collect::<Vec<_>>();
        assert_eq!(reconstructed, native);
    }

    #[test]
    fn default_degree_bound_matches_stwo_split_composition_geometry() {
        let log_sizes = component_log_sizes();
        let claim = Claim::from_component_log_sizes(log_sizes);
        let components = build_components(&claim, Relations::dummy(), &zero_claimed_sums());
        let core_components = CoreComponents {
            components: components.verifiers(),
            n_preprocessed_columns: PreProcessedTrace::column_ids().len(),
        };
        let program = VmAirProgram::new(log_sizes).expect("fixture profile is valid");
        assert_eq!(
            program.max_log_degree_bound(),
            core_components.composition_log_degree_bound() - COMPOSITION_LOG_SPLIT
        );
    }

    #[test]
    fn explicit_lifting_bound_controls_composition_column_degrees() {
        let baseline = VmAirProgram::new(component_log_sizes()).expect("fixture profile is valid");
        let lifted = VmAirProgram::new_with_max_log_degree_bound(
            component_log_sizes(),
            baseline.max_log_degree_bound() + 1,
        )
        .expect("one extra lifting bit is supported");
        assert_eq!(
            lifted.column_log_sizes().last(),
            Some(&vec![
                baseline.max_log_degree_bound() + 1;
                COMPOSITION_SAMPLE_COUNT
            ])
        );
    }

    #[test]
    fn degree_bound_below_the_split_composition_minimum_is_rejected() {
        let baseline = VmAirProgram::new(component_log_sizes()).expect("fixture profile is valid");
        assert_eq!(
            VmAirProgram::new_with_max_log_degree_bound(
                component_log_sizes(),
                baseline.max_log_degree_bound() - 1,
            )
            .map(|_| ()),
            Err(AirProgramError::MaxLogDegreeBoundOutOfRange {
                minimum: baseline.max_log_degree_bound(),
                actual: baseline.max_log_degree_bound() - 1,
            })
        );
    }

    #[test]
    fn lookup_component_cannot_select_a_false_preprocessed_size() {
        let mut log_sizes = component_log_sizes();
        let bitwise = COMPONENT_NAMES
            .iter()
            .position(|name| *name == "bitwise")
            .expect("bitwise is a generated lookup component");
        log_sizes[bitwise] -= 1;
        assert!(matches!(
            VmAirProgram::new(log_sizes),
            Err(AirProgramError::PreprocessedLogSizeMismatch { component, .. })
                if component == COMPONENT_NAMES[bitwise]
        ));
    }

    #[test]
    fn dynamic_vm_composition_matches_stwo_point_evaluation() {
        let log_sizes = component_log_sizes();
        let program = VmAirProgram::new(log_sizes).expect("fixture profile is valid");
        let mut native_channel = Poseidon2M31Channel::default();
        let relations = Relations::draw(&mut native_channel);
        let claimed_sum_values = core::array::from_fn(|index| {
            SecureField::from_m31_array([
                M31::from(index as u32 + 2),
                M31::from(index as u32 + 3),
                M31::from(index as u32 + 4),
                M31::from(index as u32 + 5),
            ])
        });
        let claimed_sums = ClaimedSum::from_component_values(claimed_sum_values);
        let components = build_components(
            &Claim::from_component_log_sizes(log_sizes),
            relations,
            &claimed_sums,
        );
        let core_components = CoreComponents {
            components: components.verifiers(),
            n_preprocessed_columns: PreProcessedTrace::column_ids().len(),
        };
        let seed = SecureField::from_m31_array([
            M31::from(31),
            M31::from(37),
            M31::from(41),
            M31::from(43),
        ]);
        let oods = oods_point_from_seed(Rec::from(seed)).expect("fixture seed maps to the circle");
        let native_point = CirclePoint {
            x: oods.x.value(),
            y: oods.y.value(),
        };
        let random_coefficient = SecureField::from_m31_array([
            M31::from(47),
            M31::from(53),
            M31::from(59),
            M31::from(61),
        ]);
        let flat_samples = (0..program.sample_coordinates().len())
            .map(|index| {
                SecureField::from_m31_array([
                    M31::from(index as u32 + 2),
                    M31::from(index as u32 + 3),
                    M31::from(index as u32 + 5),
                    M31::from(index as u32 + 7),
                ])
            })
            .collect::<Vec<_>>();
        let native_samples = inflate_samples(program.sample_coordinates(), &flat_samples);
        let native = core_components.eval_composition_polynomial_at_point(
            native_point,
            &native_samples,
            random_coefficient,
            program.max_log_degree_bound(),
        );

        let mut builder = CircuitBuilder::default();
        let sampled_inputs = flat_samples
            .iter()
            .map(|&value| builder.input(value).1)
            .collect::<Vec<_>>();
        let claimed_sum_inputs = claimed_sum_values
            .iter()
            .map(|&value| builder.input(value).1)
            .collect::<Vec<_>>();
        let random_input = builder.input(random_coefficient).1;
        let actual = program
            .evaluate(
                &sampled_inputs,
                &claimed_sum_inputs,
                &relation_parameters(),
                random_input,
                &oods,
            )
            .expect("complete streaming inputs evaluate");
        assert_eq!(actual.air_value.value(), native);
    }

    #[test]
    fn missing_relation_power_is_rejected_before_streaming() {
        let program = VmAirProgram::new(component_log_sizes()).expect("fixture profile is valid");
        let mut parameters = relation_parameters();
        parameters.remove("memory_access_alpha6");
        let sampled_values = vec![Rec::zero(); program.sample_coordinates().len()];
        let claimed_sums = vec![Rec::zero(); VM_AIR_COMPONENT_COUNT];
        let oods = oods_point_from_seed(Rec::from(BaseField::from(3)))
            .expect("fixture seed maps to the circle");
        assert!(matches!(
            program.evaluate(
                &sampled_values,
                &claimed_sums,
                &parameters,
                Rec::one(),
                &oods,
            ),
            Err(AirProgramError::RelationParameterMissing { name })
                if name == "memory_access_alpha6"
        ));
    }

    #[test]
    fn dynamic_evaluator_rejects_mask_offset_drift() {
        let mut program =
            VmAirProgram::new(component_log_sizes()).expect("fixture profile is valid");
        program.components[0].mask_offsets[1][0][0] = 1;
        let sampled_values = vec![Rec::zero(); program.sample_coordinates().len()];
        let claimed_sums = vec![Rec::zero(); VM_AIR_COMPONENT_COUNT];
        let oods = oods_point_from_seed(Rec::from(BaseField::from(3)))
            .expect("fixture seed maps to the circle");
        assert!(matches!(
            program.evaluate(
                &sampled_values,
                &claimed_sums,
                &relation_parameters(),
                Rec::one(),
                &oods,
            ),
            Err(AirProgramError::ComponentMaskOffsetMismatch { component, .. })
                if component == COMPONENT_NAMES[0]
        ));
    }

    #[test]
    fn dynamic_evaluator_rejects_constraint_count_drift() {
        let mut program =
            VmAirProgram::new(component_log_sizes()).expect("fixture profile is valid");
        program.components[0].constraint_count += 1;
        let sampled_values = vec![Rec::zero(); program.sample_coordinates().len()];
        let claimed_sums = vec![Rec::zero(); VM_AIR_COMPONENT_COUNT];
        let oods = oods_point_from_seed(Rec::from(BaseField::from(3)))
            .expect("fixture seed maps to the circle");
        assert!(matches!(
            program.evaluate(
                &sampled_values,
                &claimed_sums,
                &relation_parameters(),
                Rec::one(),
                &oods,
            ),
            Err(AirProgramError::DynamicConstraintCountMismatch { component, .. })
                if component == COMPONENT_NAMES[0]
        ));
    }

    #[test]
    fn detached_poseidon2_program_has_frozen_dimensions() {
        let program = Poseidon2AirProgram::new(11).expect("Poseidon2 profile is valid");
        assert_eq!(
            (
                program.column_log_sizes().iter().flatten().count(),
                program.sample_coordinates().len(),
                program.air_instruction_count(),
                program.max_log_degree_bound(),
            ),
            (461, 465, 432, 11),
        );
    }
}

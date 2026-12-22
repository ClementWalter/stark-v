//! Recursion AIR self-program: the universal roster evaluated as one circuit.
//!
//! This is the recursion analogue of [`super::vm_air_program::VmAirProgram`]:
//! the fixed metadata that maps STWO's flat sampled-value order back to every
//! universal component mask, plus the streaming evaluation that recomputes the
//! universal AIR's composition value from sampled values, claimed sums, and
//! transcript-bound relation parameters. A recursion lane's composition check
//! lowers this evaluation into the shared arithmetic tables, so the metadata
//! here also sizes those tables.
//!
//! The circuit path compiles each macro-generated component once through
//! `ExprEvaluator` using the same `FrameworkEval::evaluate` implementation
//! that drives proving. It then replays the resulting formal expression
//! program over circuit wires via [`super::air_expression_circuit`], avoiding
//! any separately transcribed constraint system.

use std::collections::HashMap;

use num_traits::Zero;
use stwo::core::fields::m31::BaseField;
use stwo::core::fields::qm31::SecureField;
use stwo::core::pcs::{TreeSubspan, TreeVec};
use stwo::prover::ComponentProver;
use stwo::prover::backend::Column;
use stwo::prover::backend::simd::SimdBackend;
use stwo::prover::poly::BitReversedOrder;
use stwo::prover::poly::circle::CircleEvaluation;
use stwo_constraint_framework::expr::degree::NamedExprs;
use stwo_constraint_framework::expr::{BaseExpr, ColumnExpr, ExprEvaluator};
use stwo_constraint_framework::preprocessed_columns::PreProcessedColumnId;
use stwo_constraint_framework::{
    FrameworkComponent, FrameworkEval, PREPROCESSED_TRACE_IDX, TraceLocationAllocator,
    assert_constraints_on_trace,
};

/// Measures constraints with verifier preprocessing treated as degree-one columns.
///
/// Named preprocessing expressions are otherwise unresolved by `ExprEvaluator`,
/// which would understate products that combine fixed columns with witness data.
pub(crate) fn constraint_degree_bounds_with_preprocessed(
    expressions: &ExprEvaluator,
    preprocessed: &[PreProcessedColumnId],
) -> Vec<usize> {
    let mut base_expressions = expressions.intermediates.clone();
    for (index, id) in preprocessed.iter().enumerate() {
        base_expressions.insert(
            id.id.clone(),
            BaseExpr::Col(ColumnExpr::from((PREPROCESSED_TRACE_IDX, index, 0))),
        );
    }
    let named_expressions =
        NamedExprs::new(base_expressions, expressions.ext_intermediates.clone());
    expressions
        .constraints
        .iter()
        .map(|constraint| constraint.degree_bound(&named_expressions))
        .collect()
}

use super::air_expression_circuit::{
    AirExpressionInputs, accumulate_air_constraints, evaluate_air_expressions,
};
use super::air_program::{
    AirEvaluation, AirProgram, AirProgramError, ComponentProgram, CompositionInputs,
    MaskConsumptionRecorder, SampleCoordinate, validate_component_log_sizes,
};
use super::roster::{
    PerComponent, UNIVERSAL_COMPONENT_COUNT, UNIVERSAL_COMPONENT_NAMES, UniversalComponentLogSizes,
};
use super::oods_circuit::OodsPointCircuit;
use super::universal_relations::UniversalRelations;
use super::wire::ProofKind;
use crate::recorder::Rec;

/// Number of split-composition coordinate samples appended by STWO.
pub const COMPOSITION_SAMPLE_COUNT: usize = 2 * SECURE_EXTENSION_DEGREE;

/// Every preprocessed column the universal roster reads, in first-use order.
///
/// The allocator auto-registers columns as components ask for them, so
/// running the roster once over a dynamic allocator yields the canonical
/// preprocessed layout the program and the universal preprocessing commit
/// against. The list is deterministic: component order is fixed and every
/// component reads its own columns in declaration order.
pub fn universal_preprocessed_column_ids(
    log_sizes: &UniversalComponentLogSizes,
) -> Vec<PreProcessedColumnId> {
    let relations = UniversalRelations::dummy();
    let mut allocator = TraceLocationAllocator::default();
    let mut collector = RosterCollector::default();
    collector.push_all(
        &mut allocator,
        &relations,
        ProofKind::SegmentLeaf,
        log_sizes,
        &PerComponent::default(),
    );
    allocator.preprocessed_columns().clone()
}

/// Evaluates every universal component row against one assembled trace.
///
/// This is the direct witness-acceptance gate used before recursive proving:
/// each macro-generated evaluator receives its allocator-selected columns and
/// its own claimed sum, including the shared preprocessing registry.
pub fn assert_universal_constraints(
    traces: &TreeVec<Vec<CircleEvaluation<SimdBackend, BaseField, BitReversedOrder>>>,
    preprocessing_ids: &[PreProcessedColumnId],
    relations: &UniversalRelations,
    proof_kind: ProofKind,
    log_sizes: &UniversalComponentLogSizes,
    claimed_sums: &PerComponent<SecureField>,
) -> usize {
    let cpu_traces = TreeVec::new(
        traces
            .iter()
            .map(|tree| {
                tree.iter()
                    .map(|column| column.values.to_cpu())
                    .collect::<Vec<_>>()
            })
            .collect(),
    );
    let mut allocator = TraceLocationAllocator::new_with_preprocessed_columns(preprocessing_ids);
    let mut collector = RosterCollector::default();
    collector.push_all(
        &mut allocator,
        relations,
        proof_kind,
        log_sizes,
        claimed_sums,
    );
    for (name, checker) in UNIVERSAL_COMPONENT_NAMES
        .iter()
        .zip(&collector.constraint_checkers)
    {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            checker.assert_constraints(&cpu_traces);
        }))
        .is_err()
        {
            panic!("universal component {name} rejected the assembled trace");
        }
    }
    collector.constraint_checkers.len()
}

/// One canonical universal roster instantiated for native proving or verification.
pub(crate) struct UniversalComponents {
    components: Vec<Box<dyn UniversalComponent>>,
}

impl UniversalComponents {
    pub(crate) fn provers(&self) -> Vec<&dyn ComponentProver<SimdBackend>> {
        self.components
            .iter()
            .map(|component| component.as_prover())
            .collect()
    }

    pub(crate) fn verifiers(&self) -> Vec<&dyn stwo::core::air::Component> {
        self.components
            .iter()
            .map(|component| component.as_verifier())
            .collect()
    }
}

/// Instantiates the same generated roster used by self-evaluation and direct checks.
pub(crate) fn universal_components(
    preprocessing_ids: &[PreProcessedColumnId],
    relations: &UniversalRelations,
    proof_kind: ProofKind,
    log_sizes: &UniversalComponentLogSizes,
    claimed_sums: &PerComponent<SecureField>,
) -> UniversalComponents {
    let mut allocator = TraceLocationAllocator::new_with_preprocessed_columns(preprocessing_ids);
    let mut collector = RosterCollector::default();
    collector.push_all(
        &mut allocator,
        relations,
        proof_kind,
        log_sizes,
        claimed_sums,
    );
    UniversalComponents {
        components: collector.component_refs,
    }
}

/// How one component's composition contribution is evaluated over wires.
///
/// Every standard protocol component compiles to a formal expression program
/// once. The Poseidon2 permutation nests its round expressions without shared
/// intermediates, which makes that forest exponential, so it is evaluated
/// through its macro-generated dynamic-relation evaluator instead — the same
/// seam the VM composition circuit uses.
enum ComponentEvaluation {
    Expressions {
        expressions: Box<ExprEvaluator>,
        column_variables: HashMap<(usize, usize), usize>,
    },
    Poseidon2(Box<air::poseidon2::component::air::Eval>),
}

/// The universal components at one fixed log-size profile.
pub struct UniversalRoster {
    component_log_sizes: UniversalComponentLogSizes,
    evaluations: Vec<ComponentEvaluation>,
}

/// Verifier-owned universal component program and exact STWO sample layout.
pub type RecursionAirProgram = AirProgram<UniversalRoster>;

impl RecursionAirProgram {
    /// Compiles one fixed universal log-size profile into a compact mask map.
    ///
    /// The proof kind only enters the compiled expressions as a public
    /// constant, so the mask layout, constraint counts, and degree bounds are
    /// identical for every mode; the mode only changes constant values inside
    /// the expression forests. [`Self::new_with_kind`] fixes which child's
    /// forests a recursion lane replays.
    pub fn new(
        component_log_sizes: UniversalComponentLogSizes,
        preprocessed_ids: &[PreProcessedColumnId],
    ) -> Result<Self, AirProgramError> {
        Self::build(
            component_log_sizes,
            preprocessed_ids,
            ProofKind::SegmentLeaf,
            None,
        )
    }

    /// Compiles the profile whose expression forests carry one child mode's
    /// public proof-kind constants.
    pub fn new_with_kind(
        component_log_sizes: UniversalComponentLogSizes,
        preprocessed_ids: &[PreProcessedColumnId],
        proof_kind: ProofKind,
    ) -> Result<Self, AirProgramError> {
        Self::build(component_log_sizes, preprocessed_ids, proof_kind, None)
    }

    /// Compiles a profile for an explicitly lifted PCS degree bound.
    pub fn new_with_max_log_degree_bound(
        component_log_sizes: UniversalComponentLogSizes,
        preprocessed_ids: &[PreProcessedColumnId],
        max_log_degree_bound: u32,
    ) -> Result<Self, AirProgramError> {
        Self::build(
            component_log_sizes,
            preprocessed_ids,
            ProofKind::SegmentLeaf,
            Some(max_log_degree_bound),
        )
    }

    fn build(
        component_log_sizes: UniversalComponentLogSizes,
        preprocessed_ids: &[PreProcessedColumnId],
        proof_kind: ProofKind,
        requested_max_log_degree_bound: Option<u32>,
    ) -> Result<Self, AirProgramError> {
        validate_component_log_sizes(&UNIVERSAL_COMPONENT_NAMES, &component_log_sizes)?;
        let relations = UniversalRelations::dummy();
        let mut allocator = TraceLocationAllocator::new_with_preprocessed_columns(preprocessed_ids);
        let mut collector = RosterCollector::default();
        collector.push_all(
            &mut allocator,
            &relations,
            proof_kind,
            &component_log_sizes,
            &PerComponent::default(),
        );
        if collector.components.len() != UNIVERSAL_COMPONENT_COUNT {
            return Err(AirProgramError::ComponentCountMismatch {
                expected: UNIVERSAL_COMPONENT_COUNT,
                actual: collector.components.len(),
            });
        }

        Self::compile(
            UniversalRoster {
                component_log_sizes,
                evaluations: collector.evaluations,
            },
            collector.components,
            &stwo::core::air::Components {
                components: collector
                    .component_refs
                    .iter()
                    .map(|component| component.as_verifier())
                    .collect(),
                n_preprocessed_columns: preprocessed_ids.len(),
            },
            requested_max_log_degree_bound,
        )
    }

    pub const fn component_log_sizes(&self) -> &UniversalComponentLogSizes {
        &self.roster.component_log_sizes
    }

    /// Evaluates every universal component and the split-composition equality.
    pub fn evaluate(
        &self,
        sampled_values: &[Rec],
        claimed_sums: &[Rec],
        relation_parameters: &HashMap<String, Rec>,
        random_coefficient: Rec,
        oods_point: &OodsPointCircuit,
    ) -> Result<AirEvaluation, AirProgramError> {
        self.evaluate_composition(
            sampled_values,
            claimed_sums,
            relation_parameters,
            random_coefficient,
            oods_point,
            |inputs| {
                self.components
                    .iter()
                    .zip(&self.roster.evaluations)
                    .zip(claimed_sums)
                    .try_fold(
                        Rec::zero(),
                        |accumulator, ((component, evaluation), claimed_sum)| {
                            evaluation.accumulate(component, inputs, claimed_sum, accumulator)
                        },
                    )
            },
        )
    }
}

impl ComponentEvaluation {
    /// Folds one component's constraints into the composition accumulator.
    fn accumulate(
        &self,
        component: &ComponentProgram,
        inputs: &CompositionInputs<'_>,
        claimed_sum: &Rec,
        accumulator: Rec,
    ) -> Result<Rec, AirProgramError> {
        match self {
            Self::Expressions {
                expressions,
                column_variables,
            } => {
                let constraints = evaluate_air_expressions(
                    expressions,
                    &expression_inputs(component, column_variables, inputs, claimed_sum),
                )?;
                Ok(accumulate_air_constraints(
                    accumulator,
                    inputs.random_coefficient.clone(),
                    inputs.denominator_inverse.clone(),
                    constraints,
                ))
            }
            Self::Poseidon2(eval) => {
                component.accumulate_dynamic(&**eval, inputs, claimed_sum, accumulator)
            }
        }
    }
}

/// Assigns circuit wires to every formal variable of a component's compiled
/// expression program.
fn expression_inputs(
    component: &ComponentProgram,
    column_variables: &HashMap<(usize, usize), usize>,
    inputs: &CompositionInputs<'_>,
    claimed_sum: &Rec,
) -> AirExpressionInputs {
    let mut columns = HashMap::new();
    for (&(interaction, variable), &tree_column) in column_variables {
        for (point, offset) in component.mask_offsets[interaction][tree_column]
            .iter()
            .copied()
            .enumerate()
        {
            let sample = component.sampled_mask[interaction][tree_column][point];
            columns.insert(
                (interaction, variable, offset),
                inputs.sampled_values[sample].clone(),
            );
        }
    }

    let mut base_parameters = HashMap::new();
    for (position, column_id) in component.preprocessed_column_ids.iter().enumerate() {
        let sample = component.sampled_mask[PREPROCESSED_TRACE_IDX][position][0];
        base_parameters.insert(column_id.id.clone(), inputs.sampled_values[sample].clone());
    }
    base_parameters.insert(
        "column_size".to_owned(),
        Rec::from(BaseField::from_u32_unchecked(1_u32 << component.log_size)),
    );

    let mut extension_parameters = inputs.relation_parameters.clone();
    extension_parameters.insert("claimed_sum".to_owned(), claimed_sum.clone());

    AirExpressionInputs {
        columns,
        base_parameters,
        extension_parameters,
    }
}

#[derive(Default)]
struct RosterCollector {
    components: Vec<ComponentProgram<SampleCoordinate>>,
    evaluations: Vec<ComponentEvaluation>,
    component_refs: Vec<Box<dyn UniversalComponent>>,
    constraint_checkers: Vec<Box<dyn UniversalConstraintChecker>>,
}

trait UniversalComponent {
    fn as_prover(&self) -> &dyn ComponentProver<SimdBackend>;
    fn as_verifier(&self) -> &dyn stwo::core::air::Component;
}

impl<T> UniversalComponent for T
where
    T: ComponentProver<SimdBackend> + 'static,
{
    fn as_prover(&self) -> &dyn ComponentProver<SimdBackend> {
        self
    }

    fn as_verifier(&self) -> &dyn stwo::core::air::Component {
        self
    }
}

trait UniversalConstraintChecker {
    fn assert_constraints(&self, trace: &TreeVec<Vec<Vec<BaseField>>>);
}

struct FrameworkConstraintChecker<E> {
    eval: E,
    trace_locations: Vec<TreeSubspan>,
    preprocessed_column_indices: Vec<usize>,
    claimed_sum: SecureField,
}

impl<E: FrameworkEval + Sync> UniversalConstraintChecker for FrameworkConstraintChecker<E> {
    fn assert_constraints(&self, trace: &TreeVec<Vec<Vec<BaseField>>>) {
        let mut component_trace = trace.sub_tree(&self.trace_locations);
        component_trace[PREPROCESSED_TRACE_IDX] = self
            .preprocessed_column_indices
            .iter()
            .map(|index| &trace[PREPROCESSED_TRACE_IDX][*index])
            .collect();
        assert_constraints_on_trace(
            &component_trace,
            self.eval.log_size(),
            |evaluator| {
                self.eval.evaluate(evaluator);
            },
            self.claimed_sum,
        );
    }
}

impl RosterCollector {
    fn compile<E: FrameworkEval + Clone + Sync + 'static>(
        &mut self,
        name: &'static str,
        evaluation: ComponentEvaluation,
        component: FrameworkComponent<E>,
        recorder: MaskConsumptionRecorder,
        checker_eval: E,
    ) {
        self.components.push(
            ComponentProgram::compile(name, &component, recorder)
                .unwrap_or_else(|error| panic!("universal component {name}: {error}")),
        );
        self.evaluations.push(evaluation);
        self.constraint_checkers
            .push(Box::new(FrameworkConstraintChecker {
                eval: checker_eval,
                trace_locations: component.trace_locations().to_vec(),
                preprocessed_column_indices: component.preprocessed_column_indices().to_vec(),
                claimed_sum: component.claimed_sum(),
            }));
        self.component_refs.push(Box::new(component));
    }

    fn push<E: FrameworkEval + Clone + Sync + 'static>(
        &mut self,
        allocator: &mut TraceLocationAllocator,
        name: &'static str,
        claimed_sum: SecureField,
        eval: E,
    ) {
        let checker_eval = eval.clone();
        let component = FrameworkComponent::new(allocator, eval, claimed_sum);
        let recorder = (*component).evaluate(MaskConsumptionRecorder::default());
        let expressions = (*component).evaluate(ExprEvaluator::new());
        let max_degree = constraint_degree_bounds_with_preprocessed(
            &expressions,
            &recorder.preprocessed_columns,
        )
        .into_iter()
        .max()
        .unwrap_or(0);
        let constraint_log_degree_offset = component
            .max_constraint_log_degree_bound()
            .checked_sub(component.log_size())
            .expect("component constraint domain contains its trace domain");
        let max_supported_degree = 1_usize
            .checked_shl(constraint_log_degree_offset + 1)
            .unwrap_or(usize::MAX)
            .saturating_sub(1);
        assert!(
            max_degree <= max_supported_degree,
            "component {name} has constraint degree {max_degree}, exceeding degree {max_supported_degree} supported by its framework bound"
        );
        let mut column_variables = HashMap::new();
        let mut per_interaction: HashMap<usize, usize> = HashMap::new();
        for (variable, (interaction, _offsets)) in recorder.consumption.iter().enumerate() {
            let column = per_interaction.entry(*interaction).or_insert(0);
            column_variables.insert((*interaction, variable), *column);
            *column += 1;
        }
        self.compile(
            name,
            ComponentEvaluation::Expressions {
                expressions: Box::new(expressions),
                column_variables,
            },
            component,
            recorder,
            checker_eval,
        );
    }

    /// The poseidon2 permutation skips the formal-forest compilation (see
    /// [`ComponentEvaluation`]); its dynamic-relation evaluator consumes the
    /// same masks in the same order at circuit-evaluation time.
    fn push_poseidon2(
        &mut self,
        allocator: &mut TraceLocationAllocator,
        name: &'static str,
        claimed_sum: SecureField,
        eval: air::poseidon2::component::air::Eval,
    ) {
        let checker_eval = eval.clone();
        let stored_eval = Box::new(eval.clone());
        let component = FrameworkComponent::new(allocator, eval, claimed_sum);
        let recorder = (*component).evaluate(MaskConsumptionRecorder::default());
        self.compile(
            name,
            ComponentEvaluation::Poseidon2(stored_eval),
            component,
            recorder,
            checker_eval,
        );
    }

    /// Builds every universal component in canonical order against one
    /// allocator. The proof kind only enters expressions as a public
    /// constant, so the compiled structure is identical for every mode.
    fn push_all(
        &mut self,
        allocator: &mut TraceLocationAllocator,
        relations: &UniversalRelations,
        proof_kind: ProofKind,
        log_sizes: &UniversalComponentLogSizes,
        claimed_sums: &PerComponent<SecureField>,
    ) {
        let kind = proof_kind;
        // Field access ties a component's name, claimed sum, and table size
        // together; `component_order_is_the_canonical_roster` checks call order.
        macro_rules! push {
            ($method:ident, $name:ident, |$log_size:ident| $eval:expr) => {{
                let $log_size = log_sizes.$name;
                self.$method(allocator, stringify!($name), claimed_sums.$name, $eval)
            }};
        }
        push!(push, control, |log_size| {
            super::control_air::eval_for_proof_kind(log_size, kind, relations.control.clone())
        });
        push!(push, transcript_air, |log_size| {
            super::transcript_air::Eval {
                log_size,
                relations: super::transcript_air::TranscriptHashCallRelations::new(
                    &relations.vm,
                    &relations.transcript,
                ),
            }
        });
        push!(push, transcript_binding, |log_size| {
            super::transcript_binding_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.control,
                &relations.transcript,
                &relations.transcript_binding,
            )
        });
        push!(push, transcript_state, |log_size| {
            super::transcript_state_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.transcript_binding,
                &relations.transcript_state,
            )
        });
        push!(push, transcript_word, |log_size| {
            super::transcript_word_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.transcript_binding,
                &relations.transcript_word,
            )
        });
        push!(push, transcript_payload, |log_size| {
            super::transcript_payload_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.transcript_word,
                &relations.verifier_input,
            )
        });
        push!(push, pow_check, |log_size| {
            super::pow::Eval {
                log_size,
                relations: relations.pow.clone(),
            }
        });
        push!(push, pow_frame, |log_size| {
            super::pow::frame_eval(log_size, &relations.pow, &relations.transcript_binding)
        });
        push!(push, relation_challenge, |log_size| {
            super::relation_challenge_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.transcript_state,
                &relations.relation_challenge,
            )
        });
        push!(push, verifier_randomness, |log_size| {
            super::verifier_randomness_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.transcript_state,
                &relations.verifier_randomness,
            )
        });
        push!(push, statement_input, |log_size| {
            super::statement_input_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.verifier_input,
                &relations.statement_input,
            )
        });
        push!(push, statement_semantics_input, |log_size| {
            super::statement_semantics_input_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.statement_input,
                &relations.recursion,
                &relations.vm,
            )
        });
        push!(push, vm_public_claim_input, |log_size| {
            super::vm_public_claim_input_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.vm_public_claim_input,
                &relations.vm,
            )
        });
        push!(push, vm_public_claim_hash, |log_size| {
            super::vm_public_claim_hash_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.vm,
                &relations.vm_public_claim_input,
                &relations.vm_public_claim_hash,
                &relations.verifier_input,
            )
        });
        push!(push, vm_public_io_hash, |log_size| {
            super::vm_public_io_hash_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.vm,
                &relations.vm_public_claim_input,
                &relations.vm_public_io_hash,
            )
        });
        push!(push, vm_public_claim_semantics_input, |log_size| {
            super::vm_public_claim_semantics_input_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.vm_public_claim_input,
                &relations.statement_input,
                &relations.recursion,
                &relations.vm_public_io_hash,
            )
        });
        push!(push, vm_public_logup_input, |log_size| {
            super::vm_public_logup_input_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.vm_public_claim_input,
                &relations.relation_challenge,
                &relations.verifier_input,
                &relations.recursion,
            )
        });
        push!(push, vm_public_logup_control, |log_size| {
            super::vm_public_logup_control_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.control,
                &relations.verifier_input,
                &relations.verifier_randomness,
            )
        });
        push!(push, vm_air_composition_input, |log_size| {
            super::vm_air_composition_input_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.relation_challenge,
                &relations.verifier_input,
                &relations.verifier_randomness,
                &relations.statement_input,
                &relations.recursion,
            )
        });
        push!(push, vm_air_composition_control, |log_size| {
            super::vm_air_composition_control_air::eval_for_proof_kind(
                log_size,
                kind,
                relations.control.clone(),
            )
        });
        push!(push, query_bits, |log_size| {
            super::query_position_air::bits_eval_for_proof_kind(
                log_size,
                kind,
                &relations.verifier_randomness,
                &relations.query_position,
            )
        });
        push!(push, query_mapping, |log_size| {
            super::query_position_air::mapping_eval_for_proof_kind(
                log_size,
                kind,
                &relations.query_position,
            )
        });
        push!(push, merkle_root, |log_size| {
            super::merkle_root_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.verifier_input,
                &relations.recursion,
            )
        });
        push!(push, trace_merkle, |log_size| {
            super::trace_merkle_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.vm,
                &relations.control,
                &relations.query_position,
                &relations.trace_merkle,
                &relations.recursion,
            )
        });
        push!(push, pcs_deep_input, |log_size| {
            super::pcs_deep_input_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.verifier_input,
                &relations.trace_merkle,
                &relations.verifier_randomness,
                &relations.query_position,
                &relations.pcs_deep,
                &relations.recursion,
            )
        });
        push!(push, fri_merkle_leaf, |log_size| {
            super::fri_merkle_air::leaf_eval_for_proof_kind(
                log_size,
                kind,
                &relations.vm,
                &relations.fri_merkle,
                &relations.recursion,
            )
        });
        push!(push, fri_merkle_node, |log_size| {
            super::fri_merkle_air::node_eval_for_proof_kind(
                log_size,
                kind,
                &relations.vm,
                &relations.fri_merkle,
                &relations.recursion,
            )
        });
        push!(push, fri_merkle_anchor, |log_size| {
            super::fri_merkle_air::anchor_eval_for_proof_kind(
                log_size,
                kind,
                &relations.control,
                &relations.query_position,
                &relations.fri_merkle,
                &relations.recursion,
            )
        });
        push!(push, fri_verifier_control, |log_size| {
            super::fri_verifier_control_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.control,
                &relations.query_position,
                &relations.fri_verifier_route,
            )
        });
        push!(push, fri_verifier_input, |log_size| {
            super::fri_verifier_input_air::eval_for_proof_kind(
                log_size,
                kind,
                &relations.verifier_input,
                &relations.verifier_randomness,
                &relations.query_position,
                &relations.pcs_deep,
                &relations.fri_merkle,
                &relations.fri_verifier_route,
                &relations.recursion,
            )
        });
        push!(push, qm31_mul, |log_size| {
            crate::qm31_mul::eval_for_proof_kind(log_size, kind, &relations.recursion)
        });
        push!(push, qm31_inv, |log_size| {
            crate::qm31_inv::eval_for_proof_kind(log_size, kind, &relations.recursion)
        });
        push!(push, linear_ops, |log_size| {
            crate::linear_ops::eval_for_proof_kind(log_size, kind, &relations.recursion)
        });
        push!(push, merkle_path, |log_size| {
            crate::merkle_path::Eval {
                log_size,
                relations: crate::relations::SharedPrimitiveRelations::for_merkle(
                    &relations.vm,
                    &relations.recursion,
                ),
            }
        });
        push!(push_poseidon2, poseidon2, |log_size| {
            air::poseidon2::component::air::Eval {
                log_size,
                relations: relations.vm.clone(),
            }
        });
        push!(push, range_check_8_8, |log_size| {
            prover::components::lookups::range_check_8_8::air::Eval {
                log_size,
                relations: relations.vm.clone(),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use prover::poseidon2_channel::Poseidon2M31Channel;
    use stwo::core::channel::Channel;
    use stwo::core::circle::CirclePoint;
    use stwo::core::fields::m31::M31;

    use super::*;
    use crate::air_relation_parameters::{RelationChallengeCircuit, bind_relation_parameters};
    use crate::oods_circuit::oods_point_from_seed;
    use crate::recorder::CircuitBuilder;
    use crate::test_fixtures::inflate_samples;
    use crate::universal_relations::universal_relation_descriptors;

    const LOG_SIZE: u32 = 5;

    fn log_sizes() -> UniversalComponentLogSizes {
        PerComponent::from_fn(|_| LOG_SIZE)
    }

    fn preprocessed_ids() -> Vec<PreProcessedColumnId> {
        universal_preprocessed_column_ids(&log_sizes())
    }

    fn program() -> RecursionAirProgram {
        RecursionAirProgram::new(log_sizes(), &preprocessed_ids())
            .expect("fixture universal profile is valid")
    }

    fn build_native_components(
        relations: &UniversalRelations,
        claimed_sums: &PerComponent<SecureField>,
    ) -> UniversalComponents {
        universal_components(
            &preprocessed_ids(),
            relations,
            ProofKind::SegmentLeaf,
            &log_sizes(),
            claimed_sums,
        )
    }

    fn drawn_relation_parameters(
        descriptors: &[prover::relations::RelationDescriptor],
    ) -> HashMap<String, Rec> {
        let mut channel = Poseidon2M31Channel::default();
        let challenges = descriptors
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
        bind_relation_parameters(descriptors, &challenges)
            .expect("the universal registry owns every native draw")
    }

    #[test]
    fn component_order_is_the_canonical_roster() {
        assert_eq!(
            program().component_names().collect::<Vec<_>>(),
            UNIVERSAL_COMPONENT_NAMES
        );
    }

    #[test]
    fn preprocessed_ids_are_unique_and_deterministic() {
        let first = preprocessed_ids();
        let second = preprocessed_ids();
        assert_eq!(first, second);
        let unique: std::collections::HashSet<_> = first.iter().map(|column| &column.id).collect();
        assert_eq!(unique.len(), first.len());
    }

    #[test]
    fn recorder_matches_framework_component_info() {
        let relations = UniversalRelations::dummy();
        let claimed_sums = PerComponent::default();
        let mut allocator =
            TraceLocationAllocator::new_with_preprocessed_columns(&preprocessed_ids());
        let mut collector = RosterCollector::default();
        collector.push_all(
            &mut allocator,
            &relations,
            ProofKind::SegmentLeaf,
            &log_sizes(),
            &claimed_sums,
        );
        for (program, component) in collector
            .components
            .iter()
            .zip(collector.component_refs.iter())
        {
            assert_eq!(
                program.constraint_count,
                component.as_verifier().n_constraints(),
                "constraint count mismatch for {}",
                program.name
            );
        }
    }

    #[test]
    fn sample_layout_has_four_commitment_trees() {
        assert_eq!(
            program()
                .sample_coordinates()
                .iter()
                .map(|coordinate| coordinate.tree)
                .max(),
            Some(3)
        );
    }

    #[test]
    fn universal_composition_matches_stwo_point_evaluation() {
        let program = program();
        let mut native_channel = Poseidon2M31Channel::default();
        let relations = UniversalRelations::draw(&mut native_channel);
        let claimed_sum_values = PerComponent::from_fn(|index| {
            SecureField::from_m31_array([
                M31::from(index as u32 + 2),
                M31::from(index as u32 + 3),
                M31::from(index as u32 + 4),
                M31::from(index as u32 + 5),
            ])
        });
        let native_components = build_native_components(&relations, &claimed_sum_values);
        let core_components = stwo::core::air::Components {
            components: native_components.verifiers(),
            n_preprocessed_columns: preprocessed_ids().len(),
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
                &drawn_relation_parameters(&universal_relation_descriptors()),
                random_input,
                &oods,
            )
            .expect("complete streaming inputs evaluate");
        assert_eq!(actual.air_value.value(), native);
    }
}

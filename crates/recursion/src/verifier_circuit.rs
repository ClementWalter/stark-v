//! Typed circuit input bindings and common lowering to recursion arithmetic tables.

use core::fmt;

use air::digest::M31Word;
use num_traits::Zero;
use stwo::core::fields::FieldExpOps;
use stwo::core::fields::m31::M31;
use stwo::core::fields::qm31::{SECURE_EXTENSION_DEGREE, SecureField};
use stwo_constraint_framework::Relation;

use crate::circuit::{CircuitTraces, limbs, lower_arena_operations, use_counts_for_outputs};
use crate::recorder::{CircuitBuilder, ConstraintCircuit, Op, Rec};
use crate::universal_relations::WireRelation;

/// The input AIR supplies the mask and coordinates for this source.
pub(crate) trait InputSource {
    type Row: Copy + Eq;
    fn source_row(self) -> Self::Row;
}

/// The input AIR owns each source at its exact node in the graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputBinding<S> {
    pub node_id: u32,
    pub source: S,
}

/// A typed source prevents mixing input layouts across verifier families.
#[derive(Debug)]
pub struct VerifierCircuit<S, Profile = ()> {
    profile: Profile,
    circuit: ConstraintCircuit,
    input_bindings: Vec<InputBinding<S>>,
}

impl<S, P> VerifierCircuit<S, P> {
    pub(crate) const fn metadata(&self) -> &P {
        &self.profile
    }

    pub const fn circuit(&self) -> &ConstraintCircuit {
        &self.circuit
    }

    pub fn input_bindings(&self) -> &[InputBinding<S>] {
        &self.input_bindings
    }

    pub fn nonzero_output_count(&self) -> usize {
        let arena = self.circuit.arena();
        self.circuit
            .outputs()
            .iter()
            .filter(|&&id| !arena.nodes[id].value.is_zero())
            .count()
    }
}

/// Recording the source with the input keeps preprocessing in graph order.
pub(crate) struct TrackedBuilder<S, Selection = ()> {
    circuit: CircuitBuilder,
    pub(crate) selection: Selection,
    bindings: Vec<InputBinding<S>>,
}

impl<S: InputSource, Selection> TrackedBuilder<S, Selection> {
    pub(crate) fn new(selection: Selection) -> Self {
        Self {
            circuit: CircuitBuilder::default(),
            bindings: Vec::new(),
            selection,
        }
    }

    pub(crate) fn input(&mut self, source: S, value: impl Into<M31>) -> Rec {
        let word: M31 = value.into();
        let (node_id, value) = self.circuit.input(SecureField::from(word));
        self.bindings.push(InputBinding {
            node_id: u32::try_from(node_id).expect("verifier input node count fits u32"),
            source,
        });
        value
    }

    pub(crate) fn input_limbs(
        &mut self,
        words: [M31Word; SECURE_EXTENSION_DEGREE],
        source: impl Fn(u32) -> S,
    ) -> [Rec; SECURE_EXTENSION_DEGREE] {
        core::array::from_fn(|index| {
            self.input(
                source(u32::try_from(index).expect("limb index fits u32")),
                words[index],
            )
        })
    }

    pub(crate) fn secure_input(&mut self, value: SecureField, source: impl Fn(u32) -> S) -> Rec {
        self.composition_words(value.to_m31_array().map(M31Word::from), source)
    }

    /// The AIR composition graph materializes all limbs before applying the basis.
    pub(crate) fn composition_words(
        &mut self,
        words: [M31Word; SECURE_EXTENSION_DEGREE],
        source: impl Fn(u32) -> S,
    ) -> Rec {
        crate::air_relation_parameters::compose_secure(&self.input_limbs(words, source))
    }

    pub(crate) fn constrain_zero(&mut self, constraint: Rec) {
        self.circuit.constrain_zero(constraint);
    }

    pub(crate) fn constrain(&mut self, gate: &Rec, constraint: Rec) {
        self.circuit.constrain_zero(gate.clone() * constraint);
    }

    pub(crate) fn finish<P>(self, profile: P) -> VerifierCircuit<S, P> {
        VerifierCircuit {
            profile,
            circuit: self.circuit.finish(),
            input_bindings: self.bindings,
        }
    }
}

impl<S: PartialEq, P: PartialEq> VerifierCircuit<S, P> {
    /// Reject mismatched profiles and wiring before appending any arithmetic rows.
    pub(crate) fn lower(
        &self,
        traces: &mut CircuitTraces,
        circuit_id: u32,
        witness: &Self,
        mismatch: LoweringError,
        nonzero: LoweringError,
    ) -> Result<(), LoweringError> {
        validate_circuit_id(circuit_id)?;
        if self.profile != witness.profile {
            return Err(mismatch);
        }
        if self.input_bindings != witness.input_bindings {
            return Err(LoweringError::InputLayoutMismatch);
        }
        if self.circuit.outputs() != witness.circuit.outputs() {
            return Err(LoweringError::OutputLayoutMismatch);
        }
        let reference = self.circuit.arena();
        let arena = witness.circuit.arena();
        if reference.nodes.len() != arena.nodes.len() {
            return Err(LoweringError::NodeCountMismatch {
                expected: reference.nodes.len(),
                actual: arena.nodes.len(),
            });
        }
        for (node_id, (expected, actual)) in reference.nodes.iter().zip(&arena.nodes).enumerate() {
            if expected.op != actual.op
                || (matches!(expected.op, Op::Const) && expected.value != actual.value)
            {
                return Err(LoweringError::NodeStructureMismatch { node_id });
            }
        }
        if witness.nonzero_output_count() != 0 {
            return Err(nonzero);
        }
        lower_arena_operations(traces, circuit_id, &arena, witness.circuit.outputs());
        Ok(())
    }

    /// Standalone checks expose the anchors that the universal verifier
    /// binds inside the composition input AIR.
    pub(crate) fn public_terms(
        &self,
        circuit_id: u32,
        wire: &WireRelation,
    ) -> Result<SecureField, LoweringError> {
        validate_circuit_id(circuit_id)?;
        if self.nonzero_output_count() != 0 {
            return Err(LoweringError::ReferenceOutputIsNonzero);
        }
        let arena = self.circuit.arena();
        let uses = use_counts_for_outputs(&arena, self.circuit.outputs());
        let mut total = SecureField::zero();
        for (index, node) in arena.nodes.iter().enumerate() {
            let node_id = checked_node_id(index)?;
            if matches!(node.op, Op::Const) && uses[index] != 0 {
                total += wire_term(circuit_id, node_id, node.value, wire)
                    * SecureField::from(M31::from(uses[index]));
            }
        }
        for &output in self.circuit.outputs() {
            total -= wire_term(
                circuit_id,
                checked_node_id(output)?,
                SecureField::zero(),
                wire,
            );
        }
        Ok(total)
    }
}

fn validate_circuit_id(circuit_id: u32) -> Result<(), LoweringError> {
    M31Word::try_from(circuit_id)
        .map(|_| ())
        .map_err(|_| LoweringError::CircuitIdNotCanonical { circuit_id })
}

fn checked_node_id(node_id: usize) -> Result<u32, LoweringError> {
    u32::try_from(node_id).map_err(|_| LoweringError::NodeIdOutOfRange { node_id })
}

fn wire_term(
    circuit_id: u32,
    node_id: u32,
    value: SecureField,
    wire: &WireRelation,
) -> SecureField {
    let [a, b, c, d] = limbs(value).map(M31::from);
    let denominator: SecureField =
        wire.combine(&[M31::from(circuit_id), M31::from(node_id), a, b, c, d]);
    denominator.inverse()
}

/// Invalid verifier circuit identity, graph, public anchor or output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoweringError {
    CircuitIdNotCanonical { circuit_id: u32 },
    ProfileMismatch,
    ShapeMismatch,
    CountMismatch,
    InputLayoutMismatch,
    OutputLayoutMismatch,
    NodeCountMismatch { expected: usize, actual: usize },
    NodeStructureMismatch { node_id: usize },
    NodeIdOutOfRange { node_id: usize },
    NonzeroConstraintOutput,
    NonzeroCompositionEquality,
    NonzeroGlobalSum,
    ReferenceOutputIsNonzero,
}

impl fmt::Display for LoweringError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for LoweringError {}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    use crate::vm_public_claim_semantics_circuit::VmClaimCircuitInputSource as Source;

    fn circuit(source: Source, constant: u32, profile: u32) -> VerifierCircuit<Source, u32> {
        let mut builder = TrackedBuilder::new(());
        let value = builder.input(source, constant);
        builder.constrain_zero(value - Rec::from(M31::from(constant)));
        builder.finish(profile)
    }

    #[rstest]
    #[case::same_layout(Source::PrivateWitness, 2, 0, Ok(()))]
    #[case::changed_source(Source::SegmentSelector, 2, 0, Err(LoweringError::InputLayoutMismatch))]
    #[case::changed_profile(Source::PrivateWitness, 2, 1, Err(LoweringError::ProfileMismatch))]
    #[case::changed_constant(Source::PrivateWitness, 3, 0, Err(LoweringError::NodeStructureMismatch { node_id: 1 }))]
    fn lowering_checks_the_graph_even_when_outputs_are_zero(
        #[case] source: Source,
        #[case] constant: u32,
        #[case] profile: u32,
        #[case] expected: Result<(), LoweringError>,
    ) {
        let reference = circuit(Source::PrivateWitness, 2, 0);
        let witness = circuit(source, constant, profile);
        let mut traces = CircuitTraces::default();
        assert_eq!(
            reference.lower(
                &mut traces,
                1,
                &witness,
                LoweringError::ProfileMismatch,
                LoweringError::NonzeroConstraintOutput
            ),
            expected
        );
    }
}

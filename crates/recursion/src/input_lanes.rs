//! Checked input schedules for the two segment lanes and their recursive children.

use std::{collections::HashSet, fmt, hash::Hash};

use air::digest::M31Word;
use stwo::core::poly::circle::MAX_CIRCLE_DOMAIN_LOG_SIZE;

use crate::circuit::use_counts_for_outputs;
use crate::control_air::{
    LEFT_RECURSION_VERIFIER_ID, POSEIDON2_VERIFIER_ID, RIGHT_RECURSION_VERIFIER_ID,
    SEGMENT_VERIFIER_ID,
};
use crate::recorder::{Arena, Op};
use crate::verifier_circuit::{InputSource, VerifierCircuit};
use crate::wire::ProofKind;

const LANES: [u32; 4] = [
    SEGMENT_VERIFIER_ID,
    POSEIDON2_VERIFIER_ID,
    LEFT_RECURSION_VERIFIER_ID,
    RIGHT_RECURSION_VERIFIER_ID,
];

/// The proof kind whose predicate verifies the lane's proof.
pub(crate) const fn lane_proof_kind(verifier_id: u32) -> Option<ProofKind> {
    match verifier_id {
        SEGMENT_VERIFIER_ID | POSEIDON2_VERIFIER_ID => Some(ProofKind::SegmentLeaf),
        LEFT_RECURSION_VERIFIER_ID | RIGHT_RECURSION_VERIFIER_ID => Some(ProofKind::BinaryNode),
        _ => None,
    }
}

pub struct Lane<'a, C> {
    pub verifier_id: u32,
    pub circuit_id: u32,
    pub circuit: &'a C,
}

impl<C> Copy for Lane<'_, C> {}
impl<C> Clone for Lane<'_, C> {
    fn clone(&self) -> Self {
        *self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InputRow<S: InputSource> {
    pub fixed: S::Row,
    pub source: S,
}

type Lanes<'a, S, P> = [Lane<'a, VerifierCircuit<S, P>>; 4];

/// Only the profile knows the allowed coordinates and the number of sources.
pub(crate) trait LaneSource<P>: InputSource + Copy + Hash + Eq {
    const SELECTOR: Self;
    fn validate(self, profile: &P) -> Result<(), InputError<Self>>;
    fn expected(profile: &P) -> Result<usize, InputError<Self>>;
    fn fixed(self, verifier_id: u32, circuit_id: u32, node_id: u32, use_count: u32) -> Self::Row;
}

fn input_index<S>(arena: &Arena, node_id: u32) -> Result<usize, InputError<S>> {
    use InputError::*;
    M31Word::try_from(node_id).map_err(|_| NodeIdNotCanonical { node_id })?;
    let index = usize::try_from(node_id).map_err(|_| NodeIdDoesNotFitUsize { node_id })?;
    let node = arena.nodes.get(index).ok_or(NodeMissing { node_id })?;
    if node.op != Op::Input {
        return Err(BindingTargetsNonInput { node_id });
    }
    Ok(index)
}

/// Lane order determines which graph is enabled for each proof kind.
fn check_order<S, P>(lanes: &Lanes<'_, S, P>) -> Result<(), InputError<S>> {
    for (lane, expected) in lanes.iter().zip(LANES) {
        if lane.verifier_id != expected {
            return Err(InputError::VerifierLaneOrderMismatch {
                expected,
                actual: lane.verifier_id,
            });
        }
    }
    Ok(())
}

pub(crate) fn preprocess<S: LaneSource<P>, P>(
    lanes: Lanes<'_, S, P>,
) -> Result<(u32, Vec<InputRow<S>>), InputError<S>> {
    use InputError::*;
    check_order(&lanes)?;
    let mut ids = HashSet::new();
    let mut rows = Vec::new();
    for Lane {
        verifier_id,
        circuit_id,
        circuit,
    } in lanes
    {
        M31Word::try_from(circuit_id).map_err(|_| CircuitIdNotCanonical { circuit_id })?;
        if !ids.insert(circuit_id) {
            return Err(DuplicateCircuitId { circuit_id });
        }
        let arena = circuit.circuit().arena();
        let uses = use_counts_for_outputs(&arena, circuit.circuit().outputs());
        let mut sources = HashSet::with_capacity(circuit.input_bindings().len());
        for &binding in circuit.input_bindings() {
            let source = binding.source;
            if !sources.insert(source) {
                return Err(DuplicateInputSource {
                    verifier_id,
                    source,
                });
            }
            let node_id = binding.node_id;
            let use_count = uses[input_index(&arena, node_id)?];
            M31Word::try_from(use_count)
                .map_err(|_| UseCountNotCanonical { node_id, use_count })?;
            source.validate(circuit.metadata())?;
            let fixed = source.fixed(verifier_id, circuit_id, node_id, use_count);
            rows.push(InputRow { fixed, source });
        }
        if !sources.contains(&S::SELECTOR) {
            return Err(SelectorCountMismatch {
                verifier_id,
                actual: 0,
            });
        }
        let expected = S::expected(circuit.metadata())?;
        if sources.len() != expected {
            return Err(InputCountMismatch {
                verifier_id,
                expected,
                actual: sources.len(),
            });
        }
    }
    let log_size = rows
        .len()
        .checked_next_power_of_two()
        .ok_or(RowCountOverflow)?
        .ilog2()
        .max(crate::fixed_columns::MIN_LOG_SIZE);
    if log_size > MAX_CIRCLE_DOMAIN_LOG_SIZE {
        return Err(LogSizeOutOfRange { log_size });
    }
    Ok((log_size, rows))
}

pub(crate) fn push_inputs<S: LaneSource<P>, P: PartialEq>(
    rows: &[InputRow<S>],
    references: Lanes<'_, S, P>,
    witnesses: Lanes<'_, S, P>,
    kind: ProofKind,
    mut push: impl FnMut(u32),
) -> Result<(), InputError<S>> {
    use InputError::*;
    check_order(&references)?;
    check_order(&witnesses)?;
    for (reference, witness) in references.iter().zip(&witnesses) {
        if reference.circuit_id != witness.circuit_id
            || reference.circuit.metadata() != witness.circuit.metadata()
            || reference.circuit.input_bindings() != witness.circuit.input_bindings()
            || reference.circuit.circuit().outputs() != witness.circuit.circuit().outputs()
        {
            return Err(InputLayoutMismatch {
                verifier_id: witness.verifier_id,
            });
        }
    }
    if rows.len()
        != references
            .iter()
            .map(|lane| lane.circuit.input_bindings().len())
            .sum::<usize>()
    {
        return Err(PreprocessedInputCountMismatch);
    }
    let mut rows = rows.iter();
    for Lane {
        verifier_id,
        circuit_id,
        circuit,
    } in witnesses
    {
        let active = lane_proof_kind(verifier_id).ok_or(UnknownVerifierId { verifier_id })? == kind;
        let arena = circuit.circuit().arena();
        let uses = use_counts_for_outputs(&arena, circuit.circuit().outputs());
        for binding in circuit.input_bindings() {
            let row = rows.next().ok_or(PreprocessedInputCountMismatch)?;
            let node_id = binding.node_id;
            let index = input_index(&arena, node_id)?;
            if row.source != binding.source {
                return Err(InputCoordinateMismatch {
                    verifier_id,
                    node_id,
                });
            }
            if row.fixed
                != row
                    .source
                    .fixed(verifier_id, circuit_id, node_id, uses[index])
            {
                return Err(PreprocessedCoordinateMismatch {
                    verifier_id,
                    node_id,
                });
            }
            let [word, rest @ ..] = arena.nodes[index].value.to_m31_array();
            if rest.iter().any(|limb| limb.0 != 0) {
                return Err(InputIsNotBaseField { node_id });
            }
            let valid = if row.source == S::SELECTOR {
                word.0 == u32::from(active)
            } else {
                active || word.0 == 0
            };
            if !valid {
                return Err(InactiveInputIsNonZero {
                    verifier_id,
                    node_id,
                });
            }
            push(word.0);
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputError<S> {
    CircuitIdNotCanonical {
        circuit_id: u32,
    },
    DuplicateCircuitId {
        circuit_id: u32,
    },
    VerifierLaneOrderMismatch {
        expected: u32,
        actual: u32,
    },
    UnknownVerifierId {
        verifier_id: u32,
    },
    RowCountOverflow,
    LogSizeOutOfRange {
        log_size: u32,
    },
    NodeIdNotCanonical {
        node_id: u32,
    },
    NodeIdDoesNotFitUsize {
        node_id: u32,
    },
    NodeMissing {
        node_id: u32,
    },
    BindingTargetsNonInput {
        node_id: u32,
    },
    UseCountNotCanonical {
        node_id: u32,
        use_count: u32,
    },
    DuplicateInputSource {
        verifier_id: u32,
        source: S,
    },
    SelectorCountMismatch {
        verifier_id: u32,
        actual: usize,
    },
    SourceIndexDoesNotFitUsize {
        field: &'static str,
        value: u32,
    },
    SourceIndexOutOfRange {
        field: &'static str,
        value: u32,
        count: usize,
    },
    InputCountMismatch {
        verifier_id: u32,
        expected: usize,
        actual: usize,
    },
    PreprocessedInputCountMismatch,
    InputLayoutMismatch {
        verifier_id: u32,
    },
    PreprocessedCoordinateMismatch {
        verifier_id: u32,
        node_id: u32,
    },
    InputCoordinateMismatch {
        verifier_id: u32,
        node_id: u32,
    },
    InputIsNotBaseField {
        node_id: u32,
    },
    InactiveInputIsNonZero {
        verifier_id: u32,
        node_id: u32,
    },
}

impl<S: fmt::Debug> fmt::Display for InputError<S> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl<S: fmt::Debug> std::error::Error for InputError<S> {}
pub(crate) fn validate_index<S>(
    field: &'static str,
    value: u32,
    count: usize,
) -> Result<usize, InputError<S>> {
    let index = usize::try_from(value)
        .map_err(|_| InputError::SourceIndexDoesNotFitUsize { field, value })?;
    if index >= count {
        Err(InputError::SourceIndexOutOfRange {
            field,
            value,
            count,
        })
    } else {
        Ok(index)
    }
}

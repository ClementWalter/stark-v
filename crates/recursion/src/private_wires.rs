//! Every private circuit wire is pinned by the constraints that use it.
//!
//! A private input has no supplying relation, so only the circuit can fix its
//! value. Each case changes one private wire of a valid instance and evaluates
//! the graph again: a wire is free if some other value still satisfies every
//! output. A wire may be free only where its gate is off.

use air::digest::M31Word;
use num_traits::{One, Zero};
use rstest::rstest;
use stwo::core::fields::FieldExpOps;
use stwo::core::fields::qm31::SecureField;

use crate::recorder::{ConstraintCircuit, Op};
use crate::statement::SpanStatement;
use crate::statement_semantics_circuit::{
    StatementCircuitInputSource, StatementSemanticsCircuitWitness,
    build_statement_semantics_circuit, statement_words,
};
use crate::test_fixtures::{executed_and_empty, job, leaf, state, two_empty, two_executed};
use crate::vm_public_claim::tests::{public_data, shape};
use crate::vm_public_claim::{canonical_vm_public_claim_words, public_output_digest};
use crate::vm_public_claim_semantics_circuit::tests::{valid_digests, valid_words};
use crate::vm_public_claim_semantics_circuit::{
    VmClaimCircuitInputSource, VmPublicClaimSemanticsCircuit, VmPublicClaimSemanticsWitness,
    build_vm_public_claim_semantics_circuit,
};
use crate::wire::ProofKind;

/// Whether every output is zero once the given inputs are replaced.
fn accepts(circuit: &ConstraintCircuit, changes: &[(usize, SecureField)]) -> bool {
    let arena = circuit.arena();
    let mut values: Vec<SecureField> = Vec::with_capacity(arena.nodes.len());
    for (id, node) in arena.nodes.iter().enumerate() {
        let value = match node.op {
            Op::Input => changes
                .iter()
                .find_map(|(changed, value)| (*changed == id).then_some(*value))
                .unwrap_or(node.value),
            Op::Const => node.value,
            Op::Add(lhs, rhs) => values[lhs] + values[rhs],
            Op::Sub(lhs, rhs) => values[lhs] - values[rhs],
            Op::Mul(lhs, rhs) => values[lhs] * values[rhs],
            Op::Neg(operand) => -values[operand],
            Op::Inverse(operand) => SecureField::inverse(&values[operand]),
        };
        values.push(value);
    }
    circuit.outputs().iter().all(|&id| values[id].is_zero())
}

fn free_wire_count(circuit: &ConstraintCircuit, private: &[usize]) -> usize {
    assert!(accepts(circuit, &[]), "the instance itself is valid");
    private
        .iter()
        .filter(|&&id| {
            let value = circuit.arena().nodes[id].value;
            [value + SecureField::one(), SecureField::one() - value]
                .into_iter()
                .any(|other| accepts(circuit, &[(id, other)]))
        })
        .count()
}

fn statement_free_wires(
    kind: ProofKind,
    [segment, left, right, parent]: [Option<&SpanStatement>; 4],
) -> usize {
    let words = |statement: Option<&SpanStatement>| {
        statement.map_or(
            [M31Word::ZERO; crate::statement::SPAN_STATEMENT_CANONICAL_WORDS],
            |statement| statement_words(statement).expect("statement width is canonical"),
        )
    };
    let circuit = build_statement_semantics_circuit(StatementSemanticsCircuitWitness {
        segment_selector: kind == ProofKind::SegmentLeaf,
        binary_selector: kind == ProofKind::BinaryNode,
        empty_selector: kind == ProofKind::EmptyLeaf,
        segment: &words(segment),
        left: &words(left),
        right: &words(right),
        parent: &words(parent),
    });
    // The input AIR forces the wires of inactive kinds to zero.
    let private = circuit
        .input_bindings()
        .iter()
        .filter(|binding| {
            matches!(binding.source, StatementCircuitInputSource::PrivateWitness { active_kinds }
                if active_kinds.contains(kind))
        })
        .map(|binding| binding.node_id as usize)
        .collect::<Vec<_>>();
    free_wire_count(circuit.circuit(), &private)
}

#[test]
fn a_segment_leaf_has_no_free_wire() {
    let statement = leaf(job(3, 12), 1, 4, 4, state(1), state(2));
    assert_eq!(
        statement_free_wires(
            ProofKind::SegmentLeaf,
            [Some(&statement), None, None, Some(&statement)]
        ),
        0
    );
}

/// An empty leaf has no executed span, so the 128 bits of its first cycle and
/// cycle count are gated off.
#[test]
fn an_empty_leaf_frees_only_its_cycle_bits() {
    let statement = SpanStatement::empty_leaf(job(3, 12), 3).expect("slot three is padding");
    assert_eq!(
        statement_free_wires(ProofKind::EmptyLeaf, [None, None, None, Some(&statement)]),
        128
    );
}

/// Without two executed children, the 12 carries and 2 edge flags that join
/// them are gated off.
#[rstest]
#[case::two_executed(two_executed(), 0)]
#[case::executed_and_empty(executed_and_empty(), 14)]
#[case::two_empty(two_empty(), 14)]
fn a_binary_node_frees_only_its_unused_join_wires(
    #[case] (left, right, parent): (SpanStatement, SpanStatement, SpanStatement),
    #[case] expected: usize,
) {
    assert_eq!(
        statement_free_wires(
            ProofKind::BinaryNode,
            [None, Some(&left), Some(&right), Some(&parent)]
        ),
        expected
    );
}

/// The claim circuit for a segment whose public output is `io`.
fn claim_circuit(data: &prover::PublicData) -> VmPublicClaimSemanticsCircuit {
    let claim = canonical_vm_public_claim_words(data, shape()).expect("claim is canonical");
    let (_, mut statement) = valid_words();
    let output_digest = public_output_digest(&data.io_entries, shape())
        .expect("output fits the claim")
        .into_digest()
        .into_words();
    statement[crate::statement::canonical_layout::OUTPUT_EDGE_DIGEST_START..][..8]
        .copy_from_slice(&output_digest);
    build_vm_public_claim_semantics_circuit(
        shape(),
        VmPublicClaimSemanticsWitness {
            segment_selector: true,
            claim_words: &claim,
            statement_words: &statement,
            input_digest: &valid_digests().0,
            output_digest: &output_digest,
        },
    )
    .expect("fixture word widths are fixed")
}

fn claim_private_wires(circuit: &VmPublicClaimSemanticsCircuit) -> Vec<usize> {
    circuit
        .input_bindings()
        .iter()
        .filter(|binding| binding.source == VmClaimCircuitInputSource::PrivateWitness)
        .map(|binding| binding.node_id as usize)
        .collect()
}

/// An absent output slot gates off 32 address bits, 32 clock bits and a carry.
#[rstest]
#[case::every_output_slot_used(3, 0)]
#[case::one_absent_output_slot(2, 65)]
fn a_vm_claim_frees_only_the_wires_of_absent_slots(
    #[case] output_words: usize,
    #[case] expected: usize,
) {
    let mut data = public_data();
    let io = &mut data.io_entries;
    let mut extra = io.output_words[1].clone();
    extra.addr += 4;
    io.output_words.push(extra);
    io.output_words.truncate(output_words);
    io.output_len = 4 * (output_words as u32 - 1);
    io.output_words[0].value = io.output_len;
    let circuit = claim_circuit(&data);
    assert_eq!(
        free_wire_count(circuit.circuit(), &claim_private_wires(&circuit)),
        expected
    );
}

/// One data word cannot carry `p - 1` bytes, whatever padding is claimed.
#[test]
fn an_output_length_does_not_wrap_around_the_field() {
    let mut data = public_data();
    let io = &mut data.io_entries;
    io.output_len = stwo::core::fields::m31::P - 1;
    io.output_words[0].value = io.output_len;
    let circuit = claim_circuit(&data);
    let private = claim_private_wires(&circuit);
    assert!(!private.windows(2).any(|pair| accepts(
        circuit.circuit(),
        &[(pair[0], SecureField::one()), (pair[1], SecureField::one())]
    )));
}

/// The witness builder derives the padding bits from the raw length, so the
/// search over them is what shows that no padding makes an alias pass.
#[rstest]
#[case::honest(4, 5, true)]
#[case::output_length_alias(stwo::core::fields::m31::P + 4, 5, false)]
#[case::input_length_alias(4, stwo::core::fields::m31::P + 5, false)]
fn an_io_length_has_one_representation(
    #[case] output_len: u32,
    #[case] input_len: u32,
    #[case] accepted: bool,
) {
    let mut data = public_data();
    let io = &mut data.io_entries;
    io.output_len = output_len;
    io.output_words[0].value = output_len;
    io.input_len = input_len;
    io.input_words[0] = input_len;
    let circuit = claim_circuit(&data);
    let bits = [SecureField::zero(), SecureField::one()];
    let some_padding_passes = claim_private_wires(&circuit).windows(2).any(|pair| {
        bits.iter().any(|&low| {
            bits.iter()
                .any(|&high| accepts(circuit.circuit(), &[(pair[0], low), (pair[1], high)]))
        })
    });
    assert_eq!(some_padding_passes, accepted);
}

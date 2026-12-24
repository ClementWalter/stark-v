//! Pins the constraints of both rosters, constants included, to the protocol
//! version. The protocol identifier covers only their counts and shapes.

use air::digest::M31Word;
use prover::poseidon2_channel::poseidon2_hash_m31_words;

use crate::profile::{
    PROTOCOL_VERSION, recursion_component_log_sizes, recursion_preprocessed_column_ids,
    vm_component_log_sizes,
};
use crate::recorder::{ConstraintCircuit, Op};
use crate::recursion_air_composition_circuit::build_recursion_air_composition_reference;
use crate::vm_air_composition_circuit::build_vm_air_composition_reference;

const VM_CONTENT: [u32; 8] = [
    1904038630, 1195487378, 1661386535, 1307387224, 1338673184, 1055314519, 1045754588, 771736114,
];
const RECURSION_CONTENT: [u32; 8] = [
    1736071834, 830198849, 1796092847, 1581319654, 1741061578, 371165729, 1728462953, 2025272859,
];

/// Digest of every recorded operation, the constants and the outputs. An input
/// counts by its position, whatever its value.
fn content(circuit: &ConstraintCircuit) -> [u32; 8] {
    let word = |value: usize| M31Word::try_from(value as u32).expect("node ids are small");
    let mut words = Vec::new();
    for node in &circuit.arena().nodes {
        let (tag, operands) = match node.op {
            Op::Input => (0, [0; 2]),
            Op::Const => (1, [0; 2]),
            Op::Add(lhs, rhs) => (2, [lhs, rhs]),
            Op::Sub(lhs, rhs) => (3, [lhs, rhs]),
            Op::Mul(lhs, rhs) => (4, [lhs, rhs]),
            Op::Neg(operand) => (5, [operand, 0]),
            Op::Inverse(operand) => (6, [operand, 0]),
        };
        words.extend([word(tag), word(operands[0]), word(operands[1])]);
        if node.op == Op::Const {
            words.extend(node.value.to_m31_array().map(M31Word::from));
        }
    }
    words.extend(circuit.outputs().iter().copied().map(word));
    poseidon2_hash_m31_words(&words, M31Word::ZERO)
        .words()
        .map(M31Word::as_u32)
}

/// A new digest is a new protocol: raise the version with it.
#[test]
fn the_vm_constraints_belong_to_the_protocol_version() {
    let reference = build_vm_air_composition_reference(vm_component_log_sizes())
        .expect("the VM composition circuit builds");
    assert_eq!(
        (PROTOCOL_VERSION, content(reference.circuit())),
        (2, VM_CONTENT)
    );
}

/// A new digest is a new protocol: raise the version with it.
#[test]
fn the_recursion_constraints_belong_to_the_protocol_version() {
    let reference = build_recursion_air_composition_reference(
        recursion_component_log_sizes(),
        &recursion_preprocessed_column_ids(),
    )
    .expect("the recursion composition circuit builds");
    assert_eq!(
        (PROTOCOL_VERSION, content(reference.circuit())),
        (2, RECURSION_CONTENT)
    );
}

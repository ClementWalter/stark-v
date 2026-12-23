//! One small program through both graphs: ours, and the untouched reference. The program hashes two blocks and loops
//! over field arithmetic, so every instruction table holds executed rows.
//!
//! Guest adapted from leanVM at 9c35d83, `crates/prover/lean_vm_core/tests/verifiers/fixture.rs`.
//! Copyright (c) 2026 leanEthereum (LICENSE-MIT).
//! Copyright 2026 Succinct Labs, Benedikt Bunz, and William Wang (LICENSE-APACHE).

use rstest::rstest;
use std::sync::LazyLock;

const SOURCE: &str = r#"
from snark_lib import *

LOOP_STEPS = 64

def mix(value, tag):
    if tag == 0:
        return value
    return value * GEN + value

def main():
    digest = StackBuf(2)
    keccak_cells([5, 7, 5, 7, 5, 7, 5, 7, 5, 7], digest)

    chain = HeapBuf(LOOP_STEPS + 1)
    chain[1] = digest[0]
    for index in mul_range(1, GEN ** LOOP_STEPS):
        chain[index * GEN] = mix(chain[index] + index, index) + index

    public = GEN ** 0
    public[1] = chain[GEN ** LOOP_STEPS]
    public[GEN] = mix(digest[1], GEN ** 0)
    return
"#;

const LOOP_STEPS: usize = 64;

struct Artifacts {
    bytecode: Vec<u64>,
    public_input: [u8; 32],
    rows: Vec<usize>,
    proof: Vec<u8>,
}

// The two graphs' types are distinct, so each gets its own copy of the driver.
macro_rules! graph {
    ($name:ident, $core:ident, $verifier:ident, $isa:ident, $primitives:ident, $compiler:ident) => {
        mod $name {
            use super::{Artifacts, LOOP_STEPS, SOURCE};
            use $core::cpu::{execute, prove, public_input_bytes, verify};
            use $primitives::field::{F192, g_pow};

            fn program() -> $isa::Program {
                $isa::Program::from($compiler::compile(
                    &$compiler::parse(SOURCE).expect("the program parses"),
                ))
            }

            /// What the program writes to its public cells, computed natively.
            fn public_input() -> [F192; 2] {
                let message: Vec<u8> = [5u64, 0, 7, 0]
                    .repeat(5)
                    .into_iter()
                    .flat_map(u64::to_le_bytes)
                    .collect();
                let (low, high) = $verifier::Digest($primitives::hash::hash(&message)).halves();
                let (mut value, high) = (F192::from(low), F192::from(high));
                let (generator, mut index) = (F192::from(g_pow(1)), F192::ONE);
                for _ in 0..LOOP_STEPS {
                    let sum = value + index;
                    value = sum * generator + sum + index;
                    index *= generator;
                }
                [value, high * generator + high]
            }

            pub fn artifacts() -> Artifacts {
                let (program, public_input) = (program(), public_input());
                let rows = execute(&program, &[], public_input)
                    .expect("the program runs")
                    .rows();
                let (proof, _) = prove(&program, &[], public_input, 1).expect("the program proves");
                Artifacts {
                    bytecode: program.stacked_bytecode().to_vec(),
                    public_input: public_input_bytes(&public_input),
                    rows: rows.to_vec(),
                    proof,
                }
            }

            pub fn accepts(proof: &[u8]) -> bool {
                verify(&program(), &public_input(), proof).is_ok()
            }
        }
    };
}

graph!(ours, lean_vm_core, verifier, isa, primitives, zkdsl_compiler);
graph!(
    reference,
    reference_lean_vm_core,
    reference_verifier,
    reference_isa,
    reference_primitives,
    reference_zkdsl_compiler
);

static OURS: LazyLock<Artifacts> = LazyLock::new(ours::artifacts);
static REFERENCE: LazyLock<Artifacts> = LazyLock::new(reference::artifacts);

#[test]
fn every_table_holds_executed_rows() {
    assert!(OURS.rows.iter().all(|&rows| rows > 0), "rows {:?}", OURS.rows);
}

#[test]
fn bytecode_is_the_references() {
    assert_eq!(OURS.bytecode, REFERENCE.bytecode);
}

#[test]
fn public_input_is_the_references() {
    assert_eq!(OURS.public_input, REFERENCE.public_input);
}

#[test]
fn proof_bytes_are_the_references() {
    assert!(OURS.proof == REFERENCE.proof, "the proofs differ");
}

#[test]
fn the_reference_verifier_accepts_our_proof() {
    assert!(reference::accepts(&OURS.proof));
}

#[test]
fn our_verifier_accepts_the_references_proof() {
    assert!(ours::accepts(&REFERENCE.proof));
}

/// Acceptance above means something only if an altered proof is refused.
#[rstest]
#[case::ours(ours::accepts)]
#[case::reference(reference::accepts)]
fn an_altered_proof_is_rejected(#[case] accepts: fn(&[u8]) -> bool) {
    let mut proof = OURS.proof.clone();
    let middle = proof.len() / 2;
    proof[middle] ^= 1;
    assert!(!accepts(&proof));
}

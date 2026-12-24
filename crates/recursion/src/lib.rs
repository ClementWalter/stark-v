//! AIR components and protocol types for binary recursive proving.
//!
//! The crate defines one universal verifier AIR with segment, binary, and empty
//! branches. Its outer prover and verifier support authenticated segment leaves,
//! canonical empty leaves, and binary parents that verify two recursion proofs.
//! The tree driver reduces finalized VM segments to one root proof whose fixed
//! wire size and verifier schedule are owned by the frozen protocol profile.
//!
//! Every recursion-owned roster component is authored in `define_air!` or
//! `define_air_fns!`, so its AIR evaluation and interaction witness share one
//! source definition.
#![allow(clippy::too_many_arguments)] // generated table push takes one arg per column

pub mod air_expression_circuit;
pub mod air_program;
pub mod air_relation_parameters;
pub mod circuit;
pub mod control_air;
mod dynamic_logup;
mod fixed_circuits;
pub mod fixed_columns;
pub mod fri_merkle_air;
pub mod fri_verifier_circuit;
pub mod fri_verifier_control_air;
pub mod fri_verifier_input_air;
pub mod fri_verifier_lowering;
mod input_lanes;
pub mod kernel;
pub mod linear_ops;
pub mod merkle_path;
pub mod merkle_root_air;
pub mod oods_circuit;
pub mod pcs_deep_circuit;
pub mod pcs_deep_input_air;
pub mod pcs_deep_lowering;
pub mod pow;
pub mod profile;
pub mod profiled_channel;
pub mod protocol;
pub mod qm31_inv;
pub mod qm31_mul;
pub mod query_position_air;
pub mod recorder;
pub mod recursion_air_composition_circuit;
pub mod recursion_air_composition_lowering;
pub mod recursion_air_program;
pub mod recursion_child;
pub mod recursive_proof;
pub mod relation_challenge_air;
pub mod root;
pub mod root_execution;
pub mod roster;
pub mod segment_leaf;
pub mod stark_openings;
pub mod statement;
pub mod statement_input_air;
pub mod statement_semantics_circuit;
pub mod statement_semantics_input_air;
pub mod statement_semantics_lowering;
pub mod trace_merkle_air;
pub mod transcript;
pub mod transcript_air;
pub mod transcript_binding_air;
pub mod transcript_layout;
pub mod transcript_payload_air;
pub mod transcript_program;
pub mod transcript_state_air;
pub mod transcript_word_air;
pub mod tree;
pub mod universal_relations;
pub mod universal_witness;
pub mod verifier_circuit;
pub mod verifier_randomness_air;
pub mod vm_air_composition_circuit;
pub mod vm_air_composition_control_air;
pub mod vm_air_composition_input_air;
pub mod vm_air_composition_lowering;
pub mod vm_air_program;
pub mod vm_pcs_layout;
pub mod vm_public_claim;
pub mod vm_public_claim_hash_air;
pub mod vm_public_claim_input_air;
pub mod vm_public_claim_semantics_circuit;
pub mod vm_public_claim_semantics_input_air;
pub mod vm_public_claim_semantics_lowering;
pub mod vm_public_io_hash_air;
pub mod vm_public_logup_circuit;
pub mod vm_public_logup_control_air;
pub mod vm_public_logup_input_air;
pub mod vm_public_logup_lowering;
pub mod wire;

pub use linear_ops::LinearOpsTable;
pub use merkle_path::MerklePathTable;
pub use qm31_inv::Qm31InvTable;
pub use qm31_mul::Qm31MulTable;

#[cfg(test)]
mod air_content_tests;
#[cfg(test)]
mod fri_verifier_binding_tests;
#[cfg(test)]
mod padding_analysis;
#[cfg(test)]
mod padding_multiplicity_tests;
#[cfg(test)]
mod private_wires;
#[cfg(test)]
mod recursion_root_tests;
#[cfg(test)]
mod root_refusal_tests;
#[cfg(test)]
mod rule_campaign;
#[cfg(test)]
mod schedule_padding_tests;
#[cfg(test)]
pub(crate) mod test_fixtures;
#[cfg(test)]
mod vm_leaf_binding_tests;
#[cfg(test)]
mod word_flow;

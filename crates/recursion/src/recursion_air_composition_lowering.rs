//! Lowering of the fixed recursion AIR-composition circuit.
//!
//! The existing arithmetic DSL components own every operation row and their
//! verifier preprocessing fixes the graph. Input and zero-output ownership is
//! provided by the shared composition-input DSL component.

use crate::circuit::CircuitTraces;
use crate::recursion_air_composition_circuit::RecursionAirCompositionCircuit;
pub use crate::verifier_circuit::LoweringError as RecursionAirCompositionLoweringError;

/// Lowers one structurally checked child-composition circuit.
pub fn lower_recursion_air_composition_circuit(
    traces: &mut CircuitTraces,
    circuit_id: u32,
    reference: &RecursionAirCompositionCircuit,
    witness: &RecursionAirCompositionCircuit,
) -> Result<(), RecursionAirCompositionLoweringError> {
    reference.lower(
        traces,
        circuit_id,
        witness,
        RecursionAirCompositionLoweringError::ProfileMismatch,
        RecursionAirCompositionLoweringError::NonzeroCompositionEquality,
    )
}

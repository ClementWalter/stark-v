//! The one table of arithmetic circuits lowered into the shared trace tables.
//!
//! A circuit's identifier and verifier lane are declared once. Its proof kinds,
//! input lanes, anchors and lowering all follow from that declaration.

use crate::circuit::CircuitTraces;
use crate::control_air::{
    LEFT_RECURSION_VERIFIER_ID, POSEIDON2_VERIFIER_ID, RIGHT_RECURSION_VERIFIER_ID,
    SEGMENT_VERIFIER_ID,
};
use crate::fri_verifier_circuit::FriVerifierCircuit;
use crate::fri_verifier_input_air::FriVerifierCircuitLane;
use crate::fri_verifier_lowering::lower_fri_verifier_circuit;
use crate::input_lanes::lane_proof_kind;
use crate::pcs_deep_circuit::PcsDeepCircuit;
use crate::pcs_deep_input_air::PcsDeepCircuitLane;
use crate::pcs_deep_lowering::lower_pcs_deep_circuit;
use crate::recorder::ConstraintCircuit;
use crate::recursion_air_composition_circuit::RecursionAirCompositionCircuit;
use crate::recursion_air_composition_lowering::lower_recursion_air_composition_circuit;
use crate::statement_input_air::{LEFT_STATEMENT_SCOPE, RIGHT_STATEMENT_SCOPE};
use crate::statement_semantics_circuit::StatementSemanticsCircuit;
use crate::statement_semantics_lowering::lower_statement_semantics_circuit;
use crate::verifier_circuit::LoweringError;
use crate::vm_air_composition_circuit::VmAirCompositionCircuit;
use crate::vm_air_composition_input_air::{
    CircuitAnchorLane, CircuitAnchorMode, RecursionCompositionInputLane,
    SegmentCompositionInputLane,
};
use crate::vm_air_composition_lowering::lower_vm_air_composition_circuit;
use crate::vm_public_claim_semantics_circuit::VmPublicClaimSemanticsCircuit;
use crate::vm_public_claim_semantics_lowering::lower_vm_public_claim_semantics_circuit;
use crate::vm_public_logup_circuit::VmPublicLogupCircuit;
use crate::vm_public_logup_lowering::lower_vm_public_logup_circuit;
use crate::wire::ProofKind;

/// Discriminants are the circuit identifiers, so two circuits cannot share one.
macro_rules! fixed_circuits {
    ($($circuit:ident = $id:literal in $lane:expr;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u32)]
        pub(crate) enum FixedCircuit {
            $($circuit = $id),*
        }

        impl FixedCircuit {
            /// Every circuit, in lowering and anchor order.
            pub(crate) const ALL: &[Self] = &[$(Self::$circuit),*];

            /// The verifier lane that owns the circuit, or none if every proof kind runs it.
            const fn verifier_id(self) -> Option<u32> {
                match self {
                    $(Self::$circuit => $lane),*
                }
            }
        }
    };
}

fixed_circuits! {
    Statement = 1 in None;
    VmClaim = 2 in Some(SEGMENT_VERIFIER_ID);
    VmPublicLogup = 3 in Some(SEGMENT_VERIFIER_ID);
    VmComposition = 4 in Some(SEGMENT_VERIFIER_ID);
    Poseidon2Composition = 5 in Some(POSEIDON2_VERIFIER_ID);
    LeftComposition = 6 in Some(LEFT_RECURSION_VERIFIER_ID);
    RightComposition = 7 in Some(RIGHT_RECURSION_VERIFIER_ID);
    VmPcs = 10 in Some(SEGMENT_VERIFIER_ID);
    Poseidon2Pcs = 11 in Some(POSEIDON2_VERIFIER_ID);
    LeftPcs = 12 in Some(LEFT_RECURSION_VERIFIER_ID);
    RightPcs = 13 in Some(RIGHT_RECURSION_VERIFIER_ID);
    VmFri = 20 in Some(SEGMENT_VERIFIER_ID);
    Poseidon2Fri = 21 in Some(POSEIDON2_VERIFIER_ID);
    LeftFri = 22 in Some(LEFT_RECURSION_VERIFIER_ID);
    RightFri = 23 in Some(RIGHT_RECURSION_VERIFIER_ID);
}

impl FixedCircuit {
    pub(crate) const fn id(self) -> u32 {
        self as u32
    }

    /// The only proof kind that runs the circuit, or none if all of them do.
    fn proof_kind(self) -> Option<ProofKind> {
        self.verifier_id()
            .map(|lane| lane_proof_kind(lane).expect("the table names verifier lanes"))
    }

    fn runs_in(self, proof_kind: ProofKind) -> bool {
        self.proof_kind().is_none_or(|kind| kind == proof_kind)
    }

    fn anchor_mode(self) -> CircuitAnchorMode {
        match self.proof_kind() {
            None => CircuitAnchorMode::ALL,
            Some(ProofKind::SegmentLeaf) => CircuitAnchorMode::SEGMENT,
            Some(ProofKind::BinaryNode) => CircuitAnchorMode::BINARY,
            Some(ProofKind::EmptyLeaf) => unreachable!("no verifier lane runs in an empty leaf"),
        }
    }

    /// The owning lane of a circuit that reads one verifier's inputs.
    fn lane(self) -> u32 {
        self.verifier_id()
            .expect("lane circuits belong to one verifier")
    }
}

/// One graph per table entry, either verifier references or proof witnesses.
#[derive(Clone, Copy)]
pub(crate) struct FixedCircuits<'a> {
    pub(crate) statement: &'a StatementSemanticsCircuit,
    pub(crate) vm_claim: &'a VmPublicClaimSemanticsCircuit,
    pub(crate) vm_public_logup: &'a VmPublicLogupCircuit,
    pub(crate) vm_composition: &'a VmAirCompositionCircuit,
    pub(crate) poseidon2_composition: &'a VmAirCompositionCircuit,
    pub(crate) left_composition: &'a RecursionAirCompositionCircuit,
    pub(crate) right_composition: &'a RecursionAirCompositionCircuit,
    pub(crate) vm_pcs: &'a PcsDeepCircuit,
    pub(crate) poseidon2_pcs: &'a PcsDeepCircuit,
    pub(crate) left_pcs: &'a PcsDeepCircuit,
    pub(crate) right_pcs: &'a PcsDeepCircuit,
    pub(crate) vm_fri: &'a FriVerifierCircuit,
    pub(crate) poseidon2_fri: &'a FriVerifierCircuit,
    pub(crate) left_fri: &'a FriVerifierCircuit,
    pub(crate) right_fri: &'a FriVerifierCircuit,
}

impl<'a> FixedCircuits<'a> {
    pub(crate) fn segment_composition_lanes(&self) -> [SegmentCompositionInputLane<'a>; 2] {
        [
            (FixedCircuit::VmComposition, self.vm_composition),
            (
                FixedCircuit::Poseidon2Composition,
                self.poseidon2_composition,
            ),
        ]
        .map(|(slot, circuit)| SegmentCompositionInputLane {
            verifier_id: slot.lane(),
            circuit_id: slot.id(),
            circuit,
        })
    }

    pub(crate) fn recursion_composition_lanes(&self) -> [RecursionCompositionInputLane<'a>; 2] {
        [
            (
                FixedCircuit::LeftComposition,
                LEFT_STATEMENT_SCOPE,
                self.left_composition,
            ),
            (
                FixedCircuit::RightComposition,
                RIGHT_STATEMENT_SCOPE,
                self.right_composition,
            ),
        ]
        .map(
            |(slot, statement_scope, circuit)| RecursionCompositionInputLane {
                verifier_id: slot.lane(),
                circuit_id: slot.id(),
                statement_scope,
                circuit,
            },
        )
    }

    pub(crate) fn pcs_lanes(&self) -> [PcsDeepCircuitLane<'a>; 4] {
        [
            (FixedCircuit::VmPcs, self.vm_pcs),
            (FixedCircuit::Poseidon2Pcs, self.poseidon2_pcs),
            (FixedCircuit::LeftPcs, self.left_pcs),
            (FixedCircuit::RightPcs, self.right_pcs),
        ]
        .map(|(slot, circuit)| PcsDeepCircuitLane {
            verifier_id: slot.lane(),
            circuit_id: slot.id(),
            circuit,
        })
    }

    pub(crate) fn fri_lanes(&self) -> [FriVerifierCircuitLane<'a>; 4] {
        [
            (FixedCircuit::VmFri, self.vm_fri),
            (FixedCircuit::Poseidon2Fri, self.poseidon2_fri),
            (FixedCircuit::LeftFri, self.left_fri),
            (FixedCircuit::RightFri, self.right_fri),
        ]
        .map(|(slot, circuit)| FriVerifierCircuitLane {
            verifier_id: slot.lane(),
            circuit_id: slot.id(),
            circuit,
        })
    }

    /// Anchors of every circuit but the segment compositions, whose input lanes
    /// carry their own.
    pub(crate) fn anchors(&self) -> Vec<CircuitAnchorLane<'a>> {
        let segment_compositions = self.segment_composition_lanes().map(|lane| lane.circuit_id);
        FixedCircuit::ALL
            .iter()
            .filter(|slot| !segment_compositions.contains(&slot.id()))
            .map(|&slot| CircuitAnchorLane {
                circuit_id: slot.id(),
                circuit: self.graph(slot),
                active_in: slot.anchor_mode(),
            })
            .collect()
    }

    fn graph(&self, slot: FixedCircuit) -> &'a ConstraintCircuit {
        match slot {
            FixedCircuit::Statement => self.statement.circuit(),
            FixedCircuit::VmClaim => self.vm_claim.circuit(),
            FixedCircuit::VmPublicLogup => self.vm_public_logup.circuit(),
            FixedCircuit::VmComposition => self.vm_composition.circuit(),
            FixedCircuit::Poseidon2Composition => self.poseidon2_composition.circuit(),
            FixedCircuit::LeftComposition => self.left_composition.circuit(),
            FixedCircuit::RightComposition => self.right_composition.circuit(),
            FixedCircuit::VmPcs => self.vm_pcs.circuit(),
            FixedCircuit::Poseidon2Pcs => self.poseidon2_pcs.circuit(),
            FixedCircuit::LeftPcs => self.left_pcs.circuit(),
            FixedCircuit::RightPcs => self.right_pcs.circuit(),
            FixedCircuit::VmFri => self.vm_fri.circuit(),
            FixedCircuit::Poseidon2Fri => self.poseidon2_fri.circuit(),
            FixedCircuit::LeftFri => self.left_fri.circuit(),
            FixedCircuit::RightFri => self.right_fri.circuit(),
        }
    }

    /// Lowers the witnesses of `proof_kind` against these references.
    pub(crate) fn lower(
        &self,
        traces: &mut CircuitTraces,
        witness: &FixedCircuits<'_>,
        proof_kind: ProofKind,
    ) -> Result<(), (FixedCircuit, LoweringError)> {
        for &slot in FixedCircuit::ALL
            .iter()
            .filter(|slot| slot.runs_in(proof_kind))
        {
            self.lower_one(traces, witness, slot)
                .map_err(|error| (slot, error))?;
        }
        Ok(())
    }

    fn lower_one(
        &self,
        traces: &mut CircuitTraces,
        witness: &FixedCircuits<'_>,
        slot: FixedCircuit,
    ) -> Result<(), LoweringError> {
        let id = slot.id();
        match slot {
            FixedCircuit::Statement => {
                lower_statement_semantics_circuit(traces, id, self.statement, witness.statement)
            }
            FixedCircuit::VmClaim => {
                lower_vm_public_claim_semantics_circuit(traces, id, self.vm_claim, witness.vm_claim)
            }
            FixedCircuit::VmPublicLogup => lower_vm_public_logup_circuit(
                traces,
                id,
                self.vm_public_logup,
                witness.vm_public_logup,
            ),
            FixedCircuit::VmComposition => lower_vm_air_composition_circuit(
                traces,
                id,
                self.vm_composition,
                witness.vm_composition,
            ),
            FixedCircuit::Poseidon2Composition => lower_vm_air_composition_circuit(
                traces,
                id,
                self.poseidon2_composition,
                witness.poseidon2_composition,
            ),
            FixedCircuit::LeftComposition => lower_recursion_air_composition_circuit(
                traces,
                id,
                self.left_composition,
                witness.left_composition,
            ),
            FixedCircuit::RightComposition => lower_recursion_air_composition_circuit(
                traces,
                id,
                self.right_composition,
                witness.right_composition,
            ),
            FixedCircuit::VmPcs => lower_pcs_deep_circuit(traces, id, self.vm_pcs, witness.vm_pcs),
            FixedCircuit::Poseidon2Pcs => {
                lower_pcs_deep_circuit(traces, id, self.poseidon2_pcs, witness.poseidon2_pcs)
            }
            FixedCircuit::LeftPcs => {
                lower_pcs_deep_circuit(traces, id, self.left_pcs, witness.left_pcs)
            }
            FixedCircuit::RightPcs => {
                lower_pcs_deep_circuit(traces, id, self.right_pcs, witness.right_pcs)
            }
            FixedCircuit::VmFri => {
                lower_fri_verifier_circuit(traces, id, self.vm_fri, witness.vm_fri)
            }
            FixedCircuit::Poseidon2Fri => {
                lower_fri_verifier_circuit(traces, id, self.poseidon2_fri, witness.poseidon2_fri)
            }
            FixedCircuit::LeftFri => {
                lower_fri_verifier_circuit(traces, id, self.left_fri, witness.left_fri)
            }
            FixedCircuit::RightFri => {
                lower_fri_verifier_circuit(traces, id, self.right_fri, witness.right_fri)
            }
        }
    }
}

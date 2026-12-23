//! Checked encoding of a native universal proof as one recursion-child wire.
//!
//! Binds the child's protocol, statement, and kind to the frozen profile.
//! `stark_openings` expands the proof itself.

use core::fmt;

use crate::profile::{FrozenProtocolProfile, RootProofWire};
use crate::recursive_proof::RecursionProof;
use crate::stark_openings::{StarkOpeningError, StarkOpeningLayout, StarkOpeningSource};
use crate::wire::{ProofKind, Qm31Wire, WireError};

/// Encodes one verified-shape native recursion proof for use as a child.
pub fn adapt_recursion_child(
    profile: &FrozenProtocolProfile,
    proof: &RecursionProof,
) -> Result<Box<RootProofWire>, RecursionChildError> {
    let manifest = profile.manifest();
    if proof.protocol != manifest.protocol_id()
        || proof.statement.job().complete().protocol() != manifest.protocol_id()
    {
        return Err(RecursionChildError::ProtocolMismatch);
    }
    if proof.component_claim.log_sizes != *profile.recursion_program().component_log_sizes() {
        return Err(RecursionChildError::ComponentLogSizeMismatch);
    }
    let expected_kind = proof_kind_for_statement(&proof.statement);
    if proof.component_claim.proof_kind != expected_kind {
        return Err(RecursionChildError::ProofKindMismatch);
    }

    let stark = StarkOpeningLayout {
        config: manifest.recursion_pcs().config(),
        program: profile.recursion_program(),
        shape: &manifest.manifest().recursion_proof_shape,
    }
    .expand(StarkOpeningSource {
        stark: &proof.stark_proof,
        aux: &proof.stark_aux,
        interaction_log_sizes: &proof.interaction_claim.log_sizes,
        claimed_sums: proof
            .interaction_claim
            .claimed_sums
            .into_array()
            .map(Qm31Wire::from),
        interaction_pow: proof.interaction_pow,
    })
    .map_err(RecursionChildError::Openings)?;
    let wire = RootProofWire::new(
        manifest.manifest().version,
        expected_kind,
        proof.statement,
        *stark,
    )?;
    Ok(Box::new(wire))
}

fn proof_kind_for_statement(statement: &crate::statement::SpanStatement) -> ProofKind {
    if statement.slots().height() == 0 {
        if statement.body().is_empty() {
            ProofKind::EmptyLeaf
        } else {
            ProofKind::SegmentLeaf
        }
    } else {
        ProofKind::BinaryNode
    }
}

/// A native recursion proof cannot be represented by the frozen child wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecursionChildError {
    Wire(WireError),
    Openings(StarkOpeningError),
    ProtocolMismatch,
    ProofKindMismatch,
    ComponentLogSizeMismatch,
}

impl fmt::Display for RecursionChildError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wire(error) => error.fmt(formatter),
            Self::Openings(error) => write!(formatter, "recursion child proof: {error}"),
            Self::ProtocolMismatch => formatter.write_str("recursion child protocol differs"),
            Self::ProofKindMismatch => {
                formatter.write_str("recursion child kind differs from its statement")
            }
            Self::ComponentLogSizeMismatch => {
                formatter.write_str("recursion child component geometry differs")
            }
        }
    }
}

impl std::error::Error for RecursionChildError {}

impl From<WireError> for RecursionChildError {
    fn from(error: WireError) -> Self {
        Self::Wire(error)
    }
}

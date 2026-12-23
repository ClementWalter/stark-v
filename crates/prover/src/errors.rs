use stwo::core::verifier::VerificationError as StwoVerificationError;
use thiserror::Error;

#[derive(Clone, Debug, Error)]
pub enum VerificationError {
    #[error("Proof has no preprocessing commitment.")]
    MissingProofPreprocessingCommitment,
    #[error("Verifier preprocessing has no commitment root.")]
    MissingVerifierPreprocessingCommitment,
    #[error("Proof preprocessing commitment does not match verifier preprocessing.")]
    PreprocessingCommitmentMismatch,
    #[error("Invalid logup sum.")]
    InvalidLogupSum,
    #[error("VM shared-relation claim does not match its committed interactions.")]
    InvalidSharedRelationClaim,
    #[error("VM and Poseidon2 shared-relation claims do not cancel.")]
    SharedRelationMismatch,
    #[error("Public clock {clock} exceeds the longest segment, {max} cycles.")]
    SegmentTooLong { clock: u32, max: u32 },
    #[error(transparent)]
    Shape(#[from] crate::proof_shape::ProofShapeError),
    #[error("Proof has invalid structure: {0}.")]
    InvalidStructure(String),
    #[error(transparent)]
    PublicData(#[from] crate::public_checks::PublicDataError),
    #[error("Trace rows can wrap the instruction clock around the field.")]
    TraceTooLarge,
    #[error("Relation {relation} can hold {terms} LogUp terms, enough to cancel in the field.")]
    TooManyTerms { relation: String, terms: u64 },
    #[error("Interaction proof of work failed.")]
    InteractionProofOfWork,
    #[error(transparent)]
    Stwo(#[from] StwoVerificationError),
}

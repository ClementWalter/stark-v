//! VM public LogUp tuples in verifier circuit order.
//!
//! The native claim stores machine words. The circuit supplies constrained
//! limbs and presence bits for every slot of a fixed-capacity claim.

use air::relations::relation_types::{journal, memory_access, merkle, registers_state};
use air::trace::{MEMORY_SPACE, REGISTER_SPACE};
use air::trees::{FINAL_MEMORY_ROLE, INITIAL_MEMORY_ROLE, PROGRAM_ROLE};
use stwo::core::fields::m31::M31;

#[derive(Clone, Copy)]
pub enum Sign {
    Positive,
    Negative,
}

pub enum Scalar {
    InitialPc,
    FinalPc,
    Clock,
    JournalCount,
    JournalLastClock,
    RegisterClock(usize),
    OutputAddress(usize),
    OutputClock(usize),
}

pub enum Word {
    InitialRegister(usize),
    FinalRegister(usize),
    Input(usize),
    Output(usize),
}

/// Presence bit and digest words of one tree root.
pub type RootClaim<V> = (V, [V; 8]);

/// A missing native root is skipped. A padded circuit slot carries its mask.
pub trait BoundaryClaim {
    type Value: Clone + From<M31> + core::ops::Add<Output = Self::Value>;
    type Error;

    fn scalar(&self, field: Scalar) -> Self::Value;
    fn bytes(&self, word: Word) -> Result<[Self::Value; 4], Self::Error>;
    fn initial_journal(&self) -> [Self::Value; 8];
    fn final_journal(&self) -> [Self::Value; 8];
    /// Program, initial memory and final memory roots. Slots are fixed because
    /// each one selects the role of its tree.
    fn roots(&self) -> [Option<RootClaim<Self::Value>>; 3];
    fn inputs(&self) -> impl Iterator<Item = (Self::Value, Self::Value)>;
    fn outputs(&self) -> impl Iterator<Item = Self::Value>;
}

/// Tuple widths and challenge positions follow the AIR schema.
pub enum Tuple<V> {
    Registers([V; registers_state::ARITY]),
    Memory([V; memory_access::ARITY]),
    Merkle([V; merkle::ARITY]),
    Journal([V; journal::ARITY]),
}

pub const PUBLIC_CHALLENGES: [u32; 4] = [
    registers_state::CHALLENGE_INDEX,
    memory_access::CHALLENGE_INDEX,
    merkle::CHALLENGE_INDEX,
    journal::CHALLENGE_INDEX,
];

/// Input words are contiguous at four-byte intervals.
pub fn input_offset(index: u32) -> u32 {
    index.saturating_mul(air::WORD_BYTES)
}

/// Each mandatory tuple belongs to the segment. Optional tuples also require
/// their own presence bit, even when the remaining words happen to be zero.
pub fn visit_public_terms<C: BoundaryClaim>(
    claim: &C,
    mut emit: impl FnMut(Sign, Option<C::Value>, Tuple<C::Value>) -> Result<(), C::Error>,
) -> Result<(), C::Error> {
    use Scalar::*;
    use Sign::{Negative, Positive};
    use Tuple::*;

    let constant = |n: u32| C::Value::from(M31::from(n));
    emit(
        Positive,
        None,
        Registers([claim.scalar(InitialPc), constant(1)]),
    )?;

    let journal_tuple = |step, clock, [a, b, c, d, e, f, g, h]: [C::Value; 8]| {
        Journal([step, clock, a, b, c, d, e, f, g, h])
    };
    emit(
        Positive,
        None,
        journal_tuple(constant(0), constant(0), claim.initial_journal()),
    )?;
    emit(
        Negative,
        None,
        journal_tuple(
            claim.scalar(JournalCount),
            claim.scalar(JournalLastClock),
            claim.final_journal(),
        ),
    )?;
    emit(
        Negative,
        None,
        Registers([claim.scalar(FinalPc), claim.scalar(Clock) + constant(1)]),
    )?;

    let roles = [PROGRAM_ROLE, INITIAL_MEMORY_ROLE, FINAL_MEMORY_ROLE];
    for (root, role) in claim.roots().into_iter().zip(roles) {
        let Some((present, [a, b, c, d, e, f, g, h])) = root else {
            continue;
        };
        // The root is the node at index zero and depth zero of its tree.
        let index = constant(0);
        let depth = constant(0);
        let tuple = [index, depth, a, b, c, d, e, f, g, h, constant(role)];
        emit(Positive, Some(present), Merkle(tuple))?;
    }

    let memory = |space, address, clock, [a, b, c, d]: [C::Value; 4]| {
        Memory([constant(space), address, clock, a, b, c, d])
    };
    for reg in 0..32 {
        let address = constant(reg as u32);
        emit(
            Positive,
            None,
            memory(
                REGISTER_SPACE,
                address.clone(),
                constant(0),
                claim.bytes(Word::InitialRegister(reg))?,
            ),
        )?;
        emit(
            Negative,
            None,
            memory(
                REGISTER_SPACE,
                address,
                claim.scalar(RegisterClock(reg)),
                claim.bytes(Word::FinalRegister(reg))?,
            ),
        )?;
    }
    for (index, (present, address)) in claim.inputs().enumerate() {
        emit(
            Positive,
            Some(present),
            memory(
                MEMORY_SPACE,
                address,
                constant(0),
                claim.bytes(Word::Input(index))?,
            ),
        )?;
    }
    for (index, present) in claim.outputs().enumerate() {
        emit(
            Negative,
            Some(present),
            memory(
                MEMORY_SPACE,
                claim.scalar(OutputAddress(index)),
                claim.scalar(OutputClock(index)),
                claim.bytes(Word::Output(index))?,
            ),
        )?;
    }
    Ok(())
}

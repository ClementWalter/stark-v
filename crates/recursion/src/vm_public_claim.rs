//! Canonical commitments for the VM claim hidden inside a segment leaf.
//!
//! The existing VM claim contains variable-length input and output vectors,
//! register access clocks, and optional roots. A recursion leaf commits that
//! complete value before drawing relation challenges, while the fixed root
//! statement exposes only semantic execution boundaries and IO digests. Raw
//! machine words are split into 16-bit limbs so the encoding remains injective
//! over all `u32` values.

use core::fmt;

use air::digest::{IoDigest, M31Word, VmPublicClaimDigest};
use prover::poseidon2_channel::poseidon2_hash_m31_words;
use prover::public_data::{IoEntries, PublicData};

pub(crate) const VM_PUBLIC_CLAIM_HASH_DOMAIN: u16 = 0x5643;
pub(crate) const PUBLIC_INPUT_HASH_DOMAIN: u16 = 0x5649;
pub(crate) const PUBLIC_OUTPUT_HASH_DOMAIN: u16 = 0x564f;

#[derive(Clone, Copy)]
#[repr(u16)]
enum ClaimTag {
    Claim = 1,
    InitialPc = 2,
    FinalPc = 3,
    Clock = 4,
    InitialRegisters = 5,
    FinalRegisters = 6,
    RegisterLastClocks = 7,
    ProgramRoot = 8,
    InitialRwRoot = 9,
    FinalRwRoot = 10,
    IoHeader = 11,
    InputWords = 12,
    OutputWords = 13,
    Shape = 14,
    InitialPublicIoState = 15,
    FinalPublicIoState = 16,
    JournalCount = 17,
    JournalLastClock = 18,
    PublicInput = 20,
    PublicOutput = 21,
}

impl ClaimTag {
    fn word(self) -> M31Word {
        M31Word::from(self as u16)
    }
}

/// Verifier-owned capacity of the fixed VM public-claim encoding.
///
/// The recursion preprocessing fixes this shape. Each claim carries the same
/// number of input and output slots, with absent suffix slots constrained to
/// zero, so neither vector length can alter the verifier circuit or hash
/// schedule.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct VmPublicClaimShape {
    max_input_words: u32,
    max_output_words: u32,
}

impl VmPublicClaimShape {
    /// Const-generic wire width for the profile's statically bounded slots.
    pub(crate) const fn fixed_word_count(max_input_words: u32, max_output_words: u32) -> usize {
        canonical_layout::word_count(Self {
            max_input_words,
            max_output_words,
        })
        .expect("fixed claim layout fits the address space")
    }

    pub fn new(max_input_words: u32, max_output_words: u32) -> Result<Self, VmPublicClaimError> {
        M31Word::try_from(max_input_words).map_err(|_| {
            VmPublicClaimError::ShapeCapacityOutOfRange {
                field: "input words",
                capacity: max_input_words,
            }
        })?;
        M31Word::try_from(max_output_words).map_err(|_| {
            VmPublicClaimError::ShapeCapacityOutOfRange {
                field: "output words",
                capacity: max_output_words,
            }
        })?;
        let shape = Self {
            max_input_words,
            max_output_words,
        };
        let word_count = canonical_layout::word_count(shape)
            .ok_or(VmPublicClaimError::ShapeWordCountOverflow)?;
        let last_word = word_count
            .checked_sub(1)
            .and_then(|index| u32::try_from(index).ok())
            .and_then(|index| M31Word::try_from(index).ok());
        if last_word.is_none() {
            return Err(VmPublicClaimError::ShapeWordCountOutOfRange { word_count });
        }
        Ok(shape)
    }

    pub const fn max_input_words(self) -> u32 {
        self.max_input_words
    }

    pub const fn max_output_words(self) -> u32 {
        self.max_output_words
    }

    pub fn claim_word_count(self) -> usize {
        canonical_layout::word_count(self)
            .expect("validated VM public-claim shape has a representable word count")
    }
}

/// Constraint class of one word in the canonical fixed claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmPublicClaimWordKind {
    Constant(M31Word),
    Boolean,
    U16,
    Field,
}

/// Word offsets shared by claim encoding and its fixed verifier circuit.
pub mod canonical_layout {
    use super::{
        ClaimTag, M31Word, PublicData, VmPublicClaimError, VmPublicClaimShape,
        VmPublicClaimWordKind, digest, length, limbs, registers, root,
    };

    pub(super) enum Sink<'a> {
        Kinds(&'a mut Vec<VmPublicClaimWordKind>),
        Words(&'a mut Vec<M31Word>, &'a PublicData),
    }

    // The encoder's array length is also the field's width in the offset sum.
    // Only constants evaluate their encoding without a witness.
    macro_rules! claim_layout {
        ($shape:ident, $data:ident; $(
            $vis:vis $width:ident $(for $index:ident in $capacity:ident)? {
                $($name:ident: $kind:ident[$n:literal] = $value:expr,)+
            }
        )+) => {
            $(claim_layout!(@offset $vis $width, 0; $($name: $n,)+);)+

            pub(super) fn visit(
                $shape: VmPublicClaimShape,
                mut target: Sink<'_>,
            ) -> Result<(), VmPublicClaimError> {
                let sink = &mut target;
                $(
                    claim_layout!(@section $($index in $shape.$capacity)? {
                        $(claim_layout!(@field sink, $data, $kind[$n], $value);)+
                    });
                )+
                Ok(())
            }

            pub(super) const fn word_count($shape: VmPublicClaimShape) -> Option<usize> {
                let mut count = 0usize;
                $(
                    let size = claim_layout!(@size $width $(, $shape.$capacity)?);
                    let Some(total) = count.checked_add(size) else { return None };
                    count = total;
                )+
                Some(count)
            }
        };
        (@section $body:block) => { $body };
        (@section $index:ident in $shape:ident.$capacity:ident $body:block) => {
            for $index in 0..$shape.$capacity as usize $body
        };
        (@size $width:ident) => { $width };
        (@size $width:ident, $count:expr) => {{
            let Some(size) = $width.checked_mul($count as usize) else { return None };
            size
        }};
        (@offset $vis:vis $width:ident, $start:expr; $name:ident: $n:literal, $($rest:tt)*) => {
            $vis const $name: usize = $start;
            claim_layout!(@offset $vis $width, $name + $n; $($rest)*);
        };
        (@offset $vis:vis $width:ident, $start:expr;) => {
            $vis const $width: usize = $start;
        };
        (@field $sink:ident, $data:ident, Constant[$n:literal], $value:expr) => {
            let field: [M31Word; $n] = $value;
            match $sink {
                Sink::Kinds(kinds) => kinds.extend(field.map(VmPublicClaimWordKind::Constant)),
                Sink::Words(words, _) => words.extend(field),
            }
        };
        (@field $sink:ident, $data:ident, $kind:ident[$n:literal], $value:expr) => {
            match $sink {
                Sink::Kinds(kinds) => kinds.extend([VmPublicClaimWordKind::$kind; $n]),
                Sink::Words(words, $data) => {
                    let field: [_; $n] = $value;
                    words.extend(field.map(claim_layout!(@encode $kind)));
                }
            }
        };
        (@encode Boolean) => { flag };
        (@encode U16) => { M31Word::from as fn(u16) -> M31Word };
        (@encode Field) => { core::convert::identity::<M31Word> };
    }

    claim_layout! {
        shape, data;
        pub INPUT_SLOTS_START {
            CLAIM_TAG: Constant[1] = [ClaimTag::Claim.word()],
            SHAPE_TAG: Constant[1] = [ClaimTag::Shape.word()],
            MAX_INPUT_WORDS_START: Constant[2] = limbs(shape.max_input_words).map(M31Word::from),
            MAX_OUTPUT_WORDS_START: Constant[2] = limbs(shape.max_output_words).map(M31Word::from),
            INITIAL_PC_TAG: Constant[1] = [ClaimTag::InitialPc.word()],
            INITIAL_PC_START: U16[2] = limbs(data.initial_pc),
            FINAL_PC_TAG: Constant[1] = [ClaimTag::FinalPc.word()],
            FINAL_PC_START: U16[2] = limbs(data.final_pc),
            CLOCK_TAG: Constant[1] = [ClaimTag::Clock.word()],
            CLOCK_START: U16[2] = limbs(data.clock),
            INITIAL_REGISTERS_TAG: Constant[1] = [ClaimTag::InitialRegisters.word()],
            INITIAL_REGISTERS_START: U16[64] = registers(data.initial_regs),
            FINAL_REGISTERS_TAG: Constant[1] = [ClaimTag::FinalRegisters.word()],
            FINAL_REGISTERS_START: U16[64] = registers(data.final_regs),
            REGISTER_LAST_CLOCKS_TAG: Constant[1] = [ClaimTag::RegisterLastClocks.word()],
            REGISTER_LAST_CLOCKS_START: U16[64] = registers(data.reg_last_clock),
            PROGRAM_ROOT_TAG: Constant[1] = [ClaimTag::ProgramRoot.word()],
            PROGRAM_ROOT_PRESENT: Boolean[1] = [data.program_root.is_some()],
            PROGRAM_ROOT_START: Field[8] = root("program root", data.program_root)?,
            INITIAL_RW_ROOT_TAG: Constant[1] = [ClaimTag::InitialRwRoot.word()],
            INITIAL_RW_ROOT_PRESENT: Boolean[1] = [data.initial_rw_root.is_some()],
            INITIAL_RW_ROOT_START: Field[8] = root("initial read-write root", data.initial_rw_root)?,
            FINAL_RW_ROOT_TAG: Constant[1] = [ClaimTag::FinalRwRoot.word()],
            FINAL_RW_ROOT_PRESENT: Boolean[1] = [data.final_rw_root.is_some()],
            FINAL_RW_ROOT_START: Field[8] = root("final read-write root", data.final_rw_root)?,
            INITIAL_PUBLIC_IO_STATE_TAG: Constant[1] = [ClaimTag::InitialPublicIoState.word()],
            INITIAL_PUBLIC_IO_STATE_START: Field[8] =
                digest("initial public I/O state", data.initial_public_io_state)?,
            FINAL_PUBLIC_IO_STATE_TAG: Constant[1] = [ClaimTag::FinalPublicIoState.word()],
            FINAL_PUBLIC_IO_STATE_START: Field[8] =
                digest("final public I/O state", data.final_public_io_state)?,
            JOURNAL_COUNT_TAG: Constant[1] = [ClaimTag::JournalCount.word()],
            JOURNAL_COUNT_START: U16[2] = limbs(data.journal_count),
            JOURNAL_LAST_CLOCK_TAG: Constant[1] = [ClaimTag::JournalLastClock.word()],
            JOURNAL_LAST_CLOCK_START: U16[2] = limbs(data.journal_last_clock),
            IO_HEADER_TAG: Constant[1] = [ClaimTag::IoHeader.word()],
            INPUT_LENGTH_ADDRESS_START: U16[2] = limbs(data.io_entries.input_len_addr),
            INPUT_LENGTH_START: U16[2] = limbs(data.io_entries.input_len),
            OUTPUT_LENGTH_ADDRESS_START: U16[2] = limbs(data.io_entries.output_len_addr),
            OUTPUT_DATA_ADDRESS_START: U16[2] = limbs(data.io_entries.output_data_addr),
            OUTPUT_LENGTH_START: U16[2] = limbs(data.io_entries.output_len),
            HEADER_OUTPUT_WORD_COUNT_START: U16[2] =
                length("output words", data.io_entries.output_words.len())?,
            INPUT_WORDS_TAG: Constant[1] = [ClaimTag::InputWords.word()],
            INPUT_WORD_COUNT_START: U16[2] =
                length("input words", data.io_entries.input_words.len())?,
        }
        INPUT_SLOT_WORDS for index in max_input_words {
            INPUT_PRESENT: Boolean[1] = [index < data.io_entries.input_words.len()],
            INPUT_VALUE: U16[2] =
                limbs(data.io_entries.input_words.get(index).copied().unwrap_or(0)),
        }
        OUTPUT_HEADER_WORDS {
            OUTPUT_WORDS_TAG: Constant[1] = [ClaimTag::OutputWords.word()],
            OUTPUT_WORD_COUNT: U16[2] = length("output words", data.io_entries.output_words.len())?,
        }
        OUTPUT_SLOT_WORDS for index in max_output_words {
            OUTPUT_PRESENT: Boolean[1] = [index < data.io_entries.output_words.len()],
            OUTPUT_ADDRESS: U16[2] =
                limbs(data.io_entries.output_words.get(index).map_or(0, |w| w.addr)),
            OUTPUT_VALUE: U16[2] =
                limbs(data.io_entries.output_words.get(index).map_or(0, |w| w.value)),
            OUTPUT_CLOCK: U16[2] =
                limbs(data.io_entries.output_words.get(index).map_or(0, |w| w.clock)),
        }
    }

    fn flag(value: bool) -> M31Word {
        M31Word::from(u16::from(value))
    }

    // The IO hash AIR supplies the tag and both capacity limbs as constants.
    pub(crate) const IO_PREFIX_WORDS: usize = 3;

    pub(crate) fn input_io_indices(shape: VmPublicClaimShape) -> impl Iterator<Item = usize> {
        (INPUT_LENGTH_ADDRESS_START..OUTPUT_LENGTH_ADDRESS_START)
            .chain(INPUT_WORD_COUNT_START..output_words_tag(shape))
    }

    pub(crate) fn output_io_indices(shape: VmPublicClaimShape) -> impl Iterator<Item = usize> {
        (OUTPUT_LENGTH_ADDRESS_START..HEADER_OUTPUT_WORD_COUNT_START)
            .chain(output_word_count_start(shape)..output_slots_start(shape))
            .chain(
                (0..shape.max_output_words() as usize).flat_map(move |index| {
                    // Access clocks belong to the VM proof only.
                    output_slot_present(shape, index)..output_slot_clock_start(shape, index)
                }),
            )
    }

    pub(crate) fn input_io_words(shape: VmPublicClaimShape) -> usize {
        IO_PREFIX_WORDS + input_io_indices(shape).count()
    }

    pub(crate) fn output_io_words(shape: VmPublicClaimShape) -> usize {
        IO_PREFIX_WORDS + output_io_indices(shape).count()
    }

    const fn input_slot_start(index: usize) -> usize {
        INPUT_SLOTS_START + index * INPUT_SLOT_WORDS
    }

    pub const fn input_slot_present(index: usize) -> usize {
        input_slot_start(index) + INPUT_PRESENT
    }

    pub const fn input_slot_value_start(index: usize) -> usize {
        input_slot_start(index) + INPUT_VALUE
    }

    const fn output_header_start(shape: VmPublicClaimShape) -> usize {
        input_slot_start(shape.max_input_words() as usize)
    }

    pub const fn output_words_tag(shape: VmPublicClaimShape) -> usize {
        output_header_start(shape) + OUTPUT_WORDS_TAG
    }

    pub const fn output_word_count_start(shape: VmPublicClaimShape) -> usize {
        output_header_start(shape) + OUTPUT_WORD_COUNT
    }

    pub const fn output_slots_start(shape: VmPublicClaimShape) -> usize {
        output_header_start(shape) + OUTPUT_HEADER_WORDS
    }

    const fn output_slot_start(shape: VmPublicClaimShape, index: usize) -> usize {
        output_slots_start(shape) + index * OUTPUT_SLOT_WORDS
    }

    pub const fn output_slot_present(shape: VmPublicClaimShape, index: usize) -> usize {
        output_slot_start(shape, index) + OUTPUT_PRESENT
    }

    pub const fn output_slot_address_start(shape: VmPublicClaimShape, index: usize) -> usize {
        output_slot_start(shape, index) + OUTPUT_ADDRESS
    }

    pub const fn output_slot_value_start(shape: VmPublicClaimShape, index: usize) -> usize {
        output_slot_start(shape, index) + OUTPUT_VALUE
    }

    pub const fn output_slot_clock_start(shape: VmPublicClaimShape, index: usize) -> usize {
        output_slot_start(shape, index) + OUTPUT_CLOCK
    }
}

/// Returns the complete verifier-owned word classification for one shape.
pub fn canonical_vm_public_claim_word_kinds(
    shape: VmPublicClaimShape,
) -> Vec<VmPublicClaimWordKind> {
    let mut kinds = Vec::with_capacity(shape.claim_word_count());
    canonical_layout::visit(shape, canonical_layout::Sink::Kinds(&mut kinds))
        .expect("claim word kinds depend only on the validated shape");
    kinds
}

/// Encodes every field that contributes VM public LogUp terms or transcript state.
pub fn canonical_vm_public_claim_words(
    public_data: &PublicData,
    shape: VmPublicClaimShape,
) -> Result<Vec<M31Word>, VmPublicClaimError> {
    validate_vector_capacity(
        "input words",
        public_data.io_entries.input_words.len(),
        shape.max_input_words,
    )?;
    validate_vector_capacity(
        "output words",
        public_data.io_entries.output_words.len(),
        shape.max_output_words,
    )?;
    let mut words = Vec::with_capacity(shape.claim_word_count());
    canonical_layout::visit(
        shape,
        canonical_layout::Sink::Words(&mut words, public_data),
    )?;
    Ok(words)
}

/// Commits the exact VM claim that the leaf's public-LogUp circuit consumes.
pub fn vm_public_claim_digest(
    public_data: &PublicData,
    shape: VmPublicClaimShape,
) -> Result<VmPublicClaimDigest, VmPublicClaimError> {
    let words = canonical_vm_public_claim_words(public_data, shape)?;
    vm_public_claim_digest_from_words(&words, shape)
}

/// Commits an already encoded fixed VM claim without reconstructing host data.
pub fn vm_public_claim_digest_from_words(
    words: &[M31Word],
    shape: VmPublicClaimShape,
) -> Result<VmPublicClaimDigest, VmPublicClaimError> {
    validate_claim_word_count(words, shape)?;
    Ok(VmPublicClaimDigest::from(poseidon2_hash_m31_words(
        words,
        M31Word::from(VM_PUBLIC_CLAIM_HASH_DOMAIN),
    )))
}

pub(crate) fn public_input_prefix(
    shape: VmPublicClaimShape,
) -> [M31Word; canonical_layout::IO_PREFIX_WORDS] {
    let [low, high] = limbs(shape.max_input_words).map(M31Word::from);
    [ClaimTag::PublicInput.word(), low, high]
}

pub(crate) fn public_output_prefix(
    shape: VmPublicClaimShape,
) -> [M31Word; canonical_layout::IO_PREFIX_WORDS] {
    let [low, high] = limbs(shape.max_output_words).map(M31Word::from);
    [ClaimTag::PublicOutput.word(), low, high]
}

/// Commits the application-visible input independently of proof access clocks.
pub fn public_input_digest(
    io: &IoEntries,
    shape: VmPublicClaimShape,
) -> Result<IoDigest, VmPublicClaimError> {
    let words = canonical_public_input_words(io, shape)?;
    Ok(IoDigest::from(poseidon2_hash_m31_words(
        &words,
        M31Word::from(PUBLIC_INPUT_HASH_DOMAIN),
    )))
}

/// Fixed application-input words consumed by the input-digest hash AIR.
pub fn canonical_public_input_words(
    io: &IoEntries,
    shape: VmPublicClaimShape,
) -> Result<Vec<M31Word>, VmPublicClaimError> {
    validate_vector_capacity("input words", io.input_words.len(), shape.max_input_words)?;
    let mut words = Vec::with_capacity(canonical_layout::input_io_words(shape));
    words.extend(public_input_prefix(shape));
    append_u32(&mut words, io.input_len_addr);
    append_u32(&mut words, io.input_len);
    append_length(&mut words, "input words", io.input_words.len())?;
    for index in 0..shape.max_input_words as usize {
        let value = io.input_words.get(index).copied();
        words.push(M31Word::from(u16::from(value.is_some())));
        append_u32(&mut words, value.unwrap_or(0));
    }
    Ok(words)
}

/// Derives the public-input hash stream from the fixed VM claim encoding.
pub fn canonical_public_input_words_from_claim(
    claim: &[M31Word],
    shape: VmPublicClaimShape,
) -> Result<Vec<M31Word>, VmPublicClaimError> {
    validate_claim_word_count(claim, shape)?;
    let mut words = Vec::with_capacity(canonical_layout::input_io_words(shape));
    words.push(ClaimTag::PublicInput.word());
    words.extend_from_slice(&claim[canonical_layout::MAX_INPUT_WORDS_START..][..2]);
    words.extend(canonical_layout::input_io_indices(shape).map(|index| claim[index]));
    Ok(words)
}

/// Commits the application-visible output while leaving proof-only clocks in the VM claim.
pub fn public_output_digest(
    io: &IoEntries,
    shape: VmPublicClaimShape,
) -> Result<IoDigest, VmPublicClaimError> {
    let words = canonical_public_output_words(io, shape)?;
    Ok(IoDigest::from(poseidon2_hash_m31_words(
        &words,
        M31Word::from(PUBLIC_OUTPUT_HASH_DOMAIN),
    )))
}

/// Fixed application-output words consumed by the output-digest hash AIR.
pub fn canonical_public_output_words(
    io: &IoEntries,
    shape: VmPublicClaimShape,
) -> Result<Vec<M31Word>, VmPublicClaimError> {
    validate_vector_capacity(
        "output words",
        io.output_words.len(),
        shape.max_output_words,
    )?;
    let mut words = Vec::with_capacity(canonical_layout::output_io_words(shape));
    words.extend(public_output_prefix(shape));
    append_u32(&mut words, io.output_len_addr);
    append_u32(&mut words, io.output_data_addr);
    append_u32(&mut words, io.output_len);
    append_length(&mut words, "output words", io.output_words.len())?;
    for index in 0..shape.max_output_words as usize {
        let word = io.output_words.get(index);
        words.push(M31Word::from(u16::from(word.is_some())));
        append_u32(&mut words, word.map_or(0, |word| word.addr));
        append_u32(&mut words, word.map_or(0, |word| word.value));
    }
    Ok(words)
}

/// Derives the public-output hash stream from the fixed VM claim encoding.
pub fn canonical_public_output_words_from_claim(
    claim: &[M31Word],
    shape: VmPublicClaimShape,
) -> Result<Vec<M31Word>, VmPublicClaimError> {
    validate_claim_word_count(claim, shape)?;
    let mut words = Vec::with_capacity(canonical_layout::output_io_words(shape));
    words.push(ClaimTag::PublicOutput.word());
    words.extend_from_slice(&claim[canonical_layout::MAX_OUTPUT_WORDS_START..][..2]);
    words.extend(canonical_layout::output_io_indices(shape).map(|index| claim[index]));
    Ok(words)
}

/// Commits the public input directly from the fixed VM claim encoding.
pub fn public_input_digest_from_claim(
    claim: &[M31Word],
    shape: VmPublicClaimShape,
) -> Result<IoDigest, VmPublicClaimError> {
    let words = canonical_public_input_words_from_claim(claim, shape)?;
    Ok(IoDigest::from(poseidon2_hash_m31_words(
        &words,
        M31Word::from(PUBLIC_INPUT_HASH_DOMAIN),
    )))
}

/// Commits the public output directly from the fixed VM claim encoding.
pub fn public_output_digest_from_claim(
    claim: &[M31Word],
    shape: VmPublicClaimShape,
) -> Result<IoDigest, VmPublicClaimError> {
    let words = canonical_public_output_words_from_claim(claim, shape)?;
    Ok(IoDigest::from(poseidon2_hash_m31_words(
        &words,
        M31Word::from(PUBLIC_OUTPUT_HASH_DOMAIN),
    )))
}

fn validate_claim_word_count(
    claim: &[M31Word],
    shape: VmPublicClaimShape,
) -> Result<(), VmPublicClaimError> {
    let expected = shape.claim_word_count();
    if claim.len() == expected {
        Ok(())
    } else {
        Err(VmPublicClaimError::ClaimWordCountMismatch {
            expected,
            actual: claim.len(),
        })
    }
}

fn limbs(value: u32) -> [u16; 2] {
    [value as u16, (value >> 16) as u16]
}

fn registers(values: [u32; 32]) -> [u16; 64] {
    core::array::from_fn(|i| limbs(values[i / 2])[i % 2])
}

fn length(field: &'static str, length: usize) -> Result<[u16; 2], VmPublicClaimError> {
    u32::try_from(length)
        .map(limbs)
        .map_err(|_| VmPublicClaimError::LengthOutOfRange { field, length })
}

fn append_u32(words: &mut Vec<M31Word>, value: u32) {
    words.extend(limbs(value).map(M31Word::from));
}

fn append_length(
    words: &mut Vec<M31Word>,
    field: &'static str,
    count: usize,
) -> Result<(), VmPublicClaimError> {
    words.extend(length(field, count)?.map(M31Word::from));
    Ok(())
}

fn checked_digest(
    values: [u32; 8],
    invalid: impl Fn(usize, u32) -> VmPublicClaimError,
) -> Result<[M31Word; 8], VmPublicClaimError> {
    let mut words = [M31Word::ZERO; 8];
    for (index, value) in values.into_iter().enumerate() {
        words[index] = M31Word::try_from(value).map_err(|_| invalid(index, value))?;
    }
    Ok(words)
}

fn digest(field: &'static str, values: [u32; 8]) -> Result<[M31Word; 8], VmPublicClaimError> {
    checked_digest(values, |index, value| {
        VmPublicClaimError::NonCanonicalDigest {
            field,
            index,
            value,
        }
    })
}

fn root(field: &'static str, values: Option<[u32; 8]>) -> Result<[M31Word; 8], VmPublicClaimError> {
    checked_digest(values.unwrap_or_default(), |index, value| {
        VmPublicClaimError::NonCanonicalRoot {
            field,
            index,
            value,
        }
    })
}

fn validate_vector_capacity(
    field: &'static str,
    length: usize,
    capacity: u32,
) -> Result<(), VmPublicClaimError> {
    let capacity = usize::try_from(capacity)
        .map_err(|_| VmPublicClaimError::ShapeCapacityOutOfRange { field, capacity })?;
    if length > capacity {
        return Err(VmPublicClaimError::VectorExceedsShape {
            field,
            length,
            capacity,
        });
    }
    Ok(())
}

/// A VM claim that cannot enter the canonical digest input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmPublicClaimError {
    ClaimWordCountMismatch {
        expected: usize,
        actual: usize,
    },
    LengthOutOfRange {
        field: &'static str,
        length: usize,
    },
    NonCanonicalRoot {
        field: &'static str,
        index: usize,
        value: u32,
    },
    NonCanonicalDigest {
        field: &'static str,
        index: usize,
        value: u32,
    },
    ShapeCapacityOutOfRange {
        field: &'static str,
        capacity: u32,
    },
    ShapeWordCountOverflow,
    ShapeWordCountOutOfRange {
        word_count: usize,
    },
    VectorExceedsShape {
        field: &'static str,
        length: usize,
        capacity: usize,
    },
}

impl fmt::Display for VmPublicClaimError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClaimWordCountMismatch { expected, actual } => write!(
                formatter,
                "VM public claim has {actual} words, expected {expected}"
            ),
            Self::LengthOutOfRange { field, length } => {
                write!(
                    formatter,
                    "VM public claim has {length} {field}, exceeding u32"
                )
            }
            Self::NonCanonicalRoot {
                field,
                index,
                value,
            } => write!(
                formatter,
                "VM public claim {field} limb {index} is 0x{value:08x}, not canonical M31"
            ),
            Self::NonCanonicalDigest {
                field,
                index,
                value,
            } => write!(
                formatter,
                "VM public claim {field} limb {index} is 0x{value:08x}, not canonical M31"
            ),
            Self::ShapeCapacityOutOfRange { field, capacity } => write!(
                formatter,
                "VM public-claim shape has {capacity} {field}, which is not a canonical M31 count"
            ),
            Self::ShapeWordCountOverflow => {
                write!(
                    formatter,
                    "VM public-claim shape word count overflows usize"
                )
            }
            Self::ShapeWordCountOutOfRange { word_count } => write!(
                formatter,
                "VM public-claim shape has {word_count} words, exceeding canonical M31 indices"
            ),
            Self::VectorExceedsShape {
                field,
                length,
                capacity,
            } => write!(
                formatter,
                "VM public claim has {length} {field}, exceeding its fixed capacity {capacity}"
            ),
        }
    }
}

impl std::error::Error for VmPublicClaimError {}

#[cfg(test)]
pub(crate) mod tests {
    use super::VmPublicClaimWordKind::{Boolean, Constant, Field, U16};
    use super::canonical_layout as layout;
    use super::*;
    use air::digest::Digest8;
    use prover::public_data::OutputWord;
    use rstest::rstest;
    use stwo::core::fields::m31::P as M31_MODULUS;

    pub(crate) fn shape() -> VmPublicClaimShape {
        VmPublicClaimShape::new(3, 3).expect("fixture claim shape is canonical")
    }

    pub(crate) fn public_data() -> PublicData {
        let mut initial_regs = [0_u32; 32];
        initial_regs[1] = 0x8000_0001;
        let mut final_regs = initial_regs;
        final_regs[2] = 9;
        let mut reg_last_clock = [0_u32; 32];
        reg_last_clock[2] = 7;
        PublicData {
            initial_pc: 0x1000,
            final_pc: 0x1004,
            clock: 8,
            initial_regs,
            final_regs,
            initial_public_io_state: [31, 32, 33, 34, 35, 36, 37, 38],
            final_public_io_state: [41, 42, 43, 44, 45, 46, 47, 48],
            journal_count: 2,
            journal_last_clock: 7,
            reg_last_clock,
            program_root: Some([1, 2, 3, 4, 5, 6, 7, 8]),
            initial_rw_root: Some([11, 12, 13, 14, 15, 16, 17, 18]),
            final_rw_root: Some([21, 22, 23, 24, 25, 26, 27, 28]),
            io_entries: IoEntries {
                input_len_addr: 0x0f_0000,
                input_len: 5,
                input_words: vec![5, 0x4433_2211, 0x55],
                output_len: 4,
                output_len_addr: 0x10_0004,
                output_data_addr: 0x10_0008,
                output_words: vec![
                    OutputWord {
                        addr: 0x10_0004,
                        value: 4,
                        clock: 6,
                    },
                    OutputWord {
                        addr: 0x10_0008,
                        value: 0x8877_6655,
                        clock: 7,
                    },
                ],
            },
        }
    }

    #[test]
    fn vm_public_claim_digest_matches_its_conformance_value() {
        assert_eq!(
            vm_public_claim_digest(&public_data(), shape()),
            Ok(VmPublicClaimDigest::from(Digest8::new(
                [
                    1_636_917_925_u32,
                    1_984_664_855,
                    1_530_135_605,
                    552_129_825,
                    650_833_680,
                    1_806_526_749,
                    48_163_153,
                    535_405_577,
                ]
                .map(|value| { M31Word::try_from(value).expect("conformance word is canonical") }),
            )))
        );
    }

    #[rstest]
    #[case::shape(layout::MAX_INPUT_WORDS_START, 2, Constant(M31Word::from(3)), 3)]
    #[case::register_high(layout::INITIAL_REGISTERS_START + 3, 19, U16, 0x8000)]
    #[case::root_flag(layout::PROGRAM_ROOT_PRESENT, 211, Boolean, 1)]
    #[case::root_limb(layout::INITIAL_RW_ROOT_START + 7, 229, Field, 18)]
    #[case::input_value(layout::input_slot_value_start(1), 284, U16, 0x2211)]
    #[case::output_tag(
        layout::output_words_tag(shape()),
        289,
        Constant(M31Word::from(13)),
        13
    )]
    #[case::output_value(layout::output_slot_value_start(shape(), 1), 302, U16, 0x6655)]
    #[case::output_clock(layout::output_slot_clock_start(shape(), 1), 304, U16, 7)]
    #[case::padding(layout::output_slot_present(shape(), 2), 306, Boolean, 0)]
    fn claim_offsets_kinds_and_words_match_the_fixture(
        #[case] offset: usize,
        #[case] expected_offset: usize,
        #[case] expected_kind: VmPublicClaimWordKind,
        #[case] expected_value: u32,
    ) {
        let kinds = canonical_vm_public_claim_word_kinds(shape());
        let words = canonical_vm_public_claim_words(&public_data(), shape()).unwrap();
        assert_eq!(
            (offset, kinds[offset], words[offset].as_u32()),
            (expected_offset, expected_kind, expected_value)
        );
    }

    #[rstest]
    #[case::empty(0, 0, 283)]
    #[case::inputs_only(2, 0, 289)]
    #[case::outputs_only(0, 1, 290)]
    #[case::asymmetric(4, 2, 309)]
    #[case::frozen(1_025, 1_025, 10_533)]
    fn declared_width_matches_both_claim_streams(
        #[case] inputs: u32,
        #[case] outputs: u32,
        #[case] expected: usize,
    ) {
        let shape = VmPublicClaimShape::new(inputs, outputs).unwrap();
        let mut data = public_data();
        data.io_entries.input_words.truncate(inputs as usize);
        data.io_entries.output_words.truncate(outputs as usize);
        let kinds = canonical_vm_public_claim_word_kinds(shape);
        let words = canonical_vm_public_claim_words(&data, shape).unwrap();
        assert_eq!(
            [shape.claim_word_count(), kinds.len(), words.len()],
            [expected; 3]
        );
    }

    #[test]
    fn output_digest_from_claim_excludes_the_access_clock() {
        let mut words = canonical_vm_public_claim_words(&public_data(), shape()).unwrap();
        words[layout::output_slot_clock_start(shape(), 1)] = M31Word::from(42);
        assert_eq!(
            public_output_digest_from_claim(&words, shape()).unwrap(),
            public_output_digest(&public_data().io_entries, shape()).unwrap()
        );
    }

    type IoEncoder<T> = fn(&T, VmPublicClaimShape) -> Result<Vec<M31Word>, VmPublicClaimError>;

    #[rstest]
    #[case::input(canonical_public_input_words, canonical_public_input_words_from_claim)]
    #[case::output(
        canonical_public_output_words,
        canonical_public_output_words_from_claim
    )]
    fn claim_projection_matches_the_padded_public_io_stream(
        #[case] encode: IoEncoder<IoEntries>,
        #[case] project: IoEncoder<[M31Word]>,
    ) {
        let shape = VmPublicClaimShape::new(4, 3).unwrap();
        let data = public_data();
        let claim = canonical_vm_public_claim_words(&data, shape).unwrap();
        assert_eq!(
            project(&claim, shape).unwrap(),
            encode(&data.io_entries, shape).unwrap()
        );
    }

    #[test]
    fn vm_public_claim_digest_binds_register_last_clocks() {
        let first = public_data();
        let mut second = public_data();
        second.reg_last_clock[2] += 1;
        assert_ne!(
            vm_public_claim_digest(&first, shape()),
            vm_public_claim_digest(&second, shape())
        );
    }

    #[test]
    fn vm_public_claim_digest_binds_initial_journal_state() {
        let first = public_data();
        let mut second = public_data();
        second.initial_public_io_state[0] += 1;
        assert_ne!(
            vm_public_claim_digest(&first, shape()),
            vm_public_claim_digest(&second, shape())
        );
    }

    #[test]
    fn vm_public_claim_digest_binds_final_journal_state() {
        let first = public_data();
        let mut second = public_data();
        second.final_public_io_state[0] += 1;
        assert_ne!(
            vm_public_claim_digest(&first, shape()),
            vm_public_claim_digest(&second, shape())
        );
    }

    #[test]
    fn vm_public_claim_digest_binds_journal_count() {
        let first = public_data();
        let mut second = public_data();
        second.journal_count += 1;
        assert_ne!(
            vm_public_claim_digest(&first, shape()),
            vm_public_claim_digest(&second, shape())
        );
    }

    #[test]
    fn vm_public_claim_digest_binds_journal_last_clock() {
        let first = public_data();
        let mut second = public_data();
        second.journal_last_clock += 1;
        assert_ne!(
            vm_public_claim_digest(&first, shape()),
            vm_public_claim_digest(&second, shape())
        );
    }

    #[test]
    fn vm_public_claim_digest_binds_input_vector_boundaries() {
        let first = public_data();
        let mut second = public_data();
        second.io_entries.input_words.push(0);
        assert_ne!(
            vm_public_claim_digest(&first, shape()),
            vm_public_claim_digest(&second, shape())
        );
    }

    #[test]
    fn vm_public_claim_digest_binds_the_last_output_clock() {
        let first = public_data();
        let mut second = public_data();
        second
            .io_entries
            .output_words
            .last_mut()
            .expect("fixture output is nonempty")
            .clock += 1;
        assert_ne!(
            vm_public_claim_digest(&first, shape()),
            vm_public_claim_digest(&second, shape())
        );
    }

    #[test]
    fn vm_public_claim_digest_distinguishes_absent_and_zero_roots() {
        let mut absent = public_data();
        absent.program_root = None;
        let mut zero = public_data();
        zero.program_root = Some([0; 8]);
        assert_ne!(
            vm_public_claim_digest(&absent, shape()),
            vm_public_claim_digest(&zero, shape())
        );
    }

    #[test]
    fn public_input_digest_does_not_alias_a_high_machine_word_with_zero() {
        let first = public_data().io_entries;
        let mut second = public_data().io_entries;
        second.input_words[0] = 0;
        assert_ne!(
            public_input_digest(&first, shape()),
            public_input_digest(&second, shape())
        );
    }

    #[test]
    fn public_output_digest_excludes_proof_only_access_clocks() {
        let first = public_data().io_entries;
        let mut second = public_data().io_entries;
        second.output_words[1].clock += 1;
        assert_eq!(
            public_output_digest(&first, shape()),
            public_output_digest(&second, shape())
        );
    }

    #[test]
    fn non_canonical_root_limb_is_rejected() {
        let mut value = public_data();
        value
            .program_root
            .as_mut()
            .expect("fixture root is present")[7] = M31_MODULUS;
        assert_eq!(
            vm_public_claim_digest(&value, shape()),
            Err(VmPublicClaimError::NonCanonicalRoot {
                field: "program root",
                index: 7,
                value: M31_MODULUS,
            })
        );
    }

    #[test]
    fn non_canonical_journal_digest_limb_is_rejected() {
        let mut value = public_data();
        value.final_public_io_state[7] = M31_MODULUS;
        assert_eq!(
            vm_public_claim_digest(&value, shape()),
            Err(VmPublicClaimError::NonCanonicalDigest {
                field: "final public I/O state",
                index: 7,
                value: M31_MODULUS,
            })
        );
    }

    #[test]
    fn public_input_digest_binds_the_exact_byte_length() {
        let first = public_data().io_entries;
        let mut second = public_data().io_entries;
        second.input_len -= 1;
        assert_ne!(
            public_input_digest(&first, shape()),
            public_input_digest(&second, shape())
        );
    }

    #[test]
    fn public_output_digest_binds_the_last_output_value() {
        let first = public_data().io_entries;
        let mut second = public_data().io_entries;
        second
            .output_words
            .last_mut()
            .expect("fixture output is nonempty")
            .value ^= 1;
        assert_ne!(
            public_output_digest(&first, shape()),
            public_output_digest(&second, shape())
        );
    }
}

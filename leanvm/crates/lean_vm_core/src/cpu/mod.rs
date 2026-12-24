//! Whole-program assembly over GF(2^64) (`doc/leanvm/main.tex`): the instruction tables
//! sharing the state / memory / bytecode buses, bound to one field-valued
//! commitment and verified oracle-free. Addresses, the program counter, and read
//! counts are g-powers, so every increment is a free ×g. Machine-word arithmetic
//! is over `E = F192 = K[y]/(y³+y+1)` (XOR degree 1, MUL_NATIVE degree 2),
//! with each word carried by three committed `K = F64` limbs. `KECCAK` adds the
//! memory/state/bytecode plumbing for one Keccak-f sponge step whose relation
//! is discharged by the Keccak reduction (see [`crate::keccak`]). All
//! challenges and transcript scalars live in the same tower E.
//!
//! Adapted from leanVM's `crates/prover/lean_vm_core/src/cpu/mod.rs` at commit 9c35d83.
//! Copyright (c) 2026 leanEthereum (its LICENSE-MIT).
//! Copyright 2026 Succinct Labs, Benedikt Bunz, and William Wang (its LICENSE-APACHE).

use crate::leaf::{self, Block, ColumnClaim, Coord};
use crate::pcs;
use crate::table_sumcheck;
use crate::tables::{self, FillCtx};
use crate::witness;
use fiat_shamir_prover::ProverState;
use primitives::field::{F64, F192, g_pow};
use verifier::keccak::word_claims;
use verifier::layout::machine::Kind;
use verifier::layout::{
    GLOBAL_COLUMN_BASES, MEMORY_0, N_COLUMNS, NUM_GLOBAL_COLUMNS, PUBLIC_AXIS, TABLE_WIDTHS, block_kappa_sources,
    column_kind, public_input_lines,
};

mod execute;
#[cfg(test)]
mod forged;
pub mod hints;
mod layout;
mod segments;
mod trace;
pub(crate) use execute::Cell;
pub use execute::{ExecError, Execution, Fault, Memory, execute};
use isa::Program;
pub use isa::{DerefMode, Op, Stats};
pub use layout::*;
pub(crate) use trace::{Drow, Jrow, Krow, Srow, Trace, Xrow};

/// Announce the prover's sizes (`log_mem`, every table's row count, the PCS rate) by
/// writing them onto the scalar stream, which binds them into the state and lets the
/// verifier reconstruct the layout, every table's height following from its rows. The
/// public statement (program + input) is not announced here; it seeds the transcript at
/// construction (the program's Fiat-Shamir IV). The boundary states are derived from the
/// program, so they need no binding.
fn announce_public(ps: &mut ProverState, log_mem: usize, rows: [usize; tables::N_TABLES], log_inv_rate: usize) {
    ps.add_scalar(F192::new(log_mem as u64, 0, 0));
    for n in rows {
        ps.add_scalar(F192::new(n as u64, 0, 0));
    }
    ps.add_scalar(F192::new(log_inv_rate as u64, 0, 0));
}

/// Why [`prove`] produced no proof.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProveError {
    /// `log_inv_rate` is outside the range the WHIR configuration accepts (1, 2, 3 or 4).
    InvalidRate { log_inv_rate: usize },
    /// The program has no execution on this input and advice: a failed `assert`,
    /// a wild pointer, advice that does not fit, ...
    Execution(ExecError),
    /// The run read these cells before anything wrote them, so their values would be
    /// the prover's. A placed `KECCAK` write's kept bytes escape this check:
    /// [`Execution::unconstrained_reads`] says how the program pins them.
    UnconstrainedReads(Vec<u32>),
    /// The committed witness is `2^log_committed` words, outside the
    /// `2^MIN_STACKED_LOG..=2^MAX_STACKED_LOG` every verifier accepts
    WitnessOutOfRange { log_committed: usize },
    /// A proof-of-work grind found no nonce below [`fiat_shamir_prover::GRIND_TRIES`]: the specification's prover
    /// gives no proof.
    GrindFailed,
}

impl std::fmt::Display for ProveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidRate { log_inv_rate } => write!(f, "log_inv_rate {log_inv_rate} is not supported"),
            Self::Execution(e) => write!(f, "{e}"),
            Self::UnconstrainedReads(cells) => write!(
                f,
                "the program read {} cell(s) before anything wrote them, first at {:?}: a source read \
                 of a cell nothing stores, or a store the lowering dropped or misplaced",
                cells.len(),
                &cells[..cells.len().min(8)]
            ),
            Self::WitnessOutOfRange { log_committed } => write!(
                f,
                "the committed witness would be 2^{log_committed} words, outside the verifiable 2^{}..=2^{}",
                pcs::MIN_STACKED_LOG,
                pcs::MAX_STACKED_LOG
            ),
            Self::GrindFailed => write!(f, "{}", fiat_shamir_prover::GrindFailed),
        }
    }
}

impl std::error::Error for ProveError {}

/// Per side, which table (if any) owns each bus block, as `(table, column base)`.
type BlockOwners = [Vec<Option<(usize, usize)>>; 3];
/// Each table's `(column base, committed column count)` in the global schema.
type TableSpans = Vec<(usize, usize)>;

/// Blocks sourced from a table's height belong to it; the boundary, memory and
/// bytecode blocks belong to none and keep their own column claims at ζ.
fn block_owners(log_bytecode: usize, sides: [usize; 3]) -> BlockOwners {
    let src = block_kappa_sources(log_bytecode);
    let mut it = src
        .into_iter()
        .map(|(source, _)| source.checked_sub(2).map(|t| (t, GLOBAL_COLUMN_BASES[t])));
    sides.map(|n| it.by_ref().take(n).collect())
}

/// The bus's public wiring: per side which table owns each block, and each table's
/// column span. Derived from the program and the announced layout alone, so a
/// verifier builds the same one.
fn bus_wiring(program: &Program, l: &Layout) -> (BlockOwners, TableSpans) {
    let owners = block_owners(
        crate::log2_strict_usize(program.prog.len()),
        [l.push.len(), l.pull.len(), l.count.len()],
    );
    (owners, table_spans())
}

/// The table sumcheck carries every committed column of a table: the PCS opens each at its table's point.
fn table_spans() -> TableSpans {
    GLOBAL_COLUMN_BASES.into_iter().zip(TABLE_WIDTHS).collect()
}

/// The per-table inputs to the table sumcheck (§sec:air), in schema order: each
/// table's committed columns and its summand, its bus forms, one per tree, each weighted by
/// that tree's power of `ξ`, shared by every table.
fn table_inputs<'a>(
    taus: &[usize; tables::N_TABLES],
    bus: &leaf::BusProof,
    cols: &'a [&'a [F64]],
    spans: &[(usize, usize)],
    xi: F192,
) -> Vec<table_sumcheck::TableInput<'a>> {
    let pows = primitives::field::powers(xi, verifier::N_BUS_TREES);
    (taus.iter().zip(spans).enumerate())
        .map(|(t, (&tau, &(start, n)))| {
            let bus_forms = (0..verifier::N_BUS_TREES).map(|s| bus.forms[s][t].scaled(pows[s]));
            table_sumcheck::TableInput {
                tau,
                cols: &cols[start..start + n],
                form: leaf::BusForm::sum(bus_forms),
            }
        })
        .collect()
}

/// Table `table`'s claims on its words at its point, as its Keccak reduction's claims on the permutation's output and
/// on the committed block (`verifier`'s [`word_claims`]), batched by one challenge.
fn keccak_output_claim(
    ps: &mut ProverState,
    table: usize,
    table_claims: &[table_sumcheck::Claims],
) -> keccak_gkr::OutputClaim {
    let claims = &table_claims[table];
    let values: Vec<_> = claims.evals.iter().map(to_scalar).collect();
    let words = word_claims(table, to_scalar(&ps.sample()), &values);
    let scalars = |weights: Vec<verifier::E>| weights.into_iter().map(from_scalar).collect();
    keccak_gkr::OutputClaim {
        instance: claims.chi.clone(),
        weights: scalars(words.output.0),
        value: from_scalar(words.output.1),
        block_weights: scalars(words.input.0),
    }
}

/// The reductions' openings as one ring-switched opening of the stack, `offsets` their carriers' places in its `2^mu`
/// words. The opener takes one offset for all: with several openings it is the whole stack's, and each point ends with
/// the bits that select its carrier's window, where `eq` is zero on every other word.
fn ring_claims(openings: Vec<keccak_gkr::Opening>, offsets: &[usize], mu: usize) -> pcs::RingSwitchOpen {
    let mut rings: Vec<_> = (openings.into_iter().zip(offsets))
        .map(|(opening, &offset)| opening.into_pcs_claims(offset))
        .collect();
    if rings.len() == 1 {
        return rings.remove(0);
    }
    let claims = rings.into_iter().flat_map(|ring| {
        let offset = ring.offset;
        ring.claims.into_iter().map(move |mut claim| {
            let bits = claim.suffix_point.len()..mu;
            let select = |bit: usize| if offset >> bit & 1 == 1 { F192::ONE } else { F192::ZERO };
            claim.suffix_point.extend(bits.map(select));
            claim
        })
    });
    pcs::RingSwitchOpen {
        offset: 0,
        claims: claims.collect(),
    }
}

/// Prove the program on the given public input and witness ([`execute`]): run it (witness generation),
/// then write the proof's bytes, everything the verifier reads. Returns the proof and the
/// run [`Stats`], or why no proof was made ([`ProveError`]). `log_inv_rate`
/// selects the PCS rate and is announced in the Fiat-Shamir transcript before
/// the commitment.
#[tracing::instrument(name = "Prove", skip_all, fields(log_inv_rate))]
pub fn prove(
    program: &Program,
    witness: &[(String, Vec<Vec<F192>>)],
    public_input: [F192; 2],
    log_inv_rate: usize,
) -> Result<(Vec<u8>, Stats), ProveError> {
    if !(pcs::MIN_LOG_INV_RATE..=pcs::MAX_LOG_INV_RATE).contains(&log_inv_rate) {
        return Err(ProveError::InvalidRate { log_inv_rate });
    }
    let (exec, keccak_blocks) = crate::stage!("Execute program", || {
        let mut keccak_blocks = crate::keccak::Blocks::default();
        let exec = execute::execute_with(program, witness, public_input, &mut keccak_blocks.0);
        (exec, keccak_blocks)
    });
    prove_execution(
        program,
        exec.map_err(ProveError::Execution)?,
        keccak_blocks,
        public_input,
        log_inv_rate,
    )
}

/// [`prove`] from a run and the lanes its `KECCAK` steps read.
fn prove_execution(
    program: &Program,
    exec: Execution,
    keccak_blocks: crate::keccak::Blocks,
    public_input: [F192; 2],
    log_inv_rate: usize,
) -> Result<(Vec<u8>, Stats), ProveError> {
    // A live value that came from outside the constraint system would make the proof
    // about a weaker statement than the program text, so it is refused here, on the one
    // path every proof takes, rather than left to whichever test happens to look.
    if !exec.unconstrained_reads.is_empty() {
        return Err(ProveError::UnconstrainedReads(exec.unconstrained_reads));
    }
    // The layout follows from the run's sizes alone: a run past the window is refused
    // before its witness is built.
    let layout = layout_of(
        crate::log2_strict_usize(program.prog.len()),
        crate::log2_strict_usize(exec.mem.len()),
        exec.trace.row_counts(),
    );
    if layout.shape.mu > pcs::MAX_STACKED_LOG {
        return Err(ProveError::WitnessOutOfRange {
            log_committed: layout.shape.mu,
        });
    }
    let cycles = exec.cycles;
    let w = crate::stage!("Build witness", || build(program, &exec, layout, vec![keccak_blocks]));
    let memory_used = exec.mem_used;
    drop(exec);
    // The public statement (program digest + input) seeds the transcript, so
    // every challenge depends on the exact program and public input.
    let ps = ProverState::new(
        verifier::Digest(program.bytecode().fiat_shamir_iv()).words(),
        verifier::Digest(public_input_bytes(&public_input)).words(),
    );
    prove_witness(ps, program, w, cycles, memory_used, public_input, log_inv_rate)
}

/// Prove that `w` is the witness of a run of `program` on `public_input`, the statement that seeded `ps`: `cycles`
/// instructions over `memory_used` cells, which only the returned [`Stats`] report.
fn prove_witness(
    mut ps: ProverState,
    program: &Program,
    mut w: Witness,
    cycles: usize,
    memory_used: usize,
    public_input: [F192; 2],
    log_inv_rate: usize,
) -> Result<(Vec<u8>, Stats), ProveError> {
    let committed_size = w.committed_size();
    // Announce the prover's sizes, then commit and take the commitment's OOD sample, before any other challenge.
    announce_public(&mut ps, w.log_mem, w.layout.rows, log_inv_rate);
    let committed = crate::stage!("Commit", || {
        pcs::commit(&mut ps, &w.q, w.layout.shape, log_inv_rate)
    });

    let (points, ring) = prove_claims(&mut ps, program, &mut w, public_input);
    crate::stage!("PCS open", || { pcs::open(&mut ps, committed, w.q, &points, &ring) })
        .map_err(|fiat_shamir_prover::GrindFailed| ProveError::GrindFailed)?;
    Ok((
        ps.into_proof(),
        Stats {
            cycles,
            table_heights: w.layout.rows,
            total_committed: committed_size,
            memory_used,
        },
    ))
}

/// Reduce the run in `w`, whose stack is committed, to the claims on that stack its opening discharges: the points,
/// then the Keccak reductions' ring-switched claims. It takes the virtual columns and the reductions out of `w`.
fn prove_claims(
    ps: &mut ProverState,
    program: &Program,
    w: &mut Witness,
    public_input: [F192; 2],
) -> (Vec<pcs::StackClaim>, pcs::RingSwitchOpen) {
    // Permutations (§keccak), single PCS: a permuting table's carrier is ALWAYS a column in
    // `w.q` (the table is filled to the reduction's floor, so the proof shape is uniform
    // and there is no fork on whether it has rows). The Keccak reductions' claims and
    // EVERY leanVM point claim are discharged together by ONE
    // WHIR over this commitment (below). Input lanes and output words bind through the
    // memory bus: their value columns route to the carrier (inputs) and to the reduction's
    // output claim (outputs), so no separate pin claims are needed.
    let (owners, spans) = bus_wiring(program, &w.layout);
    // The columns are windows into `w.q`, so both stages read them in place: the
    // table sumcheck builds a table's few `E` state columns from them on the round
    // it joins and never writes the K-columns back.
    let (bus, table_claims) = {
        let l = &w.layout;
        let cols = w.columns();
        let bus = crate::stage!("Prove bus", || {
            leaf::prove_balance(
                &l.push,
                &l.pull,
                &l.count,
                &cols,
                program.stacked_bytecode(),
                &owners,
                &spans,
                ps,
            )
        });
        let table_claims = crate::stage!("Table sumcheck", || {
            // One sumcheck for every table (§sec:air), at the bus GKR's ζ, whose leaf
            // claims give its target.
            let xi = ps.sample();
            table_sumcheck::prove(&table_inputs(&l.taus, &bus, &cols, &spans, xi), &bus.point, ps)
        });
        (bus, table_claims)
    };
    // The table sumcheck was the virtual columns' last reader.
    drop(std::mem::take(&mut w.virt));

    // The PI binding (§sec:e2e-pi) transmits nothing: its claims are the public
    // input's limb lines at `r_pi`, which the verifier evaluates itself. `r_pi`
    // is still a challenge, squeezed after the commitment so the memory cannot
    // be chosen to fit it.
    let r_pi = ps.sample();
    let keccak_reductions = std::mem::take(&mut w.keccak_reductions);
    let l = &w.layout;
    // Memory binds every step's input and output words. The input lanes' claims route to
    // their carrier through `slot_claims`, the virtual columns' are the Keccak reductions'.
    let slots = finish_claims(l, bus.claims, &table_claims, r_pi, public_input);

    // Run each Keccak reduction over the witness rebuilt from its carrier's input
    // states; it ends on a ring-switched claim on the committed carrier,
    // discharged by the PCS below in the SAME WHIR as every leanVM point claim.
    let mut openings = Vec::new();
    let mut offsets = Vec::new();
    for (reduction, keccak) in l.reductions().into_iter().zip(keccak_reductions) {
        let output = keccak_output_claim(ps, reduction.table, &table_claims);
        let (offset, n_vars) = l.window(reduction.carrier);
        let committed_block = &w.q[offset..][..1 << n_vars];
        openings.push(crate::stage!("Keccak reduction", || {
            keccak.prove(ps, committed_block, &output)
        }));
        offsets.push(offset);
    }
    (slots, ring_claims(openings, &offsets, l.shape.mu))
}

/// Everything the PCS has to open, in the ORDER that feeds the batch's weights:
/// the bus's framework claims, then the table sumcheck's per-table column claims (less the
/// virtual columns', which go to the Keccak reductions), then the three public-input limb
/// claims, each located in its committed slot. Every verifier assembles the same list in
/// the same order.
fn finish_claims(
    l: &Layout,
    bus_claims: Vec<ColumnClaim>,
    table_claims: &[table_sumcheck::Claims],
    r_pi: F192,
    public_input: [F192; 2],
) -> Vec<pcs::StackClaim> {
    let mut claims = bus_claims;
    claims.reserve(N_COLUMNS - NUM_GLOBAL_COLUMNS);
    for (t, (base, width)) in table_spans().into_iter().enumerate() {
        for c in 0..width {
            let col = base + c;
            if column_kind(col) == Kind::Virtual {
                continue; // its table's Keccak reduction's (`keccak_output_claim`)
            }
            claims.push(ColumnClaim {
                col,
                point: table_claims[t].chi.clone(),
                value: table_claims[t].evals[c],
            });
        }
    }
    claims.extend(bind_pi_claim(r_pi, public_input, l));
    slot_claims(l, claims)
}

/// The public-input binding (§sec:e2e-pi): each committed `MEM` limb at
/// `(r, 0,…,0)` must equal the line through that limb of `public_input[0]` and `public_input[1]`.
/// The public input is the statement, so both sides evaluate the lines
/// themselves and build byte-identical claims from their layouts; the prover
/// sends nothing.
fn bind_pi_claim(r: F192, public_input: [F192; 2], l: &Layout) -> [ColumnClaim; 3] {
    let words = public_input.map(|word| [word.c0, word.c1]);
    let mut point = vec![F192::ZERO; l.window(MEMORY_0).1];
    point[PUBLIC_AXIS] = r;
    public_input_lines(words).map(|(col, [x, y])| ColumnClaim {
        col,
        point: point.clone(),
        value: primitives::multilinear::interp_k(F64(x), F64(y), r),
    })
}

/// A field element in the `verifier` crate's type, and back: the same limbs, no arithmetic.
pub fn to_scalar(value: &F192) -> verifier::E {
    verifier::E::new(value.c0, value.c1, value.c2)
}

pub fn from_scalar(value: verifier::E) -> F192 {
    F192::new(value.c0, value.c1, value.c2)
}

/// The statement as the 32 bytes the `verifier` crate takes: the two low limbs of each half, whose top limb is zero.
pub fn public_input_bytes(public_input: &[F192; 2]) -> [u8; 32] {
    assert!(
        public_input.iter().all(|half| half.c2 == 0),
        "a public input half is 128 bits"
    );
    let words = public_input.map(|half| [half.c0, half.c1]);
    let mut bytes = [0; 32];
    for (chunk, word) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(words.as_flattened()) {
        *chunk = word.to_le_bytes();
    }
    bytes
}

/// Verify a proof against the public statement (program + public input). The `verifier` crate does it: this only
/// builds its inputs.
#[tracing::instrument(name = "Verify", skip_all)]
pub fn verify(
    program: &Program,
    public_input: &[F192; 2],
    proof: &[u8],
) -> Result<verifier::Summary, verifier::VerifierError> {
    verifier::verify_execution(program.bytecode(), &public_input_bytes(public_input), proof)
}

/// Lift `ColumnClaim`s to located PCS claims: a claim on column `c` lives in
/// the slot at the column's offset, with the claim's point as the low point.
///
/// A column riding a slot of a shared column has no block of its own: a claim `col(r) = v` on it is an ordinary claim
/// on the shared column, at the point whose low coords are `r` and whose next ones are the slot's bits. No
/// downstream special-casing: it folds into the one opening like every other point claim.
fn slot_claims(l: &Layout, claims: Vec<ColumnClaim>) -> Vec<pcs::StackClaim> {
    let locate = |c: ColumnClaim| pcs::StackClaim::Point {
        offset: l.values_at(c.col).expect("the stack holds a claimed column").start,
        low_point: c.point,
        value: c.value,
    };
    claims.into_iter().map(locate).collect()
}

#[cfg(test)]
mod tests;

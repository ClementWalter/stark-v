//! Proofs of claimed executions, honest or not: a witness from a [`Machine`]'s columns, and the verdict on its proof.

use super::super::*;
use crate::keccak::{Blocks, Reduction, SLOTS};
use isa::Program;
use soundness::Machine;
use verifier::VerifierError;
use verifier::layout::BYTECODE_FINAL_COUNTERS;
use verifier::layout::machine::TABLES;

pub(super) const LOG_INV_RATE: usize = 1;

/// The states table `table` permutes in its first `rows` rows, from every table's `columns`.
fn permuted(table: usize, columns: &[Vec<u64>], rows: usize) -> Vec<[u64; 25]> {
    let first = TABLES[table].permuted.expect("the table permutes");
    let lanes = &columns[GLOBAL_COLUMN_BASES[table] + first..];
    (0..rows)
        .map(|row| std::array::from_fn(|lane| lanes[lane][row]))
        .collect()
}

/// The witness whose columns are `columns`, in global order, a shared column that carries others left empty.
fn witness_of(columns: Vec<Vec<u64>>, rows: [usize; tables::N_TABLES]) -> Witness {
    let log_of = |column: usize| crate::log2_strict_usize(columns[column].len());
    let (log_mem, log_bytecode) = (log_of(MEMORY_0), log_of(BYTECODE_FINAL_COUNTERS));
    let layout = layout_of(log_bytecode, log_mem, rows);
    let mut q = vec![F64::ZERO; layout.shape.committed_len()];
    let keccak_reductions: Vec<Reduction> = (layout.reductions().into_iter())
        .map(|reduction| {
            let table = reduction.table;
            let (start, _) = layout.window(reduction.carrier);
            // SAFETY: `place` writes only words.
            let window = unsafe { primitives::as_uninit_mut(&mut q[start..][..SLOTS << layout.taus[table]]) };
            Blocks(permuted(table, &columns, rows[table])).place(rows[table], window)
        })
        .collect();
    let mut virt = Vec::new();
    for (column, words) in columns.into_iter().enumerate().filter(|(_, words)| !words.is_empty()) {
        let values: Vec<F64> = words.into_iter().map(F64).collect();
        match layout.values_at(column) {
            Some(at) => q[at].copy_from_slice(&values),
            None => virt.push((column, values)),
        }
    }
    Witness {
        q,
        virt,
        layout,
        log_mem,
        keccak_reductions,
    }
}

/// What a proof claims: a program, seeding the transcript, and a public input.
pub(super) struct Statement {
    pub(super) program: Program,
    pub(super) public_input: [F192; 2],
}

impl Statement {
    /// What `machine` executes: its stated program, and its first two cells.
    pub(super) fn of(machine: &Machine) -> Self {
        Self {
            program: machine.stated_program(),
            public_input: [0, 1].map(|cell| from_scalar(machine.memory[cell])),
        }
    }

    pub(super) fn verdict(&self, proof: &[u8]) -> Option<VerifierError> {
        verify(&self.program, &self.public_input, proof).err()
    }

    /// The transcript of its proofs.
    pub(super) fn transcript(&self) -> ProverState {
        ProverState::new(
            verifier::Digest(self.program.bytecode().fiat_shamir_iv()).words(),
            verifier::Digest(public_input_bytes(&self.public_input)).words(),
        )
    }
}

/// `machine`'s witness, from its columns `alter`ed first.
pub(super) fn witness(machine: &Machine, alter: impl FnOnce(&mut [Vec<u64>])) -> Witness {
    let mut columns = machine.columns();
    alter(&mut columns);
    witness_of(columns, machine.announced_rows().map(|rows| rows as usize))
}

/// Prove `statement` from the witness `w` of a run of `program`.
pub(super) fn prove_from(program: &Program, statement: &Statement, w: Witness) -> Vec<u8> {
    let ps = statement.transcript();
    let proved = prove_witness(ps, program, w, 0, 0, statement.public_input, LOG_INV_RATE);
    proved.expect("a proof is made").0
}

/// Prove `statement` from `machine`'s columns, `alter`ed first.
pub(super) fn prove_forged(machine: &Machine, statement: &Statement, alter: impl FnOnce(&mut [Vec<u64>])) -> Vec<u8> {
    prove_from(&machine.stated_program(), statement, witness(machine, alter))
}

/// The verifier's error on `machine` proved as it is.
pub(super) fn verdict(machine: &Machine) -> Option<VerifierError> {
    let statement = Statement::of(machine);
    statement.verdict(&prove_forged(machine, &statement, |_| {}))
}

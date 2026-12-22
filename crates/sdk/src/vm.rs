//! zkVM implementation for stark-v.
//!
//! This module provides the [`StarkV`] struct which implements the
//! [`ere_zkvm_interface::zkVM`] trait.

use crate::DEFAULT_MAX_CYCLES;
use crate::compiler::StarkVProgram;
use anyhow::{anyhow, bail};
use continuation::verify_execution;
use ere_zkvm_interface::{
    CommonError, Input, ProgramExecutionReport, ProgramProvingReport, Proof as EreProof, ProofKind,
    PublicValues, zkVM,
};
use prover::PcsConfig;
use prover::program_binding::HaltState;
use runner::{ProgramCommitment, ProgramCommitmentError, RunResult, WordOpening};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Instant;
use stwo::core::vcs_lifted::blake2_merkle::Blake2sMerkleHasher;

/// Proof bytes exchanged through the zkVM interface.
#[derive(Serialize, Deserialize)]
struct ExecutionProof {
    segment: prover::SegmentProof<Blake2sMerkleHasher>,
    /// Halt-flag word opened in the segment's final memory root.
    halt_flag: Option<WordOpening>,
}

/// stark-v zkVM instance.
///
/// Holds a compiled program, configuration, and cached preprocessing data.
pub struct StarkV {
    /// Compiled ELF program.
    program: StarkVProgram,
    /// State every proof of `program` must start from.
    commitment: Result<ProgramCommitment, ProgramCommitmentError>,
    /// Maximum cycles before aborting.
    max_cycles: u64,
    /// PCS configuration.
    config: PcsConfig,
    /// Cached preprocessing data (Merkle tree + extended evals).
    preprocessing: prover::Preprocessing,
}

impl StarkV {
    /// Create a new stark-v instance with a compiled program.
    pub fn new(program: StarkVProgram, config: PcsConfig) -> Self {
        Self {
            commitment: ProgramCommitment::from_elf(&program.elf_bytes),
            program,
            max_cycles: DEFAULT_MAX_CYCLES,
            preprocessing: prover::preprocess(config),
            config,
        }
    }

    /// Set the maximum cycles for execution.
    pub fn with_max_cycles(mut self, max_cycles: u64) -> Self {
        self.max_cycles = max_cycles;
        self
    }

    /// Set the PCS configuration.
    ///
    /// Regenerates preprocessing data since it depends on the blowup factor.
    pub fn with_config(mut self, config: PcsConfig) -> Self {
        self.config = config;
        self.preprocessing = prover::preprocess(config);
        self
    }

    /// Get the ELF bytes.
    pub fn elf_bytes(&self) -> &[u8] {
        &self.program.elf_bytes
    }

    fn commitment(&self) -> anyhow::Result<&ProgramCommitment> {
        self.commitment
            .as_ref()
            .map_err(|err| anyhow!("The program cannot be committed: {err}"))
    }

    /// Runs the program, refusing an ending that verification would refuse.
    fn run(&self, input: &Input) -> anyhow::Result<RunResult> {
        let run = runner::run_with_input(&self.program.elf_bytes, input.stdin(), self.max_cycles)?;
        ensure_success(HaltState {
            flag_raised: run.halt_flag.as_ref().is_some_and(|flag| flag.value != 0),
            self_loop: self
                .commitment()?
                .is_self_loop(run.final_pc, &run.final_regs),
        })?;
        Ok(run)
    }
}

/// A guest panic loops with the halt flag down, so it is not a success.
fn ensure_success(halt: HaltState) -> anyhow::Result<()> {
    if !halt.is_success() {
        bail!("the guest stopped without finishing its output routine: {halt:?}");
    }
    Ok(())
}

fn reject_unsupported_input(input: &Input) -> anyhow::Result<()> {
    if input.proofs.is_some() {
        bail!(CommonError::unsupported_input("no dedicated proofs stream"));
    }
    Ok(())
}

fn extract_output_payload_bytes(
    output_data_addr: u32,
    output_len: u32,
    output_words: &[(u32, u32)],
) -> anyhow::Result<Vec<u8>> {
    if output_len == 0 {
        return Ok(Vec::new());
    }

    let output_len = output_len as usize;
    let mut words_by_addr = BTreeMap::new();
    for &(addr, value) in output_words {
        words_by_addr.insert(addr, value);
    }

    let mut output = Vec::with_capacity(output_len);
    for offset in 0..output_len {
        let byte_addr = output_data_addr.wrapping_add(offset as u32);
        let aligned_addr = byte_addr & !3;
        let byte_idx = (byte_addr & 3) as usize;

        let word = words_by_addr.get(&aligned_addr).ok_or_else(|| {
            CommonError::deserialize(
                "proof public output",
                "stark-v",
                anyhow!("missing output word at address 0x{aligned_addr:08x}"),
            )
        })?;

        output.push(word.to_le_bytes()[byte_idx]);
    }

    Ok(output)
}

impl zkVM for StarkV {
    fn execute(&self, input: &Input) -> anyhow::Result<(PublicValues, ProgramExecutionReport)> {
        reject_unsupported_input(input)?;

        let start = Instant::now();
        let run_result = self.run(input)?;

        let output = run_result.output.clone().unwrap_or_default();
        let report = ProgramExecutionReport {
            total_num_cycles: run_result.cycles,
            execution_duration: start.elapsed(),
            ..Default::default()
        };

        Ok((output, report))
    }

    fn prove(
        &self,
        input: &Input,
        proof_kind: ProofKind,
    ) -> anyhow::Result<(PublicValues, EreProof, ProgramProvingReport)> {
        reject_unsupported_input(input)?;
        if proof_kind != ProofKind::Compressed {
            bail!(CommonError::unsupported_proof_kind(
                proof_kind,
                [ProofKind::Compressed]
            ));
        }

        let start = Instant::now();
        let run_result = self.run(input)?;
        let output = run_result.output.clone().unwrap_or_default();

        let halt_flag = run_result.halt_flag.clone();
        let segment = prover::prove_rv32im(run_result, self.config, &self.preprocessing)?;
        let proof = ExecutionProof { segment, halt_flag };
        let proof_bytes = postcard::to_allocvec(&proof)
            .map_err(|err| CommonError::serialize("proof", "postcard", err))?;

        Ok((
            output,
            EreProof::Compressed(proof_bytes),
            ProgramProvingReport::new(start.elapsed()),
        ))
    }

    fn verify(&self, proof: &EreProof) -> anyhow::Result<PublicValues> {
        let EreProof::Compressed(proof_bytes) = proof else {
            bail!(CommonError::unsupported_proof_kind(
                proof.kind(),
                [ProofKind::Compressed]
            ));
        };

        let ExecutionProof { segment, halt_flag } = postcard::from_bytes(proof_bytes)
            .map_err(|err| CommonError::deserialize("proof", "postcard", err))?;
        let io = segment.vm.public_data.io_entries.clone();

        let execution = verify_execution(
            vec![segment],
            halt_flag.as_ref(),
            self.commitment()?,
            self.config,
            &self.preprocessing,
        )
        .map_err(|err| anyhow!("Proof verification failed: {err}"))?;
        ensure_success(execution.halt)?;

        let output_words = io
            .output_words
            .iter()
            .map(|word| (word.addr, word.value))
            .collect::<Vec<_>>();
        let output =
            extract_output_payload_bytes(io.output_data_addr, io.output_len, &output_words)?;

        Ok(output)
    }

    fn name(&self) -> &'static str {
        "stark-v"
    }

    fn sdk_version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_starkv_creation() {
        let program = StarkVProgram {
            elf_bytes: vec![1, 2, 3],
        };
        let vm = StarkV::new(program, PcsConfig::default());
        assert_eq!(vm.elf_bytes(), &[1, 2, 3]);
        assert_eq!(vm.max_cycles, DEFAULT_MAX_CYCLES);
    }

    #[test]
    fn test_extract_output_payload_bytes_skips_output_len_word() {
        let output_words = vec![
            (0x1004, 5),
            (0x1008, u32::from_le_bytes(*b"ABCD")),
            (0x100c, u32::from_le_bytes([b'E', 0, 0, 0])),
        ];

        let output = extract_output_payload_bytes(0x1008, 5, &output_words).unwrap();
        assert_eq!(output, b"ABCDE");
    }

    #[test]
    fn test_extract_output_payload_bytes_handles_unaligned_output_start() {
        let output_words = vec![
            (0x1004, 6),
            (0x1008, u32::from_le_bytes([0xaa, 0x11, 0x22, 0x33])),
            (0x100c, u32::from_le_bytes([0x44, 0x55, 0x66, 0xbb])),
        ];

        let output = extract_output_payload_bytes(0x1009, 6, &output_words).unwrap();
        assert_eq!(output, [0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
    }

    #[test]
    fn test_extract_output_payload_bytes_errors_when_word_missing() {
        let output_words = vec![(0x1004, 5), (0x1008, u32::from_le_bytes(*b"ABCD"))];

        let err = extract_output_payload_bytes(0x1008, 5, &output_words).unwrap_err();
        assert!(
            err.to_string()
                .contains("missing output word at address 0x0000100c")
        );
    }

    #[test]
    fn a_proof_of_a_panic_is_rejected() {
        prover::e2e::ensure_guest_built();
        let elf = std::fs::read(prover::e2e::guest_bin_dir().join("lui_output"))
            .expect("guest ELF is built");
        let elf_bytes = prover::e2e::without_halt_flag_store(&elf);
        let vm = StarkV::new(StarkVProgram { elf_bytes }, PcsConfig::default());
        let run =
            runner::run_with_input(&vm.program.elf_bytes, &[], vm.max_cycles).expect("guest halts");
        let halt_flag = run.halt_flag.clone();
        let segment =
            prover::prove_rv32im(run, vm.config, &vm.preprocessing).expect("segment proves");
        let bytes = postcard::to_allocvec(&ExecutionProof { segment, halt_flag })
            .expect("proof serializes");
        let error = vm
            .verify(&EreProof::Compressed(bytes))
            .expect_err("a panic is not a success");
        assert!(
            error
                .to_string()
                .contains("without finishing its output routine")
        );
    }
}

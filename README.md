# stark-v

A RISC-V zkVM for client-side proving.

stark-v generates STARK proofs for the RV32IM instructions and guest ABI that
the runner and AIR currently support.

> :warning: This is a work in progress and not yet ready for production.

## Architecture

stark-v uses [stwo](https://github.com/starkware-libs/stwo) Circle STARKs and
LogUp relations to prove RV32IM execution traces. `define_air!` declares the
shared VM schema in `crates/air/src/schema.rs`. All 16 ordinary opcode families
in `crates/air/src/opcodes/` use `define_air_fns!` to generate execution,
witness rows and constraints together. Poseidon2 and the recursion verifier
components use the same language.

The main workspace boundaries are:

- `air`: canonical field words, instruction decoding, VM AIR schema,
  preprocessed tables, and Poseidon2;
- `runner`: RV32IM execution, memory layout, trace filling, and segmentation;
- `prover`: preprocessing plus proving and verification of each complete segment
  artifact, containing separate VM and Poseidon2 STARK proofs bound by one joint
  interaction transcript;
- `continuation`: host-side verification of a non-empty chain containing one
  proof per segment; proof size and verification work are linear in segment
  count;
- `recursion`: the universal recursive-verifier AIR plus manifest-bound outer
  proving and verification for segment leaves, empty leaves, and two-child
  binary parents, with a level-ordered driver that reduces a segmented run to
  one root statement and proof and an application verifier that binds that sole
  proof to the expected complete execution; the frozen profile encodes each
  produced root in an exact 3,479,096-byte wire with one verifier schedule;
- `sdk` and `guest-lib`: host and guest interfaces.

### Memory Layout

The guest linker script `guest/guest-bin/linker.ld` defines these byte
addresses. The end of each range is exclusive.

| Start        | End          | Region                          |
| ------------ | ------------ | ------------------------------- |
| `0x00000400` | `0x00100000` | Program text                    |
| `0x00100000` | `0x00100004` | Input length in bytes           |
| `0x00100004` | `0x00110004` | Input buffer (64 KiB)           |
| `0x00110004` | `0x00110008` | Halt flag                       |
| `0x00110008` | `0x0011000C` | Output length in bytes          |
| `0x0011000C` | `0x001EF000` | Output buffer                   |
| `0x001EF000` | `0x001F0000` | Stack guard (4 KiB)             |
| `0x001F0000` | `0x00200000` | Downward-growing stack (64 KiB) |
| `0x00200000` | `0x00300000` | Static data and heap (1 MiB)    |

The recursive proof profile allows 4 KiB each of public input and output, plus
their length words. See
[address limits](docs/airs.md#limits-of-the-address-space) for the load and
store bounds and the faults the runner checks.

### Documentation status

- [RV32IM AIR architecture](docs/airs.md) describes the active system and points
  to source truth.
- [Recursive proving](docs/recursion.md) describes the current root API,
  constant-size conformance, and soundness invariants.
- [Project roadmap](docs/roadmap.md) is the dependency-ordered finish-line task
  list and classifies current versus planned documents.
- [Felt AIR compiler](docs/felt-air-compiler.md) and
  [prover design decisions](docs/dsl-full-prover-path.md) explain what the
  declarations generate and which algorithms stay in Rust.
- [Hash precompiles](docs/precompiles.md) and the
  [output journal](docs/syscalls.md) describe the guest-facing proof paths.

## Usage

### Writing a Guest Program

Use `guest_main!` in a binary in the `guest-bin` crate. The macro serializes the
result and finishes the guest.

```rust
#![no_std]
#![no_main]

guest_bin::guest_main!(42u32);
```

### Proving and verifying one segment

This example checks a run against an expected ELF and input. The verifier
derives the program commitment from the ELF and checks the halt flag against
final memory. Choose the proof configuration on the verifier side.

```rust
use prover::{PcsConfig, preprocess, prove_rv32im};
use runner::{ProgramCommitment, public_input_words, run_with_input};

pub fn prove_and_verify(
    elf: &[u8],
    input: &[u8],
    config: PcsConfig,
) -> Result<(), Box<dyn std::error::Error>> {
    let program = ProgramCommitment::from_elf(elf)?;
    let preprocessing = preprocess(config);
    let run = run_with_input(elf, input, 100_000_000)?;
    let halt_flag = run.halt_flag.clone();
    let proof = prove_rv32im(run, config, &preprocessing)?;
    if proof.vm.public_data.io_entries.input_words != public_input_words(input) {
        return Err("unexpected guest input".into());
    }
    let execution = continuation::verify_execution(
        vec![proof],
        halt_flag.as_ref(),
        &program,
        config,
        &preprocessing,
    )?;
    if !execution.halt.is_success() {
        return Err("guest did not finish its output routine".into());
    }
    Ok(())
}
```

`prover::verify_rv32im` checks the segment against its own public states. The
SDK's compressed proof bytes carry a segment proof and an optional halt-flag
opening. `guest_lib::io::halt() -> !` sets the flag and never returns. For a
single recursive proof of many segments, see
[recursive verification](docs/recursion.md#application-verification).

## Benchmarks

The Fibonacci benchmark reports guest cycles per second in the `items/sec`
column. Each timed iteration runs and proves several guests with shared
preprocessing.

### Parallelization Strategy

The benchmark uses Rayon to prove independent runs in one process. The
`prover/parallel` feature also enables parallel work inside each STWO proof. The
separate `recursion/parallel` feature runs up to two independent leaf or parent
proofs within a tree level and enables `prover/parallel`.

### Running Benchmarks

```bash
# Independent runs
cargo bench --profile release --package prover --bench fibonacci

# Also parallelize each proof
cargo bench --profile release --package prover --bench fibonacci --features parallel
```

Results are intentionally not copied into this document: they become stale as
the AIR and protocol change. Run the checked-in benchmark against the commit and
profile being evaluated.

## Contributing

Bug reports, ideas and pull requests are welcome. See
[CONTRIBUTING.md](CONTRIBUTING.md) for the development workflow and
[SECURITY.md](SECURITY.md) for responsible disclosure of security issues.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or
  <http://opensource.org/licenses/MIT>)

at your option.

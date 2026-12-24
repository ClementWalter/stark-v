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
  one root statement and proof. The application verifier checks that proof
  against the expected complete execution. The frozen profile fixes the root
  proof at 3,477,552 bytes and uses one verifier schedule for every tree.
- `sdk` and `guest-lib`: host and guest interfaces.

### Memory Layout

The [guest linker script](guest/guest-bin/linker.ld) defines the byte addresses.
The runner reads the ELF symbols. From low addresses to high, the guest has
program text, public I/O, a stack guard, a downward-growing stack, then static
data and the heap.

The I/O region starts with the input length in bytes and the input buffer
(`__input_start` to `__input_end`, exclusive). The halt flag and output length
precede the output buffer (`__output_data` to `__output_end`, exclusive).

The recursive proof profile allows 4 KiB each of public input and output, plus
their length words.

A proof shows that instructions ran as the AIR defines them, including the
[4 MiB limit](docs/airs.md#limits-of-the-address-space) on both the base and
effective address of each load and store. The runner also rejects null-page
accesses and stores into code, but the AIR permits proofs of those operations. A
store into code changes memory while instruction fetches still read the
separately committed program.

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

### Choosing the Stwo version

`external/stwo` pins StarkWare's `dev` branch plus a few prover optimizations,
kept on a branch of
[a fork](https://github.com/ClementWalter/stwo/tree/stark-v/optimized). stark-v
needs no change to run on StarkWare's own commit, and the proof bytes are the
same:

```bash
uv run tools/stwo.py official   # StarkWare's Stwo
uv run tools/stwo.py optimized  # the pinned version
uv run tools/stwo.py status     # which one is checked out
```

CI runs the test suite on both.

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

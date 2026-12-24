//! E2E test infrastructure for guest programs and opcode tests.
//!
//! Provides utilities to build and run guest-bin binaries (both high-level programs
//! and opcode tests) and validate AIR constraints.

use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Once;

use runner::run;

static BUILD_GUEST: Once = Once::new();

/// Build all guest-bin binaries once (includes opcode tests + high-level programs).
///
/// Cargo can replace every ELF even when nothing changed, so the processes of one
/// nextest run share a single build: a second one could remove a file that
/// another test is about to read.
pub fn ensure_guest_built() {
    BUILD_GUEST.call_once(|| {
        let target_dir = guest_crate_dir().join("target");
        fs::create_dir_all(&target_dir).expect("Failed to create the guest target directory");
        let stamp = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(target_dir.join("nextest-run-id"))
            .expect("Failed to open the guest build stamp");
        // Closing the file releases the lock, also after a failed build.
        stamp.lock().expect("Failed to lock the guest build stamp");

        let run_id = std::env::var("NEXTEST_RUN_ID").ok();
        build_once_per_run(&stamp, run_id.as_deref(), build_guest);
    });
}

/// Calls `build` unless `stamp` names this run, then stamps the run.
///
/// The caller holds the lock on `stamp`. The stamp is empty during a build, so
/// it only ever names a run whose build succeeded and is still in place.
fn build_once_per_run(mut stamp: &File, run_id: Option<&str>, build: impl FnOnce()) {
    let run_id = run_id.unwrap_or_default();
    let mut built_run = String::new();
    stamp.rewind().expect("Failed to rewind the build stamp");
    stamp
        .read_to_string(&mut built_run)
        .expect("Failed to read the build stamp");
    if !run_id.is_empty() && built_run == run_id {
        return;
    }

    stamp.set_len(0).expect("Failed to clear the build stamp");
    build();

    stamp.rewind().expect("Failed to rewind the build stamp");
    stamp
        .write_all(run_id.as_bytes())
        .expect("Failed to write the build stamp");
}

fn build_guest() {
    let status = Command::new("cargo")
        .args(["build", "--release"])
        .current_dir(guest_crate_dir())
        .status()
        .expect("Failed to execute cargo build for guest-bin");

    assert!(status.success(), "Failed to build guest binaries");
}

fn guest_crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("guest")
        .join("guest-bin")
}

/// Path to compiled guest binaries.
pub fn guest_bin_dir() -> PathBuf {
    guest_crate_dir()
        .join("target")
        .join("riscv32im-unknown-none-elf")
        .join("release")
}

/// Run a guest binary and return the tracer (for opcode tests).
pub fn run_test_bin(name: &str) -> air::trace::Tracer {
    ensure_guest_built();

    let elf_path = guest_bin_dir().join(name);
    let elf_bytes =
        std::fs::read(&elf_path).unwrap_or_else(|e| panic!("Failed to read ELF {elf_path:?}: {e}"));

    let result = run(&elf_bytes, 10_000).unwrap_or_else(|e| panic!("Failed to run {name}: {e}"));

    result.tracer
}

/// Run a guest binary and return raw output bytes (for program tests).
pub fn run_guest_raw(name: &str) -> Vec<u8> {
    ensure_guest_built();

    let elf_path = guest_bin_dir().join(name);
    let elf_bytes =
        std::fs::read(&elf_path).unwrap_or_else(|e| panic!("Failed to read ELF {elf_path:?}: {e}"));

    let result =
        run(&elf_bytes, 10_000_000).unwrap_or_else(|e| panic!("Failed to run {name}: {e}"));

    result
        .output
        .unwrap_or_else(|| panic!("No output from {name}"))
}

// =============================================================================
// E2E test macro for opcode components
// =============================================================================

/// E2E test macro for opcode components.
///
/// Generates a test that:
/// 1. Runs the opcode test binary
/// 2. Validates the trace is non-empty for the expected component
/// 3. Generates witness and interaction traces
/// 4. Asserts AIR constraints hold
/// 5. Registers multiplicities and generates preprocessed traces
/// 6. (With track-relations) Tracks and prints relation summary including preprocessed
///
/// # Usage
/// ```ignore
/// test_bin_e2e!(base_alu_imm, addi);
/// test_bin_e2e!(branch_eq, beq);
/// ```
#[macro_export]
macro_rules! test_bin_e2e {
    ($component:ident, $opcode:ident) => {
        paste::paste! {
            #[test]
            fn [<test_ $opcode _e2e>]() {
                use stwo::core::pcs::TreeVec;
                use stwo::core::poly::circle::CanonicCoset;
                use stwo_constraint_framework::{FrameworkEval, assert_constraints_on_polys};

                let tracer = $crate::e2e::run_test_bin(stringify!($opcode));

                assert!(
                    !tracer.$component.is_empty(),
                    concat!("Expected ", stringify!($opcode), " trace entries in ", stringify!($component), ", got none.")
                );

                let trace = tracer.$component.into_witness();

                let log_size = trace.first()
                    .map(|t| t.domain.log_size())
                    .expect("Empty trace after gen_trace");

                let relations = $crate::relations::Relations::dummy();
                let (interaction_trace, claimed_sum) =
                    $crate::components::$component::witness::gen_interaction_trace(
                        trace.as_slice(),
                        &relations,
                    );

                let traces = TreeVec::new(vec![
                    vec![],
                    trace.clone(),
                    interaction_trace,
                ]);

                let trace_polys = traces.map_cols(|c| c.interpolate());

                let eval = $crate::components::$component::air::Eval {
                    log_size,
                    relations: relations.clone(),
                };

                assert_constraints_on_polys(
                    &trace_polys,
                    CanonicCoset::new(log_size),
                    |assert_eval| {
                        eval.evaluate(assert_eval);
                    },
                    claimed_sum,
                );

                // Track and print relation summary for debugging LogUp imbalances
                // Lookup multiplicity components expose the balancing side of preprocessed table relations.
                #[cfg(feature = "track-relations")]
                {
                    use stwo_constraint_framework::{FrameworkComponent, TraceLocationAllocator};
                    use stwo_constraint_framework::relation_tracker::{
                        add_to_relation_entries, RelationSummary, RelationTrackerEntry,
                    };
                    use $crate::preprocessed::PreprocessedTable;

                    // Counters produce the lookup multiplicity traces consumed by generated components.
                    let mut counters = $crate::relations::Counters::new();
                    witness::register_multiplicities(trace.as_slice(), &mut counters);

                    let mut all_entries: Vec<RelationTrackerEntry> = vec![];

                    // 1. Collect entries from the opcode component
                    {
                        let mut allocator = TraceLocationAllocator::default();
                        let component = FrameworkComponent::new(&mut allocator, eval, claimed_sum);

                        let trace_values: TreeVec<Vec<Vec<stwo::core::fields::m31::BaseField>>> = TreeVec::new(vec![
                            vec![], // preprocessed (empty for opcode)
                            trace.iter().map(|col| col.to_cpu().values).collect(),
                        ]);
                        let trace_refs = trace_values.as_cols_ref();

                        all_entries.extend(add_to_relation_entries(&component, &trace_refs));
                    }

                    // Lookup entries are added separately because they are generated from counters.
                    macro_rules! add_lookup_entries {
                        ($lookup:ident) => {{
                            use $crate::components::lookups::$lookup::{air as lookup_air, witness as lookup_witness};

                            let multiplicity_trace = counters.$lookup.into_trace();
                            if !multiplicity_trace.is_empty() {
                                let lookup_log_size = $crate::preprocessed::$lookup::Table::LOG_SIZE;
                                let preprocessed_columns = $crate::preprocessed::$lookup::Table::gen_columns();

                                let (_lookup_interaction, lookup_claimed) =
                                    lookup_witness::gen_interaction_trace(&multiplicity_trace, &relations);

                                let lookup_eval = lookup_air::Eval {
                                    log_size: lookup_log_size,
                                    relations: relations.clone(),
                                };

                                let mut allocator = TraceLocationAllocator::default();
                                let component = FrameworkComponent::new(&mut allocator, lookup_eval, lookup_claimed);

                                let trace_values: TreeVec<Vec<Vec<stwo::core::fields::m31::BaseField>>> = TreeVec::new(vec![
                                    preprocessed_columns.iter().map(|col| col.to_cpu().values).collect(),
                                    multiplicity_trace.iter().map(|col| col.to_cpu().values).collect(),
                                ]);
                                let trace_refs = trace_values.as_cols_ref();

                                all_entries.extend(add_to_relation_entries(&component, &trace_refs));
                            }
                        }};
                    }

                    add_lookup_entries!(bitwise);
                    add_lookup_entries!(range_check_20);
                    add_lookup_entries!(range_check_8_8);
                    add_lookup_entries!(range_check_8_11);
                    add_lookup_entries!(range_check_8_8_4);
                    add_lookup_entries!(range_check_m31);

                    let summary = RelationSummary::summarize_relations(&all_entries).cleaned();

                    println!("\n=== Relation Summary for {} (with lookups) ===", stringify!($opcode));
                    println!("{:?}", summary);
                }
            }
        }
    };
}

// =============================================================================
// E2E test macro for lookup multiplicity components
// =============================================================================

/// E2E test macro for lookup multiplicity components.
///
/// Tests a lookup component by:
/// 1. Running a guest binary that exercises an opcode
/// 2. Getting the opcode's witness trace
/// 3. Calling the opcode's register_multiplicities to populate counters
/// 4. Converting counters to a lookup multiplicity trace
/// 5. Testing the lookup component's AIR constraints
///
/// # Arguments
/// - `$opcode_component`: The opcode component module (e.g., `base_alu_reg`)
/// - `$lookup`: The lookup component to test (e.g., `bitwise`)
/// - `$opcode`: The guest binary name (e.g., `and`)
///
/// # Usage
/// ```ignore
/// test_lookup_e2e!(base_alu_reg, bitwise, and);
/// test_lookup_e2e!(base_alu_imm, range_check_8_8, addi);
/// ```
#[macro_export]
macro_rules! test_lookup_e2e {
    ($opcode_component:ident, $lookup:ident, $opcode:ident) => {
        paste::paste! {
            #[test]
            fn [<test_ $lookup _via_ $opcode _e2e>]() {
                use stwo::core::pcs::TreeVec;
                use stwo::core::poly::circle::CanonicCoset;
                use stwo_constraint_framework::{FrameworkEval, assert_constraints_on_polys};

                use $crate::components::$opcode_component::witness as opcode_witness;
                use $crate::components::lookups::$lookup::{air, witness};
                use $crate::preprocessed::PreprocessedTable;

                // Run guest binary and get the opcode trace
                let tracer = $crate::e2e::run_test_bin(stringify!($opcode));

                assert!(
                    !tracer.$opcode_component.is_empty(),
                    concat!("Expected ", stringify!($opcode), " trace entries in ", stringify!($opcode_component), ", got none.")
                );

                // Convert to witness trace
                let opcode_trace = tracer.$opcode_component.into_witness();

                // Register multiplicities for this opcode into counters
                let mut counters = $crate::relations::Counters::new();
                opcode_witness::register_multiplicities(opcode_trace.as_slice(), &mut counters);

                // Convert counters to preprocessed multiplicity trace
                let multiplicity_trace = counters.$lookup.into_trace();

                assert!(
                    !multiplicity_trace.is_empty(),
                    concat!(
                        "Expected lookup trace for ", stringify!($lookup),
                        " when running ", stringify!($opcode), ", got empty trace."
                    )
                );

                // Constant preprocessed columns define the lookup table checked by this component.
                let preprocessed_columns = $crate::preprocessed::$lookup::Table::gen_columns();

                // The lookup AIR domain matches the full constant table domain.
                let log_size = $crate::preprocessed::$lookup::Table::LOG_SIZE;

                let relations = $crate::relations::Relations::dummy();
                let (interaction_trace, claimed_sum) =
                    witness::gen_interaction_trace(&multiplicity_trace, &relations);

                let traces = TreeVec::new(vec![
                    preprocessed_columns.clone(),  // Tree 0: constant lookup table columns
                    multiplicity_trace.clone(),  // Tree 1: multiplicity trace
                    interaction_trace,  // Tree 2: interaction trace
                ]);

                let trace_polys = traces.map_cols(|c| c.interpolate());

                let eval = air::Eval {
                    log_size,
                    relations: relations.clone(),
                };

                assert_constraints_on_polys(
                    &trace_polys,
                    CanonicCoset::new(log_size),
                    |assert_eval| {
                        eval.evaluate(assert_eval);
                    },
                    claimed_sum,
                );

                // Track and print relation summary for debugging LogUp imbalances
                #[cfg(feature = "track-relations")]
                {
                    use stwo_constraint_framework::{FrameworkComponent, TraceLocationAllocator};
                    use stwo_constraint_framework::relation_tracker::{
                        add_to_relation_entries, RelationSummary,
                    };

                    let mut allocator = TraceLocationAllocator::default();
                    let component = FrameworkComponent::new(&mut allocator, eval, claimed_sum);

                    // Convert trace to the format expected by add_to_relation_entries
                    let trace_values: TreeVec<Vec<Vec<stwo::core::fields::m31::BaseField>>> = TreeVec::new(vec![
                        preprocessed_columns.iter().map(|col| col.to_cpu().values).collect(),
                        multiplicity_trace.iter().map(|col| col.to_cpu().values).collect(),
                    ]);
                    let trace_refs = trace_values.as_cols_ref();

                    let entries = add_to_relation_entries(&component, &trace_refs);
                    let summary = RelationSummary::summarize_relations(&entries).cleaned();

                    println!("\n=== Relation Summary for {} via {} ===", stringify!($lookup), stringify!($opcode));
                    println!("{:?}", summary);
                }
            }
        }
    };
}

/// The guest with its halt-flag store replaced by `loop {}`, as in a panic
/// that happens one instruction before the store.
pub fn without_halt_flag_store(elf: &[u8]) -> Vec<u8> {
    const JUMP_TO_SELF: u32 = 0x0000_006f;

    let final_pc = runner::run_with_input(elf, &[], 10_000_000)
        .expect("guest halts")
        .final_pc;
    let memory = runner::load_elf(elf).expect("guest ELF loads").memory;
    let halt_sequence = [final_pc - 4, final_pc]
        .map(|pc| memory.read_u32(pc).to_le_bytes())
        .concat();
    let offsets = elf
        .windows(halt_sequence.len())
        .enumerate()
        .filter_map(|(offset, bytes)| (bytes == halt_sequence).then_some(offset))
        .collect::<Vec<_>>();
    let [offset] = offsets[..] else {
        panic!("the halt sequence is not unique: {offsets:?}");
    };
    let mut patched = elf.to_vec();
    patched[offset..offset + 4].copy_from_slice(&JUMP_TO_SELF.to_le_bytes());
    patched
}

/// Replaces the instruction at `pc` in the file image of `elf`.
pub fn with_instruction(elf: &[u8], pc: u32, word: u32) -> Vec<u8> {
    /// Instructions that identify the place in the file.
    const WINDOW: u32 = 4;

    let memory = runner::load_elf(elf).expect("guest ELF loads").memory;
    let code = (0..WINDOW)
        .flat_map(|index| memory.read_u32(pc + 4 * index).to_le_bytes())
        .collect::<Vec<_>>();
    let offsets = elf
        .windows(code.len())
        .enumerate()
        .filter_map(|(offset, bytes)| (bytes == code).then_some(offset))
        .collect::<Vec<_>>();
    let [offset] = offsets[..] else {
        panic!("the code at 0x{pc:08x} is not unique: {offsets:?}");
    };
    let mut patched = elf.to_vec();
    patched[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
    patched
}

/// A guest whose second instruction writes `gp`, which no later one reads.
pub fn patchable_guest_elf() -> Vec<u8> {
    ensure_guest_built();
    std::fs::read(guest_bin_dir().join("base_alu_reg_output")).expect("base_alu_reg_output elf")
}

/// The patchable guest, which loads the word at `(page << 12) + offset` into
/// `gp` before its own work.
pub fn guest_loading(page: u32, offset: i32) -> Vec<u8> {
    const GP: u32 = 3;
    // The guest starts with `gp` and `sp`, which the machine has already set.
    let elf = patchable_guest_elf();
    let entry = runner::load_elf(&elf).expect("guest ELF loads").entry;
    let lui = page << 12 | GP << 7 | 0x37;
    let lw = (offset as u32) << 20 | GP << 15 | 0b010 << 12 | GP << 7 | 0x03;
    let nop = 0x13;
    [nop, lui, lw, nop]
        .into_iter()
        .zip((entry..).step_by(4))
        .fold(elf, |elf, (word, pc)| with_instruction(&elf, pc, word))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use rstest::rstest;

    use super::*;

    /// An empty stamp file that no other test can open.
    fn empty_stamp(test: &str) -> File {
        let path = std::env::temp_dir().join(format!("guest-stamp-{}-{test}", std::process::id()));
        let stamp = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .expect("stamp opens");
        fs::remove_file(path).expect("stamp path is removed");
        stamp
    }

    #[rstest]
    #[case::same_run("same", Some("run-1"), Some("run-1"), 1)]
    #[case::next_run("next", Some("run-1"), Some("run-2"), 2)]
    #[case::outside_nextest("outside", None, None, 2)]
    #[case::empty_run_id("empty", Some(""), Some(""), 2)]
    fn the_guest_is_built_once_per_run(
        #[case] name: &str,
        #[case] first: Option<&str>,
        #[case] second: Option<&str>,
        #[case] expected: u32,
    ) {
        let stamp = empty_stamp(name);
        let builds = Cell::new(0);
        build_once_per_run(&stamp, first, || builds.set(builds.get() + 1));
        build_once_per_run(&stamp, second, || builds.set(builds.get() + 1));
        assert_eq!(builds.get(), expected);
    }

    #[rstest]
    #[case::in_the_next_run("failed-next", Some("run-2"))]
    #[case::outside_nextest("failed-outside", None)]
    fn a_failed_build_clears_the_stamp(#[case] name: &str, #[case] run_id: Option<&str>) {
        let stamp = empty_stamp(name);
        build_once_per_run(&stamp, Some("run-1"), || ());
        let _ = catch_unwind(AssertUnwindSafe(|| {
            build_once_per_run(&stamp, run_id, || panic!("the build fails"));
        }));
        assert_eq!(stamp.metadata().expect("stamp has metadata").len(), 0);
    }

    #[test]
    fn a_failed_build_is_tried_again() {
        let stamp = empty_stamp("failed");
        let _ = catch_unwind(AssertUnwindSafe(|| {
            build_once_per_run(&stamp, Some("run-1"), || panic!("the build fails"));
        }));
        let rebuilt = Cell::new(false);
        build_once_per_run(&stamp, Some("run-1"), || rebuilt.set(true));
        assert!(rebuilt.get());
    }
}

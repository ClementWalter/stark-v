//! Time one graph's prover and verifier stages on one program: ours, or the untouched reference's.
//!
//! `stage_times <ours|reference> <steps> <repetitions>` proves once unmeasured, then writes a
//! `stage <tab> nanoseconds` line per stage and repetition to the standard output. A process holds one graph's
//! measurements only; `tools/stage_times.py` alternates the two.

use std::collections::HashMap;
use std::hint::black_box;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

/// A loop whose every step hashes, jumps, dereferences and multiplies, so each table's height follows the steps.
const SOURCE: &str = r#"
from snark_lib import *

LOOP_STEPS = {steps}

def mix(value, tag):
    if tag == 0:
        return value
    return value * GEN + value

def main():
    chain = HeapBuf(LOOP_STEPS + 1)
    mixed = HeapBuf(LOOP_STEPS)
    chain[1] = 5
    for index in mul_range(1, GEN ** LOOP_STEPS):
        value = chain[index]
        digest = StackBuf(2)
        keccak_cells([value, 7, 5, 7], digest)
        chain[index * GEN] = digest[0] + index
        mixed[index] = mix(value, index)
    return
"#;

/// Calls a layout stage is averaged over: one takes microseconds.
const LAYOUT_CALLS: u32 = 200;

/// The time spent in each named span, a stage of the prover, summed over its entries.
#[derive(Default)]
struct Spans {
    /// Each span's name, span `id` at `id - 1`.
    names: Vec<&'static str>,
    entered: HashMap<u64, Instant>,
    /// In first-entered order.
    totals: Vec<(&'static str, Duration)>,
}

#[derive(Clone, Default)]
struct StageClock(Arc<Mutex<Spans>>);

impl StageClock {
    fn with<T>(&self, f: impl FnOnce(&mut Spans) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The totals since the last call.
    fn take(&self) -> Vec<(&'static str, Duration)> {
        self.with(|spans| std::mem::take(&mut spans.totals))
    }
}

impl Subscriber for StageClock {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.is_span() && *metadata.level() <= Level::INFO
    }

    fn new_span(&self, span: &Attributes<'_>) -> Id {
        self.with(|spans| {
            spans.names.push(span.metadata().name());
            Id::from_u64(spans.names.len() as u64)
        })
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, _: &Event<'_>) {}

    fn enter(&self, id: &Id) {
        let now = Instant::now();
        self.with(|spans| spans.entered.insert(id.into_u64(), now));
    }

    fn exit(&self, id: &Id) {
        let now = Instant::now();
        self.with(|spans| {
            let Some(entered) = spans.entered.remove(&id.into_u64()) else {
                return;
            };
            let name = spans.names[id.into_u64() as usize - 1];
            let spent = now - entered;
            match spans.totals.iter_mut().find(|(stage, _)| *stage == name) {
                Some((_, total)) => *total += spent,
                None => spans.totals.push((name, spent)),
            }
        });
    }
}

/// The mean time of a call of `f` over [`LAYOUT_CALLS`].
fn mean<T>(mut f: impl FnMut() -> T) -> Duration {
    let start = Instant::now();
    for _ in 0..LAYOUT_CALLS {
        black_box(f());
    }
    start.elapsed() / LAYOUT_CALLS
}

// The two graphs' types are distinct, so each gets its own copy of the driver.
macro_rules! graph {
    ($name:ident, $core:ident, $verifier:ident, $isa:ident, $primitives:ident, $compiler:ident) => {
        mod $name {
            use super::{Duration, Instant, SOURCE, StageClock, black_box, mean};
            use $core::cpu::{layout_of, prove, verify};
            use $primitives::field::F192;
            use $verifier::layout;

            /// One repetition's times: the prover's spans, then the verifier and the layout calls.
            pub fn stages(clock: &StageClock, steps: usize, repetitions: usize) -> Vec<Vec<(&'static str, Duration)>> {
                let source = SOURCE.replace("{steps}", &steps.to_string());
                let parsed = $compiler::parse(&source).expect("the program parses");
                let program = $isa::Program::from($compiler::compile(&parsed));
                let public_input = [F192::ZERO; 2];
                let run = || {
                    prove(&program, &[], public_input, 1)
                        .expect("the program proves")
                        .0
                };
                let proof = run();
                let summary = verify(&program, &public_input, &proof).expect("the proof verifies");
                let rows: [usize; layout::N_TABLES] = std::array::from_fn(|t| summary.table_rows[t] as usize);
                let log_bytecode = program.prog.len().ilog2() as usize;
                clock.take();
                (0..repetitions)
                    .map(|_| {
                        black_box(run());
                        let mut stages = clock.take();
                        let start = Instant::now();
                        verify(&program, &public_input, black_box(&proof)).expect("the proof verifies");
                        stages.push(("Verify a proof", start.elapsed()));
                        clock.take();
                        stages.push(("tables()", mean(layout::tables)));
                        stages.push((
                            "prover layout_of",
                            mean(|| layout_of(log_bytecode, summary.log_memory, rows)),
                        ));
                        stages.push((
                            "block_kappa_sources",
                            mean(|| layout::block_kappa_sources(log_bytecode)),
                        ));
                        stages.push((
                            "verifier build_layout",
                            mean(|| {
                                layout::build_layout(program.bytecode(), summary.log_memory as u64, &summary.table_rows)
                                    .is_ok()
                            }),
                        ));
                        stages
                    })
                    .collect()
            }
        }
    };
}

graph!(ours, lean_vm_core, verifier, isa, primitives, zkdsl_compiler);
graph!(
    reference,
    reference_lean_vm_core,
    reference_verifier,
    reference_isa,
    reference_primitives,
    reference_zkdsl_compiler
);

fn main() -> io::Result<()> {
    let usage = || io::Error::other("usage: stage_times <ours|reference> <steps> <repetitions>");
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [graph, steps, repetitions] = &args[..] else {
        return Err(usage());
    };
    let (steps, repetitions) = (
        steps.parse().map_err(|_| usage())?,
        repetitions.parse().map_err(|_| usage())?,
    );
    let measure = match graph.as_str() {
        "ours" => ours::stages,
        "reference" => reference::stages,
        _ => return Err(usage()),
    };
    let clock = StageClock::default();
    tracing::subscriber::set_global_default(clock.clone()).map_err(io::Error::other)?;
    let mut out = io::stdout().lock();
    for (stage, spent) in measure(&clock, steps, repetitions).into_iter().flatten() {
        writeln!(out, "{stage}\t{}", spent.as_nanos())?;
    }
    Ok(())
}

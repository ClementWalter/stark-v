//! The pinned executor cannot supply the SET permutation's states.

use super::*;

#[test]
#[should_panic(expected = "a run gives the states of every table that permutes")]
fn the_pinned_executor_cannot_prove_the_second_machine() {
    let program = Program::from(isa::CompiledProgram {
        prog: vec![
            Op::Set {
                o: 2,
                k: verifier::E::ONE
            };
            2
        ],
        main_frame: 3,
        hints: Default::default(),
        fn_ranges: vec![],
        src_lines: vec![],
    });
    let public = [F192::ZERO; 2];
    let mut blocks = crate::keccak::Blocks::default();
    let mut run = execute::execute_with(&program, &[], public, &mut blocks.0).unwrap();
    // Even the correct SET value in memory cannot supply its missing state trace.
    let mut lanes = [0; primitives::hash::STATE_LANES];
    lanes[0] = 1;
    primitives::hash::keccak_f(&mut lanes);
    run.mem.cell_mut(2).word = F192::new(lanes[0], lanes[1], 1);
    let _ = prove_execution(&program, run, blocks, public, crate::pcs::TEST_LOG_INV_RATE);
}

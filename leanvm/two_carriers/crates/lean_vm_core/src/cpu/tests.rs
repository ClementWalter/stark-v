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
    let _ = prove(&program, &[], [F192::ZERO; 2], crate::pcs::TEST_LOG_INV_RATE);
}

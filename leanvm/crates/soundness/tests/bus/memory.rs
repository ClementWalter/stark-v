//! Every read holds the word memory holds: a row claims one word, the image holds another in one limb.

use isa::DerefMode::{Cell, Fp, Pc};
use rstest::rstest;
use soundness::Violation::Memory;
use soundness::fixtures::{JUMP, MUL, SET, XOR, deref, last_jump, lone_jump, run};
use soundness::{Machine, g};
use std::collections::BTreeSet;
use verifier::E;

/// Limb `limb` of `word` replaced by another of its limbs.
fn repeat_limb(word: E, limb: usize) -> E {
    match limb {
        0 => E::new(word.c1, word.c1, word.c2),
        1 => E::new(word.c0, word.c0, word.c2),
        _ => E::new(word.c0, word.c1, word.c0),
    }
}

/// Cells 10 to 12 are the instruction's operands, 22 a `DEREF`'s target. The limbs 1 and 2 of a pointer, a condition,
/// a destination and a frame are the zeros that keep these words in `K`.
#[rstest]
#[case::xor_a(run(XOR), 10)]
#[case::xor_b(run(XOR), 11)]
#[case::xor_c(run(XOR), 12)]
#[case::mul_a(run(MUL), 10)]
#[case::mul_b(run(MUL), 11)]
#[case::mul_c(run(MUL), 12)]
#[case::set_o(run(SET), 10)]
#[case::deref_pointer(run(deref(Cell)), 10)]
#[case::deref_local(run(deref(Cell)), 11)]
#[case::deref_target_cell(run(deref(Cell)), 22)]
#[case::deref_target_pc(run(deref(Pc)), 22)]
#[case::deref_target_fp(run(deref(Fp)), 22)]
#[case::jump_destination(lone_jump(), 11)]
#[case::jump_frame(lone_jump(), 12)]
fn a_word_memory_does_not_hold_is_rejected(
    #[case] mut machine: Machine,
    #[case] cell: usize,
    #[values(0, 1, 2)] limb: usize,
) {
    machine.memory[cell] = repeat_limb(machine.memory[cell], limb);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([Memory]));
}

/// The condition the row claims is zero.
#[rstest]
#[case::low(E::new(1, 0, 0))]
#[case::middle(E::new(0, 1, 0))]
#[case::high(E::new(0, 0, 1))]
fn a_condition_memory_does_not_hold_is_rejected(#[case] held: E) {
    let mut machine = run(JUMP);
    machine.memory[10] = held;
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([Memory]));
}

/// The jump is taken: its row claims a nonzero condition, one limb wide.
#[rstest]
fn a_taken_condition_memory_does_not_hold_is_rejected(#[values(0, 1, 2)] limb: usize) {
    let mut machine = last_jump([g(9), g(1), E::ONE]);
    machine.memory[10] = repeat_limb(machine.memory[10], limb);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([Memory]));
}

/// The target holds what the store would be without one of its gated terms.
#[rstest]
#[case::pc_without_the_return_address(run(deref(Pc)), |_, _| E::ZERO)]
#[case::fp_without_the_frame(run(deref(Fp)), |_, _| E::ZERO)]
#[case::pc_with_the_local_low_limb(run(deref(Pc)), |local: E, held: E| held + E::new(local.c0, 0, 0))]
#[case::pc_with_the_local_middle_limb(run(deref(Pc)), |local: E, held: E| held + E::new(0, local.c1, 0))]
#[case::pc_with_the_local_high_limb(run(deref(Pc)), |local: E, held: E| held + E::new(0, 0, local.c2))]
#[case::fp_with_the_local_low_limb(run(deref(Fp)), |local: E, held: E| held + E::new(local.c0, 0, 0))]
#[case::fp_with_the_local_middle_limb(run(deref(Fp)), |local: E, held: E| held + E::new(0, local.c1, 0))]
#[case::fp_with_the_local_high_limb(run(deref(Fp)), |local: E, held: E| held + E::new(0, 0, local.c2))]
#[case::pc_with_the_local_cell(run(deref(Pc)), |local: E, held: E| held + local)]
#[case::fp_with_the_local_cell(run(deref(Fp)), |local: E, held: E| held + local)]
fn a_store_of_another_mode_is_rejected(#[case] mut machine: Machine, #[case] store: fn(E, E) -> E) {
    machine.memory[22] = store(machine.memory[11], machine.memory[22]);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([Memory]));
}

/// The limbs `i` of `a` and `j` of `b` multiplied in `K`.
fn limb_product(a: E, i: usize, b: E, j: usize) -> E {
    let limb = |x: E, i: usize| E::new([x.c0, x.c1, x.c2][i], 0, 0);
    limb(a, i) * limb(b, j)
}

/// The product lacks one term of its reduction by `y^3 = y + 1`: the coefficient of `y^3` or `y^4` in one limb.
#[rstest]
#[case::cube_in_limb_0(3, 0)]
#[case::cube_in_limb_1(3, 1)]
#[case::fourth_power_in_limb_1(4, 1)]
#[case::fourth_power_in_limb_2(4, 2)]
fn a_product_without_a_reduction_term_is_rejected(#[case] power: usize, #[case] limb: usize) {
    let mut machine = run(MUL);
    let (a, b) = (machine.memory[10], machine.memory[11]);
    let term = match power {
        3 => limb_product(a, 1, b, 2) + limb_product(a, 2, b, 1),
        _ => limb_product(a, 2, b, 2),
    };
    let place = [E::ONE, E::new(0, 1, 0), E::new(0, 0, 1)][limb];
    machine.memory[12] += term * place;
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([Memory]));
}

/// The premise of the products above: no limb of an operand hides a term.
#[rstest]
fn no_limb_of_a_factor_is_zero(#[values(10, 11)] cell: usize) {
    let word = run(MUL).memory[cell];
    assert!([word.c0, word.c1, word.c2].iter().all(|&limb| limb != 0));
}

/// The pointer is an address outside the memory: no cell holds the store.
#[test]
fn a_store_past_the_memory_is_rejected() {
    let mut machine = soundness::fixtures::program(deref(Cell));
    machine.memory[10] = g(1000);
    machine.visit(0, 0);
    machine.visit(1, 0);
    machine.count_reads();
    assert_eq!(machine.violations(), BTreeSet::from([Memory]));
}

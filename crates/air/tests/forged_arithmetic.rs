//! Forged results of shifts, divisions and comparisons, with every cell that
//! depends on them recomputed the way a dishonest prover would.

use air::opcodes::branch_eq::branch_eq_fill;
use air::opcodes::div::div_fill;
use air::opcodes::shifts_imm::shifts_imm_fill;
use air::opcodes::shifts_reg::shifts_reg_fill;
use air::trace::Tracer;
use air::trace::prover_columns::{BranchEqColumns, DivColumns, ShiftsImmColumns, ShiftsRegColumns};
use air::vm::MachineState;
use num_traits::Zero;
use rstest::rstest;
use stwo::core::fields::m31::{M31, P};

const RD: u32 = 5;
const RS1: u32 = 6;
const RS2: u32 = 7;

/// Registers of a machine whose instruction touches no memory.
struct Registers([u32; 32]);

impl MachineState for Registers {
    fn read_register(&self, index: u8) -> u32 {
        self.0[usize::from(index)]
    }

    fn write_register(&mut self, index: u8, value: u32) {
        self.0[usize::from(index)] = value;
    }

    fn read_memory_word(&self, address: u32) -> u32 {
        unreachable!("load at {address}")
    }

    fn write_memory_word(&mut self, address: u32, _: u32) {
        unreachable!("store at {address}")
    }
}

fn registers(rs1: u32, rs2: u32) -> Registers {
    let mut registers = [0; 32];
    registers[RS1 as usize] = rs1;
    registers[RS2 as usize] = rs2;
    Registers(registers)
}

fn tracer() -> Tracer {
    Tracer {
        clock: 1,
        ..Default::default()
    }
}

/// What refuses a row, if anything does.
#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    Constraint,
    BitwiseLookup,
}

type Evaluation = (Vec<M31>, Vec<(M31, Vec<M31>)>);

/// One trace row and the AIR of its table.
struct Row {
    names: &'static [&'static str],
    cells: Vec<M31>,
    evaluate: fn(&[M31]) -> Evaluation,
}

impl Row {
    fn new(
        names: &'static [&'static str],
        columns: impl IntoIterator<Item = u32>,
        evaluate: fn(&[M31]) -> Evaluation,
    ) -> Self {
        let cells = columns.into_iter().map(M31::from).collect();
        Self {
            names,
            cells,
            evaluate,
        }
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|column| *column == name)
    }

    fn index(&self, name: &str) -> usize {
        self.find(name).unwrap_or_else(|| panic!("column {name}"))
    }

    fn set(&mut self, name: &str, value: M31) {
        let index = self.index(name);
        self.cells[index] = value;
    }

    fn set_word(&mut self, name: &str, value: u32) {
        for (limb, byte) in value.to_le_bytes().into_iter().enumerate() {
            self.set(&format!("{name}_{limb}"), M31::from(u32::from(byte)));
        }
    }

    /// Value of the first constraint that reads `cell`, the one that defines it.
    fn residual(&self, cell: usize) -> M31 {
        let mut moved = self.cells.clone();
        moved[cell] += M31::from(1);
        let (before, after) = ((self.evaluate)(&self.cells).0, (self.evaluate)(&moved).0);
        before
            .iter()
            .zip(&after)
            .find_map(|(before, after)| (before != after).then_some(*before))
            .expect("a constraint reads the cell")
    }

    /// Result that the bitwise table holds for the lookup that reads `cell`.
    fn bitwise_result(&self, cell: usize) -> Option<M31> {
        let mut moved = self.cells.clone();
        moved[cell] += M31::from(1);
        let (before, after) = ((self.evaluate)(&self.cells).1, (self.evaluate)(&moved).1);
        before.iter().zip(&after).find_map(|(before, after)| {
            (before.1.len() == 4 && before.1[2] != after.1[2]).then(|| bitwise(&before.1))
        })
    }

    /// Recomputes every cell that a constraint or a bitwise lookup defines,
    /// except the forged ones, in the order the AIR creates them.
    fn solve_except(&mut self, forged: &str) {
        // A written word comes before the products it depends on, so the second
        // round settles it.
        let columns = 0..self.names.len();
        for cell in columns.clone().chain(columns) {
            let name = self.names[cell];
            if name.starts_with(forged) {
                continue;
            }
            let word = name.strip_suffix("_0");
            if let Some(word) = word.filter(|word| self.find(&format!("{word}_chain_0")).is_some())
            {
                self.solve_word_sum(word);
            } else if let Some(word) = word.filter(|word| word.starts_with("step_")) {
                self.set_word(word, 0);
                let value = -self.residual(cell);
                self.set_word(word, value.0);
            } else if name == "q_fill" || name.starts_with("rd_next_") || is_materialized(name) {
                let residual = self.residual(cell);
                self.cells[cell] -= residual;
            } else if let Some(result) = self.bitwise_result(cell) {
                self.cells[cell] = result;
            }
        }
    }

    /// Recomputes the limbs and carries of an addition or a subtraction.
    fn solve_word_sum(&mut self, word: &str) {
        for limb in 0..4 {
            let output = format!("{word}_{limb}");
            let carry = format!("{word}_chain_{limb}");
            self.set(&output, M31::zero());
            self.set(&carry, M31::zero());
            let sum = self.residual(self.index(&output));
            // A negative difference borrows from the next limb.
            let (limb, carried) = if sum.0 > P / 2 {
                (sum + M31::from(256), 1)
            } else {
                (M31::from(sum.0 % 256), sum.0 / 256)
            };
            self.set(&output, limb);
            self.set(&carry, M31::from(carried));
        }
    }

    /// Recomputes each cell the compiler added whose first constraint, the one
    /// that defines it, no longer holds, in the order the AIR creates them:
    /// the cells that follow from a forged one.
    fn follow(&mut self) {
        for cell in 0..self.names.len() {
            if !is_materialized(self.names[cell]) {
                continue;
            }
            let mut moved = self.cells.clone();
            moved[cell] += M31::from(1);
            let (before, after) = ((self.evaluate)(&self.cells).0, (self.evaluate)(&moved).0);
            let reading = before
                .iter()
                .zip(&after)
                .find(|(before, after)| before != after);
            if let Some((&before, &after)) = reading.filter(|(before, _)| !before.is_zero()) {
                // The constraint is affine in the cell it defines.
                self.cells[cell] -= before * (after - before).inverse();
            }
        }
    }

    /// Positions of the constraints the row breaks.
    fn broken(&self) -> Vec<usize> {
        let constraints = (self.evaluate)(&self.cells).0;
        (0..constraints.len())
            .filter(|&position| !constraints[position].is_zero())
            .collect()
    }

    /// Whether the row states `tuple` in a relation.
    fn states(&self, tuple: [u32; 2]) -> bool {
        let tuple = tuple.map(M31::from);
        let entries = (self.evaluate)(&self.cells).1;
        entries
            .iter()
            .any(|(multiplicity, values)| !multiplicity.is_zero() && values[..] == tuple)
    }

    fn refusal(&self) -> Option<Refusal> {
        let (constraints, entries) = (self.evaluate)(&self.cells);
        if constraints.iter().any(|constraint| !constraint.is_zero()) {
            return Some(Refusal::Constraint);
        }
        entries
            .iter()
            .filter(|(multiplicity, values)| values.len() == 4 && !multiplicity.is_zero())
            .any(|(_, values)| values[2] != bitwise(values))
            .then_some(Refusal::BitwiseLookup)
    }
}

/// Whether the compiler added the cell to lower the degree of an expression.
fn is_materialized(name: &str) -> bool {
    name.rsplit_once("_t")
        .is_some_and(|(_, index)| index.parse::<u32>().is_ok())
}

/// Result of the table row with the operands and operation of `tuple`.
fn bitwise(tuple: &[M31]) -> M31 {
    let [a, b, _, operation] = [0, 1, 2, 3].map(|position| tuple[position].0);
    M31::from(match operation {
        0 => a & b,
        1 => a | b,
        _ => a ^ b,
    })
}

#[derive(Clone, Copy)]
enum Shift {
    Left,
    Right,
    RightArithmetic,
}

impl Shift {
    fn flags(self) -> [u32; 3] {
        match self {
            Self::Left => [1, 0, 0],
            Self::Right => [0, 1, 0],
            Self::RightArithmetic => [0, 0, 1],
        }
    }
}

fn shift_immediate(shift: Shift, value: u32, amount: u32) -> Row {
    let mut tracer = tracer();
    let [left, right, arithmetic] = shift.flags();
    let args = [1, 0x400, RD, RS1, amount, left, right, arithmetic].map(M31::from);
    shifts_imm_fill(&mut registers(value, 0), &mut tracer, args, []);
    let columns = tracer.shifts_imm.into_columns();
    Row::new(
        ShiftsImmColumns::<()>::NAMES,
        columns.iter().map(|column| column[0]),
        |cells| ShiftsImmColumns::from_iter(cells.iter().copied()).evaluation(),
    )
}

fn shift_register(shift: Shift, value: u32, amount: u32) -> Row {
    let mut tracer = tracer();
    let [left, right, arithmetic] = shift.flags();
    let args = [1, 0x400, RD, RS1, RS2, left, right, arithmetic].map(M31::from);
    shifts_reg_fill(&mut registers(value, amount), &mut tracer, args, []);
    let columns = tracer.shifts_reg.into_columns();
    Row::new(
        ShiftsRegColumns::<()>::NAMES,
        columns.iter().map(|column| column[0]),
        |cells| ShiftsRegColumns::from_iter(cells.iter().copied()).evaluation(),
    )
}

/// The polynomial constraints accept any carry: the lookup alone fixes it.
#[rstest]
fn a_forged_shift_carry_is_not_in_the_bitwise_table(
    #[values(shift_immediate, shift_register)] instruction: fn(Shift, u32, u32) -> Row,
    #[values(
        (Shift::Left, "left_high_"),
        (Shift::Right, "right_carry_"),
        (Shift::RightArithmetic, "right_carry_")
    )]
    (shift, carry): (Shift, &str),
    #[values(0, 1, 2, 3)] limb: u32,
) {
    let mut row = instruction(shift, 0x9ABC_DEF7, 11);
    let forged = format!("{carry}{limb}");
    let cell = row.index(&forged);
    row.cells[cell] += M31::from(1);
    row.solve_except(&forged);
    assert_eq!(row.refusal(), Some(Refusal::BitwiseLookup));
}

#[rstest]
fn a_recomputed_shift_is_accepted(
    #[values(shift_immediate, shift_register)] instruction: fn(Shift, u32, u32) -> Row,
    #[values(Shift::Left, Shift::Right, Shift::RightArithmetic)] shift: Shift,
) {
    let mut row = instruction(shift, 0x9ABC_DEF7, 11);
    row.solve_except("no column");
    assert_eq!(row.refusal(), None);
}

/// A division row that claims `quotient` and `remainder`.
fn division(signed: bool, dividend: u32, divisor: u32, quotient: u32, remainder: u32) -> Row {
    let mut tracer = tracer();
    let [div, divu] = [u32::from(signed), u32::from(!signed)];
    let args = [1, 0x400, RD, RS1, RS2, div, divu, 0, 0].map(M31::from);
    div_fill(&mut registers(dividend, divisor), &mut tracer, args, []);
    let columns = tracer.div.into_columns();
    let mut row = Row::new(
        DivColumns::<()>::NAMES,
        columns.iter().map(|column| column[0]),
        |cells| DivColumns::from_iter(cells.iter().copied()).evaluation(),
    );
    row.set_word("quotient", quotient);
    row.set_word("remainder", remainder);
    let is_exact = remainder == 0 && divisor != 0;
    row.set("zero_remainder", M31::from(u32::from(is_exact)));
    let sum: u32 = remainder.to_le_bytes().into_iter().map(u32::from).sum();
    if sum != 0 {
        row.set("remainder_sum_inverse", M31::from(sum).inverse());
    }
    // The claimed words keep their value: no constraint defines them.
    row.solve_except("no column");
    row
}

const MINUS: fn(u32) -> u32 = u32::wrapping_neg;

#[rstest]
#[case::unsigned(false, 100, 7, 14, 2)]
#[case::exact(false, 21, 7, 3, 0)]
#[case::by_zero(false, 100, 0, u32::MAX, 100)]
#[case::large(false, u32::MAX, 0x0001_0001, 0xFFFF, 0)]
#[case::negative_dividend(true, MINUS(7), 2, MINUS(3), MINUS(1))]
#[case::negative_divisor(true, 7, MINUS(2), MINUS(3), 1)]
#[case::overflow(true, 0x8000_0000, u32::MAX, 0x8000_0000, 0)]
fn a_recomputed_division_is_accepted(
    #[case] signed: bool,
    #[case] dividend: u32,
    #[case] divisor: u32,
    #[case] quotient: u32,
    #[case] remainder: u32,
) {
    let row = division(signed, dividend, divisor, quotient, remainder);
    assert_eq!(row.refusal(), None);
}

/// Each claim breaks `dividend = divisor * quotient + remainder` over 64 bits.
#[rstest]
#[case::quotient(false, 100, 7, 15, 2)]
#[case::remainder(false, 100, 7, 14, 3)]
#[case::high_quotient_limb(false, 100, 7, 14 + (1 << 24), 2)]
// 3 * 0xAAAA_AAAB = 2^33 + 1
#[case::product_equal_modulo_2_32(false, 1, 3, 0xAAAA_AAAB, 0)]
#[case::by_zero(false, 100, 0, 0, 100)]
#[case::signed_overflow(true, 0x8000_0000, u32::MAX, 0x7FFF_FFFF, 1)]
fn a_division_that_breaks_the_identity_is_refused(
    #[case] signed: bool,
    #[case] dividend: u32,
    #[case] divisor: u32,
    #[case] quotient: u32,
    #[case] remainder: u32,
) {
    let row = division(signed, dividend, divisor, quotient, remainder);
    assert_eq!(row.refusal(), Some(Refusal::Constraint));
}

/// Each claim satisfies the identity with a remainder that is too large or has
/// the sign of the divisor.
#[rstest]
#[case::equal_to_the_divisor(false, 21, 7, 2, 7)]
#[case::one_divisor_too_many(false, 100, 7, 13, 9)]
#[case::above_a_two_limb_divisor(false, 0x0005_0003, 0x0001_0000, 4, 0x0001_0003)]
#[case::above_a_four_limb_divisor(false, 0xF000_0001, 0x7000_0000, 1, 0x8000_0001)]
#[case::low_limb_below_the_divisor(false, 0x0300, 0x01FF, 0, 0x0300)]
#[case::wrong_sign(true, MINUS(7), 2, MINUS(4), 1)]
#[case::wrong_sign_of_a_positive_dividend(true, 7, 2, 4, MINUS(1))]
#[case::negative_and_too_large(true, MINUS(7), 2, MINUS(2), MINUS(3))]
fn a_remainder_out_of_range_is_refused(
    #[case] signed: bool,
    #[case] dividend: u32,
    #[case] divisor: u32,
    #[case] quotient: u32,
    #[case] remainder: u32,
) {
    let row = division(signed, dividend, divisor, quotient, remainder);
    assert_eq!(row.refusal(), Some(Refusal::Constraint));
}

const BRANCH_PC: u32 = 0x400;
const BRANCH_OFFSET: u32 = 16;
/// The next state of a taken branch and of one that falls through, at clock 2.
const TAKEN: [u32; 2] = [BRANCH_PC + BRANCH_OFFSET, 2];
const NOT_TAKEN: [u32; 2] = [BRANCH_PC + 4, 2];
/// The checks that the last borrow of each subtraction is a bit.
const LAST_BORROW_BITS: [usize; 2] = [18, 26];

/// A `beq` on two registers that hold `value`.
fn branch_on_equal(value: u32) -> Row {
    let mut tracer = tracer();
    let args = [1, BRANCH_PC, RS1, RS2, BRANCH_OFFSET, 1, 0].map(M31::from);
    branch_eq_fill(&mut registers(value, value), &mut tracer, args, []);
    let columns = tracer.branch_eq.into_columns();
    Row::new(
        BranchEqColumns::<()>::NAMES,
        columns.iter().map(|column| column[0]),
        |cells| BranchEqColumns::from_iter(cells.iter().copied()).evaluation(),
    )
}

/// The same row with top limbs that differ by 100 in both directions. Each
/// subtraction still holds limb by limb, with a last borrow of 100/256 one way
/// and of 1 - 100/256 the other: their sum is 1, so the words pass for unequal.
fn branch_on_equal_with_borrows_that_are_no_bits(value: u32) -> Row {
    let mut row = branch_on_equal(value);
    let part = M31::from(100) * M31::from(256).inverse();
    row.set("forward_difference_3", M31::from(100));
    row.set("forward_difference_chain_3", part);
    row.set("reverse_difference_3", M31::from(156));
    row.set("reverse_difference_chain_3", M31::from(1) - part);
    row.follow();
    row
}

#[test]
fn a_branch_on_equal_words_keeps_every_constraint() {
    assert_eq!(branch_on_equal(0x1234_5678).broken(), Vec::<usize>::new());
}

#[test]
fn a_branch_on_equal_words_is_taken() {
    assert!(branch_on_equal(0x1234_5678).states(TAKEN));
}

/// Without those two checks no constraint of the row refuses the forgery.
#[test]
fn borrows_that_are_no_bits_break_only_their_two_bit_checks() {
    let row = branch_on_equal_with_borrows_that_are_no_bits(0x1234_5678);
    assert_eq!(row.broken(), LAST_BORROW_BITS);
}

#[test]
fn borrows_that_are_no_bits_turn_a_taken_branch_into_a_fall_through() {
    let row = branch_on_equal_with_borrows_that_are_no_bits(0x1234_5678);
    assert!(row.states(NOT_TAKEN));
}

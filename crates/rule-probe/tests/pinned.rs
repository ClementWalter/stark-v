//! A cell bound by a constraint and by a tuple at once.
//!
//! `pin` takes `input` and gives `input + 1` on every row, and the statement
//! holds the tuple of every input and of every output. A forged cell breaks
//! the increment and its own tuple, so no rule rejects it alone. The row
//! alone shows more: without the increment it gives any output for its input.

use rule_probe::forge::{JOINT, Key, Ledger, Machine, Session, Supply, Tables, Witness};
use rule_probe::{Columns, Entry, RowOutcome, evaluate_row};
use stwo::core::fields::m31::BaseField;
use stwo_constraint_framework::{EvalAtRow, FrameworkEval, RelationEntry, relation};

relation!(Input, 1);
relation!(Output, 1);

const LOG_SIZE: u32 = 2;
const INPUTS: [u32; 4] = [5, 6, 7, 8];

struct Pin {
    input: Input,
    output: Output,
}

impl FrameworkEval for Pin {
    fn log_size(&self) -> u32 {
        LOG_SIZE
    }

    fn max_constraint_log_degree_bound(&self) -> u32 {
        LOG_SIZE + 1
    }

    fn evaluate<E: EvalAtRow>(&self, mut eval: E) -> E {
        let input = eval.next_trace_mask();
        let output = eval.next_trace_mask();
        let one = E::F::from(BaseField::from(1u32));
        eval.add_constraint(output.clone() - input.clone() - one.clone());
        eval.add_to_relation(RelationEntry::new(
            &self.input,
            -E::EF::from(one.clone()),
            &[input],
        ));
        eval.add_to_relation(RelationEntry::new(
            &self.output,
            E::EF::from(one),
            &[output],
        ));
        eval.finalize_logup();
        eval
    }
}

struct Pinned {
    pin: Pin,
}

fn term(relation: &str, sign: BaseField, value: u32) -> Entry {
    Entry {
        relation: relation.to_owned(),
        multiplicity: sign,
        values: vec![BaseField::from(value)],
    }
}

impl Machine for Pinned {
    /// The input of every row.
    type Statement = [u32; 4];

    fn names(&self) -> Vec<String> {
        vec!["pin".to_owned()]
    }

    fn evaluate(&self, _component: usize, columns: &Columns, row: usize) -> RowOutcome {
        evaluate_row(&self.pin, columns, row)
    }

    fn terms(&self, statement: &Self::Statement) -> Vec<Entry> {
        let one = BaseField::from(1u32);
        let inputs = statement.iter().map(|&input| term("Input", one, input));
        let outputs = statement
            .iter()
            .map(|&input| term("Output", -one, input + 1));
        inputs.chain(outputs).collect()
    }

    /// The statement is fixed: no forgery proves another one.
    fn restate(
        &self,
        _statement: &Self::Statement,
        _surplus: &[(Key, BaseField)],
    ) -> Option<Self::Statement> {
        None
    }

    fn supplies(&self) -> Vec<Supply> {
        Vec::new()
    }
}

/// What forging every cell of the first rows shows.
fn attacked() -> Ledger {
    let machine = Pinned {
        pin: Pin {
            input: Input::dummy(),
            output: Output::dummy(),
        },
    };
    let pin = Columns {
        log_size: LOG_SIZE,
        preprocessed: vec![],
        main: vec![
            INPUTS.map(BaseField::from).to_vec(),
            INPUTS.map(|input| BaseField::from(input + 1)).to_vec(),
        ],
    };
    let witness = Witness {
        columns: vec![pin],
        statement: INPUTS,
    };
    let mut session =
        Session::new(&machine, "pinned", witness, &Tables::default()).expect("honest");
    let mut ledger = Ledger::default();
    session.attack(0, &mut ledger, None);
    ledger
}

#[test]
fn a_cell_bound_by_a_constraint_and_a_tuple_is_rejected_by_both_together() {
    let status = attacked()
        .rules
        .remove("pin.c000")
        .map(|record| record.status);

    assert_eq!(status, Some(JOINT.to_owned()));
}

#[test]
fn the_increment_is_caught_locally() {
    assert!(attacked().local.contains_key("pin.c000"));
}

#[test]
fn the_value_of_the_tuple_a_row_takes_is_caught_locally() {
    assert!(attacked().local.contains_key("pin.l00.Input.f00"));
}

#[test]
fn the_entry_that_takes_a_tuple_is_caught_locally() {
    assert!(attacked().local.contains_key("pin.l00.Input"));
}

#[test]
fn the_value_of_the_tuple_a_row_gives_is_caught_locally() {
    assert!(attacked().local.contains_key("pin.l01.Output.f00"));
}

#[test]
fn a_row_gives_no_other_output_with_every_rule() {
    assert!(attacked().chosen.is_empty());
}

#[test]
fn the_increment_reads_both_columns() {
    let reads = attacked().reads.remove("pin.c000");

    assert_eq!(
        reads,
        Some(["column 0".to_owned(), "column 1".to_owned()].into())
    );
}

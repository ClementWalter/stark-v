//! A rule that only fixes how much one row counts.
//!
//! `gate` gives the value of each of its active rows once, and the statement
//! takes each of them. Two rows that are half active give the same value
//! once together: only the constraint that makes a row active or idle
//! refuses them.

use rule_probe::forge::{CAUGHT, Key, Ledger, Machine, Session, Supply, Tables, Witness};
use rule_probe::{Columns, Entry, RowOutcome, evaluate_row};
use stwo::core::fields::m31::BaseField;
use stwo_constraint_framework::{EvalAtRow, FrameworkEval, RelationEntry, relation};

relation!(Value, 1);

const LOG_SIZE: u32 = 2;
const VALUES: [u32; 2] = [5, 6];

struct Gate {
    value: Value,
}

impl FrameworkEval for Gate {
    fn log_size(&self) -> u32 {
        LOG_SIZE
    }

    fn max_constraint_log_degree_bound(&self) -> u32 {
        LOG_SIZE + 1
    }

    fn evaluate<E: EvalAtRow>(&self, mut eval: E) -> E {
        let enabler = eval.next_trace_mask();
        let value = eval.next_trace_mask();
        let one = E::F::from(BaseField::from(1u32));
        eval.add_constraint(enabler.clone() * (one - enabler.clone()));
        eval.add_to_relation(RelationEntry::new(
            &self.value,
            E::EF::from(enabler),
            &[value],
        ));
        eval.finalize_logup();
        eval
    }
}

struct Gated {
    gate: Gate,
}

impl Machine for Gated {
    /// The value of every active row.
    type Statement = [u32; 2];

    fn names(&self) -> Vec<String> {
        vec!["gate".to_owned()]
    }

    fn evaluate(&self, _component: usize, columns: &Columns, row: usize) -> RowOutcome {
        evaluate_row(&self.gate, columns, row)
    }

    fn terms(&self, statement: &Self::Statement) -> Vec<Entry> {
        statement
            .iter()
            .map(|&value| Entry {
                relation: "Value".to_owned(),
                multiplicity: -BaseField::from(1u32),
                values: vec![BaseField::from(value)],
            })
            .collect()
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

#[test]
fn a_row_split_in_two_halves_is_refused_by_the_enabler_alone() {
    let machine = Gated {
        gate: Gate {
            value: Value::dummy(),
        },
    };
    let gate = Columns {
        log_size: LOG_SIZE,
        preprocessed: vec![],
        main: vec![
            [1u32, 1, 0, 0].map(BaseField::from).to_vec(),
            [VALUES[0], VALUES[1], 0, 0].map(BaseField::from).to_vec(),
        ],
    };
    let witness = Witness {
        columns: vec![gate],
        statement: VALUES,
    };
    let mut session = Session::new(&machine, "gated", witness, &Tables::default()).expect("honest");
    let mut ledger = Ledger::default();
    session.attack(0, &mut ledger, None);

    let status = ledger.rules.remove("gate.c000").map(|record| record.status);

    assert_eq!(status, Some(CAUGHT.to_owned()));
}

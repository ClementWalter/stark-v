//! A rule that is idle on the rows a search picks by position.
//!
//! `work` forbids a set bit to be active. On its first rows, its first
//! padding row and its last row both cells are zero, so neither moves the
//! product; a later row holds a set bit, and marking it active is refused by
//! that rule alone.

use rule_probe::forge::{CAUGHT, Key, Ledger, Machine, Session, Supply, Tables, Witness};
use rule_probe::{Columns, Entry, RowOutcome, evaluate_row};
use stwo::core::fields::m31::BaseField;
use stwo_constraint_framework::{EvalAtRow, FrameworkEval, RelationEntry, relation};

relation!(Value, 1);

const LOG_SIZE: u32 = 3;
const VALUES: [u32; 2] = [5, 6];

struct Work {
    value: Value,
}

impl FrameworkEval for Work {
    fn log_size(&self) -> u32 {
        LOG_SIZE
    }

    fn max_constraint_log_degree_bound(&self) -> u32 {
        LOG_SIZE + 1
    }

    fn evaluate<E: EvalAtRow>(&self, mut eval: E) -> E {
        let enabler = eval.next_trace_mask();
        let value = eval.next_trace_mask();
        let bit = eval.next_trace_mask();
        let active = eval.next_trace_mask();
        let one = E::F::from(BaseField::from(1u32));
        eval.add_constraint(enabler.clone() * (one - enabler.clone()));
        eval.add_constraint(active * bit);
        eval.add_to_relation(RelationEntry::new(
            &self.value,
            E::EF::from(enabler),
            &[value],
        ));
        eval.finalize_logup();
        eval
    }
}

struct Worked {
    work: Work,
}

impl Machine for Worked {
    /// The value of every enabled row.
    type Statement = [u32; 2];

    fn names(&self) -> Vec<String> {
        vec!["work".to_owned()]
    }

    fn evaluate(&self, _component: usize, columns: &Columns, row: usize) -> RowOutcome {
        evaluate_row(&self.work, columns, row)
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
fn a_rule_idle_on_the_first_rows_is_attacked_on_the_row_that_exercises_it() {
    let machine = Worked {
        work: Work {
            value: Value::dummy(),
        },
    };
    let work = Columns {
        log_size: LOG_SIZE,
        preprocessed: vec![],
        main: vec![
            [1u32, 1, 0, 0, 0, 0, 0, 0].map(BaseField::from).to_vec(),
            [VALUES[0], VALUES[1], 0, 0, 0, 0, 0, 0]
                .map(BaseField::from)
                .to_vec(),
            // The only set bit, on a padding row in the middle.
            [0u32, 0, 0, 0, 0, 1, 0, 0].map(BaseField::from).to_vec(),
            [0u32; 8].map(BaseField::from).to_vec(),
        ],
    };
    let witness = Witness {
        columns: vec![work],
        statement: VALUES,
    };
    let mut session =
        Session::new(&machine, "worked", witness, &Tables::default()).expect("honest");
    let mut ledger = Ledger::default();
    session.attack(0, &mut ledger, None);

    let status = ledger.rules.remove("work.c001").map(|record| record.status);

    assert_eq!(status, Some(CAUGHT.to_owned()));
}

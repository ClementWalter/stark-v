//! A forged tuple followed into the row that takes it.
//!
//! `step` takes the state `value` and gives `value + 1` on each enabled row.
//! Two rows go from 5 to 7, so the state 6 only links them: the statement
//! holds the first state and the last one.

use rule_probe::forge::{Key, Machine, Removal, Session, Supply, Tables, Witness, key};
use rule_probe::{Columns, Entry, RowOutcome, evaluate_row};
use stwo::core::fields::m31::BaseField;
use stwo_constraint_framework::{EvalAtRow, FrameworkEval, RelationEntry, relation};

relation!(State, 1);

const LOG_SIZE: u32 = 2;

struct Step {
    state: State,
}

impl FrameworkEval for Step {
    fn log_size(&self) -> u32 {
        LOG_SIZE
    }

    fn max_constraint_log_degree_bound(&self) -> u32 {
        LOG_SIZE + 1
    }

    fn evaluate<E: EvalAtRow>(&self, mut eval: E) -> E {
        let flag = eval.next_trace_mask();
        let value = eval.next_trace_mask();
        let next = eval.next_trace_mask();
        let one = E::F::from(BaseField::from(1u32));
        eval.add_constraint(flag.clone() * (flag.clone() - one.clone()));
        eval.add_constraint(flag.clone() * (next.clone() - value.clone() - one));
        eval.add_to_relation(RelationEntry::new(
            &self.state,
            -E::EF::from(flag.clone()),
            &[value],
        ));
        eval.add_to_relation(RelationEntry::new(&self.state, E::EF::from(flag), &[next]));
        eval.finalize_logup();
        eval
    }
}

/// The machine, and whether its forger follows a tuple to its other row.
struct Counter {
    step: Step,
    follows: bool,
}

fn state(multiplicity: BaseField, value: u32) -> Entry {
    Entry {
        relation: "State".to_owned(),
        multiplicity,
        values: vec![BaseField::from(value)],
    }
}

impl Machine for Counter {
    /// First and last state.
    type Statement = (u32, u32);

    fn names(&self) -> Vec<String> {
        vec!["step".to_owned()]
    }

    fn evaluate(&self, _component: usize, columns: &Columns, row: usize) -> RowOutcome {
        evaluate_row(&self.step, columns, row)
    }

    fn terms(&self, statement: &Self::Statement) -> Vec<Entry> {
        let one = BaseField::from(1u32);
        vec![state(one, statement.0), state(-one, statement.1)]
    }

    fn restate(
        &self,
        statement: &Self::Statement,
        surplus: &[(Key, BaseField)],
    ) -> Option<Self::Statement> {
        let own: Vec<Key> = self.terms(statement).iter().map(key).collect();
        let one = BaseField::from(1u32);
        let mut next = *statement;
        for (tuple, net) in surplus {
            if own.contains(tuple) {
                continue;
            }
            let value = tuple.1.first().copied().unwrap_or(0);
            if *net == -one {
                next.0 = value;
            }
            if *net == one {
                next.1 = value;
            }
        }
        (next != *statement).then_some(next)
    }

    fn supplies(&self) -> Vec<Supply> {
        Vec::new()
    }

    fn follows_chains(&self) -> bool {
        self.follows
    }
}

fn column(values: [u32; 4]) -> Vec<BaseField> {
    values.map(BaseField::from).to_vec()
}

/// 5 to 6 on the first row, 6 to 7 on the second.
fn witness() -> Witness<(u32, u32)> {
    let step = Columns {
        log_size: LOG_SIZE,
        preprocessed: vec![],
        main: vec![
            column([1, 1, 0, 0]),
            column([5, 6, 0, 0]),
            column([6, 7, 0, 0]),
        ],
    };
    Witness {
        columns: vec![step],
        statement: (5, 7),
    }
}

/// Whether the first row giving 9 instead of 6 is completed into a witness
/// that only the increment constraint rejects.
fn forged_first_step_settles(follows: bool) -> bool {
    let machine = Counter {
        step: Step {
            state: State::dummy(),
        },
        follows,
    };
    let mut session =
        Session::new(&machine, "counter", witness(), &Tables::default()).expect("honest");
    session.forge(0, 2, 0, BaseField::from(9u32));
    session.settle(&[Removal::Constraint {
        component: 0,
        index: 1,
    }])
}

#[test]
fn a_forged_tuple_is_followed_into_the_row_that_takes_it() {
    assert!(forged_first_step_settles(true));
}

#[test]
fn a_forged_tuple_is_not_followed_unless_the_machine_asks() {
    assert!(!forged_first_step_settles(false));
}

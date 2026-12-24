//! The forger on a two-table machine small enough to check by hand.
//!
//! `doubler` holds a digit and its double on its one enabled row, takes the
//! state `value` and gives the state `double`. `digits` supplies the digits
//! 0 to 3. The statement gives the first state and takes the last one.

use rule_probe::forge::{
    CAUGHT, HONEST_ONLY, Key, Ledger, Machine, Session, Supply, Tables, Witness, key, rule_list,
};
use rule_probe::{Columns, Entry, RowOutcome, evaluate_row};
use stwo::core::fields::m31::BaseField;
use stwo_constraint_framework::preprocessed_columns::PreProcessedColumnId;
use stwo_constraint_framework::{EvalAtRow, FrameworkEval, RelationEntry, relation};

relation!(Digit, 1);
relation!(State, 1);

const LOG_SIZE: u32 = 2;

struct Doubler {
    digit: Digit,
    state: State,
}

impl FrameworkEval for Doubler {
    fn log_size(&self) -> u32 {
        LOG_SIZE
    }

    fn max_constraint_log_degree_bound(&self) -> u32 {
        LOG_SIZE + 1
    }

    fn evaluate<E: EvalAtRow>(&self, mut eval: E) -> E {
        let flag = eval.next_trace_mask();
        let value = eval.next_trace_mask();
        let double = eval.next_trace_mask();
        let one = E::F::from(BaseField::from(1u32));
        eval.add_constraint(flag.clone() * (flag.clone() - one));
        eval.add_constraint(flag.clone() * (double.clone() - value.clone() - value.clone()));
        eval.add_to_relation(RelationEntry::new(
            &self.digit,
            -E::EF::from(flag.clone()),
            std::slice::from_ref(&value),
        ));
        eval.add_to_relation(RelationEntry::new(
            &self.state,
            -E::EF::from(flag.clone()),
            &[value],
        ));
        eval.add_to_relation(RelationEntry::new(
            &self.state,
            E::EF::from(flag),
            &[double],
        ));
        eval.finalize_logup();
        eval
    }
}

struct Digits {
    digit: Digit,
}

impl FrameworkEval for Digits {
    fn log_size(&self) -> u32 {
        LOG_SIZE
    }

    fn max_constraint_log_degree_bound(&self) -> u32 {
        LOG_SIZE + 1
    }

    fn evaluate<E: EvalAtRow>(&self, mut eval: E) -> E {
        let digit = eval.get_preprocessed_column(PreProcessedColumnId {
            id: "digit".to_owned(),
        });
        let count = eval.next_trace_mask();
        eval.add_to_relation(RelationEntry::new(
            &self.digit,
            E::EF::from(count),
            &[digit],
        ));
        eval.finalize_logup();
        eval
    }
}

struct Toy {
    doubler: Doubler,
    digits: Digits,
}

fn state(multiplicity: BaseField, value: u32) -> Entry {
    Entry {
        relation: "State".to_owned(),
        multiplicity,
        values: vec![BaseField::from(value)],
    }
}

impl Machine for Toy {
    /// First and last state.
    type Statement = (u32, u32);

    fn names(&self) -> Vec<String> {
        vec!["doubler".to_owned(), "digits".to_owned()]
    }

    fn evaluate(&self, component: usize, columns: &Columns, row: usize) -> RowOutcome {
        match component {
            0 => evaluate_row(&self.doubler, columns, row),
            _ => evaluate_row(&self.digits, columns, row),
        }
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
            if tuple.0 != "State" || own.contains(tuple) {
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
        vec![Supply {
            relation: "Digit".to_owned(),
            component: 1,
            fixed: true,
        }]
    }
}

fn column(values: [u32; 4]) -> Vec<BaseField> {
    values.map(BaseField::from).to_vec()
}

fn toy() -> Toy {
    Toy {
        doubler: Doubler {
            digit: Digit::dummy(),
            state: State::dummy(),
        },
        digits: Digits {
            digit: Digit::dummy(),
        },
    }
}

/// The digit 3 doubled, from state 3 to state 6.
fn witness() -> Witness<(u32, u32)> {
    let doubler = Columns {
        log_size: LOG_SIZE,
        preprocessed: vec![],
        main: vec![
            column([1, 0, 0, 0]),
            column([3, 0, 0, 0]),
            column([6, 0, 0, 0]),
        ],
    };
    let digits = Columns {
        log_size: LOG_SIZE,
        preprocessed: vec![column([0, 1, 2, 3])],
        main: vec![column([0, 0, 0, 1])],
    };
    Witness {
        columns: vec![doubler, digits],
        statement: (3, 6),
    }
}

/// Status of `rule` after the doubler was attacked.
fn status(rule: &str) -> String {
    let machine = toy();
    let tables = Tables::build(&machine, &witness());
    let mut session = Session::new(&machine, "toy", witness(), &tables).expect("honest");
    let mut ledger = Ledger::default();
    session.attack(0, &mut ledger, None);
    ledger
        .rules
        .get(rule)
        .map(|record| record.status.clone())
        .unwrap_or_default()
}

#[test]
fn the_honest_witness_is_accepted() {
    let machine = toy();
    let tables = Tables::build(&machine, &witness());
    assert!(Session::new(&machine, "toy", witness(), &tables).is_ok());
}

#[test]
fn a_witness_with_a_wrong_double_is_refused_as_honest() {
    let machine = toy();
    let tables = Tables::build(&machine, &witness());
    let mut forged = witness();
    forged.columns[0].main[2][0] = BaseField::from(7u32);
    assert!(Session::new(&machine, "toy", forged, &tables).is_err());
}

#[test]
fn every_rule_is_listed() {
    let ids: Vec<String> = rule_list(&toy(), &witness().columns)
        .into_iter()
        .map(|rule| rule.id)
        .collect();
    assert_eq!(
        ids,
        [
            "doubler.c000",
            "doubler.c001",
            "doubler.l00.Digit",
            "doubler.l01.State",
            "doubler.l01.State.m",
            "doubler.l01.State.f00",
            "doubler.l02.State",
            "doubler.l02.State.m",
            "doubler.l02.State.f00",
            "digits.l00.Digit",
        ]
    );
}

#[test]
fn a_forged_double_shows_the_doubling_constraint() {
    assert_eq!(status("doubler.c001"), CAUGHT);
}

#[test]
fn a_value_outside_the_table_shows_the_digit_lookup() {
    assert_eq!(status("doubler.l00.Digit"), CAUGHT);
}

#[test]
fn a_freed_state_value_shows_the_tuple_is_bound() {
    assert_eq!(status("doubler.l02.State.f00"), CAUGHT);
}

#[test]
fn without_its_state_entry_the_honest_witness_is_rejected() {
    assert_eq!(status("doubler.l01.State"), HONEST_ONLY);
}

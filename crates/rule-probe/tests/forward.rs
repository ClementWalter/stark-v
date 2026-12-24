//! A row whose cells follow from one another.
//!
//! `ladder` takes `start` and climbs three steps to `top`: the statement
//! gives the start of every row and takes its top. A forged first step is
//! completed by climbing the other two again, which only the first step's
//! constraint rejects, and the top it reaches is a false public value.
//! A machine that holds another top for true takes no such forgery up.

use rule_probe::forge::{
    CAUGHT, Key, Ledger, Machine, Restatement, Session, Supply, Tables, Witness,
};
use rule_probe::{Columns, Entry, RowOutcome, evaluate_row};
use stwo::core::fields::m31::BaseField;
use stwo_constraint_framework::{EvalAtRow, FrameworkEval, RelationEntry, relation};

relation!(Start, 1);
relation!(Top, 1);

const LOG_SIZE: u32 = 2;
const STARTS: [u32; 4] = [5, 6, 7, 8];

struct Ladder {
    start: Start,
    top: Top,
}

impl FrameworkEval for Ladder {
    fn log_size(&self) -> u32 {
        LOG_SIZE
    }

    fn max_constraint_log_degree_bound(&self) -> u32 {
        LOG_SIZE + 1
    }

    fn evaluate<E: EvalAtRow>(&self, mut eval: E) -> E {
        let start = eval.next_trace_mask();
        let first = eval.next_trace_mask();
        let second = eval.next_trace_mask();
        let top = eval.next_trace_mask();
        let one = E::F::from(BaseField::from(1u32));
        eval.add_constraint(first.clone() - start.clone() - one.clone());
        eval.add_constraint(second.clone() - first.clone() - first);
        eval.add_constraint(top.clone() - second - one.clone());
        eval.add_to_relation(RelationEntry::new(
            &self.start,
            -E::EF::from(one.clone()),
            &[start],
        ));
        eval.add_to_relation(RelationEntry::new(&self.top, E::EF::from(one), &[top]));
        eval.finalize_logup();
        eval
    }
}

struct Climb {
    ladder: Ladder,
    /// What the machine says of every top but the honest ones.
    other_tops: Restatement,
}

/// The top of a ladder that starts at `start`.
fn top(start: u32) -> u32 {
    2 * (start + 1) + 1
}

fn term(relation: &str, sign: BaseField, value: u32) -> Entry {
    Entry {
        relation: relation.to_owned(),
        multiplicity: sign,
        values: vec![BaseField::from(value)],
    }
}

impl Machine for Climb {
    /// The top of every row: the starts are fixed.
    type Statement = [u32; 4];

    fn names(&self) -> Vec<String> {
        vec!["ladder".to_owned()]
    }

    fn evaluate(&self, _component: usize, columns: &Columns, row: usize) -> RowOutcome {
        evaluate_row(&self.ladder, columns, row)
    }

    fn terms(&self, statement: &Self::Statement) -> Vec<Entry> {
        let one = BaseField::from(1u32);
        let starts = STARTS.iter().map(|&start| term("Start", one, start));
        let tops = statement.iter().map(|&top| term("Top", -one, top));
        starts.chain(tops).collect()
    }

    /// Moves the top that no row reaches any more to the one a row reaches.
    fn restate(
        &self,
        statement: &Self::Statement,
        surplus: &[(Key, BaseField)],
    ) -> Option<Self::Statement> {
        let one = BaseField::from(1u32);
        let value = |tuple: &Key| tuple.1.first().copied().unwrap_or(0);
        let reached = surplus.iter().find(|(_, net)| *net == one)?;
        let left = surplus.iter().find(|(_, net)| *net == -one)?;
        let mut next = *statement;
        let slot = next.iter_mut().find(|top| **top == value(&left.0))?;
        *slot = value(&reached.0);
        Some(next)
    }

    fn judge(&self, _honest: &Self::Statement, _restated: &Self::Statement) -> Restatement {
        self.other_tops
    }

    fn supplies(&self) -> Vec<Supply> {
        Vec::new()
    }
}

/// Status of the first step's constraint and what the top its forgery proves
/// is worth, on a machine that says `other_tops` of every forged top.
fn first_step_verdict(other_tops: Restatement) -> Option<(String, Option<Restatement>)> {
    let machine = Climb {
        ladder: Ladder {
            start: Start::dummy(),
            top: Top::dummy(),
        },
        other_tops,
    };
    let column = |cell: fn(u32) -> u32| STARTS.map(|start| BaseField::from(cell(start))).to_vec();
    let ladder = Columns {
        log_size: LOG_SIZE,
        preprocessed: vec![],
        main: vec![
            column(|start| start),
            column(|start| start + 1),
            column(|start| 2 * (start + 1)),
            column(top),
        ],
    };
    let witness = Witness {
        columns: vec![ladder],
        statement: STARTS.map(top),
    };
    let mut session = Session::new(&machine, "climb", witness, &Tables::default()).expect("honest");
    let mut ledger = Ledger::default();
    session.attack(0, &mut ledger, None);
    let record = ledger.rules.remove("ladder.c000")?;
    Some((record.status, record.evidence?.claim))
}

#[test]
fn a_forged_first_step_is_climbed_again_to_a_false_top() {
    let verdict = first_step_verdict(Restatement::False);
    assert_eq!(verdict, Some((CAUGHT.to_owned(), Some(Restatement::False))));
}

#[test]
fn a_top_the_machine_cannot_judge_is_recorded_as_another_claim() {
    let verdict = first_step_verdict(Restatement::Other);
    assert_eq!(verdict, Some((CAUGHT.to_owned(), Some(Restatement::Other))));
}

#[test]
fn a_top_that_is_still_true_is_no_forgery() {
    let status = first_step_verdict(Restatement::True).map(|verdict| verdict.0);
    assert_ne!(status, Some(CAUGHT.to_owned()));
}

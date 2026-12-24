//! Test-only verdict of a generated AIR with one rule removed.
//!
//! A witness is accepted when every polynomial constraint is zero on every
//! row and the relation entries of all rows cancel with the statement's own
//! terms: the two facts a STARK with LogUp proves. [`evaluate_row`] reads both
//! from the `evaluate` the prover and the verifier run. [`forge`] removes one
//! rule from the verdict and searches for the witness only that rule rejects.

use std::ops::Mul;

use stwo::core::Fraction;
use stwo::core::fields::m31::BaseField;
use stwo::core::fields::qm31::{SECURE_EXTENSION_DEGREE, SecureField};
use stwo::core::pcs::TreeVec;
use stwo::core::utils::{
    bit_reverse_index, circle_domain_index_to_coset_index, coset_index_to_circle_domain_index,
};
use stwo_constraint_framework::preprocessed_columns::PreProcessedColumnId;
use stwo_constraint_framework::relation_tracker::RelationTrackerEvaluator;
use stwo_constraint_framework::{
    EvalAtRow, FrameworkEval, INTERACTION_TRACE_IDX, MAX_N_INTERACTIONS, ORIGINAL_TRACE_IDX,
};

pub mod forge;

/// Columns one component reads, in the committed row order.
#[derive(Clone, Debug, Default)]
pub struct Columns {
    pub log_size: u32,
    /// Fixed columns, in the order the component asks for them.
    pub preprocessed: Vec<Vec<BaseField>>,
    pub main: Vec<Vec<BaseField>>,
}

/// One `add_to_relation` call of a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub relation: String,
    pub multiplicity: BaseField,
    pub values: Vec<BaseField>,
}

/// What a component states on one row.
#[derive(Clone, Debug, PartialEq)]
pub struct RowOutcome {
    /// Value of each `add_constraint` call, in call order.
    pub constraints: Vec<SecureField>,
    /// Each `add_to_relation` call, in call order.
    pub entries: Vec<Entry>,
    /// Row offsets the component read.
    pub offsets: Vec<isize>,
}

/// Row `offset` steps after `row` along the trace domain.
pub fn row_at(row: usize, offset: isize, log_size: u32) -> usize {
    if offset == 0 {
        return row;
    }
    let size = 1isize << log_size;
    let coset_index =
        circle_domain_index_to_coset_index(bit_reverse_index(row, log_size), log_size);
    let next = (coset_index as isize + offset).rem_euclid(size) as usize;
    bit_reverse_index(coset_index_to_circle_domain_index(next, log_size), log_size)
}

/// Collects the value of every constraint of a row. The lookup argument's own
/// columns are never read: the verdict counts the entries exactly instead.
struct ConstraintProbe<'a> {
    trace: &'a TreeVec<Vec<&'a Vec<BaseField>>>,
    next_column: [usize; MAX_N_INTERACTIONS],
    row: usize,
    log_size: u32,
    constraints: Vec<SecureField>,
    offsets: Vec<isize>,
}

impl EvalAtRow for ConstraintProbe<'_> {
    type F = BaseField;
    type EF = SecureField;

    fn next_interaction_mask<const N: usize>(
        &mut self,
        interaction: usize,
        offsets: [isize; N],
    ) -> [Self::F; N] {
        assert_ne!(interaction, INTERACTION_TRACE_IDX);
        let column = self.next_column[interaction];
        self.next_column[interaction] += 1;
        offsets.map(|offset| {
            if !self.offsets.contains(&offset) {
                self.offsets.push(offset);
            }
            self.trace[interaction][column][row_at(self.row, offset, self.log_size)]
        })
    }

    fn add_constraint<G>(&mut self, constraint: G)
    where
        Self::EF: Mul<G, Output = Self::EF> + From<G>,
    {
        self.constraints.push(SecureField::from(constraint));
    }

    fn combine_ef(values: [Self::F; SECURE_EXTENSION_DEGREE]) -> Self::EF {
        SecureField::from_m31_array(values)
    }

    fn write_logup_frac(&mut self, _fraction: Fraction<Self::EF, Self::EF>) {}

    fn finalize_logup_batched(&mut self, _batch_size: usize) {}

    fn finalize_logup(&mut self) {}

    fn finalize_logup_in_pairs(&mut self) {}
}

/// Constraint values and relation entries of `eval` at `row` of `columns`.
pub fn evaluate_row<E: FrameworkEval>(eval: &E, columns: &Columns, row: usize) -> RowOutcome {
    let trace = TreeVec::new(vec![
        columns.preprocessed.iter().collect::<Vec<_>>(),
        columns.main.iter().collect::<Vec<_>>(),
    ]);
    let probe = eval.evaluate(ConstraintProbe {
        trace: &trace,
        next_column: [0; MAX_N_INTERACTIONS],
        row,
        log_size: columns.log_size,
        constraints: Vec::new(),
        offsets: Vec::new(),
    });
    let entries = eval
        .evaluate(RelationTrackerEvaluator::new(&trace, row, columns.log_size))
        .entries()
        .into_iter()
        .map(|entry| Entry {
            relation: entry.relation,
            multiplicity: entry.mult,
            values: entry.values,
        })
        .collect();
    RowOutcome {
        constraints: probe.constraints,
        entries,
        offsets: probe.offsets,
    }
}

/// Counts the columns a component reads. Every cell reads as zero, so the
/// evaluation stays numeric whatever the degree of the constraints.
#[derive(Default)]
struct ShapeProbe {
    main: usize,
    fixed: Vec<String>,
}

impl EvalAtRow for ShapeProbe {
    type F = BaseField;
    type EF = SecureField;

    fn get_preprocessed_column(&mut self, column: PreProcessedColumnId) -> Self::F {
        self.fixed.push(column.id);
        BaseField::from(0u32)
    }

    fn next_interaction_mask<const N: usize>(
        &mut self,
        interaction: usize,
        offsets: [isize; N],
    ) -> [Self::F; N] {
        assert_eq!(interaction, ORIGINAL_TRACE_IDX);
        self.main += 1;
        offsets.map(|_| BaseField::from(0u32))
    }

    fn add_constraint<G>(&mut self, _constraint: G)
    where
        Self::EF: Mul<G, Output = Self::EF> + From<G>,
    {
    }

    fn combine_ef(values: [Self::F; SECURE_EXTENSION_DEGREE]) -> Self::EF {
        SecureField::from_m31_array(values)
    }

    fn write_logup_frac(&mut self, _fraction: Fraction<Self::EF, Self::EF>) {}

    fn finalize_logup_batched(&mut self, _batch_size: usize) {}

    fn finalize_logup(&mut self) {}

    fn finalize_logup_in_pairs(&mut self) {}
}

/// A component behind a pointer, for a machine that lists its components once.
pub trait Component {
    /// What the component states at `row` of `columns`.
    fn outcome(&self, columns: &Columns, row: usize) -> RowOutcome;
    /// Empty columns in the numbers the component reads.
    fn shape(&self) -> Columns;
    /// Identifier of each fixed column, in the order the component asks.
    fn fixed_ids(&self) -> Vec<String>;
}

impl<E: FrameworkEval> Component for E {
    fn outcome(&self, columns: &Columns, row: usize) -> RowOutcome {
        evaluate_row(self, columns, row)
    }

    fn shape(&self) -> Columns {
        let probe = self.evaluate(ShapeProbe::default());
        Columns {
            log_size: self.log_size(),
            preprocessed: vec![Vec::new(); probe.fixed.len()],
            main: vec![Vec::new(); probe.main],
        }
    }

    fn fixed_ids(&self) -> Vec<String> {
        self.evaluate(ShapeProbe::default()).fixed
    }
}

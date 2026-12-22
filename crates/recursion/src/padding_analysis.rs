//! Symbolic analysis of LogUp multiplicities on padding rows.
//!
//! Records one component's constraints as polynomials over its columns and
//! rewrites every multiplicity under them, given that a row is switched off.
//! The rewriting is sound but incomplete: it may miss that a multiplicity is
//! zero, never claim it wrongly.

use std::collections::{BTreeMap, BTreeSet};

use num_traits::{One, Zero};
use rand::rngs::SmallRng;
use rand::{Rng, SeedableRng};
use stwo::core::Fraction;
use stwo::core::fields::FieldExpOps;
use stwo::core::fields::m31::{BaseField, P};
use stwo::core::fields::qm31::SECURE_EXTENSION_DEGREE;
use stwo_constraint_framework::preprocessed_columns::PreProcessedColumnId;
use stwo_constraint_framework::{EvalAtRow, FrameworkEval, ORIGINAL_TRACE_IDX};

use crate::recorder::{CircuitBuilder, ConstraintCircuit, Op, Rec};
use crate::wire::ProofKind;

/// Larger polynomials are dropped as hypotheses and rejected as goals.
const MAX_TERMS: usize = 4096;
const MAX_SPLITS: usize = 8;

pub(crate) type Var = usize;

/// Sparse polynomial: sorted variables (with repetition) to coefficient.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Poly(BTreeMap<Vec<Var>, BaseField>);

impl Poly {
    fn constant(value: BaseField) -> Self {
        Self::default().plus(&Self(BTreeMap::from([(vec![], value)])), BaseField::one())
    }

    fn var(var: Var) -> Self {
        Self(BTreeMap::from([(vec![var], BaseField::one())]))
    }

    fn plus(mut self, rhs: &Self, scale: BaseField) -> Self {
        for (monomial, coefficient) in &rhs.0 {
            let sum = self.0.remove(monomial).unwrap_or_default() + *coefficient * scale;
            if !sum.is_zero() {
                self.0.insert(monomial.clone(), sum);
            }
        }
        self
    }

    fn times(&self, rhs: &Self) -> Option<Self> {
        if self.0.len() * rhs.0.len() > MAX_TERMS {
            return None;
        }
        let mut product = Self::default();
        for (lhs_monomial, lhs) in &self.0 {
            for (rhs_monomial, rhs) in &rhs.0 {
                let mut monomial = [lhs_monomial.as_slice(), rhs_monomial].concat();
                monomial.sort_unstable();
                product = product.plus(&Self(BTreeMap::from([(monomial, *lhs)])), *rhs);
            }
        }
        Some(product)
    }

    fn substitute(&self, var: Var, value: &Self) -> Option<Self> {
        let mut result = Self::default();
        for (monomial, coefficient) in &self.0 {
            let rest = monomial
                .iter()
                .copied()
                .filter(|&v| v != var)
                .collect::<Vec<_>>();
            let mut term = Self(BTreeMap::from([(rest.clone(), *coefficient)]));
            for _ in rest.len()..monomial.len() {
                term = term.times(value)?;
            }
            result = result.plus(&term, BaseField::one());
        }
        (result.0.len() <= MAX_TERMS).then_some(result)
    }

    pub(crate) fn vars(&self) -> BTreeSet<Var> {
        self.0.keys().flatten().copied().collect()
    }

    fn at(&self, value: BaseField) -> BaseField {
        self.0
            .iter()
            .map(|(monomial, c)| *c * value.pow(monomial.len() as u128))
            .sum()
    }

    /// Value on one table row, given each variable's column.
    pub(crate) fn on_row(&self, columns: &BTreeMap<Var, Vec<BaseField>>, row: usize) -> BaseField {
        let term = |(monomial, c): (&Vec<Var>, &BaseField)| {
            monomial
                .iter()
                .fold(*c, |product, var| product * columns[var][row])
        };
        self.0.iter().map(term).sum()
    }

    /// Every value a univariate polynomial allows, when all its roots are small.
    fn small_roots(&self) -> Option<(Var, Vec<BaseField>)> {
        let vars = self.vars();
        let var = *vars.first().filter(|_| vars.len() == 1)?;
        let degree = self.0.keys().map(Vec::len).max()?;
        let roots = (0..=4)
            .chain(P - 4..P)
            .map(BaseField::from_u32_unchecked)
            .filter(|&value| self.at(value).is_zero())
            .collect::<Vec<_>>();
        (roots.len() == degree).then_some((var, roots))
    }

    /// A sum of booleans with small same-sign coefficients is zero only when
    /// each of them is.
    fn is_vanishing_boolean_sum(&self, booleans: &BTreeSet<Var>) -> bool {
        let same_sign = |weight: fn(BaseField) -> u32| {
            self.0.values().map(|&c| u64::from(weight(c))).sum::<u64>() < u64::from(P)
        };
        !self.0.is_empty()
            && self
                .0
                .keys()
                .all(|m| m.len() == 1 && booleans.contains(&m[0]))
            && (same_sign(|c| c.0) || same_sign(|c| (-c).0))
    }
}

fn substitute_all(hypotheses: &[Poly], var: Var, value: &Poly) -> Vec<Poly> {
    hypotheses
        .iter()
        .filter_map(|h| h.substitute(var, value))
        .collect()
}

/// `goal` rewritten under the vanishing hypotheses until it is zero or, when
/// `fixed` is not empty, a polynomial in `fixed` variables only.
fn reduce(
    mut hypotheses: Vec<Poly>,
    mut goal: Poly,
    fixed: &BTreeSet<Var>,
    splits: usize,
) -> Option<Poly> {
    loop {
        if goal.vars().is_subset(fixed) && (goal.0.is_empty() || !fixed.is_empty()) {
            return Some(goal);
        }
        hypotheses.retain(|h| !h.0.is_empty());
        // Contradictory hypotheses describe no row at all.
        if hypotheses.iter().any(|h| h.vars().is_empty()) {
            return Some(Poly::default());
        }
        let domains = hypotheses
            .iter()
            .filter_map(Poly::small_roots)
            .collect::<Vec<_>>();
        let booleans = domains
            .iter()
            .filter(|(_, roots)| roots.iter().all(|root| root.0 <= 1))
            .map(|(var, _)| *var)
            .collect::<BTreeSet<_>>();
        let zero = hypotheses.iter().find_map(|h| {
            let single = h.0.len() == 1 && h.vars().len() == 1;
            (single || h.is_vanishing_boolean_sum(&booleans)).then(|| h.vars())
        });
        if let Some(vars) = zero {
            for var in vars {
                hypotheses = substitute_all(&hypotheses, var, &Poly::default());
                goal = goal.substitute(var, &Poly::default())?;
            }
            continue;
        }
        // Solve a linear hypothesis for a witness variable of the goal.
        let goal_vars = goal.vars();
        let linear = hypotheses.iter().find_map(|h| {
            let var = h
                .vars()
                .into_iter()
                .find(|v| goal_vars.contains(v) && !fixed.contains(v))?;
            let occurrences = h.0.keys().filter(|m| m.contains(&var)).count();
            let coefficient = *h.0.get(&vec![var])?;
            (occurrences == 1 && h.0.len() <= 8).then(|| {
                let mut rest = h.clone();
                rest.0.remove(&vec![var]);
                (var, Poly::default().plus(&rest, -coefficient.inverse()))
            })
        });
        if let Some((var, value)) = linear {
            hypotheses = substitute_all(&hypotheses, var, &value);
            goal = goal.substitute(var, &value)?;
            continue;
        }
        let (var, roots) = domains
            .into_iter()
            .find(|(var, _)| splits > 0 && goal_vars.contains(var))?;
        // The prover picks the branch, so only zero is known in all of them.
        for root in roots {
            let value = Poly::constant(root);
            let hypotheses = substitute_all(&hypotheses, var, &value);
            reduce(
                hypotheses,
                goal.substitute(var, &value)?,
                &BTreeSet::new(),
                splits - 1,
            )?;
        }
        return Some(Poly::default());
    }
}

/// Symbolic record of one component row.
struct RowRecorder {
    builder: CircuitBuilder,
    rng: SmallRng,
    enabler: Option<Var>,
    fixed: Vec<(String, Var)>,
    constraints: Vec<Rec>,
    multiplicities: Vec<Rec>,
}

impl RowRecorder {
    fn new() -> Self {
        Self {
            builder: CircuitBuilder::default(),
            rng: SmallRng::seed_from_u64(0),
            enabler: None,
            fixed: Vec::new(),
            constraints: Vec::new(),
            multiplicities: Vec::new(),
        }
    }

    /// Nonzero values keep the recorder from folding an input away.
    fn input(&mut self) -> (Var, Rec) {
        let value = BaseField::from_u32_unchecked(self.rng.gen_range(1..P));
        self.builder.input(value.into())
    }
}

impl EvalAtRow for RowRecorder {
    type F = Rec;
    type EF = Rec;

    fn next_interaction_mask<const N: usize>(
        &mut self,
        interaction: usize,
        offsets: [isize; N],
    ) -> [Rec; N] {
        offsets.map(|offset| {
            let (var, value) = self.input();
            if interaction == ORIGINAL_TRACE_IDX && offset == 0 {
                self.enabler.get_or_insert(var);
            }
            value
        })
    }

    fn get_preprocessed_column(&mut self, column: PreProcessedColumnId) -> Rec {
        let (var, value) = self.input();
        self.fixed.push((column.id, var));
        value
    }

    fn add_constraint<G>(&mut self, constraint: G)
    where
        Rec: core::ops::Mul<G, Output = Rec>,
    {
        self.constraints.push(Rec::one() * constraint);
    }

    fn combine_ef(_: [Rec; SECURE_EXTENSION_DEGREE]) -> Rec {
        unreachable!("the row check records no interaction column")
    }

    fn write_logup_frac(&mut self, fraction: Fraction<Rec, Rec>) {
        self.multiplicities.push(fraction.numerator);
    }

    fn finalize_logup_batched(&mut self, _: &Vec<usize>) {}
    fn finalize_logup(&mut self) {}
    fn finalize_logup_in_pairs(&mut self) {}
}

/// Polynomials of the recorded operations; `None` marks an oversized one.
fn polynomials(circuit: &ConstraintCircuit) -> Vec<Option<Poly>> {
    let one = BaseField::one();
    let mut polys = Vec::<Option<Poly>>::new();
    for (id, node) in circuit.arena().nodes.iter().enumerate() {
        let get = |index: usize| polys[index].as_ref();
        let poly = match node.op {
            Op::Input => Some(Poly::var(id)),
            Op::Const => node.value.try_into().ok().map(Poly::constant),
            Op::Add(lhs, rhs) => get(lhs).zip(get(rhs)).map(|(l, r)| l.clone().plus(r, one)),
            Op::Sub(lhs, rhs) => get(lhs).zip(get(rhs)).map(|(l, r)| l.clone().plus(r, -one)),
            Op::Mul(lhs, rhs) => get(lhs).zip(get(rhs)).and_then(|(l, r)| l.times(r)),
            Op::Neg(value) => get(value).map(|v| Poly::default().plus(v, -one)),
            Op::Inverse(_) => None,
        };
        polys.push(poly.filter(|poly| poly.0.len() <= MAX_TERMS));
    }
    polys
}

/// The one sum `e` of several columns constrained by `e * (1 - e)`: tables with
/// opcode flags commit no enabler column and derive it as the flag sum.
fn flag_sum(
    circuit: &ConstraintCircuit,
    constraints: &[Rec],
    polys: &[Option<Poly>],
) -> Option<Poly> {
    let nodes = &circuit.arena().nodes;
    let mut sums = Vec::new();
    for constraint in constraints {
        let Rec::Node { id, .. } = constraint else {
            continue;
        };
        // The recorder multiplies each constraint by one.
        let Op::Mul(_, constraint) = nodes[*id].op else {
            continue;
        };
        let Op::Mul(lhs, rhs) = nodes[constraint].op else {
            continue;
        };
        for (sum, complement) in [(lhs, rhs), (rhs, lhs)] {
            let is_complement = matches!(nodes[complement].op, Op::Sub(one, value)
                if value == sum && nodes[one].op == Op::Const);
            let Some(sum) = polys[sum].clone().filter(|_| is_complement) else {
                continue;
            };
            if sum.0.len() > 1 && sum.0.keys().all(|m| m.len() == 1) && !sums.contains(&sum) {
                sums.push(sum);
            }
        }
    }
    assert!(sums.len() <= 1, "ambiguous flag sum: {sums:?}");
    sums.pop()
}

/// What switches a row off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Gate {
    Enabler,
    RowMask,
    /// Every fixed column is zero, as past the end of a schedule.
    BlankRow,
    /// The mask of the current proof kind; without one the kind never uses
    /// the component.
    KindMask,
}

/// One LogUp entry on the rows a gate switches off.
#[derive(Clone, Debug)]
pub(crate) struct PaddingEntry {
    pub gate: Gate,
    /// Position in the component's LogUp declaration order.
    pub index: usize,
    /// Fixed polynomials that are all zero exactly on the switched-off rows.
    pub off_when_zero: Vec<Poly>,
    /// The multiplicity in fixed columns; `None` when the constraints leave
    /// it to the prover.
    pub multiplicity: Option<Poly>,
}

pub(crate) struct PaddingAnalysis {
    /// Fixed variables in preprocessed column order.
    pub fixed: Vec<Var>,
    /// The column or flag sum taken as the enabler is boolean or set by fixed
    /// columns. Without that, a zero there does not mean a padding row.
    pub enabler_is_pinned: bool,
    pub entries: Vec<PaddingEntry>,
}

pub(crate) fn analyze_padding<E: FrameworkEval>(
    eval: &E,
    kind: Option<ProofKind>,
) -> PaddingAnalysis {
    let RowRecorder {
        builder,
        enabler,
        fixed,
        constraints,
        multiplicities,
        ..
    } = eval.evaluate(RowRecorder::new());
    let circuit = builder.finish();
    let polys = polynomials(&circuit);
    let poly = |value: &Rec| match value {
        Rec::Const(value) => (*value).try_into().ok().map(Poly::constant),
        Rec::Node { id, .. } => polys[*id].clone(),
    };
    let hypotheses = constraints.iter().filter_map(&poly).collect::<Vec<_>>();
    let all_fixed = fixed.iter().map(|(_, var)| *var).collect::<BTreeSet<_>>();
    let mask = |suffix: &str| {
        fixed
            .iter()
            .find(|(id, _)| id.ends_with(suffix))
            .map(|(_, var)| Poly::var(*var))
    };

    let enabler = flag_sum(&circuit, &constraints, &polys).or(enabler.map(Poly::var));
    // The verifier knows a multiplicity made of fixed columns. That is only
    // safe when it knows the enabler too: otherwise the prover could disable
    // the gated constraints of a scheduled row and keep its entries.
    let fixed_enabler = enabler.clone().and_then(|enabler| {
        (!all_fixed.is_empty())
            .then(|| reduce(hypotheses.clone(), enabler, &all_fixed, MAX_SPLITS))?
    });
    let enabler_is_pinned = fixed_enabler.is_some()
        || enabler.as_ref().is_none_or(|enabler| {
            let square = enabler.times(enabler).expect("an enabler is a short sum");
            let boolean = square.plus(enabler, -BaseField::one());
            let negated = Poly::default().plus(&boolean, -BaseField::one());
            hypotheses.iter().any(|h| *h == boolean || *h == negated)
        });
    let known = if enabler.is_none() || fixed_enabler.is_some() {
        all_fixed.clone()
    } else {
        BTreeSet::new()
    };

    // Each gate with the zeros it adds and their form in fixed columns.
    let mut gates = Vec::new();
    if let Some(enabler) = enabler {
        gates.push((Gate::Enabler, vec![enabler], Vec::from_iter(fixed_enabler)));
    }
    if let Some(mask) = mask("_row_mask") {
        gates.push((Gate::RowMask, vec![mask.clone()], vec![mask]));
    }
    if !all_fixed.is_empty() {
        let blank = all_fixed
            .iter()
            .map(|var| Poly::var(*var))
            .collect::<Vec<_>>();
        gates.push((Gate::BlankRow, blank.clone(), blank));
    }
    let kind_masks = [
        (ProofKind::SegmentLeaf, mask("_segment_mask")),
        (ProofKind::BinaryNode, mask("_binary_mask")),
        (ProofKind::EmptyLeaf, mask("_empty_mask")),
    ];
    if kind_masks.iter().any(|(_, mask)| mask.is_some()) {
        let mask = kind_masks
            .into_iter()
            .find(|(k, _)| Some(*k) == kind)
            .and_then(|(_, m)| m);
        let mask = Vec::from_iter(mask);
        gates.push((Gate::KindMask, mask.clone(), mask));
    }

    let mut entries = Vec::new();
    for (gate, zeros, off_when_zero) in gates {
        let rows = [hypotheses.as_slice(), &zeros].concat();
        for (index, multiplicity) in multiplicities.iter().enumerate() {
            let reduced = poly(multiplicity).and_then(|goal| {
                reduce(rows.clone(), goal.clone(), &BTreeSet::new(), MAX_SPLITS)
                    .or_else(|| reduce(rows.clone(), goal, &known, MAX_SPLITS))
            });
            entries.push(PaddingEntry {
                gate,
                index,
                off_when_zero: off_when_zero.clone(),
                multiplicity: reduced,
            });
        }
    }
    PaddingAnalysis {
        fixed: fixed.into_iter().map(|(_, var)| var).collect(),
        enabler_is_pinned,
        entries,
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    const E: Var = 0;
    const M: Var = 1;
    const R: Var = 2;

    fn minus(lhs: Poly, rhs: &Poly) -> Poly {
        lhs.plus(rhs, -BaseField::one())
    }

    fn product(lhs: &Poly, rhs: &Poly) -> Poly {
        lhs.times(rhs).expect("small product")
    }

    fn boolean(var: Var) -> Poly {
        let x = Poly::var(var);
        minus(product(&x, &x), &x)
    }

    /// Every row also has the zero enabler `E`.
    #[rstest]
    #[case::unconstrained(vec![], Poly::var(M), false)]
    #[case::merely_boolean(vec![boolean(M)], Poly::var(M), false)]
    #[case::gated(vec![], product(&Poly::var(E), &Poly::var(M)), true)]
    #[case::tied(
    vec![product(&minus(Poly::constant(BaseField::one()), &Poly::var(E)), &Poly::var(M))],
    Poly::var(M),
    true
)]
    #[case::one_hot_flags(
    vec![boolean(M), boolean(R), minus(minus(Poly::var(E), &Poly::var(M)), &Poly::var(R))],
    Poly::var(R),
    true
)]
    #[case::cancelling_sum(
    vec![Poly::var(M).plus(&Poly::var(R), BaseField::one())],
    Poly::var(M),
    false
)]
    #[case::free_role_times_forced_zero(
    vec![product(&Poly::var(M), &minus(Poly::var(E), &Poly::var(M)))],
    product(&Poly::var(R), &minus(Poly::var(E), &Poly::var(M))),
    true
)]
    fn only_constraints_force_a_multiplicity_to_zero(
        #[case] mut hypotheses: Vec<Poly>,
        #[case] multiplicity: Poly,
        #[case] expected: bool,
    ) {
        hypotheses.push(Poly::var(E));
        let reduced = reduce(hypotheses, multiplicity, &BTreeSet::new(), MAX_SPLITS);
        assert_eq!(reduced.is_some(), expected);
    }

    #[test]
    fn a_boolean_the_prover_picks_is_not_scheduled() {
        let fixed = BTreeSet::from([R]);
        assert_eq!(
            reduce(vec![boolean(M)], Poly::var(M), &fixed, MAX_SPLITS),
            None
        );
    }

    fn scaled(var: Var, coefficient: u32) -> Poly {
        Poly::default().plus(&Poly::var(var), BaseField::from(coefficient))
    }

    fn one() -> Poly {
        Poly::constant(BaseField::one())
    }

    /// Hypotheses that leave `M` free on a row whose enabler `E` is zero.
    #[rstest]
    #[case::difference_of_booleans(vec![boolean(M), boolean(R), minus(Poly::var(M), &Poly::var(R))])]
    #[case::booleans_summing_to_one(
        vec![boolean(M), boolean(R), minus(Poly::var(M).plus(&Poly::var(R), BaseField::one()), &one())]
    )]
    #[case::boolean_sum_wrapping_the_field(
        vec![boolean(M), boolean(R), scaled(M, 1 << 30).plus(&scaled(R, (1 << 30) - 1), BaseField::one())]
    )]
    #[case::product_with_a_free_factor(vec![product(&Poly::var(M), &Poly::var(R))])]
    #[case::zero_in_one_branch_only(vec![boolean(R), product(&Poly::var(M), &Poly::var(R))])]
    #[case::root_outside_the_small_range(
        vec![product(&Poly::var(M), &minus(Poly::var(M), &Poly::constant(BaseField::from(7_u32))))]
    )]
    #[case::factor_that_can_vanish(
        vec![Poly::var(M).plus(&product(&Poly::var(M), &Poly::var(R)), BaseField::one())]
    )]
    fn a_multiplicity_the_hypotheses_leave_free_is_not_proven(#[case] mut hypotheses: Vec<Poly>) {
        hypotheses.push(Poly::var(E));
        assert_eq!(
            reduce(hypotheses, Poly::var(M), &BTreeSet::new(), MAX_SPLITS),
            None
        );
    }

    /// A product with a prover-picked boolean is not a fixed multiplicity.
    #[test]
    fn a_fixed_column_times_a_free_boolean_is_not_scheduled() {
        let fixed = BTreeSet::from([R]);
        let goal = product(&Poly::var(M), &Poly::var(R));
        assert_eq!(reduce(vec![boolean(M)], goal, &fixed, MAX_SPLITS), None);
    }
}

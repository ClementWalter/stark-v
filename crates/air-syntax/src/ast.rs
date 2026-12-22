//! Functions and statements, generic over a backend's own statements.

use syn::parse::ParseStream;
use syn::{Expr, Ident};

/// A statement only one backend understands.
pub trait Extension: Clone {
    /// Whether `keyword` starts one of the backend's statements.
    fn starts_with(keyword: &Ident) -> bool;

    /// Parse a statement [`Self::starts_with`] accepts, its `;` included.
    fn parse(input: ParseStream) -> syn::Result<Self>;

    /// The statement with every expression rewritten by `rewrite`.
    fn map_exprs(&self, rewrite: &mut dyn FnMut(&Expr) -> Expr) -> Self;
}

/// A function parameter: a scalar felt or a fixed-size array of felts.
#[derive(Clone)]
pub struct Param {
    pub name: Ident,
    pub size: Option<usize>,
}

/// One statement of a function body.
#[derive(Clone)]
pub enum Stmt<X> {
    /// `let x = expr;` — any felt/array expression (including `map`, `sum`,
    /// `update`, array literals, and calls).
    Let { names: Vec<Ident>, value: Expr },
    /// `assert lhs == rhs;`
    Assert { lhs: Expr, rhs: Expr },
    /// `for i in a..b { ... }` — unrolled at compile time.
    For {
        var: Ident,
        start: usize,
        end: usize,
        body: Vec<Stmt<X>>,
    },
    /// `emit r(args);` / `consume r(args);` — a row's contribution to an
    /// externally declared relation `r`. `emit(expr) r(args)` and
    /// `consume(expr) r(args)` give it a multiplicity; the backend defines
    /// the default one and how the relation balances.
    Relation {
        relation: Ident,
        args: Vec<Expr>,
        emit: bool,
        mult: Option<Expr>,
    },
    /// `hint name = expr;` — a prover-chosen committed column, free in the
    /// AIR (the body constrains it), filled by evaluating `expr` concretely.
    Hint { name: Ident, expr: Expr },
    /// `constrain expr;` — asserts `expr == 0` without the row gate a backend
    /// may add to `assert`.
    Constrain { expr: Expr },
    /// A statement of the backend's own.
    Backend(Box<X>),
}

/// A function: a table, or a sub-circuit spliced into its caller's row.
#[derive(Clone)]
pub struct Function<X> {
    pub inline: bool,
    pub name: Ident,
    pub params: Vec<Param>,
    pub body: Vec<Stmt<X>>,
    pub rets: Vec<Expr>,
}

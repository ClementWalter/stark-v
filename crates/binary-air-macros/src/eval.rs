//! Expressions evaluated at expansion: integers, arrays, polynomials in a
//! table's columns, words of column bits, and the boundaries' coordinates.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Display;

use quote::ToTokens;
use syn::spanned::Spanned;
use syn::{BinOp, Expr, Ident, Lit, UnOp};

use crate::ast::BusStmt;
use crate::field;

pub fn error<T>(at: &impl ToTokens, message: impl Display) -> syn::Result<T> {
    Err(syn::Error::new_spanned(at, message))
}

/// A polynomial of degree at most 2 in a table's columns: sorted monomials
/// with nonzero coefficients, `[]` being the constant one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Form(pub BTreeMap<Vec<usize>, u64>);

impl Form {
    pub const MAX_DEGREE: usize = 2;

    pub fn constant(value: u64) -> Self {
        Self::term(vec![], value)
    }

    pub fn column(index: usize) -> Self {
        Self::term(vec![index], 1)
    }

    fn term(monomial: Vec<usize>, coefficient: u64) -> Self {
        let mut form = Self::default();
        form.add_term(monomial, coefficient);
        form
    }

    fn add_term(&mut self, monomial: Vec<usize>, coefficient: u64) {
        let sum = self.0.get(&monomial).copied().unwrap_or(0) ^ coefficient;
        if sum == 0 {
            self.0.remove(&monomial);
        } else {
            self.0.insert(monomial, sum);
        }
    }

    pub fn add(mut self, other: &Form) -> Form {
        for (monomial, &coefficient) in &other.0 {
            self.add_term(monomial.clone(), coefficient);
        }
        self
    }

    /// The product, `None` above [`Self::MAX_DEGREE`].
    pub fn mul(&self, other: &Form) -> Option<Form> {
        let mut product = Form::default();
        for (left, &a) in &self.0 {
            for (right, &b) in &other.0 {
                let mut monomial = [&left[..], &right[..]].concat();
                if monomial.len() > Self::MAX_DEGREE {
                    return None;
                }
                monomial.sort_unstable();
                product.add_term(monomial, field::mul(a, b));
            }
        }
        Some(product)
    }

    /// The column it is, if it is one.
    pub fn as_column(&self) -> Option<usize> {
        match self.0.iter().next() {
            Some((monomial, 1)) if self.0.len() == 1 && monomial.len() == 1 => Some(monomial[0]),
            _ => None,
        }
    }
}

/// Where a word's bits come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Column(usize),
    /// A lane of the permutation's output.
    Output(usize),
}

/// `len` bits of `source` from bit `from`, placed at bit `to` of a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub source: Source,
    pub from: usize,
    pub len: usize,
    pub to: usize,
}

/// A coordinate of a boundary tuple.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coordinate {
    Constant(u64),
    /// `g^i` on row `i`.
    Index,
    /// The program counter the execution ends at.
    LastPc,
    Shared(usize),
    /// The program's words, one per remaining tuple slot.
    Program,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Int(i64),
    Bool(bool),
    Form(Form),
    Array(Vec<Value>),
    /// A lane of the permutation's output, which only `bits` reads.
    Output(usize),
    Word(Vec<Window>),
    Coordinate(Coordinate),
}

impl Value {
    fn kind(&self) -> &'static str {
        match self {
            Value::Int(_) => "an integer",
            Value::Bool(_) => "a boolean",
            Value::Form(_) => "a field element",
            Value::Array(_) => "an array",
            Value::Output(_) => "a permutation output",
            Value::Word(_) => "a word",
            Value::Coordinate(_) => "a boundary coordinate",
        }
    }

    pub fn into_int(self, at: &Expr) -> syn::Result<i64> {
        match self {
            Value::Int(value) => Ok(value),
            other => error(at, format!("expected an integer, found {}", other.kind())),
        }
    }

    fn into_bool(self, at: &Expr) -> syn::Result<bool> {
        match self {
            Value::Bool(value) => Ok(value),
            other => error(at, format!("expected a boolean, found {}", other.kind())),
        }
    }

    /// The value as a polynomial. The field's integers are 0 and 1.
    pub fn into_form(self, at: &Expr) -> syn::Result<Form> {
        match self {
            Value::Form(form) => Ok(form),
            Value::Int(value @ (0 | 1)) => Ok(Form::constant(value as u64)),
            Value::Int(value) => error(
                at,
                format!("{value} is not a field constant: write a power of `g`"),
            ),
            Value::Word(_) => error(at, "`word(..)` names the column that carries these bits"),
            other => error(
                at,
                format!("expected a field element, found {}", other.kind()),
            ),
        }
    }

    pub fn into_word(self, at: &Expr) -> syn::Result<Vec<Window>> {
        match self {
            Value::Word(windows) => Ok(windows),
            Value::Int(0) => Ok(Vec::new()),
            other => error(at, format!("expected `bits(..)`, found {}", other.kind())),
        }
    }

    pub fn into_coordinate(self, at: &Expr) -> syn::Result<Coordinate> {
        match self {
            Value::Coordinate(coordinate) => Ok(coordinate),
            other => {
                let form = other.into_form(at)?;
                match form.0.iter().next() {
                    None => Ok(Coordinate::Constant(0)),
                    Some((monomial, &value)) if monomial.is_empty() && form.0.len() == 1 => {
                        Ok(Coordinate::Constant(value))
                    }
                    _ => error(at, "a boundary coordinate reads no table column"),
                }
            }
        }
    }
}

pub type Scope = HashMap<String, Value>;

/// What an expression can reach beside its scope.
pub trait Context {
    fn is_function(&self, name: &Ident) -> bool;
    /// Run an `inline fn`.
    fn call(&mut self, name: &Ident, args: Vec<Value>) -> syn::Result<Value>;
    /// The virtual column made of exactly these canonical windows.
    fn carrier(&self, windows: &[Window]) -> Option<usize>;
}

/// The windows in the order of the bits they fill, adjacent runs merged.
/// `None` if two of them fill one bit.
pub fn canonical(mut windows: Vec<Window>) -> Option<Vec<Window>> {
    windows.sort_unstable_by_key(|window| window.to);
    let mut runs: Vec<Window> = Vec::new();
    for window in windows {
        if let Some(last) = runs.last_mut() {
            let end = last.to + last.len;
            if window.to < end {
                return None;
            }
            if window.to == end
                && window.source == last.source
                && window.from == last.from + last.len
            {
                last.len += window.len;
                continue;
            }
        }
        runs.push(window);
    }
    Some(runs)
}

/// The names the language keeps for itself.
pub const BUILTINS: [&str; 9] = [
    "g", "tag", "opcode", "bits", "word", "sum", "map", "min", "max",
];

/// Check that `name` is free: a second meaning would silently replace the first.
pub fn check_free(scope: &Scope, name: &Ident) -> syn::Result<()> {
    if BUILTINS.contains(&name.to_string().as_str()) {
        return error(name, format!("`{name}` is a name of the language"));
    }
    if scope.contains_key(&name.to_string()) {
        return error(name, format!("the name `{name}` is taken"));
    }
    Ok(())
}

pub fn bind(scope: &mut Scope, name: &Ident, value: Value) -> syn::Result<()> {
    check_free(scope, name)?;
    scope.insert(name.to_string(), value);
    Ok(())
}

pub fn eval(expr: &Expr, scope: &Scope, context: &mut dyn Context) -> syn::Result<Value> {
    match expr {
        Expr::Paren(inner) => eval(&inner.expr, scope, context),
        Expr::Group(inner) => eval(&inner.expr, scope, context),
        Expr::Lit(literal) => match &literal.lit {
            Lit::Int(value) => Ok(Value::Int(value.base10_parse()?)),
            Lit::Bool(value) => Ok(Value::Bool(value.value)),
            _ => error(expr, "expected an integer or a boolean"),
        },
        Expr::Path(path) => {
            let Some(name) = path.path.get_ident() else {
                return error(expr, "expected a plain name");
            };
            match scope.get(&name.to_string()) {
                Some(value) => Ok(value.clone()),
                None => error(expr, format!("`{name}` is not declared here")),
            }
        }
        Expr::Array(array) => Ok(Value::Array(
            array
                .elems
                .iter()
                .map(|element| eval(element, scope, context))
                .collect::<syn::Result<_>>()?,
        )),
        Expr::Index(access) => {
            let Value::Array(mut elements) = eval(&access.expr, scope, context)? else {
                return error(&access.expr, "only an array is indexed");
            };
            let index = eval(&access.index, scope, context)?.into_int(&access.index)?;
            match usize::try_from(index) {
                Ok(position) if position < elements.len() => Ok(elements.swap_remove(position)),
                _ => error(
                    &access.index,
                    format!("index {index} is outside the array's {}", elements.len()),
                ),
            }
        }
        Expr::If(branch) => {
            let condition = eval(&branch.cond, scope, context)?.into_bool(&branch.cond)?;
            if condition {
                return eval_block(&branch.then_branch, scope, context);
            }
            match &branch.else_branch {
                Some((_, otherwise)) => eval(otherwise, scope, context),
                None => error(expr, "a static `if` needs an `else`"),
            }
        }
        Expr::Block(block) => eval_block(&block.block, scope, context),
        Expr::Unary(unary) => match unary.op {
            UnOp::Neg(_) => {
                let value = eval(&unary.expr, scope, context)?.into_int(&unary.expr)?;
                integer(expr, value.checked_neg())
            }
            UnOp::Not(_) => Ok(Value::Bool(
                !eval(&unary.expr, scope, context)?.into_bool(&unary.expr)?,
            )),
            _ => error(expr, "a power is written `base ** exponent`"),
        },
        Expr::Binary(binary) => eval_binary(expr, binary, scope, context),
        Expr::Call(call) => eval_call(expr, call, scope, context),
        _ => error(expr, "this expression is not part of the AIR language"),
    }
}

fn eval_block(block: &syn::Block, scope: &Scope, context: &mut dyn Context) -> syn::Result<Value> {
    match &block.stmts[..] {
        [syn::Stmt::Expr(value, None)] => eval(value, scope, context),
        _ => error(block, "a static branch is one expression"),
    }
}

/// A factor of an unparenthesized product: `a * b ** 2` parses as
/// `a * b * (*2)`, whose last factor is the exponent of the one before it.
struct Factor<'a> {
    op: Option<BinOp>,
    base: &'a Expr,
    exponent: Option<&'a Expr>,
}

fn factors<'a>(expr: &'a Expr, out: &mut Vec<Factor<'a>>) -> syn::Result<()> {
    if let Expr::Binary(binary) = expr
        && matches!(binary.op, BinOp::Mul(_) | BinOp::Div(_) | BinOp::Rem(_))
    {
        factors(&binary.left, out)?;
        if let (BinOp::Mul(_), Expr::Unary(unary)) = (binary.op, &*binary.right)
            && matches!(unary.op, UnOp::Deref(_))
        {
            let last = out.last_mut().expect("a product has a first factor");
            if last.exponent.replace(&unary.expr).is_some() {
                return error(expr, "a power has one exponent");
            }
            return Ok(());
        }
        out.push(Factor {
            op: Some(binary.op),
            base: &binary.right,
            exponent: None,
        });
        return Ok(());
    }
    out.push(Factor {
        op: None,
        base: expr,
        exponent: None,
    });
    Ok(())
}

fn eval_binary(
    expr: &Expr,
    binary: &syn::ExprBinary,
    scope: &Scope,
    context: &mut dyn Context,
) -> syn::Result<Value> {
    match binary.op {
        BinOp::Mul(_) | BinOp::Div(_) | BinOp::Rem(_) => {
            let mut chain = Vec::new();
            factors(expr, &mut chain)?;
            let mut product = None;
            for factor in chain {
                let mut value = eval(factor.base, scope, context)?;
                if let Some(exponent) = factor.exponent {
                    let power = eval(exponent, scope, context)?.into_int(exponent)?;
                    value = pow(expr, factor.base, value, power)?;
                }
                product = Some(match (product, factor.op) {
                    (Some(left), Some(op)) => multiply(expr, left, op, value)?,
                    _ => value,
                });
            }
            Ok(product.expect("a product has a factor"))
        }
        BinOp::Add(_) => {
            let left = eval(&binary.left, scope, context)?;
            let right = eval(&binary.right, scope, context)?;
            add(expr, left, right)
        }
        BinOp::Shl(_) => {
            if matches!(&*binary.left, Expr::Binary(_)) {
                return error(expr, "`<<` binds looser than `+`: parenthesize the shift");
            }
            let word = eval(&binary.left, scope, context)?.into_word(&binary.left)?;
            let shift = eval(&binary.right, scope, context)?.into_int(&binary.right)?;
            word.into_iter()
                .map(|window| {
                    let to = i64::try_from(window.to)
                        .ok()
                        .and_then(|to| to.checked_add(shift));
                    match to.and_then(|to| usize::try_from(to).ok()) {
                        Some(to) if to + window.len <= 64 => Ok(Window { to, ..window }),
                        _ => error(expr, "the shifted bits leave the 64-bit word"),
                    }
                })
                .collect::<syn::Result<_>>()
                .map(Value::Word)
        }
        // The right side of a decided `&&` or `||` is not evaluated.
        BinOp::And(_) => {
            let left = eval(&binary.left, scope, context)?.into_bool(&binary.left)?;
            if !left {
                return Ok(Value::Bool(false));
            }
            let right = eval(&binary.right, scope, context)?.into_bool(&binary.right)?;
            Ok(Value::Bool(right))
        }
        BinOp::Or(_) => {
            let left = eval(&binary.left, scope, context)?.into_bool(&binary.left)?;
            if left {
                return Ok(Value::Bool(true));
            }
            let right = eval(&binary.right, scope, context)?.into_bool(&binary.right)?;
            Ok(Value::Bool(right))
        }
        _ => {
            let left = eval(&binary.left, scope, context)?.into_int(&binary.left)?;
            let right = eval(&binary.right, scope, context)?.into_int(&binary.right)?;
            Ok(match binary.op {
                BinOp::Sub(_) => integer(expr, left.checked_sub(right))?,
                BinOp::Eq(_) => Value::Bool(left == right),
                BinOp::Ne(_) => Value::Bool(left != right),
                BinOp::Lt(_) => Value::Bool(left < right),
                BinOp::Le(_) => Value::Bool(left <= right),
                BinOp::Gt(_) => Value::Bool(left > right),
                BinOp::Ge(_) => Value::Bool(left >= right),
                _ => return error(expr, "this operator is not part of the AIR language"),
            })
        }
    }
}

/// The result of a checked operation: a wrapped constant would differ from the one written.
fn integer(at: &Expr, value: Option<i64>) -> syn::Result<Value> {
    value.map_or_else(
        || error(at, "integer overflow or division by zero"),
        |value| Ok(Value::Int(value)),
    )
}

fn add(at: &Expr, left: Value, right: Value) -> syn::Result<Value> {
    match (left, right) {
        (Value::Int(a), Value::Int(b)) => integer(at, a.checked_add(b)),
        (Value::Word(a), other) | (other, Value::Word(a)) => {
            let mut windows = a;
            windows.extend(other.into_word(at)?);
            Ok(Value::Word(windows))
        }
        (a, b) => Ok(Value::Form(a.into_form(at)?.add(&b.into_form(at)?))),
    }
}

fn multiply(at: &Expr, left: Value, op: BinOp, right: Value) -> syn::Result<Value> {
    if let (Value::Int(a), Value::Int(b)) = (&left, &right) {
        let value = match op {
            BinOp::Mul(_) => a.checked_mul(*b),
            BinOp::Div(_) => a.checked_div_euclid(*b),
            _ => a.checked_rem_euclid(*b),
        };
        return integer(at, value);
    }
    if !matches!(op, BinOp::Mul(_)) {
        return error(at, "only integers are divided");
    }
    match left.into_form(at)?.mul(&right.into_form(at)?) {
        Some(product) => Ok(Value::Form(product)),
        None => error(at, degree_message()),
    }
}

fn degree_message() -> String {
    format!("a bus coordinate has degree at most {}", Form::MAX_DEGREE)
}

fn pow(at: &Expr, base_at: &Expr, base: Value, exponent: i64) -> syn::Result<Value> {
    let Ok(exponent) = u32::try_from(exponent) else {
        return error(at, "an exponent is a natural number");
    };
    if let Value::Int(value) = base {
        return integer(at, value.checked_pow(exponent));
    }
    let base = base.into_form(base_at)?;
    if base.0.keys().all(Vec::is_empty) {
        let constant = base.0.get(&vec![]).copied().unwrap_or(0);
        return Ok(Value::Form(Form::constant(field::pow(constant, exponent))));
    }
    if exponent as usize > Form::MAX_DEGREE {
        return error(at, degree_message());
    }
    let mut power = Form::constant(1);
    for _ in 0..exponent {
        power = match power.mul(&base) {
            Some(power) => power,
            None => return error(at, degree_message()),
        };
    }
    Ok(Value::Form(power))
}

fn eval_call(
    expr: &Expr,
    call: &syn::ExprCall,
    scope: &Scope,
    context: &mut dyn Context,
) -> syn::Result<Value> {
    let name = match &*call.func {
        Expr::Path(path) if path.path.get_ident().is_some() => {
            path.path.get_ident().expect("checked").clone()
        }
        other => return error(other, "expected a function's name"),
    };
    let args: Vec<&Expr> = call.args.iter().collect();
    if context.is_function(&name) {
        let args = args
            .into_iter()
            .map(|arg| eval(arg, scope, context))
            .collect::<syn::Result<_>>()?;
        return context.call(&name, args);
    }
    match (name.to_string().as_str(), &args[..]) {
        ("min" | "max", [left, right]) => {
            let a = eval(left, scope, context)?.into_int(left)?;
            let b = eval(right, scope, context)?.into_int(right)?;
            Ok(Value::Int(if name == "min" { a.min(b) } else { a.max(b) }))
        }
        ("sum" | "map", [var, range, body]) => {
            let Expr::Path(var) = var else {
                return error(var, "expected the index's name");
            };
            let var = var.path.require_ident()?;
            let (start, end) = eval_range(range, scope, context)?;
            let mut values = Vec::new();
            check_free(scope, var)?;
            let mut inner = scope.clone();
            for index in start..end {
                inner.insert(var.to_string(), Value::Int(index));
                values.push(eval(body, &inner, context)?);
            }
            if name == "map" {
                return Ok(Value::Array(values));
            }
            values
                .into_iter()
                .try_fold(Value::Int(0), |total, value| add(expr, total, value))
        }
        ("word", [bits]) => {
            let windows = eval(bits, scope, context)?.into_word(bits)?;
            let Some(windows) = canonical(windows) else {
                return error(bits, "two runs of bits overlap");
            };
            let column = match windows[..] {
                [] => return Ok(Value::Int(0)),
                [
                    Window {
                        source: Source::Column(column),
                        from: 0,
                        len: 64,
                        to: 0,
                    },
                ] => Some(column),
                _ => context.carrier(&windows),
            };
            match column {
                Some(column) => Ok(Value::Form(Form::column(column))),
                None => error(bits, "no column carries this word"),
            }
        }
        ("bits", [source_expr, range]) => {
            let source = match eval(source_expr, scope, context)? {
                Value::Output(lane) => Source::Output(lane),
                Value::Form(form) => match form.as_column() {
                    Some(column) => Source::Column(column),
                    None => return error(source_expr, "`bits` reads one column"),
                },
                other => {
                    return error(
                        source_expr,
                        format!("`bits` reads a column, found {}", other.kind()),
                    );
                }
            };
            let (from, to) = eval_range(range, scope, context)?;
            if to <= from {
                return Ok(Value::Word(Vec::new()));
            }
            if from < 0 || to > 64 {
                return error(range, format!("bits {from}..{to} leave the 64-bit column"));
            }
            Ok(Value::Word(vec![Window {
                source,
                from: from as usize,
                len: (to - from) as usize,
                to: 0,
            }]))
        }
        _ => error(
            expr,
            format!("`{name}` with {} arguments is not declared", args.len()),
        ),
    }
}

fn eval_range(expr: &Expr, scope: &Scope, context: &mut dyn Context) -> syn::Result<(i64, i64)> {
    if let Expr::Range(range) = expr
        && let (Some(start), Some(end)) = (&range.start, &range.end)
        && matches!(range.limits, syn::RangeLimits::HalfOpen(_))
    {
        return Ok((
            eval(start, scope, context)?.into_int(start)?,
            eval(end, scope, context)?.into_int(end)?,
        ));
    }
    error(expr, "expected a range `a..b`")
}

/// The first token of a statement, for messages.
pub fn statement_error<T>(stmt: &BusStmt, message: &str) -> syn::Result<T> {
    let span = match stmt {
        BusStmt::Let { value, .. } => value.span(),
        BusStmt::Assert { lhs, .. } => lhs.span(),
        BusStmt::For { var, .. } => var.span(),
        BusStmt::Relation { relation, .. } => relation.span(),
        BusStmt::Hint { name, .. } => name.span(),
        BusStmt::Constrain { expr } => expr.span(),
        BusStmt::Backend(access) => access.relation.span(),
    };
    Err(syn::Error::new(span, message))
}

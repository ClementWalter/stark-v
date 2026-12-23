//! Compile-time integers: loop unrolling and constant indices.

use syn::{Expr, Ident};

use crate::{Extension, Stmt};

/// Substitute a loop variable with an integer literal, everywhere — index
/// positions and `constant(...)` arguments included.
pub fn substitute(expr: &Expr, var: &Ident, value: usize) -> Expr {
    struct Substituter<'a> {
        var: &'a Ident,
        value: usize,
    }
    impl syn::visit_mut::VisitMut for Substituter<'_> {
        fn visit_expr_mut(&mut self, expr: &mut Expr) {
            if let Expr::Path(path) = expr
                && path.path.is_ident(self.var)
            {
                let lit = syn::LitInt::new(&self.value.to_string(), self.var.span());
                *expr = syn::parse_quote!(#lit);
                return;
            }
            syn::visit_mut::visit_expr_mut(self, expr);
        }
    }
    let mut expr = expr.clone();
    syn::visit_mut::VisitMut::visit_expr_mut(&mut Substituter { var, value }, &mut expr);
    expr
}

impl<X: Extension> Stmt<X> {
    /// The statement with the loop variable `var` replaced by `value`.
    pub fn substitute(&self, var: &Ident, value: usize) -> Self {
        self.map_exprs(&mut |expr| substitute(expr, var, value))
    }

    fn map_exprs(&self, rewrite: &mut dyn FnMut(&Expr) -> Expr) -> Self {
        match self {
            Stmt::Let { names, value } => Stmt::Let {
                names: names.clone(),
                value: rewrite(value),
            },
            Stmt::Assert { lhs, rhs } => Stmt::Assert {
                lhs: rewrite(lhs),
                rhs: rewrite(rhs),
            },
            Stmt::For {
                var,
                start,
                end,
                body,
            } => Stmt::For {
                var: var.clone(),
                start: *start,
                end: *end,
                body: body.iter().map(|stmt| stmt.map_exprs(rewrite)).collect(),
            },
            Stmt::Relation {
                relation,
                args,
                emit,
                mult,
            } => Stmt::Relation {
                relation: relation.clone(),
                args: args.iter().map(&mut *rewrite).collect(),
                emit: *emit,
                mult: mult.as_ref().map(rewrite),
            },
            Stmt::Hint { name, expr } => Stmt::Hint {
                name: name.clone(),
                expr: rewrite(expr),
            },
            Stmt::Constrain { expr } => Stmt::Constrain {
                expr: rewrite(expr),
            },
            Stmt::Backend(statement) => Stmt::Backend(Box::new(statement.map_exprs(rewrite))),
        }
    }
}

/// Evaluate a compile-time index expression: integer arithmetic including
/// division and remainder (separate from the field-constant folder, where
/// `/` would be wrong).
pub fn index_eval(expr: &Expr) -> syn::Result<usize> {
    let err = || syn::Error::new_spanned(expr, "expected a constant index expression");
    match expr {
        Expr::Lit(lit) => match &lit.lit {
            syn::Lit::Int(int) => Ok(int.base10_parse()?),
            _ => Err(err()),
        },
        Expr::Binary(binary) => {
            let left = index_eval(&binary.left)?;
            let right = index_eval(&binary.right)?;
            match binary.op {
                syn::BinOp::Add(_) => Ok(left + right),
                syn::BinOp::Sub(_) => left.checked_sub(right).ok_or_else(err),
                syn::BinOp::Mul(_) => Ok(left * right),
                syn::BinOp::Div(_) => Ok(left / right),
                syn::BinOp::Rem(_) => Ok(left % right),
                _ => Err(err()),
            }
        }
        Expr::Paren(paren) => index_eval(&paren.expr),
        Expr::Group(group) => index_eval(&group.expr),
        _ => Err(err()),
    }
}

#[cfg(test)]
mod tests {
    use quote::ToTokens;
    use rstest::rstest;
    use syn::parse_quote;

    use super::*;

    #[rstest]
    #[case::precedence(parse_quote!(1 + 2 * 3), 7)]
    #[case::division(parse_quote!((7 - 1) / 4), 1)]
    #[case::remainder(parse_quote!(7 % 4), 3)]
    fn an_index_is_integer_arithmetic(#[case] expr: Expr, #[case] expected: usize) {
        assert_eq!(index_eval(&expr).unwrap(), expected);
    }

    #[rstest]
    #[case::negative(parse_quote!(1 - 2))]
    #[case::variable(parse_quote!(i))]
    fn an_index_is_a_known_natural(#[case] expr: Expr) {
        assert!(index_eval(&expr).is_err());
    }

    #[test]
    fn substitution_reaches_index_positions() {
        let expr = substitute(&parse_quote!(a[i] + b[2 * i]), &parse_quote!(i), 3);
        let expected: Expr = parse_quote!(a[3] + b[2 * 3]);
        assert_eq!(
            expr.to_token_stream().to_string(),
            expected.to_token_stream().to_string()
        );
    }
}

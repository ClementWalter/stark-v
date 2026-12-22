//! The parser of functions and statement blocks.

use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{Expr, Ident, Token, braced, bracketed, parenthesized};

use crate::{Extension, Function, Param, Stmt};

/// Whether the next token is an identifier that `accepts` accepts.
pub fn next_is(input: ParseStream, accepts: impl Fn(&Ident) -> bool) -> bool {
    input
        .cursor()
        .ident()
        .is_some_and(|(ident, _)| accepts(&ident))
}

impl<X: Extension> Parse for Function<X> {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let inline = next_is(input, |keyword| keyword == "inline");
        if inline {
            input.parse::<Ident>()?;
        }
        input.parse::<Token![fn]>()?;
        let name: Ident = input.parse()?;
        let params_content;
        parenthesized!(params_content in input);
        let mut params = Vec::new();
        while !params_content.is_empty() {
            params.push(parse_param(&params_content)?);
            if params_content.peek(Token![,]) {
                params_content.parse::<Token![,]>()?;
            }
        }

        let body_content;
        braced!(body_content in input);
        let (body, rets) = parse_block(&body_content, true)?;
        let rets = rets
            .ok_or_else(|| syn::Error::new(name.span(), "function body must end with `return`"))?;
        Ok(Function {
            inline,
            name,
            params,
            body,
            rets,
        })
    }
}

fn parse_param(input: ParseStream) -> syn::Result<Param> {
    let name: Ident = input.parse()?;
    let size = if input.peek(Token![:]) {
        input.parse::<Token![:]>()?;
        parse_param_type(input)?
    } else if input.peek(syn::token::Bracket) {
        let size_content;
        bracketed!(size_content in input);
        let lit: syn::LitInt = size_content.parse()?;
        Some(lit.base10_parse()?)
    } else {
        None
    };
    Ok(Param { name, size })
}

fn parse_param_type(input: ParseStream) -> syn::Result<Option<usize>> {
    if input.peek(syn::token::Bracket) {
        let array_content;
        bracketed!(array_content in input);
        parse_felt_keyword(&array_content)?;
        array_content.parse::<Token![;]>()?;
        let lit: syn::LitInt = array_content.parse()?;
        return Ok(Some(lit.base10_parse()?));
    }

    parse_felt_keyword(input)?;
    Ok(None)
}

fn parse_felt_keyword(input: ParseStream) -> syn::Result<()> {
    let keyword: Ident = input.parse()?;
    if keyword == "felt" {
        Ok(())
    } else {
        Err(syn::Error::new(
            keyword.span(),
            "expected `felt` or `[felt; N]`",
        ))
    }
}

/// A block's statements, and the values it returns.
pub type Block<X> = (Vec<Stmt<X>>, Option<Vec<Expr>>);

/// Parse a statement block; `allow_return` only for the function's top
/// level (loops cannot return).
pub fn parse_block<X: Extension>(input: ParseStream, allow_return: bool) -> syn::Result<Block<X>> {
    let mut body = Vec::new();
    let mut rets = None;
    while !input.is_empty() {
        if input.peek(Token![let]) {
            input.parse::<Token![let]>()?;
            let names: Vec<Ident> = if input.peek(syn::token::Paren) {
                let tuple;
                parenthesized!(tuple in input);
                let names: Punctuated<Ident, Token![,]> =
                    tuple.parse_terminated(Ident::parse, Token![,])?;
                names.into_iter().collect()
            } else {
                vec![input.parse()?]
            };
            input.parse::<Token![=]>()?;
            let value: Expr = input.parse()?;
            input.parse::<Token![;]>()?;
            body.push(Stmt::Let { names, value });
        } else if input.peek(Token![for]) {
            input.parse::<Token![for]>()?;
            let var: Ident = input.parse()?;
            input.parse::<Token![in]>()?;
            let start: syn::LitInt = input.parse()?;
            input.parse::<Token![..]>()?;
            let end: syn::LitInt = input.parse()?;
            let loop_content;
            braced!(loop_content in input);
            let (loop_body, loop_rets) = parse_block(&loop_content, false)?;
            debug_assert!(loop_rets.is_none());
            body.push(Stmt::For {
                var,
                start: start.base10_parse()?,
                end: end.base10_parse()?,
                body: loop_body,
            });
        } else if next_is(input, |keyword| keyword == "assert") {
            input.parse::<Ident>()?;
            // `lhs == rhs` parses as one equality expression.
            let comparison: Expr = input.parse()?;
            input.parse::<Token![;]>()?;
            let Expr::Binary(binary) = comparison else {
                return Err(syn::Error::new_spanned(
                    comparison,
                    "assert takes `lhs == rhs`",
                ));
            };
            if !matches!(binary.op, syn::BinOp::Eq(_)) {
                return Err(syn::Error::new_spanned(binary, "assert takes `lhs == rhs`"));
            }
            body.push(Stmt::Assert {
                lhs: *binary.left,
                rhs: *binary.right,
            });
        } else if next_is(input, |keyword| keyword == "hint") {
            input.parse::<Ident>()?;
            let name: Ident = input.parse()?;
            input.parse::<Token![=]>()?;
            let expr: Expr = input.parse()?;
            input.parse::<Token![;]>()?;
            body.push(Stmt::Hint { name, expr });
        } else if next_is(input, |keyword| keyword == "constrain") {
            input.parse::<Ident>()?;
            let expr: Expr = input.parse()?;
            input.parse::<Token![;]>()?;
            body.push(Stmt::Constrain { expr });
        } else if next_is(input, |keyword| keyword == "emit" || keyword == "consume") {
            let keyword: Ident = input.parse()?;
            let emit = keyword == "emit";
            // Optional multiplicity: `emit(expr) r(args)` / `consume(expr) r(args)`.
            let mult = if input.peek(syn::token::Paren) {
                let mult_content;
                parenthesized!(mult_content in input);
                Some(mult_content.parse::<Expr>()?)
            } else {
                None
            };
            let relation: Ident = input.parse()?;
            let args_content;
            parenthesized!(args_content in input);
            let args: Punctuated<Expr, Token![,]> =
                args_content.parse_terminated(Expr::parse, Token![,])?;
            input.parse::<Token![;]>()?;
            body.push(Stmt::Relation {
                relation,
                args: args.into_iter().collect(),
                emit,
                mult,
            });
        } else if next_is(input, X::starts_with) {
            body.push(Stmt::Backend(Box::new(X::parse(input)?)));
        } else if allow_return && input.peek(Token![return]) {
            input.parse::<Token![return]>()?;
            let exprs: Vec<Expr> = if input.peek(syn::token::Paren) {
                let tuple;
                parenthesized!(tuple in input);
                let exprs: Punctuated<Expr, Token![,]> =
                    tuple.parse_terminated(Expr::parse, Token![,])?;
                exprs.into_iter().collect()
            } else {
                vec![input.parse()?]
            };
            input.parse::<Token![;]>()?;
            if !input.is_empty() {
                return Err(syn::Error::new(
                    input.span(),
                    "return must be the last statement",
                ));
            }
            rets = Some(exprs);
        } else {
            return Err(syn::Error::new(
                input.span(),
                "expected a felt-function statement or `return`",
            ));
        }
    }
    Ok((body, rets))
}

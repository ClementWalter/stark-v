//! Typed sources in embedded AIR expressions lower to their fixed mask alone.

use std::collections::{BTreeMap, HashSet};

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Expr, FieldsNamed, Ident, Token, braced};

use super::{AirFn, FnStmt, to_pascal_case};

#[derive(Default)]
struct Sources {
    masks: HashSet<Ident>,
    variants: BTreeMap<Ident, BTreeMap<Ident, (TokenStream, TokenStream)>>,
}

impl Sources {
    /// A lookup carries its own source. Locally constrained values opt out explicitly.
    fn extract(&mut self, expr: &mut Expr, lookup: bool) -> syn::Result<()> {
        match expr {
            Expr::Paren(inner) => self.extract(&mut inner.expr, lookup),
            Expr::Binary(binary) => {
                self.extract(&mut binary.left, lookup)?;
                self.extract(&mut binary.right, lookup)
            }
            Expr::Macro(call) => {
                let name = call.mac.path.require_ident()?;
                if !matches!(
                    name.to_string().as_str(),
                    "input" | "selector" | "private_input"
                ) || lookup != (name == "input")
                {
                    return Err(syn::Error::new_spanned(
                        name,
                        "use input! in a lookup weight, selector! or private_input! in a local expression",
                    ));
                }
                let mask = call.mac.parse_body_with(|input: syn::parse::ParseStream| {
                    let mask: Ident = input.parse()?;
                    if !self.masks.insert(mask.clone()) {
                        return Err(syn::Error::new_spanned(mask, "duplicate input mask"));
                    }
                    input.parse::<Token![,]>()?;
                    let mut owners = Vec::new();
                    loop {
                        let source: Ident = input.parse()?;
                        input.parse::<Token![::]>()?;
                        let variant: Ident = input.parse()?;
                        owners.push((source, variant));
                        if !input.peek(Token![|]) {
                            break;
                        }
                        input.parse::<Token![|]>()?;
                    }
                    let fields: Option<FieldsNamed> = input
                        .peek(syn::token::Brace)
                        .then(|| input.parse())
                        .transpose()?;
                    let pattern = fields.as_ref().map(|fields| {
                        let names = fields.named.iter().map(|field| &field.ident);
                        quote!({ #(#names),* })
                    });
                    let row: syn::ExprStruct = if input.is_empty() {
                        syn::parse_quote!(InputRow {})
                    } else {
                        input.parse::<Token![=>]>()?;
                        let body;
                        braced!(body in input);
                        let fields: TokenStream = body.parse()?;
                        syn::parse2(quote!(InputRow { #fields }))?
                    };
                    let values = row.fields.iter();
                    let base = row
                        .rest
                        .unwrap_or_else(|| syn::parse_quote!(Default::default()));
                    let initializer = quote!(InputRow { #mask: 1, #(#values,)* ..#base });
                    for (source, variant) in owners {
                        let declaration = quote!(#variant #fields);
                        let arm = quote!(Self::#variant #pattern => #initializer);
                        if self
                            .variants
                            .entry(source)
                            .or_default()
                            .insert(variant.clone(), (declaration, arm))
                            .is_some()
                        {
                            return Err(syn::Error::new_spanned(
                                variant,
                                "duplicate input variant",
                            ));
                        }
                    }
                    Ok(mask)
                })?;
                *expr = syn::parse_quote!(#mask);
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

/// Expand the source declarations before lowering so cells and lookup order stay fixed.
pub(super) fn expand(function: &mut AirFn) -> syn::Result<TokenStream> {
    let mut sources = Sources::default();
    // A named weight can be materialized before its lookup to fix gate order.
    let mut weights = HashSet::new();
    for statement in function.body.iter_mut().rev() {
        match statement {
            FnStmt::Relation {
                mult: Some(Expr::Path(weight)),
                ..
            } => {
                weights.insert(weight.path.require_ident()?.clone());
            }
            FnStmt::Relation {
                mult: Some(weight), ..
            } => sources.extract(weight, true)?,
            FnStmt::Let { names, value } => {
                let lookup = names.len() == 1 && weights.remove(&names[0]);
                sources.extract(value, lookup)?;
            }
            FnStmt::Constrain { expr } => sources.extract(expr, false)?,
            _ => {}
        }
    }
    let row = format_ident!("{}FixedRow", to_pascal_case(&function.name.to_string()));
    Ok(sources
        .variants
        .into_iter()
        .map(|(name, variants)| {
            let (declarations, arms): (Vec<_>, Vec<_>) = variants.into_values().unzip();
            quote! {
                #[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
                pub enum #name { #(#declarations),* }
                impl crate::verifier_circuit::InputSource for #name {
                    type Row = #row;
                    fn source_row(self) -> Self::Row {
                        type InputRow = #row;
                        match self { #(#arms),* }
                    }
                }
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use syn::parse::Parser;

    #[test]
    fn shared_lookup_declares_both_source_types() {
        let mut function = super::super::parse_fn
            .parse_str(
                "fn test(x, m) {
                consume(input!(m, Vm::Word | Child::Word { i: u32 } => { index: i })) r(x);
                return x;
            }",
            )
            .unwrap();
        let file: syn::File = syn::parse2(expand(&mut function).unwrap()).unwrap();
        let enums = file
            .items
            .into_iter()
            .filter_map(|item| match item {
                syn::Item::Enum(item) => Some(item.ident.to_string()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(enums, ["Child", "Vm"]);
    }

    #[test]
    fn shared_mask_lowers_to_the_same_lookup_weight() {
        let mut function = super::super::parse_fn
            .parse_str(
                "fn test(x, m, active) {
                consume(active * input!(m, Vm::Word | Child::Word { i: u32 } => { index: i })) r(x);
                return x;
            }",
            )
            .unwrap();
        expand(&mut function).unwrap();
        let FnStmt::Relation {
            mult: Some(weight), ..
        } = &function.body[0]
        else {
            panic!("expected a weighted relation");
        };
        assert_eq!(quote!(#weight).to_string(), quote!(active * m).to_string());
    }

    #[rstest]
    #[case::unbound("constrain input!(m, S::X) * x;", "use input!")]
    #[case::unused_weight("let unused = input!(m, S::X) * x;", "use input!")]
    #[case::private_lookup("consume(private_input!(m, S::X)) rel(x);", "use input!")]
    #[case::selector_lookup("emit(selector!(m, S::X)) rel(x);", "use input!")]
    #[case::unknown("constrain other!(m, S::X) * x;", "use input!")]
    #[case::mask(
        "consume(input!(m, S::X)) r(x); emit(input!(m, S::Y)) s(x);",
        "duplicate input mask"
    )]
    #[case::variant(
        "consume(input!(m, S::X)) r(x); constrain selector!(n, S::X) * x;",
        "duplicate input variant"
    )]
    fn rejects_invalid_declarations(#[case] statement: &str, #[case] expected: &str) {
        let mut function = super::super::parse_fn
            .parse_str(&format!("fn test(x, m, n) {{ {statement} return x; }}"))
            .expect("valid AIR function");
        assert!(
            expand(&mut function)
                .unwrap_err()
                .to_string()
                .contains(expected)
        );
    }
}

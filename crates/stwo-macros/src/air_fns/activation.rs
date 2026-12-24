//! Named witness inputs for a lowered embedded AIR function.

use std::collections::HashSet;

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::Ident;
use syn::visit_mut::VisitMut;

use super::{FillStep, LoweredFn, OpcodeDef, concrete_expr, table_name};
use crate::trace_tables::to_pascal_case;

#[derive(Default)]
struct Inputs(HashSet<Ident>);

impl VisitMut for Inputs {
    fn visit_expr_path_mut(&mut self, path: &mut syn::ExprPath) {
        if let Some(name) = path.path.get_ident() {
            self.0.insert(name.clone());
        }
    }

    // constant(...) names an item in the host module.
    fn visit_expr_call_mut(&mut self, _: &mut syn::ExprCall) {}
}

/// Consecutive indexed arguments use the same representation as flattened felt arrays.
fn array(fields: &[&Ident], names: &HashSet<Ident>) -> Option<(Ident, usize)> {
    let first = fields.first()?.to_string();
    let stem = first.strip_suffix("_0")?;
    let name = syn::parse_str::<Ident>(stem).ok()?;
    if names.contains(&name) {
        return None;
    }
    let len = fields
        .iter()
        .enumerate()
        .take_while(|(i, field)| **field == format!("{stem}_{i}").as_str())
        .count();
    (len > 1).then_some((name, len))
}

pub(super) fn generate(function: &LoweredFn, committed: &OpcodeDef) -> syn::Result<TokenStream> {
    let table = table_name(&function.name);
    let activation = format_ident!("{}Activation", to_pascal_case(&function.name.to_string()));
    let columns = &committed.fields;
    // Only traverse expressions needed for committed cells. Evaluation-only
    // expressions may reference fixed columns absent from a witness row.
    let mut inputs = Inputs(columns.iter().cloned().collect());
    let mut steps = Vec::new();
    for step in function.fill.iter().rev() {
        let FillStep::Expr { cell, expr } = step else {
            return Err(syn::Error::new(
                function.name.span(),
                "expected a felt expression",
            ));
        };
        if inputs.0.contains(cell) {
            inputs.visit_expr_mut(&mut expr.clone());
            let value = concrete_expr(expr)?;
            steps.push(quote!(let #cell = #value;));
        }
    }
    steps.reverse();
    let args: Vec<_> = function.table.fields[..function.n_args]
        .iter()
        .filter(|name| inputs.0.contains(*name))
        .collect();
    let mut fields = Vec::new();
    let mut values = Vec::new();
    let mut remaining = args.as_slice();
    while let Some(&field) = remaining.first() {
        if let Some((name, len)) = array(remaining, &inputs.0) {
            fields.push(quote!(pub #name: [u32; #len]));
            values.extend((0..len).map(|i| quote!(__activation.#name[#i])));
            remaining = &remaining[len..];
        } else {
            fields.push(quote!(pub #field: u32));
            values.push(quote!(__activation.#field));
            remaining = &remaining[1..];
        }
    }
    Ok(quote! {
        pub struct #activation { #(#fields),* }

        impl #table {
            pub fn activate(&mut self, inputs: #activation) {
                self.activate_if(true, inputs);
            }

            pub fn activate_if(&mut self, __enabled: bool, __activation: #activation) {
                let enabler = stwo::core::fields::m31::BaseField::from(u32::from(__enabled));
                #(let #args = stwo::core::fields::m31::BaseField::from_u32_unchecked(#values);)*
                #(#steps)*
                self.enabler.push(enabler.0);
                #(self.#columns.push(#columns.0);)*
            }

            pub fn push_padding(&mut self) {
                self.enabler.push(0);
                #(self.#columns.push(0);)*
            }
        }
    })
}

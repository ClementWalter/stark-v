//! The K/E backend of the AIR language: a machine whose columns lie in
//! `K = GF(2^64)`, with one bus balanced by a grand product and tuples of
//! degree at most 2 (docs/binary-air-dsl.md).
//!
//! The same declaration feeds two macros: [`define_binary_air!`] emits the
//! columns, tuples and boundaries as data, and [`define_binary_fill!`] the
//! witness fill, in the crate that holds the prover's types.

use proc_macro::TokenStream;
use proc_macro2::{Group, Span, TokenStream as TokenStream2, TokenTree};

mod ast;
mod data;
mod eval;
mod field;
mod fill;
mod lower;

/// Emit the machine's columns, bus tuples, boundaries and words as data.
#[proc_macro]
pub fn define_binary_air(input: TokenStream) -> TokenStream {
    expand(input, data::generate)
}

/// Emit the function that fills the machine's columns from an execution.
#[proc_macro]
pub fn define_binary_fill(input: TokenStream) -> TokenStream {
    expand(input, fill::generate)
}

fn expand(
    input: TokenStream,
    generate: impl Fn(&lower::Machine) -> syn::Result<TokenStream2>,
) -> TokenStream {
    syn::parse2::<ast::Machine>(at_call_site(input.into()))
        .and_then(|machine| lower::lower(&machine))
        .and_then(|machine| generate(&machine))
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// The tokens with the call site's hygiene, so that fill expressions replayed
/// through a `macro_rules!` see the names the generated code binds.
fn at_call_site(tokens: TokenStream2) -> TokenStream2 {
    tokens
        .into_iter()
        .map(|mut token| {
            let span = token.span().resolved_at(Span::call_site());
            if let TokenTree::Group(group) = &token {
                token = Group::new(group.delimiter(), at_call_site(group.stream())).into();
            }
            token.set_span(span);
            token
        })
        .collect()
}

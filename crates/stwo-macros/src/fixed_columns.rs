//! Fixed (preprocessed) column declarations and their typed row.
//!
//! One `embedded_preprocessed` declaration names every trusted column of a
//! component. It yields both the flat column list read by the AIR and the
//! `<Fn>FixedRow` struct written by the schedule builder, so the column order
//! has a single source.

use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{Ident, LitInt, LitStr, Token, braced, bracketed};

use crate::trace_tables::to_pascal_case;

/// `name: "id"`, a scalar column.
struct ScalarColumn {
    name: Ident,
    id: LitStr,
}

impl Parse for ScalarColumn {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name = input.parse()?;
        input.parse::<Token![:]>()?;
        let id = input.parse()?;
        Ok(Self { name, id })
    }
}

/// One entry of the declaration. The `{}` in a repeated ID is the item index.
enum FixedColumn {
    Scalar(ScalarColumn),
    /// `name: ["id_{}"; N]` declares the parameters `name_0`, `name_1`, ...
    Array {
        name: Ident,
        id: LitStr,
        len: usize,
    },
    /// `name: [{ field: "id_{}_field", ... }; N]` declares `name_0_field`, ...
    Group {
        name: Ident,
        fields: Vec<ScalarColumn>,
        len: usize,
    },
}

impl Parse for FixedColumn {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name: Ident = input.parse()?;
        input.parse::<Token![:]>()?;
        if !input.peek(syn::token::Bracket) {
            let id = input.parse()?;
            return Ok(Self::Scalar(ScalarColumn { name, id }));
        }
        let content;
        bracketed!(content in input);
        if content.peek(syn::token::Brace) {
            let fields_content;
            braced!(fields_content in content);
            let fields = Punctuated::<ScalarColumn, Token![,]>::parse_terminated(&fields_content)?;
            for field in &fields {
                check_indexed_id(&field.id)?;
            }
            let len = parse_len(&content)?;
            Ok(Self::Group {
                name,
                fields: fields.into_iter().collect(),
                len,
            })
        } else {
            let id = content.parse()?;
            check_indexed_id(&id)?;
            let len = parse_len(&content)?;
            Ok(Self::Array { name, id, len })
        }
    }
}

fn parse_len(input: ParseStream) -> syn::Result<usize> {
    input.parse::<Token![;]>()?;
    input.parse::<LitInt>()?.base10_parse()
}

fn check_indexed_id(id: &LitStr) -> syn::Result<()> {
    if id.value().matches("{}").count() == 1 {
        Ok(())
    } else {
        Err(syn::Error::new(
            id.span(),
            "a repeated preprocessed-column ID needs exactly one `{}` index",
        ))
    }
}

fn indexed_id(id: &LitStr, index: usize) -> LitStr {
    LitStr::new(&id.value().replace("{}", &index.to_string()), id.span())
}

/// Every fixed column of one component, in commitment order.
#[derive(Default)]
pub(crate) struct FixedColumns(Vec<FixedColumn>);

impl Parse for FixedColumns {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let columns = Punctuated::<FixedColumn, Token![,]>::parse_terminated(input)?;
        Ok(Self(columns.into_iter().collect()))
    }
}

impl FixedColumns {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Function parameter and framework ID of every column.
    pub(crate) fn flatten(&self) -> Vec<(Ident, LitStr)> {
        let mut columns = Vec::new();
        for column in &self.0 {
            match column {
                FixedColumn::Scalar(ScalarColumn { name, id }) => {
                    columns.push((name.clone(), id.clone()));
                }
                FixedColumn::Array { name, id, len } => {
                    columns.extend(
                        (0..*len)
                            .map(|index| (format_ident!("{name}_{index}"), indexed_id(id, index))),
                    );
                }
                FixedColumn::Group { name, fields, len } => {
                    for index in 0..*len {
                        columns.extend(fields.iter().map(|field| {
                            let field_name = &field.name;
                            (
                                format_ident!("{name}_{index}_{field_name}"),
                                indexed_id(&field.id, index),
                            )
                        }));
                    }
                }
            }
        }
        columns
    }

    /// The `<Fn>FixedRow` struct, its column positions, and its flattening.
    pub(crate) fn row_type(&self, function: &Ident) -> TokenStream2 {
        let pascal = to_pascal_case(&function.to_string());
        let row = format_ident!("{pascal}FixedRow");
        let mut group_types = Vec::new();
        let mut fields = Vec::new();
        let mut positions = Vec::new();
        let mut values = Vec::new();
        let mut next = 0_u32;
        let mut position = || {
            let current = next;
            next += 1;
            current
        };
        for column in &self.0 {
            match column {
                FixedColumn::Scalar(ScalarColumn { name, .. }) => {
                    let at = position();
                    fields.push(quote! { pub #name: u32 });
                    positions.push(quote! { #name: #at });
                    values.push(quote! { row.#name });
                }
                FixedColumn::Array { name, len, .. } => {
                    let at = (0..*len).map(|_| position());
                    fields.push(quote! { pub #name: [u32; #len] });
                    positions.push(quote! { #name: [#(#at),*] });
                    values.extend((0..*len).map(|index| quote! { row.#name[#index] }));
                }
                FixedColumn::Group {
                    name,
                    fields: members,
                    len,
                } => {
                    let group = format_ident!("{pascal}Fixed{}", to_pascal_case(&name.to_string()));
                    let names = members
                        .iter()
                        .map(|member| &member.name)
                        .collect::<Vec<_>>();
                    let items = (0..*len).map(|_| {
                        let at = names.iter().map(|_| position());
                        quote! { #group { #(#names: #at),* } }
                    });
                    positions.push(quote! { #name: [#(#items),*] });
                    fields.push(quote! { pub #name: [#group; #len] });
                    values.extend((0..*len).flat_map(|index| {
                        names
                            .iter()
                            .map(move |member| quote! { row.#name[#index].#member })
                    }));
                    let doc = format!("One repeated `{name}` column group of [`{row}`].");
                    group_types.push(quote! {
                        #[doc = #doc]
                        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
                        pub struct #group {
                            #(pub #names: u32,)*
                        }
                    });
                }
            }
        }
        let width = values.len();
        quote! {
            #(#group_types)*

            /// One row of the trusted schedule, in preprocessed-column order.
            /// The default row is the all-zero padding row.
            #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
            pub struct #row {
                #(#fields,)*
            }

            impl #row {
                /// Position of every named column in the preprocessed trace.
                pub const COLUMNS: Self = Self { #(#positions,)* };
            }

            impl From<#row> for [u32; #width] {
                fn from(row: #row) -> Self {
                    [#(#values),*]
                }
            }
        }
    }
}

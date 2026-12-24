//! The witness fill: one function per table that evaluates the declared column
//! sources on every executed row, and one per shared extent.
//!
//! The generated code names `FillCtx`, `Filled`, `ColumnOut`, `RUN`, `F64`,
//! `Cell`, `inverse_run` and `<permutation>_run` at the call site.

use proc_macro2::{Ident, Literal, Span, TokenStream, TokenTree};
use quote::{ToTokens, format_ident, quote};

use crate::lower::{
    Fill, FillSource, Kind, Machine, PERMUTED, SharedColumn, Source, Table, Window,
};

/// Names of the generated code that no fill expression sees.
struct Locals {
    run: Ident,
    start: Ident,
    len: Ident,
    j: Ident,
    permuted: Ident,
}

impl Locals {
    fn new() -> Self {
        let local = |name| Ident::new(name, Span::mixed_site());
        Self {
            run: local("run"),
            start: local("start"),
            len: local("len"),
            j: local("j"),
            permuted: local("permuted"),
        }
    }
}

pub fn generate(machine: &Machine) -> syn::Result<TokenStream> {
    machine.tables.iter().try_for_each(check_sourceless)?;
    let tables = machine.tables.iter().map(table_fill);
    let arms = machine.tables.iter().map(|table| {
        let opcode = Literal::usize_unsuffixed(table.opcode);
        let name = fill_name(table);
        quote!(#opcode => #name(ctx, out),)
    });
    let shared = shared_rows(&machine.shared)?;
    Ok(quote! {
        /// Fill the columns of the table of opcode `table`.
        pub(crate) fn fill(table: usize, ctx: &FillCtx, out: &mut [ColumnOut]) -> Filled {
            match table {
                #(#arms)*
                _ => unreachable!("no table has opcode {table}"),
            }
        }
        #(#tables)*
        #shared
    })
}

/// A column without a source keeps its padding value in the run: it must have a
/// writer outside the fill, and nothing in the fill may read it.
fn check_sourceless(table: &Table) -> syn::Result<()> {
    let mut read: Vec<usize> = Vec::new();
    for fill in &table.fills {
        match &fill.source {
            FillSource::Inverse(column) => read.push(*column),
            FillSource::Words(words) => {
                read.extend(
                    words
                        .iter()
                        .flatten()
                        .filter_map(|window| match window.source {
                            Source::Column(column) => Some(column),
                            Source::Output(_) => None,
                        }),
                );
            }
            FillSource::Expr(_) | FillSource::Elsewhere => {}
        }
    }
    if let Some(permute) = &table.permute {
        read.extend(permute.input..permute.input + PERMUTED);
    }
    for fill in &table.fills {
        if !matches!(fill.source, FillSource::Elsewhere) {
            continue;
        }
        let mut columns = fill.first..fill.first + fill.len();
        let message = if columns
            .clone()
            .any(|c| !matches!(table.columns[c].kind, Kind::Slot { .. }))
        {
            "a column without a source lies in a shared column's slot"
        } else if columns.any(|c| read.contains(&c)) {
            "the fill reads this column, so it needs a source"
        } else {
            continue;
        };
        return Err(syn::Error::new(fill.name.span(), message));
    }
    Ok(())
}

fn fill_name(table: &Table) -> Ident {
    format_ident!("fill_{}", table.name)
}

/// The sources run in stages over a run of rows: the expressions row by row,
/// the batched inverses, the batched permutation, then the virtual words.
fn table_fill(table: &Table) -> TokenStream {
    let locals = Locals::new();
    let Locals {
        run,
        start,
        len,
        j,
        permuted,
    } = &locals;
    let name = fill_name(table);
    let width = Literal::usize_unsuffixed(table.width());
    let (trace, pattern) = (&table.trace, &table.pattern);
    let wrong = format!(
        "a `{}` row's pc {{}} holds another table's instruction",
        table.name
    );

    let mut sources = TokenStream::new();
    let mut inverses = TokenStream::new();
    let mut words = TokenStream::new();
    for (at, fill) in table.fills.iter().enumerate() {
        match &fill.source {
            FillSource::Expr(source) => {
                let named = table.fills[at + 1..].iter().any(|below| {
                    matches!(&below.source, FillSource::Expr(source)
                        if mentions(source, &fill.name.to_string()))
                });
                sources.extend(expression(fill, source, named, &locals));
            }
            FillSource::Inverse(source) => inverses.extend(inverse(fill, *source, &locals)),
            FillSource::Words(windows) => {
                words.extend((fill.first..).zip(windows).map(|(column, windows)| {
                    let column = Literal::usize_unsuffixed(column);
                    let word = word(windows, &locals);
                    quote!(#run[#column][#j] = F64(#word);)
                }));
            }
            FillSource::Elsewhere => {}
        }
    }
    let row_index = mentions(&sources, "row_index").then(|| {
        let row_index = format_ident!("row_index");
        quote!(let #row_index = #start + #j;)
    });
    let permutation = table.permute.as_ref().map(|permute| {
        let batched = format_ident!("{}_run", permute.permutation);
        let input = Literal::usize_unsuffixed(permute.input);
        quote! {
            let mut #permuted: [[u64; 25]; RUN] = std::array::from_fn(|j| {
                std::array::from_fn(|lane| #run[#input + lane][j].0)
            });
            #batched(&mut #permuted[..#len]);
        }
    });
    let words = (!words.is_empty()).then(|| quote!(for #j in 0..#len { #words }));

    quote! {
        fn #name(ctx: &FillCtx, out: &mut [ColumnOut]) -> Filled {
            let trace = ctx.trace;
            let rows = &#trace;
            ctx.runs(out, rows.len(), |#start, #len, #run: &mut [[F64; RUN]; #width]| {
                assert!(#len <= RUN);
                for #j in 0..#len {
                    let row = rows.get(#start + #j);
                    #row_index
                    let #pattern = ctx.prog[row.pc as usize] else {
                        unreachable!(#wrong, row.pc)
                    };
                    #sources
                }
                #inverses
                #permutation
                #words
            })
        }
    }
}

/// Store the column's value, bound to the column's name if a source below it is
/// `named` after it.
fn expression(fill: &Fill, source: &syn::Expr, named: bool, locals: &Locals) -> TokenStream {
    let Locals { run, j, .. } = locals;
    let name = if named {
        fill.name.clone()
    } else {
        Ident::new("value", Span::mixed_site())
    };
    let first = Literal::usize_unsuffixed(fill.first);
    match fill.size {
        None => quote! {
            let #name: F64 = #source;
            #run[#first][#j] = #name;
        },
        Some(size) => {
            let end = Literal::usize_unsuffixed(fill.first + size);
            let size = Literal::usize_unsuffixed(size);
            quote! {
                let #name: [F64; #size] = #source;
                for (column, value) in #run[#first..#end].iter_mut().zip(#name) {
                    column[#j] = value;
                }
            }
        }
    }
}

fn inverse(fill: &Fill, source: usize, locals: &Locals) -> TokenStream {
    let Locals { run, len, .. } = locals;
    let target = Literal::usize_unsuffixed(fill.first);
    let source = Literal::usize_unsuffixed(source);
    quote! {
        let input = #run[#source];
        inverse_run(&input[..#len], &mut #run[#target][..#len]);
    }
}

/// The word that places each window's bits, `from..from + len` of its source,
/// from bit `to` on.
fn word(windows: &[Window], locals: &Locals) -> TokenStream {
    let Locals {
        run, j, permuted, ..
    } = locals;
    let terms = windows.iter().map(|window| {
        let mut bits = match window.source {
            Source::Column(column) => {
                let column = Literal::usize_unsuffixed(column);
                quote!(#run[#column][#j].0)
            }
            Source::Output(lane) => {
                let lane = Literal::usize_unsuffixed(lane);
                quote!(#permuted[#j][#lane])
            }
        };
        if window.from > 0 {
            let from = Literal::usize_unsuffixed(window.from);
            bits = quote!((#bits >> #from));
        }
        if window.from + window.len < 64 {
            let mask = Literal::u64_unsuffixed((1 << window.len) - 1);
            bits = quote!((#bits & #mask));
        }
        if window.to > 0 {
            let to = Literal::usize_unsuffixed(window.to);
            bits = quote!((#bits << #to));
        }
        bits
    });
    quote!(#(#terms)^*)
}

/// Per extent whose shared columns have sources, their global indices and the
/// function giving their values at one of its rows.
fn shared_rows(shared: &[SharedColumn]) -> syn::Result<TokenStream> {
    let mut extents: Vec<&Ident> = Vec::new();
    for column in shared.iter().filter(|column| column.fill.is_some()) {
        if !extents.contains(&&column.extent) {
            extents.push(&column.extent);
        }
    }
    extents
        .into_iter()
        .map(|extent| {
            let row = match extent.to_string().as_str() {
                "memory" => quote!(cell: &Cell),
                "bytecode" => quote!(count: u32),
                _ => {
                    return Err(syn::Error::new(
                        extent.span(),
                        "only columns over `memory` and `bytecode` have a source",
                    ));
                }
            };
            let columns: Vec<_> = (shared.iter())
                .filter(|column| column.extent == *extent)
                .filter_map(|column| Some((column, column.fill.as_ref()?)))
                .collect();
            let (mut sources, mut values, mut indices) = (TokenStream::new(), vec![], vec![]);
            for (column, source) in columns {
                let name = &column.name;
                match column.size {
                    None => {
                        sources.extend(quote!(let #name: F64 = #source;));
                        values.push(quote!(#name));
                    }
                    Some(size) => {
                        let length = Literal::usize_unsuffixed(size);
                        sources.extend(quote!(let #name: [F64; #length] = #source;));
                        values.extend((0..size).map(|i| {
                            let i = Literal::usize_unsuffixed(i);
                            quote!(#name[#i])
                        }));
                    }
                }
                let first = column.first;
                indices.extend(
                    (first..first + column.size.unwrap_or(1)).map(Literal::usize_unsuffixed),
                );
            }
            let width = Literal::usize_unsuffixed(values.len());
            let function = format_ident!("{extent}_row");
            let constant = format_ident!("{}_COLUMNS", extent.to_string().to_uppercase());
            let doc = format!("The global columns whose values [`{function}`] gives, in order.");
            Ok(quote! {
                #[doc = #doc]
                pub(crate) const #constant: [usize; #width] = [#(#indices),*];
                #[inline(always)]
                pub(crate) fn #function(ctx: &FillCtx, #row) -> [F64; #width] {
                    #sources
                    [#(#values),*]
                }
            })
        })
        .collect()
}

/// Whether `name` occurs in `tokens`.
fn mentions(tokens: &impl ToTokens, name: &str) -> bool {
    tokens
        .to_token_stream()
        .into_iter()
        .any(|token| match token {
            TokenTree::Group(group) => mentions(&group.stream(), name),
            TokenTree::Ident(ident) => ident == name,
            _ => false,
        })
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn window(source: Source, from: usize, len: usize, to: usize) -> Window {
        Window {
            source,
            from,
            len,
            to,
        }
    }

    #[rstest]
    #[case::whole_lane(vec![window(Source::Output(4), 0, 64, 0)], quote!(permuted[j][4]))]
    #[case::one_bit(vec![window(Source::Column(2), 5, 1, 0)], quote!(((run[2][j].0 >> 5) & 1)))]
    #[case::top_bits(vec![window(Source::Column(2), 48, 16, 0)], quote!((run[2][j].0 >> 48)))]
    #[case::moved_up(vec![window(Source::Column(2), 0, 48, 16)], quote!(((run[2][j].0 & 281474976710655) << 16)))]
    #[case::two_lanes(
        vec![window(Source::Output(0), 16, 48, 0), window(Source::Output(1), 0, 16, 48)],
        quote!((permuted[j][0] >> 16) ^ ((permuted[j][1] & 65535) << 48))
    )]
    fn a_word_places_each_window(#[case] windows: Vec<Window>, #[case] expected: TokenStream) {
        assert_eq!(
            word(&windows, &Locals::new()).to_string(),
            expected.to_string()
        );
    }

    #[rstest]
    #[case::nested(quote!(f(ctx, [row_index])), true)]
    #[case::absent(quote!(f(ctx, [row])), false)]
    fn a_mention_is_found_at_any_depth(#[case] tokens: TokenStream, #[case] expected: bool) {
        assert_eq!(mentions(&tokens, "row_index"), expected);
    }

    const UNWRITTEN: &str = "a column without a source lies in a shared column's slot";
    const READ: &str = "the fill reads this column, so it needs a source";

    #[rstest]
    #[case::committed(quote!(low;), quote!(low), UNWRITTEN)]
    #[case::inverted(quote!(low in states[0]; w = inverse(low);), quote!(low * w), READ)]
    #[case::in_a_word(quote!(low in states[0]; virtual bit = bits(low, 0..1);), quote!(low + bit), READ)]
    #[case::permuted(
        quote! {
            lane: [25] in states[0];
            permute output = keccak_f(lane);
            virtual mixed = bits(output[0], 0..64);
        },
        quote!(mixed + sum(l, 0..25, lane[l])),
        READ
    )]
    fn a_sourceless_column_is_refused(
        #[case] columns: TokenStream,
        #[case] constraint: TokenStream,
        #[case] expected: &str,
    ) {
        let machine = quote! {
            bus 16;
            relation state(pc) = 0;
            constraints = 3;
            shared { states over only * 32; }
            table only = 0 from trace.only as Op::Only {} {
                columns { pc = ctx.g_at(row.pc); #columns }
                emit state(g * pc);
                consume state(pc);
                constrain #constraint;
            }
        };
        let error = syn::parse2::<crate::ast::Machine>(machine)
            .and_then(|machine| crate::lower::lower(&machine))
            .and_then(|machine| generate(&machine))
            .unwrap_err();
        assert_eq!(error.to_string(), expected);
    }
}

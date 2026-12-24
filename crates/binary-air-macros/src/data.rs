//! The machine as constant data: columns, tuples, words and boundaries.

use std::collections::BTreeMap;

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::Ident;
use syn::ext::IdentExt;

use crate::eval::error;
use crate::lower::{
    Boundary, Column, Coordinate, FillSource, Form, Kind, Machine, Source, Table, Tuple, Value,
    Window,
};

pub fn generate(machine: &Machine) -> syn::Result<TokenStream> {
    let types = types();
    let bus_width = machine.bus_width;
    let constants = machine
        .constants
        .iter()
        .map(|(name, value)| {
            let (ty, value) = constant(name, value)?;
            Ok(quote!(pub const #name: #ty = #value;))
        })
        .collect::<syn::Result<Vec<_>>>()?;
    let separators = machine.separators.iter().map(|(name, value)| {
        let name = upper(name);
        quote!(pub const #name: u64 = #value;)
    });
    let shared = shared(machine);
    let public_input = machine.public_input.as_ref().map(|input| {
        let cells = input.cells;
        let limbs = input.limbs.iter().map(|(column, source)| match source {
            Some(index) => quote!((#column, Some(#index))),
            None => quote!((#column, None)),
        });
        let count = input.limbs.len();
        quote! {
            pub const PUBLIC_CELLS: [usize; 2] = [#(#cells),*];
            /// Committed column and source limb of each public word. None denotes zero.
            pub const PUBLIC_LIMBS: [(usize, Option<usize>); #count] = [#(#limbs),*];
        }
    });
    let extents = extents(machine);
    let boundaries = machine.boundaries.iter().map(|b| boundary(b, machine));
    let tables = machine.tables.iter().map(table);
    let modules = machine.tables.iter().map(table_module);
    let (n_tables, n_boundaries) = (machine.tables.len(), machine.boundaries.len());
    Ok(quote! {
        #types
        #extents
        #(#constants)*

        /// The slots of a bus tuple, its separator included.
        pub const BUS_WIDTH: usize = #bus_width;

        /// Each relation's first coordinate.
        pub mod separator { #(#separators)* }

        #shared
        #public_input

        /// The tuples no table owns.
        pub const BOUNDARIES: [Boundary; #n_boundaries] = [#(#boundaries),*];

        pub const N_TABLES: usize = #n_tables;

        /// The tables, in opcode order.
        pub const TABLES: [Table; N_TABLES] = [#(#tables),*];

        #(#modules)*
    })
}

fn types() -> TokenStream {
    quote! {
        /// `coefficient` times the product of the local columns `monomial`.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct Term {
            pub monomial: &'static [usize],
            pub coefficient: u64,
        }

        /// A polynomial of degree at most 2: sorted terms, none of them zero.
        pub type Form = &'static [Term];

        /// A bus tuple, its separator first.
        pub type Tuple = &'static [Form];

        /// Where a column's values live.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Kind {
            Committed,
            /// Slot `slot` of the shared column `carrier`.
            Slot { carrier: usize, slot: usize },
            /// Nowhere: a word of other bits.
            Virtual,
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct Column {
            pub name: &'static str,
            pub kind: Kind,
            /// Whether it is a read count, a leaf of the count channel.
            pub count: bool,
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Source {
            /// A local column.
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

        /// The bits a virtual column is made of.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct Word {
            pub column: usize,
            pub windows: &'static [Window],
        }

        /// Inclusive bounds on the number of set bits in (program slot, mask) pairs.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct Condition {
            pub bits: &'static [(usize, u64)],
            pub min: u32,
            pub max: u32,
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct Table {
            pub name: &'static str,
            pub opcode: usize,
            pub min_log_rows: usize,
            pub columns: &'static [Column],
            pub push: &'static [Tuple],
            /// In the order of `push`.
            pub pull: &'static [Tuple],
            pub words: &'static [Word],
            pub conditions: &'static [Condition],
            /// The first of the 25 columns the permutation takes.
            pub permuted: Option<usize>,
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct SharedColumn {
            pub name: &'static str,
            pub extent: Extent,
            /// The runs of `extent` rows it holds.
            pub slots: usize,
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
            /// The program's word in this tuple slot.
            Program(usize),
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct Boundary {
            pub extent: Extent,
            pub push: &'static [Coordinate],
            pub pull: &'static [Coordinate],
        }
    }
}

fn upper(name: &Ident) -> Ident {
    format_ident!("{}", name.unraw().to_string().to_uppercase())
}

fn pascal(name: &Ident) -> Ident {
    let name: String = name
        .unraw()
        .to_string()
        .split('_')
        .map(|word| {
            let (first, rest) = word.split_at(word.len().min(1));
            first.to_uppercase() + rest
        })
        .collect();
    format_ident!("{name}")
}

/// A static value's type and literal.
fn constant(name: &Ident, value: &Value) -> syn::Result<(TokenStream, TokenStream)> {
    match value {
        Value::Int(value) => Ok((quote!(i64), quote!(#value))),
        Value::Bool(value) => Ok((quote!(bool), quote!(#value))),
        Value::Array(values) => {
            let elements = values
                .iter()
                .map(|value| constant(name, value))
                .collect::<syn::Result<Vec<_>>>()?;
            let Some((ty, _)) = elements.first() else {
                return error(name, "a constant array has elements");
            };
            let uniform = elements
                .iter()
                .all(|(other, _)| other.to_string() == ty.to_string());
            if !uniform {
                return error(name, "a constant array's elements have one type");
            }
            let (len, literals) = (elements.len(), elements.iter().map(|(_, literal)| literal));
            Ok((quote!([#ty; #len]), quote!([#(#literals),*])))
        }
        _ => error(name, "a constant is an integer, a boolean or an array"),
    }
}

/// The opcode of the table `extent` names, if it names one.
fn table_extent(extent: &Ident, machine: &Machine) -> Option<usize> {
    let table = machine.tables.iter().find(|table| table.name == *extent)?;
    Some(table.opcode)
}

fn extent(extent: &Ident, machine: &Machine) -> TokenStream {
    if let Some(opcode) = table_extent(extent, machine) {
        return quote!(Extent::Table(#opcode));
    }
    let variant = pascal(extent);
    quote!(Extent::#variant)
}

fn extents(machine: &Machine) -> TokenStream {
    let used = machine
        .shared
        .iter()
        .map(|column| &column.extent)
        .chain(machine.boundaries.iter().map(|boundary| &boundary.extent))
        .filter(|extent| table_extent(extent, machine).is_none());
    let variants: BTreeMap<String, Ident> = used
        .map(|extent| (extent.to_string(), pascal(extent)))
        .collect();
    let variants = variants.values();
    quote! {
        /// How many rows a shared column or a boundary has.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Extent {
            #(#variants,)*
            /// The rows of the table of this opcode.
            Table(usize),
        }
    }
}

fn shared(machine: &Machine) -> TokenStream {
    let columns = &machine.shared;
    let entries: Vec<_> = columns
        .iter()
        .flat_map(|column| {
            let (extent, slots) = (extent(&column.extent, machine), column.slots);
            let base = column.name.unraw().to_string();
            (0..column.size.unwrap_or(1)).map(move |offset| {
                let name = match column.size {
                    Some(_) => format!("{base}_{offset}"),
                    None => base.clone(),
                };
                quote!(SharedColumn { name: #name, extent: #extent, slots: #slots })
            })
        })
        .collect();
    let indices = columns
        .iter()
        .map(|column| index_constants(&column.name, column.first, column.size));
    let len = entries.len();
    quote! {
        pub const N_SHARED: usize = #len;

        /// The columns no table owns.
        pub const SHARED: [SharedColumn; N_SHARED] = [#(#entries),*];

        /// The shared columns' indices.
        pub mod shared { #(#indices)* }
    }
}

/// A declared name's first column and, for an array, its length.
fn index_constants(name: &Ident, first: usize, size: Option<usize>) -> TokenStream {
    let name = upper(name);
    let len = size.map(|size| {
        let name = format_ident!("{name}_LEN");
        quote!(pub const #name: usize = #size;)
    });
    quote!(pub const #name: usize = #first; #len)
}

fn boundary(boundary: &Boundary, machine: &Machine) -> TokenStream {
    let extent = extent(&boundary.extent, machine);
    let side = |tuple: &[Coordinate]| {
        let coordinates = tuple.iter().enumerate().map(|(slot, coordinate)| {
            let coordinate = match coordinate {
                Coordinate::Constant(value) => quote!(Constant(#value)),
                Coordinate::Index => quote!(Index),
                Coordinate::LastPc => quote!(LastPc),
                Coordinate::Shared(column) => quote!(Shared(#column)),
                Coordinate::Program => quote!(Program(#slot)),
            };
            quote!(Coordinate::#coordinate)
        });
        quote!(&[#(#coordinates),*])
    };
    let (push, pull) = (side(&boundary.push), side(&boundary.pull));
    quote!(Boundary { extent: #extent, push: #push, pull: #pull })
}

fn form(form: &Form) -> TokenStream {
    let terms = form.0.iter().map(|(monomial, coefficient)| {
        quote!(Term { monomial: &[#(#monomial),*], coefficient: #coefficient })
    });
    quote!(&[#(#terms),*])
}

fn side(tuples: &[Tuple]) -> TokenStream {
    let tuples = tuples.iter().map(|tuple| {
        let forms = tuple.iter().map(form);
        quote!(&[#(#forms),*])
    });
    quote!(&[#(#tuples),*])
}

fn window(window: &Window) -> TokenStream {
    let Window {
        source,
        from,
        len,
        to,
    } = window;
    let source = match source {
        Source::Column(column) => quote!(Column(#column)),
        Source::Output(lane) => quote!(Output(#lane)),
    };
    quote!(Window { source: Source::#source, from: #from, len: #len, to: #to })
}

fn table(table: &Table) -> TokenStream {
    let (name, opcode) = (table.name.unraw().to_string(), table.opcode);
    let min_log_rows = table.min_log_rows;
    let columns = table.columns.iter().map(|column| {
        let Column { name, kind, count } = column;
        let kind = match kind {
            Kind::Committed => quote!(Committed),
            Kind::Slot { carrier, slot } => quote!(Slot { carrier: #carrier, slot: #slot }),
            Kind::Virtual => quote!(Virtual),
        };
        quote!(Column { name: #name, kind: Kind::#kind, count: #count })
    });
    let (push, pull) = (side(&table.push), side(&table.pull));
    let words = table.fills.iter().flat_map(|fill| {
        let words: &[Vec<Window>] = match &fill.source {
            FillSource::Words(words) => words,
            _ => &[],
        };
        words.iter().enumerate().map(|(offset, word)| {
            let column = fill.first + offset;
            let windows = word.iter().map(window);
            quote!(Word { column: #column, windows: &[#(#windows),*] })
        })
    });
    let conditions = table.conditions.iter().map(|condition| {
        let (min, max) = (condition.min, condition.max);
        let bits = condition
            .bits
            .iter()
            .map(|(slot, mask)| quote!((#slot, #mask)));
        quote!(Condition { bits: &[#(#bits),*], min: #min, max: #max })
    });
    let permuted = match &table.permute {
        Some(permute) => {
            let input = permute.input;
            quote!(Some(#input))
        }
        None => quote!(None),
    };
    quote! {
        Table {
            name: #name,
            opcode: #opcode,
            min_log_rows: #min_log_rows,
            columns: &[#(#columns),*],
            push: #push,
            pull: #pull,
            words: &[#(#words),*],
            conditions: &[#(#conditions),*],
            permuted: #permuted,
        }
    }
}

fn table_module(table: &Table) -> TokenStream {
    let (module, opcode, width) = (&table.name, table.opcode, table.width());
    let doc = format!("The local columns of the `{module}` table.");
    let indices = table
        .fills
        .iter()
        .map(|fill| index_constants(&fill.name, fill.first, fill.size));
    quote! {
        #[doc = #doc]
        pub mod #module {
            pub const OPCODE: usize = #opcode;
            pub const WIDTH: usize = #width;
            #(#indices)*
        }
    }
}

//! The declaration of a machine, as written.

use air_syntax::{Extension, Function, Stmt, next_is, parse_block};
use syn::parse::{Parse, ParseStream};
use syn::{Expr, Ident, LitInt, Pat, Token, braced, bracketed, parenthesized};

pub type BusStmt = Stmt<Access>;

/// `access(count[, gate]) relation(key, values..);`
#[derive(Clone)]
pub struct Access {
    pub count: Expr,
    pub gate: Option<Expr>,
    pub relation: Ident,
    pub args: Vec<Expr>,
}

impl Extension for Access {
    fn starts_with(keyword: &Ident) -> bool {
        keyword == "access"
    }

    fn parse(input: ParseStream) -> syn::Result<Self> {
        input.parse::<Ident>()?;
        let head;
        parenthesized!(head in input);
        let count = head.parse()?;
        let gate = if head.peek(Token![,]) {
            head.parse::<Token![,]>()?;
            Some(head.parse()?)
        } else {
            None
        };
        if !head.is_empty() {
            return Err(head.error("access takes a count and at most one gate"));
        }
        let relation = input.parse()?;
        let args;
        parenthesized!(args in input);
        let args = args.parse_terminated(Expr::parse, Token![,])?;
        input.parse::<Token![;]>()?;
        Ok(Access {
            count,
            gate,
            relation,
            args: args.into_iter().collect(),
        })
    }

    fn map_exprs(&self, rewrite: &mut dyn FnMut(&Expr) -> Expr) -> Self {
        Access {
            count: rewrite(&self.count),
            gate: self.gate.as_ref().map(&mut *rewrite),
            relation: self.relation.clone(),
            args: self.args.iter().map(rewrite).collect(),
        }
    }
}

/// `relation name(field, ..) = separator;`
pub struct Relation {
    pub name: Ident,
    pub fields: Vec<Ident>,
    /// Whether tuples may go on past `fields`.
    pub open: bool,
    pub separator: u32,
}

impl Relation {
    /// Whether tuples carry a read count, in their second field.
    pub fn is_counted(&self) -> bool {
        self.fields.get(1).is_some_and(|field| field == "count")
    }
}

/// `name[: [N]] over extent[ * slots][ = fill];`
pub struct SharedColumn {
    pub name: Ident,
    pub size: Option<Expr>,
    pub extent: Ident,
    pub slots: Option<Expr>,
    pub fill: Option<Expr>,
}

/// `boundary extent { .. }`
pub struct Boundary {
    pub extent: Ident,
    pub body: Vec<BusStmt>,
}

/// `name = opcode from trace as pattern`
#[derive(Clone)]
pub struct TableHead {
    pub name: Ident,
    pub opcode: u32,
    pub trace: Expr,
    pub pattern: Pat,
}

pub enum ColumnSource {
    /// Written outside the table's fill.
    Elsewhere,
    /// A Rust expression evaluated on every executed row.
    Fill(Expr),
    /// `inverse(column)`
    Inverse(Ident),
    /// A word of other columns' bits.
    Virtual(Expr),
}

pub struct ColumnDecl {
    pub name: Ident,
    pub size: Option<Expr>,
    pub count: bool,
    /// The shared column that carries it, and its first slot there.
    pub slot: Option<(Ident, Expr)>,
    pub source: ColumnSource,
}

pub enum ColumnItem {
    One(Box<ColumnDecl>),
    /// `in shared[first..] { .. }`: consecutive slots, up to the last one.
    Riding {
        shared: Ident,
        first: Box<Expr>,
        columns: Vec<ColumnDecl>,
    },
}

/// `permute output = permutation(input);`
pub struct Permute {
    pub output: Ident,
    pub permutation: Ident,
    pub input: Ident,
}

/// A selection of bits in a scalar program operand.
pub struct Selection {
    pub column: Ident,
    pub bits: Expr,
}

impl Parse for Selection {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        Ok(Self {
            column: input.parse()?,
            bits: bracketed_expr(input)?,
        })
    }
}

/// `program ones(a[0], b[1..4]) in 0..=1;`
pub struct Condition {
    pub selections: Vec<Selection>,
    pub min: u32,
    pub max: u32,
}

impl Parse for Condition {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        expect_keyword(input, "ones")?;
        let bits;
        parenthesized!(bits in input);
        let selections = bits.parse_terminated(Selection::parse, Token![,])?;
        input.parse::<Token![in]>()?;
        let min = integer(input)?;
        input.parse::<Token![..=]>()?;
        let max = integer(input)?;
        input.parse::<Token![;]>()?;
        Ok(Self {
            selections: selections.into_iter().collect(),
            min,
            max,
        })
    }
}

/// Tables sharing one body, told apart by the static `opcode`.
pub struct TableGroup {
    pub heads: Vec<TableHead>,
    pub min_log_rows: Option<Expr>,
    pub columns: Vec<ColumnItem>,
    pub permute: Option<Permute>,
    pub conditions: Vec<Condition>,
    pub body: Vec<BusStmt>,
}

/// The public words occupy a range of cells of one shared column array.
pub struct PublicInput {
    pub memory: Ident,
    pub cells: Expr,
    pub limbs: Vec<Ident>,
}

impl Parse for PublicInput {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let memory = input.parse()?;
        let cells = bracketed_expr(input)?;
        input.parse::<Token![=]>()?;
        let content;
        bracketed!(content in input);
        let limbs = content.parse_terminated(Ident::parse, Token![,])?;
        input.parse::<Token![;]>()?;
        Ok(Self {
            memory,
            cells,
            limbs: limbs.into_iter().collect(),
        })
    }
}

pub struct Machine {
    /// The slots of a bus tuple, its separator included.
    pub bus_width: usize,
    pub relations: Vec<Relation>,
    pub constraint_separator: u32,
    pub constants: Vec<(Ident, Expr)>,
    pub shared: Vec<SharedColumn>,
    pub public_input: Option<PublicInput>,
    pub boundaries: Vec<Boundary>,
    pub functions: Vec<Function<Access>>,
    pub tables: Vec<TableGroup>,
}

fn integer<T: std::str::FromStr>(input: ParseStream) -> syn::Result<T>
where
    T::Err: std::fmt::Display,
{
    input.parse::<LitInt>()?.base10_parse()
}

/// `[expr]`
fn bracketed_expr(input: ParseStream) -> syn::Result<Expr> {
    let content;
    bracketed!(content in input);
    let expr = content.parse()?;
    if !content.is_empty() {
        return Err(content.error("expected one expression"));
    }
    Ok(expr)
}

fn eat_keyword(input: ParseStream, expected: &str) -> syn::Result<bool> {
    let found = next_is(input, |ident| ident == expected);
    if found {
        input.parse::<Ident>()?;
    }
    Ok(found)
}

fn expect_keyword(input: ParseStream, expected: &str) -> syn::Result<()> {
    if eat_keyword(input, expected)? {
        return Ok(());
    }
    Err(input.error(format!("expected `{expected}`")))
}

impl Parse for Relation {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name = input.parse()?;
        let content;
        parenthesized!(content in input);
        let mut fields = Vec::new();
        let mut open = false;
        while !content.is_empty() {
            if content.peek(Token![..]) {
                content.parse::<Token![..]>()?;
                open = true;
                break;
            }
            fields.push(content.parse()?);
            if !content.is_empty() {
                content.parse::<Token![,]>()?;
            }
        }
        if !content.is_empty() {
            return Err(content.error("`..` ends a relation's fields"));
        }
        input.parse::<Token![=]>()?;
        let separator = integer(input)?;
        input.parse::<Token![;]>()?;
        Ok(Relation {
            name,
            fields,
            open,
            separator,
        })
    }
}

impl Parse for SharedColumn {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name = input.parse()?;
        let size = if input.peek(Token![:]) {
            input.parse::<Token![:]>()?;
            Some(bracketed_expr(input)?)
        } else {
            None
        };
        expect_keyword(input, "over")?;
        let extent = input.parse()?;
        let slots = if input.peek(Token![*]) {
            input.parse::<Token![*]>()?;
            Some(input.parse()?)
        } else {
            None
        };
        let fill = if input.peek(Token![=]) {
            input.parse::<Token![=]>()?;
            Some(input.parse()?)
        } else {
            None
        };
        input.parse::<Token![;]>()?;
        Ok(SharedColumn {
            name,
            size,
            extent,
            slots,
            fill,
        })
    }
}

impl Parse for ColumnDecl {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let is_virtual = input.peek(Token![virtual]);
        if is_virtual {
            input.parse::<Token![virtual]>()?;
        }
        let name: Ident = input.parse()?;
        let (mut size, mut count) = (None, false);
        if input.peek(Token![:]) {
            input.parse::<Token![:]>()?;
            if input.peek(syn::token::Bracket) {
                size = Some(bracketed_expr(input)?);
            }
            count = eat_keyword(input, "count")?;
            if size.is_none() && !count {
                return Err(input.error("expected `[N]` or `count`"));
            }
        }
        let slot = if input.peek(Token![in]) {
            input.parse::<Token![in]>()?;
            Some((input.parse()?, bracketed_expr(input)?))
        } else {
            None
        };
        if is_virtual && (count || slot.is_some()) {
            return Err(syn::Error::new(
                name.span(),
                "a virtual column is neither a count nor in a slot",
            ));
        }
        let source = if !is_virtual && input.peek(Token![;]) {
            ColumnSource::Elsewhere
        } else {
            input.parse::<Token![=]>()?;
            let expr: Expr = input.parse()?;
            if is_virtual {
                ColumnSource::Virtual(expr)
            } else if let Some(column) = inverse_of(&expr) {
                ColumnSource::Inverse(column)
            } else {
                ColumnSource::Fill(expr)
            }
        };
        input.parse::<Token![;]>()?;
        Ok(ColumnDecl {
            name,
            size,
            count,
            slot,
            source,
        })
    }
}

/// `column` if `expr` is `inverse(column)`.
fn inverse_of(expr: &Expr) -> Option<Ident> {
    let Expr::Call(call) = expr else { return None };
    let Expr::Path(callee) = &*call.func else {
        return None;
    };
    let [Expr::Path(column)] = &Vec::from_iter(&call.args)[..] else {
        return None;
    };
    callee
        .path
        .is_ident("inverse")
        .then(|| column.path.get_ident().cloned())
        .flatten()
}

impl Parse for ColumnItem {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if !input.peek(Token![in]) {
            return Ok(ColumnItem::One(Box::new(input.parse()?)));
        }
        input.parse::<Token![in]>()?;
        let shared = input.parse()?;
        let slots = bracketed_expr(input)?;
        let Expr::Range(syn::ExprRange {
            start: Some(first),
            limits: syn::RangeLimits::HalfOpen(_),
            end: None,
            ..
        }) = slots
        else {
            return Err(syn::Error::new_spanned(slots, "expected `first..`"));
        };
        let content;
        braced!(content in input);
        let mut columns = Vec::new();
        while !content.is_empty() {
            columns.push(content.parse()?);
        }
        Ok(ColumnItem::Riding {
            shared,
            first,
            columns,
        })
    }
}

impl Parse for Permute {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let output = input.parse()?;
        input.parse::<Token![=]>()?;
        let permutation = input.parse()?;
        let content;
        parenthesized!(content in input);
        let column = content.parse()?;
        input.parse::<Token![;]>()?;
        Ok(Permute {
            output,
            permutation,
            input: column,
        })
    }
}

impl Parse for TableHead {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name = input.parse()?;
        input.parse::<Token![=]>()?;
        let opcode = integer(input)?;
        expect_keyword(input, "from")?;
        // A path's fields only: `as` would continue a full expression.
        let mut trace: Expr = Expr::Path(input.parse()?);
        while input.peek(Token![.]) {
            input.parse::<Token![.]>()?;
            let field: Ident = input.parse()?;
            trace = syn::parse_quote!(#trace.#field);
        }
        input.parse::<Token![as]>()?;
        let pattern = Pat::parse_single(input)?;
        Ok(TableHead {
            name,
            opcode,
            trace,
            pattern,
        })
    }
}

impl Parse for TableGroup {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut heads = vec![input.parse()?];
        while input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
            heads.push(input.parse()?);
        }
        let content;
        braced!(content in input);
        let mut min_log_rows = None;
        if eat_keyword(&content, "min_log_rows")? {
            content.parse::<Token![=]>()?;
            min_log_rows = Some(content.parse()?);
            content.parse::<Token![;]>()?;
        }
        expect_keyword(&content, "columns")?;
        let declarations;
        braced!(declarations in content);
        let mut columns = Vec::new();
        let mut permute = None;
        while !declarations.is_empty() {
            // `permute` is a keyword only before another name.
            if next_is(&declarations, |ident| ident == "permute") && declarations.peek2(Ident) {
                let keyword: Ident = declarations.parse()?;
                if permute.replace(declarations.parse()?).is_some() {
                    return Err(syn::Error::new(
                        keyword.span(),
                        "a table permutes at most once",
                    ));
                }
            } else {
                columns.push(declarations.parse()?);
            }
        }
        let mut conditions = Vec::new();
        while eat_keyword(&content, "program")? {
            conditions.push(content.parse()?);
        }
        let (body, _) = parse_block(&content, false)?;
        Ok(TableGroup {
            heads,
            min_log_rows,
            columns,
            permute,
            conditions,
            body,
        })
    }
}

impl Parse for Machine {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        expect_keyword(input, "bus")?;
        let bus_width = integer(input)?;
        input.parse::<Token![;]>()?;
        let mut machine = Machine {
            bus_width,
            relations: Vec::new(),
            constraint_separator: 0,
            constants: Vec::new(),
            shared: Vec::new(),
            public_input: None,
            boundaries: Vec::new(),
            functions: Vec::new(),
            tables: Vec::new(),
        };
        let mut constraint_separator = None;
        while !input.is_empty() {
            if input.peek(Token![const]) {
                input.parse::<Token![const]>()?;
                let name = input.parse()?;
                input.parse::<Token![=]>()?;
                machine.constants.push((name, input.parse()?));
                input.parse::<Token![;]>()?;
            } else if next_is(input, |ident| ident == "inline") {
                machine.functions.push(input.parse()?);
            } else if eat_keyword(input, "relation")? {
                machine.relations.push(input.parse()?);
            } else if eat_keyword(input, "constraints")? {
                input.parse::<Token![=]>()?;
                let separator: LitInt = input.parse()?;
                input.parse::<Token![;]>()?;
                if constraint_separator
                    .replace(separator.base10_parse()?)
                    .is_some()
                {
                    return Err(syn::Error::new(
                        separator.span(),
                        "the constraints have one separator",
                    ));
                }
            } else if eat_keyword(input, "shared")? {
                let content;
                braced!(content in input);
                while !content.is_empty() {
                    machine.shared.push(content.parse()?);
                }
            } else if eat_keyword(input, "public_input")? {
                if machine.public_input.replace(input.parse()?).is_some() {
                    return Err(input.error("only one public input opening is supported"));
                }
            } else if eat_keyword(input, "boundary")? {
                let extent = input.parse()?;
                let content;
                braced!(content in input);
                let (body, _) = parse_block(&content, false)?;
                machine.boundaries.push(Boundary { extent, body });
            } else if eat_keyword(input, "table")? {
                machine.tables.push(input.parse()?);
            } else {
                return Err(input.error(
                    "expected `relation`, `constraints`, `const`, `shared`, `public_input`, `boundary`, `inline fn` or `table`",
                ));
            }
        }
        machine.constraint_separator = constraint_separator
            .ok_or_else(|| input.error("a machine declares `constraints = N;`"))?;
        Ok(machine)
    }
}

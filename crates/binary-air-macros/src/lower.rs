//! From the declaration to columns, tuples and words, with every rule of the
//! language checked.

use std::collections::{HashMap, HashSet};

use air_syntax::Function;
use syn::ext::IdentExt;
use syn::{Expr, Ident, Pat};

pub use crate::ast::Relation;
use crate::ast::{self, Access, BusStmt, ColumnDecl, ColumnItem, ColumnSource, TableHead};
use crate::eval::{
    BUILTINS, Context, Scope, bind, canonical, check_free, error, eval, statement_error,
};
pub use crate::eval::{Coordinate, Form, Source, Value, Window};
use crate::field;

/// A bus tuple, its separator first.
pub type Tuple = Vec<Form>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Committed,
    /// Carried by slot `slot` of the shared column of global index `carrier`.
    Slot {
        carrier: usize,
        slot: usize,
    },
    Virtual,
}

pub struct Column {
    pub name: String,
    pub kind: Kind,
    pub count: bool,
}

pub enum FillSource {
    /// A Rust expression, one value or an array of `Fill::size` values.
    Expr(Expr),
    /// The inverse of this local column, or 0.
    Inverse(usize),
    /// One word per column.
    Words(Vec<Vec<Window>>),
    /// Written outside the table's fill.
    Elsewhere,
}

/// A declared column or array of columns.
pub struct Fill {
    pub name: Ident,
    /// Its first local column.
    pub first: usize,
    /// `None` for a single column, else the array's length.
    pub size: Option<usize>,
    pub source: FillSource,
}

impl Fill {
    pub fn len(&self) -> usize {
        self.size.unwrap_or(1)
    }
}

/// The permutation of [`PERMUTED`] columns, from local column `input` on.
pub struct Permute {
    pub permutation: Ident,
    pub input: usize,
}

/// The permutation the proof system reduces.
const PERMUTATION: &str = "keccak_f";
/// The lanes it takes and gives.
pub const PERMUTED: usize = 25;

/// Masks are disjoint within each operand, so each bit contributes once.
pub struct Condition {
    pub bits: Vec<(usize, u64)>,
    pub min: u32,
    pub max: u32,
}

pub struct Table {
    pub name: Ident,
    pub opcode: usize,
    pub trace: Expr,
    pub pattern: Pat,
    pub min_log_rows: usize,
    pub columns: Vec<Column>,
    /// The declared columns, in order.
    pub fills: Vec<Fill>,
    pub permute: Option<Permute>,
    pub conditions: Vec<Condition>,
    pub push: Vec<Tuple>,
    pub pull: Vec<Tuple>,
}

impl Table {
    pub fn width(&self) -> usize {
        self.columns.len()
    }
}

pub struct SharedColumn {
    pub name: Ident,
    /// Its first global column.
    pub first: usize,
    pub size: Option<usize>,
    pub extent: Ident,
    pub slots: usize,
    pub fill: Option<Expr>,
}

pub struct Boundary {
    pub extent: Ident,
    pub push: Vec<Coordinate>,
    pub pull: Vec<Coordinate>,
}

pub struct PublicInput {
    pub cells: [usize; 2],
    pub limbs: Vec<(usize, Option<usize>)>,
}

pub struct Machine {
    pub bus_width: usize,
    pub constants: Vec<(Ident, Value)>,
    /// Each relation's separator, the constraints' last.
    pub separators: Vec<(Ident, u64)>,
    pub shared: Vec<SharedColumn>,
    pub public_input: Option<PublicInput>,
    pub boundaries: Vec<Boundary>,
    pub tables: Vec<Table>,
}

type Functions = HashMap<String, Function<Access>>;

/// Constants evaluate with functions but without columns.
struct Static<'a> {
    functions: &'a Functions,
    globals: &'a Scope,
}

impl Context for Static<'_> {
    fn is_function(&self, name: &Ident) -> bool {
        self.functions.contains_key(&name.to_string())
    }

    fn call(&mut self, name: &Ident, args: Vec<Value>) -> syn::Result<Value> {
        let function = &self.functions[&name.to_string()];
        let mut scope = call_scope(function, name, args, self.globals)?;
        for stmt in &function.body {
            let BusStmt::Let { names, value } = stmt else {
                return statement_error(stmt, "a static function only has `let` statements");
            };
            let value = eval(value, &scope, self)?;
            bind_names(&mut scope, names, value)?;
        }
        returned(function, &scope, self)
    }

    fn carrier(&self, _: &[Window]) -> Option<usize> {
        None
    }
}

/// An `inline fn` sees the machine's constants and its parameters.
fn call_scope(
    function: &Function<Access>,
    call: &Ident,
    args: Vec<Value>,
    globals: &Scope,
) -> syn::Result<Scope> {
    if args.len() != function.params.len() {
        return error(
            call,
            format!(
                "`{call}` takes {} arguments, found {}",
                function.params.len(),
                args.len()
            ),
        );
    }
    let mut scope = globals.clone();
    for (param, value) in function.params.iter().zip(args) {
        let matches = match (param.size, &value) {
            (Some(size), Value::Array(elements)) => elements.len() == size,
            (Some(_), _) => false,
            (None, _) => true,
        };
        if !matches {
            return error(
                call,
                format!("`{}` is not an array of the declared size", param.name),
            );
        }
        bind(&mut scope, &param.name, value)?;
    }
    Ok(scope)
}

fn returned(
    function: &Function<Access>,
    scope: &Scope,
    context: &mut dyn Context,
) -> syn::Result<Value> {
    let mut values = function
        .rets
        .iter()
        .map(|value| eval(value, scope, context))
        .collect::<syn::Result<Vec<_>>>()?;
    Ok(if values.len() == 1 {
        values.remove(0)
    } else {
        Value::Array(values)
    })
}

fn bind_names(scope: &mut Scope, names: &[Ident], value: Value) -> syn::Result<()> {
    if let [name] = names {
        return bind(scope, name, value);
    }
    match value {
        Value::Array(values) if values.len() == names.len() => names
            .iter()
            .zip(values)
            .try_for_each(|(name, value)| bind(scope, name, value)),
        _ => error(
            &names[0],
            "the names do not match an array of as many values",
        ),
    }
}

/// The parts of the machine every table reads.
struct Globals<'a> {
    bus_width: usize,
    relations: &'a [Relation],
    program: Option<&'a Relation>,
    constraint_separator: u64,
    functions: Functions,
    scope: Scope,
}

impl Globals<'_> {
    fn natural(&self, expr: &Expr) -> syn::Result<usize> {
        let mut context = Static {
            functions: &self.functions,
            globals: &self.scope,
        };
        let value = eval(expr, &self.scope, &mut context)?.into_int(expr)?;
        usize::try_from(value).or_else(|_| error(expr, "expected a natural number"))
    }

    fn relation(&self, name: &Ident) -> syn::Result<&Relation> {
        self.relations
            .iter()
            .find(|relation| relation.name == *name)
            .map_or_else(|| error(name, format!("no relation `{name}`")), Ok)
    }

    /// Check that a tuple of `relation` can have `len` fields.
    fn check_arity(&self, relation: &Relation, at: &Ident, len: usize) -> syn::Result<()> {
        let fields = relation.fields.len();
        if len < fields || (len > fields && !relation.open) {
            return error(at, format!("`{at}` has {fields} fields, found {len}"));
        }
        if len >= self.bus_width {
            return error(
                at,
                format!("a tuple and its separator exceed {} slots", self.bus_width),
            );
        }
        Ok(())
    }
}

pub fn lower(machine: &ast::Machine) -> syn::Result<Machine> {
    let mut separators: Vec<(Ident, u32)> = machine
        .relations
        .iter()
        .map(|relation| (relation.name.clone(), relation.separator))
        .collect();
    separators.push((
        Ident::new("constraints", proc_macro2::Span::call_site()),
        machine.constraint_separator,
    ));
    // Two relations under one separator could cancel each other's tuples.
    let (mut names, mut exponents) = (HashSet::new(), HashSet::new());
    for (name, exponent) in &separators {
        if !names.insert(name.to_string()) || !exponents.insert(*exponent) {
            return error(name, "every relation has its own name and separator");
        }
        // Powers of the generator are distinct below its order.
        if *exponent >= 64 {
            return error(name, "a separator's exponent is below 64");
        }
    }

    for relation in &machine.relations {
        // Elsewhere the count would be an ordinary field, which the prover chooses.
        let count = relation.fields.iter().position(|field| field == "count");
        if count.is_some_and(|position| position != 1) {
            return error(&relation.name, "a relation's `count` is its second field");
        }
    }

    let mut globals = Globals {
        bus_width: machine.bus_width,
        relations: &machine.relations,
        program: None,
        constraint_separator: field::generator_power(machine.constraint_separator),
        functions: HashMap::new(),
        scope: Scope::from([(
            "g".to_string(),
            Value::Form(Form::constant(field::GENERATOR)),
        )]),
    };
    for function in &machine.functions {
        let name = function.name.to_string();
        if !function.inline {
            return error(&function.name, "a machine's functions are `inline`");
        }
        if BUILTINS.contains(&name.as_str())
            || globals.functions.insert(name, function.clone()).is_some()
        {
            return error(&function.name, "this function's name is taken");
        }
        let mut params = HashSet::new();
        for param in &function.params {
            if !params.insert(param.name.to_string()) {
                return error(&param.name, "each parameter has its own name");
            }
        }
    }
    let mut constants = Vec::new();
    for (name, expr) in &machine.constants {
        let mut context = Static {
            functions: &globals.functions,
            globals: &globals.scope,
        };
        let value = eval(expr, &globals.scope, &mut context)?;
        bind(&mut globals.scope, name, value.clone())?;
        constants.push((name.clone(), value));
    }

    let shared = lower_shared(machine, &globals)?;
    let public_input = machine
        .public_input
        .as_ref()
        .map(|input| lower_public_input(input, &shared, &globals))
        .transpose()?;
    let boundaries: Vec<_> = machine
        .boundaries
        .iter()
        .map(|boundary| lower_boundary(boundary, &shared, &globals))
        .collect::<syn::Result<_>>()?;
    for boundary in &boundaries {
        if boundary.push.contains(&Coordinate::Program) {
            let relation = machine
                .relations
                .iter()
                .find(|relation| {
                    boundary.push[0]
                        == Coordinate::Constant(field::generator_power(relation.separator))
                })
                .expect("a lowered boundary names a declared relation");
            if globals.program.replace(relation).is_some() {
                return error(&boundary.extent, "only one boundary carries the program");
            }
        }
    }

    let mut tables = Vec::new();
    for group in &machine.tables {
        for head in &group.heads {
            // `g^opcode` tags the program's rows, so a table's rank is its opcode.
            if head.opcode as usize != tables.len() {
                return error(&head.name, "tables are declared in opcode order, from 0");
            }
            tables.push(lower_table(head, group, &shared, &globals)?);
        }
    }
    Ok(Machine {
        bus_width: machine.bus_width,
        constants,
        separators: separators
            .into_iter()
            .map(|(name, exponent)| (name, field::generator_power(exponent)))
            .collect(),
        shared,
        public_input,
        boundaries,
        tables,
    })
}

/// The recursive guest opens two adjacent words, with the low bit varying.
fn lower_public_input(
    input: &ast::PublicInput,
    shared: &[SharedColumn],
    globals: &Globals,
) -> syn::Result<PublicInput> {
    let Some(column) = shared.iter().find(|column| column.name == input.memory) else {
        return error(&input.memory, "expected a shared memory column");
    };
    if column.extent != "memory" || column.slots != 1 || column.size != Some(3) {
        return error(
            &input.memory,
            "the public input needs three single-slot memory limbs",
        );
    }
    let Expr::Range(range) = &input.cells else {
        return error(&input.cells, "expected a half-open range of public cells");
    };
    let (Some(start), Some(end), syn::RangeLimits::HalfOpen(_)) =
        (&range.start, &range.end, &range.limits)
    else {
        return error(range, "expected a half-open range of public cells");
    };
    let (start, end) = (globals.natural(start)?, globals.natural(end)?);
    if (start, end) != (0, 2) {
        return error(range, "the guest opens public cells 0..2");
    }
    let limbs = input
        .limbs
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let source = match name.to_string().as_str() {
                "low" => Some(0),
                "high" => Some(1),
                "zero" => None,
                _ => return error(name, "expected low, high or zero"),
            };
            Ok((column.first + i, source))
        })
        .collect::<syn::Result<Vec<_>>>()?;
    if !limbs
        .iter()
        .map(|&(_, source)| source)
        .eq([Some(0), Some(1), None])
    {
        return error(&input.memory, "the guest expects [low, high, zero]");
    }
    Ok(PublicInput {
        cells: [start, end - 1],
        limbs,
    })
}

fn lower_shared(machine: &ast::Machine, globals: &Globals) -> syn::Result<Vec<SharedColumn>> {
    let mut first = 0;
    machine
        .shared
        .iter()
        .map(|column| {
            let size = column
                .size
                .as_ref()
                .map(|size| globals.natural(size))
                .transpose()?;
            let slots = column
                .slots
                .as_ref()
                .map_or(Ok(1), |slots| globals.natural(slots))?;
            if slots == 0 {
                return error(&column.name, "a shared column has at least one slot");
            }
            let lowered = SharedColumn {
                name: column.name.clone(),
                first,
                size,
                extent: column.extent.clone(),
                slots,
                fill: column.fill.clone(),
            };
            first += size.unwrap_or(1);
            Ok(lowered)
        })
        .collect()
}

fn lower_boundary(
    boundary: &ast::Boundary,
    shared: &[SharedColumn],
    globals: &Globals,
) -> syn::Result<Boundary> {
    let mut scope = globals.scope.clone();
    for (name, coordinate) in [
        ("index", Coordinate::Index),
        ("last_pc", Coordinate::LastPc),
        ("program", Coordinate::Program),
    ] {
        let name = Ident::new(name, boundary.extent.span());
        bind(&mut scope, &name, Value::Coordinate(coordinate))?;
    }
    // A column of another extent, or of several slots a row, has no value on this boundary's row.
    let readable = |column: &&SharedColumn| column.extent == boundary.extent && column.slots == 1;
    for column in shared.iter().filter(readable) {
        let coordinate = |offset| Value::Coordinate(Coordinate::Shared(column.first + offset));
        let value = match column.size {
            None => coordinate(0),
            Some(size) => Value::Array((0..size).map(coordinate).collect()),
        };
        bind(&mut scope, &column.name, value)?;
    }
    let mut context = Static {
        functions: &globals.functions,
        globals: &globals.scope,
    };
    let mut sides = [None, None];
    for stmt in &boundary.body {
        let BusStmt::Relation {
            relation: name,
            args,
            emit,
            mult: None,
        } = stmt
        else {
            return statement_error(stmt, "a boundary only has `emit` and `consume`");
        };
        let relation = globals.relation(name)?;
        let mut tuple = vec![Coordinate::Constant(field::generator_power(
            relation.separator,
        ))];
        for arg in args {
            tuple.push(eval(arg, &scope, &mut context)?.into_coordinate(arg)?);
        }
        if tuple.last() == Some(&Coordinate::Program) {
            tuple.resize(globals.bus_width, Coordinate::Program);
        }
        if tuple[..args.len()].contains(&Coordinate::Program) {
            return error(name, "`program` fills the end of a tuple");
        }
        globals.check_arity(relation, name, tuple.len() - 1)?;
        if sides[usize::from(!emit)].replace((name, tuple)).is_some() {
            return error(name, "a boundary emits one tuple and consumes one");
        }
    }
    let [Some((pushed, push)), Some((pulled, pull))] = sides else {
        return error(
            &boundary.extent,
            "a boundary emits one tuple and consumes one",
        );
    };
    if pushed != pulled || push.len() != pull.len() {
        return error(pulled, "a boundary's two tuples share their relation");
    }
    Ok(Boundary {
        extent: boundary.extent.clone(),
        push,
        pull,
    })
}

struct Lowerer<'a> {
    globals: &'a Globals<'a>,
    columns: Vec<Column>,
    /// The canonical windows of every virtual column.
    words: Vec<(usize, Vec<Window>)>,
    push: Vec<(Ident, Tuple)>,
    pull: Vec<(Ident, Tuple)>,
    constraints: Vec<Form>,
    /// The count columns an access used.
    counted: HashSet<usize>,
}

impl Context for Lowerer<'_> {
    fn is_function(&self, name: &Ident) -> bool {
        self.globals.functions.contains_key(&name.to_string())
    }

    fn call(&mut self, name: &Ident, args: Vec<Value>) -> syn::Result<Value> {
        let function = &self.globals.functions[&name.to_string()];
        let mut scope = call_scope(function, name, args, &self.globals.scope)?;
        self.run(&function.body, &mut scope)?;
        returned(function, &scope, self)
    }

    fn carrier(&self, windows: &[Window]) -> Option<usize> {
        self.words
            .iter()
            .find(|(_, word)| word == windows)
            .map(|(column, _)| *column)
    }
}

impl Lowerer<'_> {
    fn form(&mut self, expr: &Expr, scope: &Scope) -> syn::Result<Form> {
        eval(expr, scope, self)?.into_form(expr)
    }

    fn run(&mut self, body: &[BusStmt], scope: &mut Scope) -> syn::Result<()> {
        for stmt in body {
            match stmt {
                BusStmt::Let { names, value } => {
                    let value = eval(value, scope, self)?;
                    bind_names(scope, names, value)?;
                }
                BusStmt::For {
                    var,
                    start,
                    end,
                    body,
                } => {
                    check_free(scope, var)?;
                    for index in *start..*end {
                        // What an iteration binds ends with it.
                        let mut inner = scope.clone();
                        inner.insert(var.to_string(), Value::Int(index as i64));
                        self.run(body, &mut inner)?;
                    }
                }
                BusStmt::Assert { lhs, rhs } => {
                    let difference = self.form(lhs, scope)?.add(&self.form(rhs, scope)?);
                    self.constrain(lhs, difference)?;
                }
                BusStmt::Constrain { expr } => {
                    let constraint = self.form(expr, scope)?;
                    self.constrain(expr, constraint)?;
                }
                BusStmt::Relation {
                    relation,
                    args,
                    emit,
                    mult: None,
                } => {
                    let declared = self.globals.relation(relation)?;
                    if declared.is_counted() {
                        return error(relation, "a counted relation is reached by `access`");
                    }
                    let mut tuple = vec![separator(declared)];
                    for arg in args {
                        tuple.push(self.form(arg, scope)?);
                    }
                    self.globals.check_arity(declared, relation, args.len())?;
                    let side = if *emit {
                        &mut self.push
                    } else {
                        &mut self.pull
                    };
                    side.push((relation.clone(), tuple));
                }
                BusStmt::Backend(access) => self.access(access, scope)?,
                BusStmt::Relation { .. } => {
                    return statement_error(stmt, "a tuple flows once per row");
                }
                BusStmt::Hint { .. } => {
                    return statement_error(stmt, "a witness column goes in `columns`");
                }
            }
        }
        Ok(())
    }

    fn constrain(&mut self, at: &Expr, constraint: Form) -> syn::Result<()> {
        if constraint == Form::default() {
            return error(at, "this constraint is always zero");
        }
        self.constraints.push(constraint);
        Ok(())
    }

    /// Pull the cell at `count` and push it back at `g * count`, or at `count`
    /// where the gate is 0.
    fn access(&mut self, access: &Access, scope: &Scope) -> syn::Result<()> {
        let relation = self.globals.relation(&access.relation)?;
        if !relation.is_counted() {
            return error(&access.relation, "this relation has no `count` field");
        }
        let count = self.form(&access.count, scope)?;
        match count.as_column() {
            Some(column) if self.columns[column].count => {
                if !self.counted.insert(column) {
                    return error(&access.count, "a count column serves one access");
                }
            }
            _ => return error(&access.count, "an access counts in a `count` column"),
        }
        let gate = match &access.gate {
            Some(gate) => self.form(gate, scope)?,
            None => Form::constant(1),
        };
        let bump = Form::constant(field::GENERATOR ^ 1);
        let counter = gate
            .mul(&bump)
            .and_then(|step| step.add(&Form::constant(1)).mul(&count));
        let Some(counter) = counter else {
            return error(&access.gate, "a gate has degree at most 1");
        };
        let mut fields = Vec::new();
        for arg in &access.args {
            fields.push(self.form(arg, scope)?);
        }
        self.globals
            .check_arity(relation, &access.relation, fields.len() + 1)?;
        let tuple = |count: Form| {
            let mut tuple = vec![separator(relation)];
            tuple.extend(fields.iter().cloned());
            tuple.insert(2, count);
            tuple
        };
        self.push.push((access.relation.clone(), tuple(counter)));
        self.pull.push((access.relation.clone(), tuple(count)));
        Ok(())
    }
}

fn separator(relation: &Relation) -> Form {
    Form::constant(field::generator_power(relation.separator))
}

fn lower_table(
    head: &TableHead,
    group: &ast::TableGroup,
    shared: &[SharedColumn],
    globals: &Globals,
) -> syn::Result<Table> {
    let mut lowerer = Lowerer {
        globals,
        columns: Vec::new(),
        words: Vec::new(),
        push: Vec::new(),
        pull: Vec::new(),
        constraints: Vec::new(),
        counted: HashSet::new(),
    };
    let mut scope = globals.scope.clone();
    scope.insert("opcode".to_string(), Value::Int(head.opcode.into()));
    scope.insert(
        "tag".to_string(),
        Value::Form(Form::constant(field::generator_power(head.opcode))),
    );

    // Only `bits` reads it, in a virtual column or in a tuple's `word(..)`.
    if let Some(permute) = &group.permute {
        if permute.permutation != PERMUTATION {
            return error(
                &permute.permutation,
                format!("the only permutation is `{PERMUTATION}`"),
            );
        }
        let lanes = (0..PERMUTED).map(Value::Output).collect();
        bind(&mut scope, &permute.output, Value::Array(lanes))?;
    }
    let mut fills = Vec::new();
    for item in &group.columns {
        match item {
            ColumnItem::One(column) => {
                let slot = match &column.slot {
                    Some((carrier, first)) => Some((carrier, globals.natural(first)?)),
                    None => None,
                };
                fills.push(lowerer.declare(head, column, slot, shared, &mut scope)?);
            }
            ColumnItem::Riding {
                shared: carrier,
                first,
                columns,
            } => {
                let mut next = globals.natural(first)?;
                for column in columns {
                    if column.slot.is_some() {
                        return error(&column.name, "this column already rides a slot");
                    }
                    let fill =
                        lowerer.declare(head, column, Some((carrier, next)), shared, &mut scope)?;
                    next += fill.len();
                    fills.push(fill);
                }
                let slots = carrier_of(head, carrier, shared)?.slots;
                if next != slots {
                    return error(
                        carrier,
                        format!("the columns end at slot {next}, `{carrier}` has {slots}"),
                    );
                }
            }
        }
    }
    let mut slots = HashSet::new();
    for column in &lowerer.columns {
        if let Kind::Slot { carrier, slot } = column.kind
            && !slots.insert((carrier, slot))
        {
            return error(&head.name, format!("two columns ride slot {slot}"));
        }
    }
    let permute = match &group.permute {
        Some(permute) => {
            let input = fills
                .iter()
                .find(|fill| fill.name == permute.input)
                .filter(|fill| fill.size == Some(PERMUTED));
            let Some(input) = input else {
                return error(
                    &permute.input,
                    format!("a permutation takes {PERMUTED} columns"),
                );
            };
            Some(Permute {
                permutation: permute.permutation.clone(),
                input: input.first,
            })
        }
        None => None,
    };

    lowerer.run(&group.body, &mut scope)?;
    if !lowerer.constraints.is_empty() {
        let name = Ident::new("constraints", head.name.span());
        let separator = Form::constant(globals.constraint_separator);
        let zeros = vec![Form::default(); lowerer.constraints.len()];
        if zeros.len() >= globals.bus_width {
            return error(&head.name, "a table's constraints exceed one tuple");
        }
        let constraints = std::mem::take(&mut lowerer.constraints);
        lowerer.push.push((
            name.clone(),
            [vec![separator.clone()], constraints].concat(),
        ));
        lowerer.pull.push((name, [vec![separator], zeros].concat()));
    }
    check_table(head, &lowerer)?;
    let conditions = group
        .conditions
        .iter()
        .map(|rule| condition(rule, head, &fills, &lowerer))
        .collect::<syn::Result<_>>()?;
    let tuples = |side: Vec<(Ident, Tuple)>| side.into_iter().map(|(_, tuple)| tuple).collect();
    Ok(Table {
        name: head.name.clone(),
        opcode: head.opcode as usize,
        trace: head.trace.clone(),
        pattern: head.pattern.clone(),
        min_log_rows: group
            .min_log_rows
            .as_ref()
            .map_or(Ok(0), |rows| globals.natural(rows))?,
        columns: lowerer.columns,
        fills,
        permute,
        conditions,
        push: tuples(lowerer.push),
        pull: tuples(lowerer.pull),
    })
}

/// The bytecode fetch fixes the slot of each operand before any row executes.
fn condition(
    rule: &ast::Condition,
    head: &TableHead,
    fills: &[Fill],
    table: &Lowerer,
) -> syn::Result<Condition> {
    let Some(program) = table.globals.program else {
        return error(
            &head.name,
            "a program condition needs a boundary carrying `program`",
        );
    };
    let mut fetches = table.pull.iter().filter(|(name, _)| *name == program.name);
    let (Some((_, tuple)), None) = (fetches.next(), fetches.next()) else {
        return error(
            &head.name,
            "a program condition needs exactly one bytecode fetch",
        );
    };
    let mut masks = std::collections::BTreeMap::<usize, u64>::new();
    for selection in &rule.selections {
        let name = &selection.column;
        let Some(fill) = fills.iter().find(|f| f.name == *name && f.size.is_none()) else {
            return error(name, "expected a scalar column");
        };
        // The operand tail follows the separator and the relation's named fields.
        let mut slots = tuple
            .iter()
            .enumerate()
            .skip(1 + program.fields.len())
            .filter(|(_, form)| form.as_column() == Some(fill.first));
        let (Some((slot, _)), None) = (slots.next(), slots.next()) else {
            return error(name, "expected one bare operand of the bytecode fetch");
        };
        let natural = |expr| table.globals.natural(expr);
        let (start, end) = match &selection.bits {
            Expr::Range(range) => {
                let (Some(start), Some(end), syn::RangeLimits::HalfOpen(_)) =
                    (&range.start, &range.end, &range.limits)
                else {
                    return error(range, "expected a half-open bit range");
                };
                (natural(start)?, natural(end)?)
            }
            bit => {
                let index = natural(bit)?;
                (index, index.saturating_add(1))
            }
        };
        if start >= end || end > 64 {
            return error(
                &selection.bits,
                "expected a nonempty selection within bits 0..64",
            );
        }
        let selected = (u64::MAX >> (64 - end)) & (u64::MAX << start);
        let mask = masks.entry(slot).or_default();
        if *mask & selected != 0 {
            return error(name, "a program condition counts a bit twice");
        }
        *mask |= selected;
    }
    let width: u32 = masks.values().map(|mask| mask.count_ones()).sum();
    if rule.min > rule.max || rule.max > width || (rule.min == 0 && rule.max == width) {
        return error(
            &head.name,
            "expected a nontrivial range of possible bit counts",
        );
    }
    Ok(Condition {
        bits: masks.into_iter().collect(),
        min: rule.min,
        max: rule.max,
    })
}

/// The rules that need the whole table.
fn check_table(head: &TableHead, table: &Lowerer) -> syn::Result<()> {
    if table.push.len() != table.pull.len() {
        return error(&head.name, "a table emits as many tuples as it consumes");
    }
    for ((pushed, push), (pulled, pull)) in table.push.iter().zip(&table.pull) {
        if pushed != pulled || push.len() != pull.len() {
            return error(pulled, "the i-th consume matches the i-th emit's relation");
        }
    }
    let mut read = HashSet::new();
    let tuples = table.push.iter().chain(&table.pull);
    for form in tuples.flat_map(|(_, tuple)| tuple) {
        read.extend(form.0.keys().flatten().copied());
    }
    for (_, word) in &table.words {
        read.extend(word.iter().filter_map(|window| match window.source {
            Source::Column(column) => Some(column),
            Source::Output(_) => None,
        }));
    }
    for (index, column) in table.columns.iter().enumerate() {
        if column.count && !table.counted.contains(&index) {
            return error(&head.name, format!("no access counts in `{}`", column.name));
        }
        // A word no tuple reads carries no claim; a committed column does.
        if column.kind != Kind::Virtual && !read.contains(&index) {
            return error(&head.name, format!("no tuple reads `{}`", column.name));
        }
    }
    Ok(())
}

/// The shared column `name`, whose slots table `head` can ride.
fn carrier_of<'a>(
    head: &TableHead,
    name: &Ident,
    shared: &'a [SharedColumn],
) -> syn::Result<&'a SharedColumn> {
    let Some(carrier) = shared
        .iter()
        .find(|column| column.name == *name && column.size.is_none())
    else {
        return error(name, format!("no shared column `{name}`"));
    };
    if carrier.extent != head.name {
        return error(name, format!("`{name}` is not over `{}`", head.name));
    }
    Ok(carrier)
}

impl Lowerer<'_> {
    /// Add a declared column to the table and to the scope.
    fn declare(
        &mut self,
        head: &TableHead,
        column: &ColumnDecl,
        slot: Option<(&Ident, usize)>,
        shared: &[SharedColumn],
        scope: &mut Scope,
    ) -> syn::Result<Fill> {
        let first = self.columns.len();
        let size = column
            .size
            .as_ref()
            .map(|size| self.globals.natural(size))
            .transpose()?;
        let len = size.unwrap_or(1);
        let riding = match slot {
            Some((name, start)) => {
                let carrier = carrier_of(head, name, shared)?;
                if start + len > carrier.slots {
                    return error(&column.name, format!("`{name}` has too few slots"));
                }
                Some((carrier.first, start))
            }
            None => None,
        };
        let name = column.name.unraw().to_string();
        let is_virtual = matches!(column.source, ColumnSource::Virtual(_));
        for offset in 0..len {
            self.columns.push(Column {
                name: match size {
                    Some(_) => format!("{name}_{offset}"),
                    None => name.clone(),
                },
                kind: match riding {
                    _ if is_virtual => Kind::Virtual,
                    Some((carrier, start)) => Kind::Slot {
                        carrier,
                        slot: start + offset,
                    },
                    None => Kind::Committed,
                },
                count: column.count,
            });
        }
        let source = match &column.source {
            ColumnSource::Elsewhere => FillSource::Elsewhere,
            ColumnSource::Fill(expr) => FillSource::Expr(expr.clone()),
            ColumnSource::Inverse(inverted) => {
                let value = scope.get(&inverted.to_string());
                match value.cloned().map(|value| match value {
                    Value::Form(form) => form.as_column(),
                    _ => None,
                }) {
                    Some(Some(index)) if size.is_none() => FillSource::Inverse(index),
                    _ => return error(inverted, "`inverse` takes one column declared above"),
                }
            }
            ColumnSource::Virtual(expr) => {
                let words = self.words_of(expr, size, scope)?;
                for (offset, word) in words.iter().enumerate() {
                    if self.carrier(word).is_some() {
                        return error(&column.name, "another virtual column carries this word");
                    }
                    self.words.push((first + offset, word.clone()));
                }
                FillSource::Words(words)
            }
        };
        let value = match size {
            None => Value::Form(Form::column(first)),
            Some(size) => Value::Array(
                (first..first + size)
                    .map(|index| Value::Form(Form::column(index)))
                    .collect(),
            ),
        };
        bind(scope, &column.name, value)?;
        Ok(Fill {
            name: column.name.clone(),
            first,
            size,
            source,
        })
    }

    fn words_of(
        &mut self,
        expr: &Expr,
        size: Option<usize>,
        scope: &Scope,
    ) -> syn::Result<Vec<Vec<Window>>> {
        let mut word = |expr: &Expr, scope: &Scope| {
            let windows = eval(expr, scope, self)?.into_word(expr)?;
            match canonical(windows) {
                Some(windows) if !windows.is_empty() => Ok(windows),
                Some(_) => error(expr, "a virtual column has bits"),
                None => error(expr, "two runs of bits overlap"),
            }
        };
        let Some(size) = size else {
            return Ok(vec![word(expr, scope)?]);
        };
        let Expr::Closure(closure) = expr else {
            return error(expr, "an array of words is written `|k| ..`");
        };
        let Some(Pat::Ident(index)) = closure.inputs.first().filter(|_| closure.inputs.len() == 1)
        else {
            return error(expr, "an array of words is written `|k| ..`");
        };
        check_free(scope, &index.ident)?;
        let mut scope = scope.clone();
        (0..size)
            .map(|k| {
                scope.insert(index.ident.to_string(), Value::Int(k as i64));
                word(&closure.body, &scope)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    /// A machine of one table with these columns and statements.
    fn table(columns: &str, body: &str) -> String {
        machine(&format!(
            "table t = 0 from trace.t as Op::T {{ .. }} {{ columns {{ {columns} }} {body} }}"
        ))
    }

    fn machine(items: &str) -> String {
        format!(
            "bus 8; relation state(pc) = 0; relation memory(address, count, value) = 1;
             relation other(pc) = 4; constraints = 3; shared {{ carrier over t * 4; }}
             inline fn double(x) {{ return x * x; }} {items}"
        )
    }

    fn message(source: &str) -> String {
        syn::parse_str::<ast::Machine>(source)
            .and_then(|machine| lower(&machine))
            .err()
            .map_or_else(|| "accepted".to_string(), |error| error.to_string())
    }

    const STEP: &str = "emit state(g * pc); consume state(pc);";

    #[rstest]
    #[case::supported("mem[0..2] = [low, high, zero]", "accepted")]
    #[case::unknown("absent[0..2] = [low, high, zero]", "shared memory column")]
    #[case::other_extent("words[0..2] = [low, high, zero]", "single-slot memory limbs")]
    #[case::width("pair[0..2] = [low, high, zero]", "single-slot memory limbs")]
    #[case::other_cells("mem[1..3] = [low, high, zero]", "cells 0..2")]
    #[case::reordered("mem[0..2] = [high, low, zero]", "guest expects")]
    #[case::missing_zero("mem[0..2] = [low, high]", "guest expects")]
    #[case::duplicate("mem[0..2] = [low, low, zero]", "guest expects")]
    fn public_input_binding(#[case] binding: &str, #[case] expected: &str) {
        let source = machine(&format!(
            "shared {{ mem: [3] over memory; pair: [2] over memory; words: [3] over bytecode; }}
             public_input {binding};"
        ));
        assert!(message(&source).contains(expected));
    }

    #[rstest]
    #[case::address("pc[0]", "0..=0", "one bare operand")]
    #[case::count("c[0]", "0..=0", "one bare operand")]
    #[case::missing("other[0]", "0..=0", "scalar column")]
    #[case::empty("a[2..2]", "0..=0", "nonempty selection")]
    #[case::past_word("a[64]", "0..=0", "nonempty selection")]
    #[case::overlap("a[1..3], a[2]", "0..=1", "counts a bit twice")]
    #[case::impossible("a[0]", "2..=2", "nontrivial range")]
    #[case::reversed("a[0]", "1..=0", "nontrivial range")]
    #[case::tautology("a[0]", "0..=1", "nontrivial range")]
    #[case::top_bit("a[63]", "1..=1", "accepted")]
    fn program_condition(#[case] bits: &str, #[case] bounds: &str, #[case] expected: &str) {
        let source = format!(
            "bus 8; relation code(pc, count, opcode, ..) = 2; constraints = 3;
             boundary bytecode {{ emit code(index, 1, program); consume code(index, 1, program); }}
             table t = 0 from trace.t as Op::T {{ .. }} {{
                 columns {{ pc = p; c: count = p; a = p; }}
                 program ones({bits}) in {bounds}; access(c) code(pc, tag, a);
             }}"
        );
        assert!(message(&source).contains(expected));
    }

    #[rstest]
    #[case::degree("pc = p; a = p;", "constrain a * a * pc;", "degree at most 2")]
    #[case::degree_in_a_function("pc = p; a = p;", "constrain double(a) * pc;", "degree at most 2")]
    #[case::integer("pc = p;", "constrain pc + 2;", "2 is not a field constant")]
    #[case::unread("pc = p; a = p;", "", "no tuple reads `a`")]
    #[case::uncounted("pc = p; c: count = p;", "constrain c;", "no access counts in `c`")]
    #[case::plain_count(
        "pc = p; c = p;",
        "access(c) memory(pc, 0);",
        "counts in a `count` column"
    )]
    #[case::shared_count(
        "pc = p; c: count = p;",
        "access(c) memory(pc, 0); access(c) memory(pc, 1);",
        "serves one access"
    )]
    #[case::gate_degree(
        "pc = p; c: count = p;",
        "access(c, pc * pc) memory(pc, 0);",
        "a gate has degree at most 1"
    )]
    #[case::raw_memory("pc = p;", "emit memory(pc, 1, 0);", "reached by `access`")]
    #[case::uncounted_relation("pc = p; c: count = p;", "access(c) state(pc);", "no `count` field")]
    #[case::arity(
        "pc = p; c: count = p;",
        "access(c) memory(pc, 0, 0);",
        "has 3 fields, found 4"
    )]
    #[case::unpaired("pc = p;", "emit other(pc);", "as many tuples as it consumes")]
    #[case::mispaired(
        "pc = p;",
        "emit other(pc); consume state(pc);",
        "matches the i-th emit's relation"
    )]
    #[case::weight("pc = p;", "emit(pc) other(pc);", "flows once per row")]
    #[case::hint("pc = p;", "hint h = pc;", "goes in `columns`")]
    #[case::undeclared("pc = p;", "constrain nothing;", "`nothing` is not declared")]
    #[case::index("pc = p; a: [2] = p;", "constrain a[2];", "outside the array's 2")]
    #[case::word(
        "pc = p;",
        "constrain word(bits(pc, 0..8));",
        "no column carries this word"
    )]
    #[case::shift(
        "pc = p; virtual v = bits(pc, 0..8) + bits(pc, 8..16) << 8;",
        "",
        "parenthesize the shift"
    )]
    #[case::overlap(
        "pc = p; virtual v = bits(pc, 0..8) + bits(pc, 8..16);",
        "",
        "two runs of bits overlap"
    )]
    #[case::same_word(
        "pc = p; virtual v = bits(pc, 0..8); virtual w = bits(pc, 0..8);",
        "",
        "another virtual column"
    )]
    #[case::slot_twice(
        "pc in carrier[0] = p; a in carrier[0] = p;",
        "constrain a;",
        "ride slot 0"
    )]
    #[case::slot_outside("pc in carrier[4] = p;", "", "too few slots")]
    #[case::partial_ride("in carrier[1..] { pc = p; a = p; }", "constrain a;", "end at slot 3")]
    #[case::duplicate("pc = p; pc = p;", "", "`pc` is taken")]
    #[case::loop_scope(
        "pc = p;",
        "for i in 0..1 { let a = pc; } constrain a;",
        "`a` is not declared"
    )]
    #[case::equal_sides("pc = p;", "assert pc == pc;", "always zero")]
    #[case::builtin("pc = p; bits = p;", "", "a name of the language")]
    fn a_table_is_rejected(#[case] columns: &str, #[case] body: &str, #[case] expected: &str) {
        let message = message(&table(columns, &format!("{STEP} {body}")));
        assert!(message.contains(expected), "{message}");
    }

    #[rstest]
    #[case::separator("relation twin(pc) = 1;", "its own name and separator")]
    #[case::constraint_separator("relation twin(pc) = 3;", "its own name and separator")]
    #[case::opcode(
        "table t = 1 from trace.t as Op::T { .. } { columns { } }",
        "in opcode order"
    )]
    #[case::open_boundary("boundary one { emit state(1); }", "emits one tuple and consumes one")]
    #[case::crossed_boundary(
        "boundary one { emit state(1); consume other(1); }",
        "share their relation"
    )]
    #[case::constant_twice("const A = 1; const A = 2;", "`A` is taken")]
    #[case::constant_in_a_boundary(
        "const index = 1; boundary one { emit state(index); consume state(1); }",
        "`index` is taken"
    )]
    fn a_machine_is_rejected(#[case] items: &str, #[case] expected: &str) {
        let message = message(&machine(items));
        assert!(message.contains(expected), "{message}");
    }

    #[rstest]
    #[case::other_boundary(
        "shared { x over bytecode; } boundary memory { emit state(x); consume state(1); }",
        "`x` is not declared"
    )]
    #[case::slots_in_a_boundary(
        "shared { x over memory * 2; } boundary memory { emit state(x); consume state(1); }",
        "`x` is not declared"
    )]
    fn a_shared_column_is_rejected(#[case] items: &str, #[case] expected: &str) {
        let message = message(&format!(
            "bus 8; relation state(pc) = 0; constraints = 3; {items}"
        ));
        assert!(message.contains(expected), "{message}");
    }

    #[test]
    fn an_iteration_has_its_own_names() {
        let body = "for i in 0..2 { let a = pc; emit other(a); consume other(a); }";
        let source = table("pc = p;", &format!("{STEP} {body} {body}"));
        assert_eq!(message(&source), "accepted");
    }

    #[test]
    fn a_whole_table_is_accepted() {
        let source = table(
            "pc = p; c: count = p; f = p; virtual low = bits(f, 0..8);",
            &format!("{STEP} access(c, f) memory(pc, word(bits(f, 0..8)));"),
        );
        assert_eq!(message(&source), "accepted");
    }

    #[test]
    fn a_loop_index_does_not_outlive_its_loop() {
        // `i` is local column 1: after the loop, `i + pc` still reads it.
        let source = table(
            "pc = p; i = p;",
            &format!("{STEP} constrain i * pc; for i in 0..1 {{ }} constrain i + pc;"),
        );
        let lowered = syn::parse_str::<ast::Machine>(&source).and_then(|machine| lower(&machine));
        let reads_the_column = lowered.map_or(true, |machine| {
            let constraints = machine.tables[0].push.last().expect("the constraints");
            constraints[2].0.contains_key(&vec![1])
        });
        assert!(reads_the_column, "`i + pc` reads the loop's last index");
    }

    #[rstest]
    #[case::sum("pc = p; c = p;", "constrain c * pc; constrain sum(c, 0..1, pc);")]
    #[case::map(
        "pc = p; c = p;",
        "constrain c * pc; let all = map(c, 0..2, pc); constrain all[0];"
    )]
    #[case::for_loop("pc = p; c = p;", "constrain c * pc; for c in 0..2 { constrain pc; }")]
    #[case::word_index(
        "pc = p; k = p; virtual bit: [2] = |k| bits(pc, k..k + 1);",
        "constrain k * pc;"
    )]
    #[case::let_binding("pc = p; c = p;", "constrain c * pc; let c = pc; constrain c;")]
    fn a_column_keeps_its_name(#[case] columns: &str, #[case] body: &str) {
        let message = message(&table(columns, &format!("{STEP} {body}")));
        assert_ne!(message, "accepted");
    }

    #[test]
    fn a_function_names_each_parameter_once() {
        let message = message(&machine("inline fn second(x, x) { return x; }"));
        assert_ne!(message, "accepted");
    }

    #[rstest]
    #[case::sum("const BIG = 9223372036854775807 + 1;")]
    #[case::difference("const LOW = 0 - 9223372036854775807 - 2;")]
    #[case::negation("const BACK = -(0 - 9223372036854775807 - 1);")]
    fn a_static_integer_does_not_wrap(#[case] constant: &str) {
        let outcome = std::panic::catch_unwind(|| message(&machine(constant)));
        assert!(matches!(outcome, Ok(message) if message != "accepted"));
    }

    #[test]
    fn a_column_rides_a_shared_column_of_its_own_table() {
        // `elsewhere` has the memory's rows, not table `t`'s.
        let source = "bus 8; relation state(pc) = 0; constraints = 3;
            shared { elsewhere over memory; }
            table t = 0 from trace.t as Op::T { .. } {
                columns { pc in elsewhere[0] = p; }
                emit state(g * pc);
                consume state(pc);
            }";
        assert_ne!(message(source), "accepted");
    }

    #[test]
    fn a_table_rides_two_shared_columns() {
        let source = "bus 8; relation state(pc) = 0; constraints = 3;
            shared { states over t; others over t; }
            table t = 0 from trace.t as Op::T { .. } {
                columns { pc in states[0] = p; next in others[0] = p; }
                emit state(next);
                consume state(pc);
            }";
        let machine = syn::parse_str::<ast::Machine>(source).and_then(|machine| lower(&machine));
        let kinds: Vec<Kind> = machine
            .map(|machine| machine.tables[0].columns.iter().map(|c| c.kind).collect())
            .unwrap_or_default();
        assert_eq!(kinds, [0, 1].map(|carrier| Kind::Slot { carrier, slot: 0 }));
    }

    #[test]
    fn a_shared_column_holds_a_slot() {
        let source =
            "bus 8; relation state(pc) = 0; constraints = 3; shared { empty over rows * 0; }";
        assert_ne!(message(source), "accepted");
    }

    #[test]
    fn a_permutation_is_one_the_proof_system_reduces() {
        let source = "bus 8; relation state(pc) = 0; constraints = 3;
            shared { states over t * 32; }
            table t = 0 from trace.t as Op::T { .. } {
                columns {
                    pc = p;
                    lane: [25] in states[0] = p;
                    permute output = sha3(lane);
                    virtual mixed = bits(output[0], 0..64);
                }
                emit state(g * pc);
                consume state(pc);
                constrain mixed + sum(l, 0..25, lane[l]);
            }";
        assert_ne!(message(source), "accepted");
    }

    #[rstest]
    #[case::cancelled("constrain pc + pc;")]
    #[case::literal("constrain 0;")]
    fn a_constraint_constrains_something(#[case] body: &str) {
        let message = message(&table("pc = p;", &format!("{STEP} {body}")));
        assert_ne!(message, "accepted");
    }

    #[test]
    fn a_count_is_a_relations_second_field() {
        let message = message(&machine("relation log(count, value) = 5;"));
        assert_ne!(message, "accepted");
    }
}

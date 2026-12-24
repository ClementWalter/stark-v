//! Keep AIR design in the machine declaration and protocol code in the pinned checkout.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rstest::rstest;
use syn::visit::{self, Visit};
use syn::{Expr, ItemConst, ItemFn, ItemImpl, Macro};

const PIN: &str = "9c35d8392099d4938c52b251a8bbc575d64e11db";

const PACKAGES: &[(&str, &str)] = &[
    ("aggregation", "crates/aggregation"),
    ("verifier", "crates/verifier"),
    ("lean_vm_core", "crates/prover/lean_vm_core"),
];
const REFERENCE: &str = "reference";
const CONFORMANCE: &str = "crates/conformance/Cargo.toml";

// Every exception to the one-to-one mapping to the pinned source needs a reason.
const MACHINE: &str = "verifier/src/machine.rs";
const OWNERS: &[(&str, &str)] = &[
    ("aggregation/src/guest.rs", "Compile the rendered guest source"),
    (MACHINE, "Forward one machine declaration to both backends"),
    ("verifier/src/layout.rs", "Declare tables and derive protocol layout"),
    ("verifier/src/bus.rs", "Evaluate declared boundary tuples"),
    (
        "verifier/src/bytecode.rs",
        "Derive instruction slots from the declared bytecode fetches",
    ),
    ("verifier/src/keccak.rs", "Derive virtual words from the declaration"),
    (
        "verifier/src/ring_switch.rs",
        "Switch every declared carrier's opening by one map",
    ),
    (
        "verifier/src/lib.rs",
        "Reduce the declared words and bind the declared public cells",
    ),
    (
        "lean_vm_core/src/cpu/tests.rs",
        "Exercise the pinned executor with its own declaration",
    ),
    ("lean_vm_core/src/tables.rs", "Fill the declared columns"),
    (
        "lean_vm_core/src/cpu/mod.rs",
        "Read column positions and widths from the generated schema",
    ),
    (
        "lean_vm_core/src/tables/fill.rs",
        "Project declared column sources into witness storage",
    ),
    (
        "lean_vm_core/src/cpu/forged.rs",
        "Test verifier rejection of invalid inputs in a test-only CPU module",
    ),
    (
        "lean_vm_core/src/cpu/forged/proof.rs",
        "Prove a claimed execution of any declared machine, in that test module",
    ),
    (
        "lean_vm_core/src/cpu/layout.rs",
        "Instantiate the declared boundary blocks",
    ),
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git").current_dir(path).args(args).output().unwrap();
    if !output.status.success() {
        panic!("{}", String::from_utf8_lossy(&output.stderr));
    }
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn reference_is_pristine() {
    let path = root().join(REFERENCE);
    assert_eq!(
        (
            git(&path, &["rev-parse", "HEAD"]),
            git(&path, &["status", "--porcelain"])
        ),
        (PIN.to_owned(), String::new()),
    );
}

/// One rule forwards one token tree to either backend, without matching on the backend's name.
fn forwarding_rule(input: syn::parse::ParseStream) -> syn::Result<()> {
    use syn::{Ident, Token, braced, parenthesized};

    let matcher;
    parenthesized!(matcher in input);
    matcher.parse::<Token![$]>()?;
    let argument = matcher.parse::<Ident>()?;
    matcher.parse::<Token![:]>()?;
    if matcher.parse::<Ident>()? != "path" || !matcher.is_empty() {
        return Err(matcher.error("expected a single backend path"));
    }
    input.parse::<Token![=>]>()?;
    let expansion;
    braced!(expansion in input);
    expansion.parse::<Token![$]>()?;
    if expansion.parse::<Ident>()? != argument {
        return Err(expansion.error("expected the supplied backend"));
    }
    expansion.parse::<Token![!]>()?;
    let body;
    braced!(body in expansion);
    if body.is_empty() {
        return Err(body.error("missing declaration"));
    }
    while !body.is_empty() {
        body.step(|cursor| {
            let (token, rest) = cursor
                .token_tree()
                .ok_or_else(|| cursor.error("expected declaration"))?;
            if token.to_string().contains('$') {
                return Err(cursor.error("the declaration must be independent of the backend"));
            }
            Ok(((), rest))
        })?;
    }
    expansion.parse::<Option<Token![;]>>()?;
    input.parse::<Option<Token![;]>>()?;
    if !input.is_empty() || !expansion.is_empty() {
        return Err(input.error("only one declaration is allowed"));
    }
    Ok(())
}

fn is_single_machine(file: &syn::File) -> bool {
    matches!(&file.items[..], [syn::Item::Macro(item)]
        if item.ident.as_ref().is_some_and(|id| id == "machine")
            && item.mac.path.is_ident("macro_rules")
            && item.mac.parse_body_with(forwarding_rule).is_ok())
}

#[derive(Default)]
struct Inspection {
    calls: [usize; 2],
    adapters: [usize; 2],
    layout: bool,
    converting: bool,
    prover: bool,
    violations: Vec<String>,
    tables: bool,
    boundary: bool,
}

impl Inspection {
    fn inspect(&mut self, path: &str, source: &str) {
        let file = syn::parse_file(source).unwrap();
        if path == MACHINE {
            if !is_single_machine(&file) {
                self.violations.push("expected one forwarding machine macro".into());
            }
            return;
        }
        self.layout = path == "verifier/src/layout.rs";
        self.prover = path.starts_with("lean_vm_core/");
        self.tables = path.ends_with("/tables.rs") || path.ends_with("/tables/expansion.rs");
        self.boundary = path.ends_with("/bus.rs") || path.ends_with("/cpu/layout.rs");
        self.visit_file(&file);
    }

    fn identifier(&mut self, name: &str) {
        if self.boundary && name.starts_with("SEP_") {
            self.violations.push(format!("handwritten boundary {name}"));
        }
    }
}

fn path_is(path: &syn::Path, namespace: &str, name: &str) -> bool {
    path.segments.len() == 2 && path.segments[0].ident == namespace && path.segments[1].ident == name
}

// The only table literals are in the conversion from generated constants to runtime forms.
fn takes_declared_table(item: &ItemFn) -> bool {
    item.sig.inputs.len() == 1
        && matches!(item.sig.inputs.first(), Some(syn::FnArg::Typed(arg))
            if matches!(&*arg.ty, syn::Type::Reference(r)
                if matches!(&*r.elem, syn::Type::Path(p) if path_is(&p.path, "machine", "Table"))))
}

impl<'ast> Visit<'ast> for Inspection {
    fn visit_ident(&mut self, id: &'ast syn::Ident) {
        self.identifier(&id.to_string());
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if (item.ident == "forged" || item.ident == "tests")
            && !item.attrs.iter().any(|attr| {
                attr.path().is_ident("cfg") && attr.parse_args::<syn::Ident>().is_ok_and(|flag| flag == "test")
            })
        {
            self.violations.push("test module reachable in production".into());
        }
        for attr in item.attrs.iter().filter(|a| a.path().is_ident("path")) {
            if self.layout
                && let syn::Meta::NameValue(path) = &attr.meta
                && let Expr::Lit(literal) = &path.value
                && let syn::Lit::Str(file) = &literal.lit
                && matches!(
                    (item.ident.to_string().as_str(), file.value().as_str()),
                    ("declaration", "machine.rs") | ("keccak_model", "../tests/support/keccak_model.rs")
                )
            {
                continue;
            }
            self.violations.push(format!("redirected source for {}", item.ident));
        }
        visit::visit_item_mod(self, item);
    }

    fn visit_item_impl(&mut self, item: &'ast ItemImpl) {
        if let Some((_, path, _)) = &item.trait_
            && path.segments.last().is_some_and(|s| s.ident == "Table")
        {
            self.violations.push("handwritten Table implementation".into());
        }
        visit::visit_item_impl(self, item);
    }

    fn visit_item_fn(&mut self, item: &'ast ItemFn) {
        let name = item.sig.ident.to_string();
        if name.starts_with("flushes_")
            || matches!(
                name.as_str(),
                "layout_limb"
                    | "keccak_columns"
                    | "value_column"
                    | "keccak_limb_terms"
                    | "keccak_slot_limbs"
                    | "keccak_place_limb"
                    | "value_word"
                    | "window_word"
            )
        {
            self.violations.push(format!("handwritten table function {name}"));
        }
        let previous = self.converting;
        self.converting = self.layout && name == "table" && takes_declared_table(item);
        visit::visit_item_fn(self, item);
        self.converting = previous;
    }

    fn visit_expr_struct(&mut self, item: &'ast syn::ExprStruct) {
        if let Some(segment) = item.path.segments.last()
            && matches!(segment.ident.to_string().as_str(), "Table" | "Flushes")
        {
            let index = usize::from(segment.ident == "Flushes");
            if self.converting && self.adapters[index] == 0 {
                self.adapters[index] += 1;
            } else {
                self.violations.push(format!("handwritten {} literal", segment.ident));
            }
        }
        visit::visit_expr_struct(self, item);
    }

    fn visit_expr_call(&mut self, item: &'ast syn::ExprCall) {
        if let Expr::Path(function) = &*item.func
            && (function.path.is_ident("slot") || function.path.is_ident("zero_from"))
            && matches!(item.args.first(), Some(Expr::Lit(_)))
        {
            self.violations.push("handwritten bytecode position".into());
        }
        visit::visit_expr_call(self, item);
    }

    fn visit_expr_method_call(&mut self, item: &'ast syn::ExprMethodCall) {
        if matches!(
            item.method.to_string().as_str(),
            "pair" | "memory_cols" | "memory_if_any" | "state_step" | "state_derived" | "counted"
        ) {
            self.violations.push(format!("handwritten flush {}", item.method));
        }
        visit::visit_expr_method_call(self, item);
    }

    fn visit_item_const(&mut self, item: &'ast ItemConst) {
        let name = item.ident.to_string();
        if name.ends_with("_COLUMNS") && matches!(&*item.expr, Expr::Reference(_) | Expr::Array(_))
            || matches!(
                name.as_str(),
                "KECCAK_HEAD" | "TOWER_LANES" | "WINDOW_OFFSETS" | "VALUE_WORDS"
            )
        {
            self.violations.push(format!("handwritten lookup {name}"));
        }
        let geometry = self.tables && name != "RUN"
            || matches!(name.as_str(), "TABLE_WIDTHS" | "GLOBAL_COLUMN_BASES" | "N_COLUMNS")
            || name.ends_with("_SLOT")
            || name.ends_with("_COL")
            || name.ends_with("_WIDTH");
        if geometry && matches!(&*item.expr, Expr::Lit(_) | Expr::Array(_)) {
            self.violations.push(format!("handwritten column constant {name}"));
        }
        visit::visit_item_const(self, item);
    }

    fn visit_item_static(&mut self, item: &'ast syn::ItemStatic) {
        if matches!(
            item.ident.to_string().as_str(),
            "WINDOWS" | "INPUT_WINDOWS" | "OUTPUT_WINDOWS"
        ) && !matches!(&*item.expr, Expr::Call(call)
                if matches!(&*call.func, Expr::Path(p) if path_is(&p.path, "WordWindows", "declared")))
        {
            self.violations.push(format!("handwritten window table {}", item.ident));
        }
        visit::visit_item_static(self, item);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        if matches!(
            item.sig.ident.to_string().as_str(),
            "pair"
                | "state_step"
                | "state_derived"
                | "memory"
                | "bytecode"
                | "memory_cols"
                | "memory_if_any"
                | "counted"
                | "constraints"
        ) {
            self.violations
                .push(format!("handwritten flush helper {}", item.sig.ident));
        }
        visit::visit_impl_item_fn(self, item);
    }

    fn visit_macro(&mut self, item: &'ast Macro) {
        let name = item.path.segments.last().unwrap().ident.to_string();
        match name.as_str() {
            "machine" => {
                let index = usize::from(self.prover);
                let expected = ["define_binary_air", "define_binary_fill"][index];
                if item
                    .parse_body::<syn::Path>()
                    .is_ok_and(|path| path.segments.last().is_some_and(|segment| segment.ident == expected))
                {
                    self.calls[index] += 1;
                } else {
                    self.violations.push(format!("expected {expected} backend"));
                }
            }
            "define_binary_air" | "define_binary_fill" => self.violations.push(format!("direct {name}!")),
            "include" | "macro_rules" => self.violations.push(format!("opaque source in {name}!")),
            _ => {
                // syn treats macro arguments as opaque, including vec![...] boundary tuples.
                for token in item
                    .tokens
                    .to_string()
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                {
                    self.identifier(token);
                }
            }
        }
        visit::visit_macro(self, item);
    }
}

fn allowed_file(path: &str, linked: bool) -> bool {
    let owned = OWNERS.iter().any(|&(name, reason)| name == path && !reason.is_empty());
    owned != linked
}

fn walk(path: &Path, visitor: &mut impl FnMut(&Path)) {
    for entry in fs::read_dir(path).unwrap() {
        let entry = entry.unwrap();
        let child = entry.path();
        if entry.file_type().unwrap().is_dir() {
            walk(&child, visitor);
        } else {
            visitor(&child);
        }
    }
}

#[test]
fn one_declaration_owns_the_air() {
    let workspace = root();
    let crates = workspace.join("crates");
    let mut inspection = Inspection::default();
    let mut missing: Vec<_> = OWNERS.iter().map(|&(name, _)| name).collect();
    for &(name, upstream) in PACKAGES {
        let package = crates.join(name);
        let reference = workspace.join(REFERENCE).join(upstream);
        let src = package.join("src");
        for candidate in [&package, &src] {
            if candidate.is_symlink() {
                inspection
                    .violations
                    .push(format!("linked package directory {candidate:?}"));
            }
        }
        walk(&src, &mut |file| {
            let path = file.strip_prefix(&crates).unwrap().to_str().unwrap();
            missing.retain(|&owner| owner != path);
            if !allowed_file(path, file.is_symlink()) {
                inspection.violations.push(format!("wrong source owner for {path}"));
            } else if file.is_symlink() {
                let target = reference.join(file.strip_prefix(&package).unwrap());
                if !target.is_file() || target.is_symlink() || file.canonicalize().unwrap() != target {
                    inspection.violations.push(format!("wrong link target for {path}"));
                }
            } else {
                inspection.inspect(path, &fs::read_to_string(file).unwrap());
            }
        });
    }
    assert_eq!(
        (inspection.violations, inspection.calls, missing),
        (Vec::<String>::new(), [1, 1], Vec::<&str>::new())
    );
}

#[rstest]
#[case::implementation("impl Table for Xor {}")]
#[case::qualified_impl("impl crate::tables::Table for MyTable {}")]
#[case::constructor("fn other() { let t = Table { opcode: 1 }; }")]
#[case::flushes("fn other() { let f = Flushes { push, pull }; }")]
#[case::pair("fn other() { flushes.pair(a,b); }")]
#[case::per_instruction("fn flushes_other() {}")]
#[case::column("mod arith { pub const RA: usize = 11; }")]
#[case::width("mod keccakt { const N: usize = 42; }")]
#[case::slot("fn code() { slot(3); }")]
#[case::suffix("fn code() { zero_from(7); }")]
#[case::window("static INPUT_WINDOWS: [usize; 1] = [4];")]
#[case::all_windows("static WINDOWS: [usize; 1] = [4];")]
#[case::names("const SET_COLUMNS: &[&str] = &[\"o\"];")]
#[case::product("const TOWER_LANES: [usize; 2] = [0, 1];")]
#[case::helper("impl Flushes { fn state_step() {} }")]
#[case::direct("define_binary_air! {}")]
#[case::wrong_backend("machine!(define_binary_air);")]
#[case::production("mod forged;")]
#[case::redirected("#[path = \"../reference/layout.rs\"] mod old;")]
#[case::wrapped("macro_rules! hidden { () => {} }")]
#[case::include("include!(\"other.rs\");")]
fn rejects_second_definition(#[case] source: &str) {
    let mut inspection = Inspection::default();
    inspection.inspect("lean_vm_core/src/tables.rs", source);
    assert!(!inspection.violations.is_empty());
}

#[rstest]
#[case::no_input("fn table() { Table { opcode: 1 }; }")]
#[case::second("fn table(t: &machine::Table) { Table { opcode: t.opcode }; Table { opcode: 1 }; }")]
#[case::other_name("fn second(t: &machine::Table) { Table { opcode: t.opcode }; }")]
fn rejects_second_table_converter(#[case] source: &str) {
    let mut inspection = Inspection::default();
    inspection.inspect("verifier/src/layout.rs", source);
    assert!(!inspection.violations.is_empty());
}

#[rstest]
#[case::native("verifier/src/bus.rs", "fn b(){ let t = [SEP_STATE, pc, fp]; }")]
#[case::prover("lean_vm_core/src/cpu/layout.rs", "fn b(){ vec![Const(SEP_MEM), Index]; }")]
fn rejects_handwritten_boundary(#[case] path: &str, #[case] source: &str) {
    let mut inspection = Inspection::default();
    inspection.inspect(path, source);
    assert!(!inspection.violations.is_empty());
}

#[rstest]
#[case::duplicate("macro_rules! machine { ($b:path) => { $b!{x} }; ($c:path) => { $c!{y} } }")]
#[case::separate("macro_rules! machine { ($b:path) => { $b!{x} $b!{y} } }")]
#[case::specialized("macro_rules! machine { (air) => { x!{a} } }")]
#[case::other_item("macro_rules! machine { ($b:path) => { $b!{x} } } fn second() {}")]
fn rejects_duplicate_declaration(#[case] source: &str) {
    assert!(!is_single_machine(&syn::parse_file(source).unwrap()));
}

#[test]
fn accepts_single_declaration() {
    let source = "macro_rules! machine { ($b:path) => { $b!{table xor {}} }; }";
    assert!(is_single_machine(&syn::parse_file(source).unwrap()));
}

#[rstest]
#[case::new_source("verifier/src/other.rs", false)]
#[case::reference_owner("verifier/src/layout.rs", true)]
fn rejects_wrong_owner(#[case] path: &str, #[case] linked: bool) {
    assert!(!allowed_file(path, linked));
}

fn dependency_errors(
    document: &toml::Value,
    base: &Path,
    shared: &toml::Value,
    dev_allowed: bool,
    errors: &mut Vec<String>,
) {
    let Some(table) = document.as_table() else { return };
    for (section, value) in table {
        if section == "workspace" {
            continue;
        }
        if !matches!(
            section.as_str(),
            "dependencies" | "build-dependencies" | "dev-dependencies"
        ) {
            dependency_errors(value, base, shared, dev_allowed, errors);
            continue;
        }
        for (alias, spec) in value.as_table().unwrap() {
            let workspace = root();
            let (base, spec) = if spec.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                (workspace.as_path(), &shared[alias.as_str()])
            } else {
                (base, spec)
            };
            let package = spec.get("package").and_then(toml::Value::as_str).unwrap_or(alias);
            let path = spec.get("path").and_then(toml::Value::as_str).unwrap_or("");
            if path.split('/').any(|p| p == REFERENCE) {
                if !dev_allowed || section != "dev-dependencies" {
                    errors.push(format!("reference dependency {alias} in {section}"));
                }
            } else if PACKAGES.iter().any(|&(local, _)| package == local)
                && base.join(path).canonicalize().ok() != Some(root().join("crates").join(package))
            {
                errors.push(format!("nonlocal AIR dependency {alias} in {section}"));
            }
        }
    }
}

#[test]
fn reference_dependencies_are_test_only() {
    let workspace = root();
    let manifest = workspace.join("Cargo.toml");
    let config: toml::Value = toml::from_str(&fs::read_to_string(&manifest).unwrap()).unwrap();
    let shared = &config["workspace"]["dependencies"];
    let mut manifests = vec![manifest];
    let runner = workspace.join("conformance/Cargo.toml");
    if runner.is_file() {
        manifests.push(runner);
    }
    walk(&workspace.join("crates"), &mut |file| {
        if file.ends_with("Cargo.toml") {
            manifests.push(file.to_owned());
        }
    });
    let mut errors = Vec::new();
    let patch = &config["patch"]["https://github.com/leanEthereum/leanVM"];
    for &(package, _) in PACKAGES {
        let path = patch[package]["path"].as_str().unwrap();
        if workspace.join(path).canonicalize().unwrap() != workspace.join("crates").join(package) {
            errors.push(format!("missing local patch for {package}"));
        }
    }
    for (name, spec) in shared.as_table().unwrap() {
        if spec.get("git").and_then(toml::Value::as_str) == Some("https://github.com/leanEthereum/leanVM")
            && spec.get("rev").and_then(toml::Value::as_str) != Some(PIN)
        {
            errors.push(format!("unpinned dependency {name}"));
        }
    }
    for manifest in manifests {
        let document = toml::from_str(&fs::read_to_string(&manifest).unwrap()).unwrap();
        let conformance = manifest == workspace.join(CONFORMANCE);
        dependency_errors(&document, manifest.parent().unwrap(), shared, conformance, &mut errors);
    }
    assert_eq!(errors, Vec::<String>::new());
}

#[rstest]
#[case::inherited("[dependencies]\nref_verifier.workspace = true")]
#[case::alternate_path("[dependencies]\nverifier = { path='../other/verifier' }")]
#[case::aliased("[dependencies]\nother = { package='verifier', path='../reference/crates/verifier' }")]
#[case::target("[target.'cfg(unix)'.dependencies]\nverifier = { git='https://invalid.example' }")]
#[case::build("[build-dependencies]\nlean_vm_core = '0.1'")]
#[case::outside_tests("[dev-dependencies]\nverifier = { path='../../reference/crates/verifier' }")]
fn rejects_reference_dependencies(#[case] source: &str) {
    let mut errors = Vec::new();
    let shared = toml::from_str("ref_verifier = { package='verifier', path='reference/crates/verifier' }").unwrap();
    dependency_errors(&toml::from_str(source).unwrap(), &root(), &shared, false, &mut errors);
    assert!(!errors.is_empty());
}

#[rstest]
#[case::bytecode("crates/verifier/src/bytecode.rs")]
#[case::layout("crates/verifier/src/layout.rs")]
#[case::tables("crates/prover/lean_vm_core/src/tables.rs")]
#[case::native("crates/verifier/src/bus.rs")]
#[case::prover("crates/prover/lean_vm_core/src/cpu/layout.rs")]
fn rejects_handwritten_reference_sources(#[case] source: &str) {
    let path = root().join(REFERENCE).join(source);
    let mut inspection = Inspection::default();
    inspection.inspect(source, &fs::read_to_string(path).unwrap());
    assert!(!inspection.violations.is_empty());
}

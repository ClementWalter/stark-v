//! Both VM verifiers must combine tuples inside the shared boundary visitor.
//!
//! Every crate is scanned except `stwo-macros`, whose templates write the
//! lookups of the declared tables.

use std::fs;
use std::path::{Path, PathBuf};

use syn::buffer::{Cursor, TokenBuffer};
use syn::visit_mut::{self, VisitMut};
use syn::{Attribute, Expr, ExprCall, ExprMethodCall, Item, ItemMod, Macro, Member};

#[derive(Debug, Default)]
struct BoundaryCalls {
    visitors: usize,
    /// Relation of each tuple combined outside the visitor.
    independent_terms: Vec<String>,
}

fn is_test_only(attributes: &[Attribute]) -> bool {
    attributes.iter().any(|attribute| {
        attribute.path().is_ident("cfg")
            && attribute
                .parse_args::<syn::Path>()
                .is_ok_and(|condition| condition.is_ident("test"))
    })
}

/// Last name of the expression that holds the relation.
fn relation_name(expression: &Expr) -> String {
    match expression {
        Expr::Field(field) => match &field.member {
            Member::Named(name) => name.to_string(),
            Member::Unnamed(index) => index.index.to_string(),
        },
        Expr::Path(path) => path.path.segments.last().unwrap().ident.to_string(),
        Expr::Reference(reference) => relation_name(&reference.expr),
        Expr::Paren(inner) => relation_name(&inner.expr),
        _ => "expression".to_owned(),
    }
}

impl BoundaryCalls {
    /// Macro arguments are tokens: find the calls that the syntax visitor finds.
    fn visit_tokens(&mut self, mut tokens: Cursor<'_>) {
        let mut previous = [String::new(), String::new()];
        while let Some((tree, next)) = tokens.token_tree() {
            let text = match tokens.ident() {
                Some((name, _)) => name.to_string(),
                None if tokens.any_group().is_some() => "expression".to_owned(),
                None => tree.to_string(),
            };
            let is_call = next.any_group().is_some();
            if is_call && text == "visit_public_terms" {
                self.visitors += 1;
                // The arguments hold the visitor's callback.
                let (_, rest) = next.token_tree().expect("call arguments");
                previous = [String::new(), String::new()];
                tokens = rest;
                continue;
            }
            if is_call && text == "add_public_term" {
                self.independent_terms.push(text.clone());
            }
            if is_call && text == "combine" && matches!(previous[1].as_str(), "." | ":") {
                self.independent_terms.push(previous[0].clone());
            }
            if let Some((body, _, _, _)) = tokens.any_group() {
                self.visit_tokens(body);
            }
            previous = [std::mem::take(&mut previous[1]), text];
            tokens = next;
        }
    }
}

impl VisitMut for BoundaryCalls {
    fn visit_item_mod_mut(&mut self, module: &mut ItemMod) {
        if !is_test_only(&module.attrs) {
            visit_mut::visit_item_mod_mut(self, module);
        }
    }

    fn visit_item_fn_mut(&mut self, function: &mut syn::ItemFn) {
        if !is_test_only(&function.attrs) {
            visit_mut::visit_item_fn_mut(self, function);
        }
    }

    fn visit_impl_item_fn_mut(&mut self, function: &mut syn::ImplItemFn) {
        if !is_test_only(&function.attrs) {
            visit_mut::visit_impl_item_fn_mut(self, function);
        }
    }

    fn visit_macro_mut(&mut self, call: &mut Macro) {
        let tokens = TokenBuffer::new2(call.tokens.clone());
        self.visit_tokens(tokens.begin());
    }

    fn visit_expr_call_mut(&mut self, call: &mut ExprCall) {
        if let Expr::Path(path) = &*call.func {
            let function = &path.path.segments.last().unwrap().ident;
            if function == "visit_public_terms" {
                self.visitors += 1;
                // The visitor's callback is the sole tuple consumer.
                return;
            }
            if function == "add_public_term" {
                self.independent_terms.push(function.to_string());
            }
            if function == "combine" {
                let relation = call.args.first().map_or("expression".into(), relation_name);
                self.independent_terms.push(relation);
            }
        }
        visit_mut::visit_expr_call_mut(self, call);
    }

    fn visit_expr_method_call_mut(&mut self, call: &mut ExprMethodCall) {
        if call.method == "combine" {
            self.independent_terms.push(relation_name(&call.receiver));
        }
        visit_mut::visit_expr_method_call_mut(self, call);
    }
}

/// Files that `source` declares as `#[cfg(test)] mod name;`.
fn test_only_files(path: &Path, source: &syn::File) -> Vec<PathBuf> {
    let directory = match path.file_stem().and_then(|stem| stem.to_str()) {
        Some("lib" | "main" | "mod") => path.parent().expect("source directory").to_owned(),
        _ => path.with_extension(""),
    };
    let modules = source.items.iter().filter_map(|item| match item {
        Item::Mod(module) if module.content.is_none() && is_test_only(&module.attrs) => {
            Some(module.ident.to_string())
        }
        _ => None,
    });
    modules
        .flat_map(|name| [directory.join(format!("{name}.rs")), directory.join(name)])
        .collect()
}

/// Production sources of every crate but `stwo-macros`, by path below `crates`.
fn production_calls() -> Vec<(String, BoundaryCalls)> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates directory");
    let mut pending = fs::read_dir(crates)
        .expect("read crates directory")
        .map(|entry| entry.expect("read crate entry").path())
        .filter(|path| !path.ends_with("stwo-macros"))
        .map(|path| path.join("src"))
        .filter(|path| path.is_dir())
        .collect::<Vec<_>>();
    let mut sources = Vec::new();
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory).expect("read source directory") {
            let path = entry.expect("read source entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let code = fs::read_to_string(&path).expect("read crate source");
                sources.push((path, syn::parse_file(&code).expect("valid Rust source")));
            }
        }
    }
    let skipped = sources
        .iter()
        .flat_map(|(path, source)| test_only_files(path, source))
        .collect::<Vec<_>>();
    sources.retain(|(path, _)| !skipped.iter().any(|skip| path.starts_with(skip)));
    sources
        .into_iter()
        .map(|(path, mut source)| {
            let mut calls = BoundaryCalls::default();
            calls.visit_file_mut(&mut source);
            let name = path.strip_prefix(crates).expect("source below crates");
            (name.to_string_lossy().into_owned(), calls)
        })
        .collect()
}

#[test]
fn each_vm_verifier_visits_the_public_terms_once() {
    let mut visits = production_calls()
        .into_iter()
        .filter(|(_, calls)| calls.visitors != 0)
        .map(|(path, calls)| (path, calls.visitors))
        .collect::<Vec<_>>();
    visits.sort();
    assert_eq!(
        visits,
        [
            ("prover/src/public_data.rs".to_owned(), 1),
            ("recursion/src/vm_public_logup_circuit.rs".to_owned(), 1),
        ]
    );
}

#[test]
fn no_other_source_combines_a_vm_public_tuple() {
    let mut terms = production_calls()
        .into_iter()
        .flat_map(|(path, calls)| {
            let relations = calls.independent_terms.into_iter();
            relations.map(move |relation| format!("{path}: {relation}"))
        })
        .collect::<Vec<_>>();
    terms.sort();
    // Both are recursion relations, which the VM boundary does not carry.
    let recursion_terms = [
        "recursion/src/statement_input_air.rs: statement_word",
        "recursion/src/verifier_circuit.rs: wire",
    ];
    assert_eq!(terms, recursion_terms);
}

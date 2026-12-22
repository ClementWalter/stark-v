//! Verifier-specific entry points must delegate to the common checked lowering.

use std::{fs, path::Path};

use syn::visit_mut::{self, VisitMut};
use syn::{Expr, ExprCall, ItemFn, ItemMod, ItemStruct, Stmt};

#[derive(Default)]
struct Inspection {
    duplicate: Vec<String>,
    entry_points: usize,
}

impl VisitMut for Inspection {
    fn visit_item_mod_mut(&mut self, module: &mut ItemMod) {
        if module.ident != "tests" {
            visit_mut::visit_item_mod_mut(self, module);
        }
    }

    fn visit_item_struct_mut(&mut self, item: &mut ItemStruct) {
        if item.ident == "TrackedBuilder" || item.ident.to_string().ends_with("InputBinding") {
            self.duplicate.push(item.ident.to_string());
        }
    }

    fn visit_item_fn_mut(&mut self, item: &mut ItemFn) {
        let name = item.sig.ident.to_string();
        if matches!(
            name.as_str(),
            "validate_structure" | "wire_term" | "validate_circuit_id"
        ) {
            self.duplicate.push(name);
        } else if name.starts_with("lower_") || name.starts_with("public_") {
            self.entry_points += 1;
            let expected = if name.starts_with("lower_") {
                "lower"
            } else {
                "public_terms"
            };
            if !matches!(
                item.block.stmts.as_slice(),
                [Stmt::Expr(Expr::MethodCall(call), None)] if call.method == expected
            ) {
                self.duplicate.push(name);
            }
        }
        visit_mut::visit_item_fn_mut(self, item);
    }

    fn visit_expr_call_mut(&mut self, call: &mut ExprCall) {
        if matches!(&*call.func, Expr::Path(path)
            if path.path.segments.last().is_some_and(|s| s.ident == "lower_arena_operations"))
        {
            self.duplicate.push("lower_arena_operations".into());
        }
        visit_mut::visit_expr_call_mut(self, call);
    }
}

#[test]
fn verifier_families_use_shared_input_tracking_and_lowering() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut violations = Vec::new();
    let mut families = 0;
    for file in fs::read_dir(source).expect("recursion sources") {
        let file = file.expect("source file");
        let name = file.file_name();
        let name = name.to_string_lossy();
        if !name.ends_with("_lowering.rs") {
            continue;
        }
        families += 1;
        let mut inspection = Inspection::default();
        for path in [
            file.path(),
            file.path()
                .with_file_name(name.replace("_lowering.rs", "_circuit.rs")),
        ] {
            let code = fs::read_to_string(path).expect("verifier source");
            inspection.visit_file_mut(&mut syn::parse_file(&code).expect("valid Rust source"));
        }
        if inspection.entry_points == 0 || !inspection.duplicate.is_empty() {
            violations.push((name.into_owned(), inspection.duplicate));
        }
    }
    assert!(
        families > 0 && violations.is_empty(),
        "{families} families, violations: {violations:?}"
    );
}

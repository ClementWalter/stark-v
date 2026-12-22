//! Both VM verifiers must combine tuples inside the shared boundary visitor.

use rstest::rstest;
use syn::visit_mut::{self, VisitMut};
use syn::{Expr, ExprCall, ExprMethodCall, ItemMod};

#[derive(Debug, Default, PartialEq, Eq)]
struct BoundaryCalls {
    visitors: usize,
    independent_terms: Vec<String>,
}

impl VisitMut for BoundaryCalls {
    fn visit_item_mod_mut(&mut self, module: &mut ItemMod) {
        if module.ident != "tests" {
            visit_mut::visit_item_mod_mut(self, module);
        }
    }

    fn visit_expr_call_mut(&mut self, call: &mut ExprCall) {
        if let Expr::Path(path) = &*call.func {
            let function = &path.path.segments.last().unwrap().ident;
            if function == "visit_public_terms" {
                self.visitors += 1;
                // The visitor's callback is the sole tuple consumer.
                return;
            }
            if function == "add_public_term" || function == "combine" {
                self.independent_terms.push(function.to_string());
            }
        }
        visit_mut::visit_expr_call_mut(self, call);
    }

    fn visit_expr_method_call_mut(&mut self, call: &mut ExprMethodCall) {
        if call.method == "combine" {
            self.independent_terms.push(call.method.to_string());
        }
        visit_mut::visit_expr_method_call_mut(self, call);
    }
}

#[rstest]
#[case::native(include_str!("../../prover/src/public_data.rs"))]
#[case::circuit(include_str!("../src/vm_public_logup_circuit.rs"))]
fn all_public_terms_come_from_one_visitor(#[case] source: &str) {
    let mut calls = BoundaryCalls::default();
    calls.visit_file_mut(&mut syn::parse_file(source).expect("valid Rust source"));
    assert_eq!(
        calls,
        BoundaryCalls {
            visitors: 1,
            independent_terms: Vec::new(),
        }
    );
}

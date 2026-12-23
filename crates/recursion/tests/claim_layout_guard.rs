//! The VM claim makes one pass over the same fields for words and verifier kinds.

use rstest::rstest;
use syn::visit_mut::{self, VisitMut};
use syn::{Expr, ExprCall, ExprMethodCall, Item, Visibility};

const CLAIM: &str = include_str!("../src/vm_public_claim.rs");

#[test]
fn claim_offsets_come_from_one_layout() {
    let file = syn::parse_file(CLAIM).unwrap();
    let items = file
        .items
        .into_iter()
        .find_map(|item| match item {
            Item::Mod(module) if module.ident == "canonical_layout" => module.content,
            _ => None,
        })
        .unwrap()
        .1;
    let sources: Vec<_> = items
        .iter()
        .filter_map(|item| match item {
            Item::Macro(item) if item.ident.is_none() => {
                Some(item.mac.path.segments.last()?.ident.to_string())
            }
            Item::Const(item) if matches!(item.vis, Visibility::Public(_)) => {
                Some(item.ident.to_string())
            }
            _ => None,
        })
        .collect();
    assert_eq!(sources, ["claim_layout"]);
}

#[derive(Default)]
struct ClaimWrites(Vec<String>);

impl VisitMut for ClaimWrites {
    fn visit_expr_call_mut(&mut self, call: &mut ExprCall) {
        if let Expr::Path(path) = &*call.func {
            let function = &path.path.segments.last().unwrap().ident;
            if function == "visit" {
                let path = path
                    .path
                    .segments
                    .iter()
                    .map(|s| s.ident.to_string())
                    .collect::<Vec<_>>();
                self.0.push(path.join("::"));
            } else if function.to_string().starts_with("append_") {
                self.0.push(function.to_string());
            }
        }
        visit_mut::visit_expr_call_mut(self, call);
    }

    fn visit_expr_method_call_mut(&mut self, call: &mut ExprMethodCall) {
        if matches!(
            call.method.to_string().as_str(),
            "push" | "extend" | "extend_from_slice" | "append"
        ) {
            self.0.push(call.method.to_string());
        }
        visit_mut::visit_expr_method_call_mut(self, call);
    }
}

#[rstest]
#[case::words("canonical_vm_public_claim_words")]
#[case::kinds("canonical_vm_public_claim_word_kinds")]
fn claim_stream_uses_only_the_layout_visitor(#[case] function: &str) {
    let mut body = syn::parse_file(CLAIM)
        .unwrap()
        .items
        .into_iter()
        .find_map(|item| match item {
            Item::Fn(item) if item.sig.ident == function => Some(item.block),
            _ => None,
        })
        .unwrap();
    let mut writes = ClaimWrites::default();
    writes.visit_block_mut(&mut body);
    assert_eq!(writes.0, ["canonical_layout::visit"]);
}

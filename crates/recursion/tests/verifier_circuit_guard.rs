//! Verifier-specific entry points must delegate to the common checked lowering.

use std::{fs, path::Path};

use syn::buffer::{Cursor, TokenBuffer};
use syn::visit_mut::{self, VisitMut};
use syn::{Expr, ExprCall, ItemFn, ItemMod, ItemStruct, Stmt};

#[derive(Default)]
struct Inspection {
    duplicate: Vec<String>,
    entry_points: usize,
    input_air: bool,
}

impl VisitMut for Inspection {
    fn visit_item_impl_mut(&mut self, item: &mut syn::ItemImpl) {
        if matches!(&item.trait_, Some((_,path,_))
            if path.segments.last().is_some_and(|s| s.ident == "InputSource"))
        {
            self.duplicate.push("manual InputSource".into());
        }
        visit_mut::visit_item_impl_mut(self, item);
    }

    fn visit_item_enum_mut(&mut self, item: &mut syn::ItemEnum) {
        if item.ident.to_string().ends_with("InputSource")
            && (!self.input_air || matches!(item.vis, syn::Visibility::Public(_)))
        {
            self.duplicate.push(item.ident.to_string());
        }
    }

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
            "validate_structure"
                | "wire_term"
                | "validate_circuit_id"
                | "source_mask"
                | "source_row"
                | "validate_lane_order"
                | "lane_masks"
        ) {
            self.duplicate.push(name);
        } else if !self.input_air && (name.starts_with("lower_") || name.starts_with("public_")) {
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

/// Record only exceptions to one typed source per supplying relation.
fn input_exceptions(mut tokens: Cursor<'_>, exceptions: &mut Vec<String>) {
    while let Some((_, next)) = tokens.token_tree() {
        if let Some((body, _, _, _)) = tokens.any_group() {
            input_exceptions(body, exceptions);
        }
        let current = tokens;
        tokens = next;
        let Some((name, rest)) = current.ident() else {
            continue;
        };
        if name != "input" && name != "selector" && name != "private_input" {
            continue;
        }
        let Some((bang, rest)) = rest.token_tree() else {
            continue;
        };
        if bang.to_string() != "!" {
            continue;
        }
        let (body, _, _, _) = rest.any_group().expect("input declaration");
        let (mask, rest) = body.ident().expect("fixed mask");
        let (_, mut rest) = rest.token_tree().expect("source after mask");
        let mut sources = Vec::new();
        loop {
            let (ty, path) = rest.ident().expect("input type");
            let (_, path) = path.token_tree().expect("path separator");
            let (_, path) = path.token_tree().expect("path separator");
            let (variant, tail) = path.ident().expect("input variant");
            sources.push(format!("{ty}::{variant}"));
            match tail.token_tree() {
                Some((bar, next)) if bar.to_string() == "|" => rest = next,
                _ => break,
            }
        }
        if name != "input" || sources.len() > 1 {
            exceptions.push(format!("{name} {mask} {}", sources.join(" | ")));
        }
    }
}

#[test]
fn local_inputs_and_cross_lane_masks_are_explicit() {
    let mut exceptions = Vec::new();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for file in fs::read_dir(source).expect("recursion sources") {
        let path = file.unwrap().path();
        if !path.to_string_lossy().ends_with("_input_air.rs") {
            continue;
        }
        let code = fs::read_to_string(path).expect("input AIR");
        let mut syntax = syn::parse_file(&code).expect("valid Rust source");
        let mut inspection = Inspection {
            input_air: true,
            ..Default::default()
        };
        inspection.visit_file_mut(&mut syntax);
        exceptions.extend(inspection.duplicate);
        for item in syntax.items {
            if let syn::Item::Macro(item) = item {
                let tokens = TokenBuffer::new2(item.mac.tokens);
                input_exceptions(tokens.begin(), &mut exceptions);
            }
        }
    }
    exceptions.sort();
    assert_eq!(
        exceptions,
        [
            "input challenge_mask VmAirCompositionInputSource::RelationChallengeWord | RecursionAirCompositionInputSource::RelationChallengeWord",
            "input composition_randomness_mask VmAirCompositionInputSource::CompositionRandomnessWord | RecursionAirCompositionInputSource::CompositionRandomnessWord",
            "input oods_point_mask VmAirCompositionInputSource::OodsPointWord | RecursionAirCompositionInputSource::OodsPointWord",
            "input sampled_value_mask VmAirCompositionInputSource::SampledValueWord | RecursionAirCompositionInputSource::SampledValueWord",
            "private_input private_mask StatementCircuitInputSource::PrivateWitness",
            "private_input private_mask VmClaimCircuitInputSource::PrivateWitness",
            "selector child_kind_selector_mask RecursionAirCompositionInputSource::ChildKindSelector",
            "selector parent_binary_selector_mask RecursionAirCompositionInputSource::ParentBinarySelector",
            "selector selector_mask FriVerifierInputSource::ActiveSelector",
            "selector selector_mask PcsDeepInputSource::ActiveSelector",
            "selector selector_mask StatementCircuitInputSource::ProofSelector",
            "selector selector_mask VmAirCompositionInputSource::SegmentSelector",
            "selector selector_mask VmClaimCircuitInputSource::SegmentSelector",
            "selector selector_mask VmPublicLogupInputSource::SegmentSelector",
        ]
    );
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

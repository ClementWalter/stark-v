//! Facts with one owner module have no second copy elsewhere in the crate.

use std::{fs, path::Path};

use rstest::rstest;
use syn::visit_mut::{self, VisitMut};
use syn::{ExprStruct, ItemMod, Member};

/// Finds production code that names one of the given fields or builds one of
/// the given structures.
struct Uses<'a> {
    names: &'a [&'a str],
    found: bool,
}

impl Uses<'_> {
    fn check(&mut self, name: &syn::Ident) {
        self.found |= self.names.iter().any(|owned| name == owned);
    }
}

impl VisitMut for Uses<'_> {
    fn visit_item_mod_mut(&mut self, module: &mut ItemMod) {
        let test_only = module.attrs.iter().any(|attribute| {
            attribute.path().is_ident("cfg")
                && attribute
                    .parse_args::<syn::Path>()
                    .is_ok_and(|condition| condition.is_ident("test"))
        });
        if !test_only {
            visit_mut::visit_item_mod_mut(self, module);
        }
    }

    fn visit_member_mut(&mut self, member: &mut Member) {
        if let Member::Named(name) = member {
            self.check(name);
        }
    }

    fn visit_expr_struct_mut(&mut self, expression: &mut ExprStruct) {
        if let Some(segment) = expression.path.segments.last() {
            self.check(&segment.ident);
        }
        visit_mut::visit_expr_struct_mut(self, expression);
    }
}

fn modules_using(names: &[&str]) -> Vec<String> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut modules = fs::read_dir(source)
        .expect("recursion sources")
        .map(|file| file.expect("source file").path())
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?.to_owned();
            if !name.ends_with(".rs") || name.ends_with("_tests.rs") {
                return None;
            }
            let code = fs::read_to_string(&path).expect("recursion source");
            let mut uses = Uses {
                names,
                found: false,
            };
            uses.visit_file_mut(&mut syn::parse_file(&code).expect("valid Rust source"));
            uses.found.then_some(name)
        })
        .collect::<Vec<_>>();
    modules.sort();
    modules
}

#[rstest]
#[case::proof_expansion(
    &["all_node_values", "all_values", "trace_decommitment", "unsorted_query_locations"],
    &["stark_openings.rs"]
)]
#[case::verifier_lanes(
    &["FriVerifierCircuitLane", "PcsDeepCircuitLane", "RecursionCompositionInputLane"],
    &["fixed_circuits.rs"]
)]
#[case::segment_composition_lanes(
    &["CircuitAnchorLane", "SegmentCompositionInputLane"],
    &["fixed_circuits.rs", "vm_air_composition_input_air.rs"]
)]
fn only_the_owners_use(#[case] names: &[&str], #[case] owners: &[&str]) {
    assert_eq!(modules_using(names), owners);
}

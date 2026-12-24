//! Structural enforcement for every AIR source reachable from recursion.
//!
//! The universal owners come from the roster itself; the inner VM roster is
//! fixed here together with its source owners. Parsing those owners as Rust
//! syntax keeps handwritten evaluators, constructors, relation bundles,
//! standalone table macros, wrapper macros, and hand-indexed fixed columns
//! from re-entering either recursive branch.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use recursion::roster::{UNIVERSAL_COMPONENT_MODULES, UNIVERSAL_COMPONENT_NAMES};
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::visit_mut::{self, VisitMut};
use syn::{Item, ItemMacro, Path as SynPath, Token, braced};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ComponentOwner {
    name: &'static str,
    source: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OwnerPolicy {
    source: &'static str,
    accepted_macro_count: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct SourceInspection {
    accepted_macro_count: usize,
    framework_eval_impls: Vec<String>,
    standalone_table_macro_count: usize,
    wrapper_macro_count: usize,
    relation_bundles: Vec<String>,
    handwritten_constructors: Vec<String>,
    unexpected_item_macros: Vec<String>,
    column_position_constants: Vec<String>,
    handwritten_schedule_rows: Vec<String>,
    raw_column_types: Vec<&'static str>,
}

/// SIMD storage that only the generic fixed-column transposition may fill.
const RAW_COLUMN_TYPES: [&str; 2] = ["AlignedVec", "BaseColumn"];

const VM_INVENTORY: [ComponentOwner; 27] = [
    ComponentOwner {
        name: "auipc",
        source: "crates/air/src/opcodes/auipc.rs",
    },
    ComponentOwner {
        name: "base_alu_imm",
        source: "crates/air/src/opcodes/base_alu_imm.rs",
    },
    ComponentOwner {
        name: "base_alu_reg",
        source: "crates/air/src/opcodes/base_alu_reg.rs",
    },
    ComponentOwner {
        name: "branch_eq",
        source: "crates/air/src/opcodes/branch_eq.rs",
    },
    ComponentOwner {
        name: "branch_lt",
        source: "crates/air/src/opcodes/branch_lt.rs",
    },
    ComponentOwner {
        name: "commit",
        source: "crates/air/src/schema.rs",
    },
    ComponentOwner {
        name: "div",
        source: "crates/air/src/opcodes/div.rs",
    },
    ComponentOwner {
        name: "jal",
        source: "crates/air/src/opcodes/jal.rs",
    },
    ComponentOwner {
        name: "jalr",
        source: "crates/air/src/opcodes/jalr.rs",
    },
    ComponentOwner {
        name: "load_store",
        source: "crates/air/src/opcodes/load_store.rs",
    },
    ComponentOwner {
        name: "lt_imm",
        source: "crates/air/src/opcodes/lt_imm.rs",
    },
    ComponentOwner {
        name: "lt_reg",
        source: "crates/air/src/opcodes/lt_reg.rs",
    },
    ComponentOwner {
        name: "lui",
        source: "crates/air/src/opcodes/lui.rs",
    },
    ComponentOwner {
        name: "mul",
        source: "crates/air/src/opcodes/mul.rs",
    },
    ComponentOwner {
        name: "mulh",
        source: "crates/air/src/opcodes/mulh.rs",
    },
    ComponentOwner {
        name: "shifts_imm",
        source: "crates/air/src/opcodes/shifts_imm.rs",
    },
    ComponentOwner {
        name: "shifts_reg",
        source: "crates/air/src/opcodes/shifts_reg.rs",
    },
    ComponentOwner {
        name: "program",
        source: "crates/air/src/schema.rs",
    },
    ComponentOwner {
        name: "memory",
        source: "crates/air/src/schema.rs",
    },
    ComponentOwner {
        name: "merkle",
        source: "crates/air/src/schema.rs",
    },
    ComponentOwner {
        name: "clock_update",
        source: "crates/air/src/schema.rs",
    },
    ComponentOwner {
        name: "bitwise",
        source: "crates/air/src/schema.rs",
    },
    ComponentOwner {
        name: "range_check_20",
        source: "crates/air/src/schema.rs",
    },
    ComponentOwner {
        name: "range_check_8_11",
        source: "crates/air/src/schema.rs",
    },
    ComponentOwner {
        name: "range_check_8_8_4",
        source: "crates/air/src/schema.rs",
    },
    ComponentOwner {
        name: "range_check_8_8",
        source: "crates/air/src/schema.rs",
    },
    ComponentOwner {
        name: "range_check_m31",
        source: "crates/air/src/schema.rs",
    },
];

const OWNER_POLICIES: [OwnerPolicy; 48] = [
    OwnerPolicy {
        source: "crates/air/src/opcodes/auipc.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/opcodes/base_alu_imm.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/opcodes/base_alu_reg.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/opcodes/branch_eq.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/opcodes/branch_lt.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/opcodes/div.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/opcodes/jal.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/opcodes/jalr.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/opcodes/load_store.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/opcodes/lt_imm.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/opcodes/lt_reg.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/opcodes/lui.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/opcodes/mul.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/opcodes/mulh.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/opcodes/shifts_imm.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/opcodes/shifts_reg.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/poseidon2.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/air/src/schema.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/control_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/fri_merkle_air.rs",
        accepted_macro_count: 3,
    },
    OwnerPolicy {
        source: "crates/recursion/src/fri_verifier_control_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/fri_verifier_input_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/linear_ops.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/merkle_path.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/merkle_root_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/pcs_deep_input_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/pow.rs",
        accepted_macro_count: 2,
    },
    OwnerPolicy {
        source: "crates/recursion/src/qm31_inv.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/qm31_mul.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/query_position_air.rs",
        accepted_macro_count: 2,
    },
    OwnerPolicy {
        source: "crates/recursion/src/relation_challenge_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/statement_input_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/statement_semantics_input_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/trace_merkle_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/transcript_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/transcript_binding_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/transcript_payload_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/transcript_state_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/transcript_word_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/verifier_randomness_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/vm_air_composition_control_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/vm_air_composition_input_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/vm_public_claim_hash_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/vm_public_claim_input_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/vm_public_claim_semantics_input_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/vm_public_io_hash_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/vm_public_logup_control_air.rs",
        accepted_macro_count: 1,
    },
    OwnerPolicy {
        source: "crates/recursion/src/vm_public_logup_input_air.rs",
        accepted_macro_count: 1,
    },
];

#[test]
fn vm_roster_matches_the_checked_in_air_inventory() {
    assert_eq!(
        prover::components::COMPONENT_NAMES,
        VM_INVENTORY.map(|component| component.name)
    );
}

#[test]
fn every_inventory_owner_has_a_structural_policy() {
    let inventoried = UNIVERSAL_COMPONENT_NAMES
        .into_iter()
        .zip(UNIVERSAL_COMPONENT_MODULES)
        .map(|(name, module)| universal_source(name, module))
        .chain(VM_INVENTORY.map(|component| component.source.to_owned()))
        .collect::<BTreeSet<_>>();
    let guarded = OWNER_POLICIES
        .iter()
        .map(|policy| policy.source.to_owned())
        .collect::<BTreeSet<_>>();
    assert_eq!(guarded, inventoried);
}

#[test]
fn every_reachable_air_owner_uses_only_the_direct_dsl() {
    let violations = OWNER_POLICIES
        .iter()
        .filter_map(|policy| {
            let inspection = inspect_source(policy.source);
            let expected = SourceInspection {
                accepted_macro_count: policy.accepted_macro_count,
                ..SourceInspection::default()
            };
            (inspection != expected).then_some((policy.source, expected, inspection))
        })
        .collect::<Vec<_>>();
    assert!(violations.is_empty(), "invalid AIR owners: {violations:#?}");
}

#[test]
fn circuit_row_evaluation_has_one_owner() {
    // A second dynamic-relation evaluator could replay a roster in an order
    // that differs from the shared sample layout.
    assert_eq!(
        recursion_sources_implementing("DynamicRelationEvalAtRow"),
        vec!["air_program.rs"]
    );
}

#[test]
fn sample_layouts_are_resolved_only_by_the_shared_program() {
    let calls = recursion_sources()
        .into_iter()
        .filter(|(name, source)| {
            // Component tests rebuild the layout from STWO as an oracle.
            let production = source.split("#[cfg(test)]").next().unwrap_or(source);
            name != "air_program.rs" && production.contains(".mask_points(")
        })
        .map(|(name, _)| name)
        .collect::<Vec<_>>();
    assert!(calls.is_empty(), "restated sample layouts: {calls:#?}");
}

#[test]
fn recursion_relations_are_declared_only_in_the_registry() {
    let violations = recursion_sources()
        .into_iter()
        .filter(|(name, _)| name != "universal_relations.rs")
        .filter(|(_, source)| source.contains("relation!("))
        .map(|(name, _)| name)
        .collect::<Vec<_>>();
    assert!(violations.is_empty(), "stray relations: {violations:?}");
}

/// Facts that every hash, transcript and proof layout must agree on, each with
/// the only file that may define it.
const SHARED_CONSTANTS: [(&str, &str); 22] = [
    ("COMMITMENT_TREE_COUNT", "recursion/src/kernel.rs"),
    ("COMMIT_HASH_DOMAIN", "air/src/instructions.rs"),
    ("DIGEST_WORDS", "air/src/poseidon2.rs"),
    ("DRAW_TAG", "prover/src/poseidon2_channel.rs"),
    ("FRI_FOLD_STEP", "prover/src/security.rs"),
    ("FRI_LOG_BLOWUP_FACTOR", "prover/src/security.rs"),
    ("FRI_LOG_LAST_LAYER_DEGREE_BOUND", "prover/src/security.rs"),
    ("FRI_QUERY_COUNT", "prover/src/security.rs"),
    ("LEAF_TAG", "prover/src/poseidon2_channel.rs"),
    ("M31_BITS", "recursion/src/protocol.rs"),
    ("MAX_LOG_SIZE", "recursion/src/fixed_columns.rs"),
    ("MIN_LOG_SIZE", "recursion/src/fixed_columns.rs"),
    ("PCS_POW_BITS", "prover/src/security.rs"),
    (
        "PUBLIC_INPUT_HASH_DOMAIN",
        "recursion/src/vm_public_claim.rs",
    ),
    (
        "PUBLIC_OUTPUT_HASH_DOMAIN",
        "recursion/src/vm_public_claim.rs",
    ),
    ("RATE", "air/src/poseidon2.rs"),
    ("SECURE_WORD_COUNT", "recursion/src/protocol.rs"),
    ("SYSCALL_ARGUMENT_REGISTER", "air/src/instructions.rs"),
    ("SYSCALL_ID_REGISTER", "air/src/instructions.rs"),
    ("U16_BASE", "recursion/src/protocol.rs"),
    ("UNOPENED_ROLE", "air/src/trees.rs"),
    (
        "VM_PUBLIC_CLAIM_HASH_DOMAIN",
        "recursion/src/vm_public_claim.rs",
    ),
];

#[test]
fn shared_constants_are_defined_once() {
    let mut definitions = Vec::new();
    for (path, source) in crate_sources() {
        let mut found = ConstantNames::default();
        found.visit_file_mut(&mut syn::parse_file(&source).expect("valid Rust source"));
        for name in found.0 {
            if SHARED_CONSTANTS.iter().any(|(shared, _)| *shared == name) {
                definitions.push((name, path.clone()));
            }
        }
    }
    definitions.sort();
    assert_eq!(
        definitions,
        SHARED_CONSTANTS.map(|(name, path)| (name.to_owned(), path.to_owned()))
    );
}

#[test]
fn fri_parameters_are_chosen_in_one_place() {
    // `protocol.rs` rebuilds the configuration that a manifest carries.
    let mut builders = Vec::new();
    for (path, source) in crate_sources() {
        let mut found = FriConfigBuilders::default();
        found.visit_file_mut(&mut syn::parse_file(&source).expect("valid Rust source"));
        builders.extend(std::iter::repeat_n(path, found.0));
    }
    builders.sort();
    assert_eq!(
        builders,
        ["prover/src/security.rs", "recursion/src/protocol.rs"]
    );
}

/// Number of `FriConfig::new` calls and `FriConfig` literals.
#[derive(Default)]
struct FriConfigBuilders(usize);

impl VisitMut for FriConfigBuilders {
    fn visit_expr_call_mut(&mut self, call: &mut syn::ExprCall) {
        if let syn::Expr::Path(function) = &*call.func {
            let mut names = function.path.segments.iter().rev().map(|part| &part.ident);
            if names.next().is_some_and(|name| name == "new")
                && names.next().is_some_and(|name| name == "FriConfig")
            {
                self.0 += 1;
            }
        }
        visit_mut::visit_expr_call_mut(self, call);
    }

    fn visit_expr_struct_mut(&mut self, literal: &mut syn::ExprStruct) {
        let name = literal.path.segments.last();
        if name.is_some_and(|part| part.ident == "FriConfig") {
            self.0 += 1;
        }
        visit_mut::visit_expr_struct_mut(self, literal);
    }
}

#[test]
fn hash_domain_values_are_written_once() {
    // A copy under another name still repeats the value.
    let domains = [0x4452_4157_u64, 0x5643, 0x5649, 0x564f];
    let mut written = Vec::new();
    for (path, source) in crate_sources() {
        let mut found = IntegerLiterals::default();
        found.visit_file_mut(&mut syn::parse_file(&source).expect("valid Rust source"));
        for value in found.0 {
            if domains.contains(&value) {
                written.push((value, path.clone()));
            }
        }
    }
    written.sort();
    assert_eq!(
        written,
        [
            (0x5643, "recursion/src/vm_public_claim.rs".to_owned()),
            (0x5649, "recursion/src/vm_public_claim.rs".to_owned()),
            (0x564f, "recursion/src/vm_public_claim.rs".to_owned()),
            (0x4452_4157, "prover/src/poseidon2_channel.rs".to_owned()),
        ]
    );
}

#[derive(Default)]
struct ConstantNames(Vec<String>);

impl VisitMut for ConstantNames {
    fn visit_item_const_mut(&mut self, item: &mut syn::ItemConst) {
        self.0.push(item.ident.to_string());
        visit_mut::visit_item_const_mut(self, item);
    }
}

#[derive(Default)]
struct IntegerLiterals(Vec<u64>);

impl VisitMut for IntegerLiterals {
    fn visit_lit_int_mut(&mut self, literal: &mut syn::LitInt) {
        self.0.extend(literal.base10_parse::<u64>());
    }
}

/// Every Rust source below `crates/*/src`, by its path below `crates`.
fn crate_sources() -> Vec<(String, String)> {
    let crates = workspace_root().join("crates");
    let mut pending = fs::read_dir(&crates)
        .expect("read crates directory")
        .map(|entry| entry.expect("read crate entry").path().join("src"))
        .filter(|path| path.is_dir())
        .collect::<Vec<_>>();
    let mut sources = Vec::new();
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory).expect("read source directory") {
            let path = entry.expect("read source entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let name = path.strip_prefix(&crates).expect("source below crates");
                sources.push((
                    name.to_string_lossy().into_owned(),
                    fs::read_to_string(&path).expect("read crate source"),
                ));
            }
        }
    }
    sources
}

#[test]
fn roster_entries_are_never_addressed_by_position() {
    // Indexed forms of the roster-wide values; `PerComponent` has no `Index`.
    let positional = [
        "UNIVERSAL_COMPONENT_NAMES[",
        "UNIVERSAL_COMPONENT_MODULES[",
        "component_log_sizes[",
        "interaction_components[",
        "original_components[",
        "preprocessed_components[",
        "into_array()[",
    ];
    let violations = recursion_sources()
        .into_iter()
        .flat_map(|(name, source)| {
            positional
                .into_iter()
                .filter(|pattern| source.contains(pattern))
                .map(|pattern| (name.clone(), pattern))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    assert!(
        violations.is_empty(),
        "positional roster access: {violations:?}"
    );
}

#[test]
fn recursive_witnesses_use_named_activations() {
    #[derive(Default)]
    struct PositionalRows(bool);

    impl VisitMut for PositionalRows {
        fn visit_expr_method_call_mut(&mut self, call: &mut syn::ExprMethodCall) {
            let receiver = match call.receiver.as_ref() {
                syn::Expr::Path(path) => path.path.get_ident(),
                syn::Expr::Field(field) => match &field.member {
                    syn::Member::Named(name) => Some(name),
                    syn::Member::Unnamed(_) => None,
                },
                _ => None,
            };
            let table = receiver.is_some_and(|name| {
                let name = name.to_string();
                name == "table"
                    || name.ends_with("_table")
                    || UNIVERSAL_COMPONENT_NAMES.contains(&name.as_str())
            });
            // Circuit vectors can share a component name. Vec::push takes one value.
            self.0 |= call.method == "push_row"
                || (table && call.method == "push" && call.args.len() > 1);
            visit_mut::visit_expr_method_call_mut(self, call);
        }
    }

    let violations = recursion_sources()
        .into_iter()
        .filter_map(|(file, source)| {
            let mut rows = PositionalRows::default();
            rows.visit_file_mut(&mut syn::parse_file(&source).expect("valid Rust source"));
            rows.0.then_some(file)
        })
        .collect::<Vec<_>>();
    assert!(
        violations.is_empty(),
        "positional witness rows: {violations:?}"
    );
}

#[test]
fn opcode_runners_do_not_construct_manual_air_rows() {
    let ops = workspace_root().join("crates/runner/src/ops");
    let violations = fs::read_dir(ops)
        .expect("read runner opcode directory")
        .map(|entry| entry.expect("read runner opcode entry").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
        .filter(|path| {
            fs::read_to_string(path)
                .expect("read runner opcode source")
                .contains("trace_op!")
        })
        .collect::<Vec<_>>();

    assert!(violations.is_empty(), "manual opcode rows: {violations:#?}");
}

#[test]
fn vm_component_router_uses_only_the_expected_dsl_routes() {
    let (custom_routes, detached) = parse_vm_component_router();
    assert_eq!(
        (custom_routes, detached),
        (
            vec![
                (
                    "auipc".to_owned(),
                    "air::opcodes::auipc::component".to_owned(),
                ),
                (
                    "base_alu_imm".to_owned(),
                    "air::opcodes::base_alu_imm::component".to_owned(),
                ),
                (
                    "base_alu_reg".to_owned(),
                    "air::opcodes::base_alu_reg::component".to_owned(),
                ),
                (
                    "branch_eq".to_owned(),
                    "air::opcodes::branch_eq::component".to_owned(),
                ),
                (
                    "branch_lt".to_owned(),
                    "air::opcodes::branch_lt::component".to_owned(),
                ),
                ("div".to_owned(), "air::opcodes::div::component".to_owned()),
                ("jal".to_owned(), "air::opcodes::jal::component".to_owned(),),
                (
                    "jalr".to_owned(),
                    "air::opcodes::jalr::component".to_owned(),
                ),
                (
                    "load_store".to_owned(),
                    "air::opcodes::load_store::component".to_owned(),
                ),
                (
                    "lt_imm".to_owned(),
                    "air::opcodes::lt_imm::component".to_owned(),
                ),
                (
                    "lt_reg".to_owned(),
                    "air::opcodes::lt_reg::component".to_owned(),
                ),
                ("lui".to_owned(), "air::opcodes::lui::component".to_owned()),
                ("mul".to_owned(), "air::opcodes::mul::component".to_owned()),
                (
                    "mulh".to_owned(),
                    "air::opcodes::mulh::component".to_owned(),
                ),
                (
                    "shifts_imm".to_owned(),
                    "air::opcodes::shifts_imm::component".to_owned(),
                ),
                (
                    "shifts_reg".to_owned(),
                    "air::opcodes::shifts_reg::component".to_owned(),
                ),
            ],
            vec!["poseidon2".to_owned()],
        )
    );
}

fn workspace_root() -> PathBuf {
    // Cargo exposes the crate location on every machine, so no checkout path
    // enters the guard or its diagnostics.
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A component shared with the VM keeps its VM owner: its roster module may
/// be generated by the prover's component router.
fn universal_source(name: &str, module: &[&str]) -> String {
    VM_INVENTORY
        .iter()
        .find(|component| component.name == name)
        .map_or_else(
            || module_source(module),
            |component| component.source.to_owned(),
        )
}

/// Resolves a roster module path to the file that contains it.
fn module_source(module: &[&str]) -> String {
    let (package, segments) = module.split_first().expect("module paths name a crate");
    let package = if *package == "crate" {
        "recursion"
    } else {
        package
    };
    (1..=segments.len())
        .rev()
        .map(|depth| format!("crates/{package}/src/{}.rs", segments[..depth].join("/")))
        .find(|source| workspace_root().join(source).is_file())
        .unwrap_or_else(|| panic!("no source file owns module {}", module.join("::")))
}

fn recursion_sources() -> Vec<(String, String)> {
    let mut sources = fs::read_dir(workspace_root().join("crates/recursion/src"))
        .expect("read recursion source directory")
        .map(|entry| entry.expect("read recursion source entry").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
        .map(|path| {
            let name = path
                .file_name()
                .expect("source files are named")
                .to_string_lossy()
                .into_owned();
            let source = fs::read_to_string(&path).expect("read recursion source");
            (name, source)
        })
        .collect::<Vec<_>>();
    sources.sort();
    sources
}

fn recursion_sources_implementing(trait_name: &str) -> Vec<String> {
    recursion_sources()
        .into_iter()
        .filter(|(name, source)| {
            syn::parse_file(source)
                .unwrap_or_else(|error| panic!("failed to parse {name}: {error}"))
                .items
                .iter()
                .any(|item| match item {
                    Item::Impl(item_impl) => item_impl
                        .trait_
                        .as_ref()
                        .and_then(|(_, path, _)| path.segments.last())
                        .is_some_and(|segment| segment.ident == trait_name),
                    _ => false,
                })
        })
        .map(|(name, _)| name)
        .collect()
}

fn inspect_source(relative_path: &str) -> SourceInspection {
    let path = workspace_root().join(relative_path);
    let source = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
    let syntax = syn::parse_file(&source)
        .unwrap_or_else(|error| panic!("failed to parse {}: {error}", path.display()));
    let mut inspection = SourceInspection {
        raw_column_types: RAW_COLUMN_TYPES
            .into_iter()
            .filter(|name| source.contains(name))
            .collect(),
        ..SourceInspection::default()
    };
    inspect_items(&syntax.items, &mut inspection);
    inspection
}

fn inspect_items(items: &[Item], inspection: &mut SourceInspection) {
    for item in items {
        match item {
            Item::Impl(item_impl) => {
                if item_impl
                    .trait_
                    .as_ref()
                    .and_then(|(_, path, _)| path.segments.last())
                    .is_some_and(|segment| segment.ident == "FrameworkEval")
                {
                    inspection
                        .framework_eval_impls
                        .push(match item_impl.self_ty.as_ref() {
                            syn::Type::Path(path) => path
                                .path
                                .segments
                                .iter()
                                .map(|segment| segment.ident.to_string())
                                .collect::<Vec<_>>()
                                .join("::"),
                            _ => "<non-path evaluator type>".to_owned(),
                        });
                }
            }
            Item::Struct(item_struct) => {
                let name = item_struct.ident.to_string();
                if name.ends_with("Relations") {
                    inspection.relation_bundles.push(name);
                } else if name.ends_with("PreprocessedRow") {
                    inspection.handwritten_schedule_rows.push(name);
                }
            }
            Item::Fn(item_fn) => {
                let name = item_fn.sig.ident.to_string();
                if name == "eval"
                    || name.ends_with("eval_for_proof_kind")
                    || name.ends_with("interaction_trace")
                {
                    inspection.handwritten_constructors.push(name);
                }
            }
            Item::Macro(item_macro) => inspect_macro(item_macro, inspection),
            // Column positions follow from the DSL's declaration order.
            Item::Const(item_const) if item_const.ident.to_string().contains("COLUMN") => {
                inspection
                    .column_position_constants
                    .push(item_const.ident.to_string());
            }
            Item::Mod(item_mod) => {
                if let Some((_, nested)) = &item_mod.content {
                    inspect_items(nested, inspection);
                }
            }
            _ => {}
        }
    }
}

fn inspect_macro(item_macro: &ItemMacro, inspection: &mut SourceInspection) {
    let Some(name) = item_macro
        .mac
        .path
        .segments
        .last()
        .map(|segment| &segment.ident)
    else {
        return;
    };
    match name.to_string().as_str() {
        "define_air" | "define_air_fns" => inspection.accepted_macro_count += 1,
        "define_component_tables" => inspection.standalone_table_macro_count += 1,
        "macro_rules" => inspection.wrapper_macro_count += 1,
        _ => inspection.unexpected_item_macros.push(name.to_string()),
    }
}

struct RouterEntry {
    name: syn::Ident,
    custom_module: Option<SynPath>,
}

impl Parse for RouterEntry {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let source: SynPath = input.parse()?;
        let name = source
            .segments
            .last()
            .expect("component paths have a final segment")
            .ident
            .clone();
        let custom_module = if input.peek(Token![:]) {
            input.parse::<Token![:]>()?;
            Some(input.parse()?)
        } else {
            None
        };
        Ok(Self {
            name,
            custom_module,
        })
    }
}

struct ComponentRouter {
    trace: Vec<RouterEntry>,
    detached: Vec<syn::Ident>,
}

impl Parse for ComponentRouter {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let trace_label: syn::Ident = input.parse()?;
        if trace_label != "trace" {
            return Err(syn::Error::new(
                trace_label.span(),
                "expected trace section",
            ));
        }
        input.parse::<Token![:]>()?;
        let trace_content;
        braced!(trace_content in input);
        let trace = Punctuated::<RouterEntry, Token![,]>::parse_terminated(&trace_content)?
            .into_iter()
            .collect();
        input.parse::<Token![,]>()?;
        let next_label: syn::Ident = input.parse()?;
        let (detached, lookup_label) = if next_label == "detached" {
            input.parse::<Token![:]>()?;
            let detached_content;
            braced!(detached_content in input);
            let detached =
                Punctuated::<syn::Ident, Token![,]>::parse_terminated(&detached_content)?
                    .into_iter()
                    .collect();
            input.parse::<Token![,]>()?;
            (detached, input.parse()?)
        } else {
            (vec![], next_label)
        };
        if lookup_label != "lookup" {
            return Err(syn::Error::new(
                lookup_label.span(),
                "expected lookup section",
            ));
        }
        input.parse::<Token![:]>()?;
        let lookup_content;
        braced!(lookup_content in input);
        let _ = Punctuated::<syn::Ident, Token![,]>::parse_terminated(&lookup_content)?;
        let _ = input.parse::<Token![,]>();
        Ok(Self { trace, detached })
    }
}

fn parse_vm_component_router() -> (Vec<(String, String)>, Vec<String>) {
    let path = workspace_root().join("crates/prover/src/components/mod.rs");
    let source = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
    let syntax = syn::parse_file(&source)
        .unwrap_or_else(|error| panic!("failed to parse {}: {error}", path.display()));
    let router = syntax
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Macro(item_macro)
                if item_macro
                    .mac
                    .path
                    .segments
                    .last()
                    .is_some_and(|segment| segment.ident == "components") =>
            {
                Some(syn::parse2::<ComponentRouter>(
                    item_macro.mac.tokens.clone(),
                ))
            }
            _ => None,
        })
        .next()
        .expect("the prover declares one components router")
        .expect("the prover components router has the expected structure");
    let custom_routes = router
        .trace
        .into_iter()
        .filter_map(|entry| {
            entry.custom_module.map(|path| {
                let path = path
                    .segments
                    .iter()
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>()
                    .join("::");
                (entry.name.to_string(), path)
            })
        })
        .collect();
    let detached = router
        .detached
        .into_iter()
        .map(|name| name.to_string())
        .collect();
    (custom_routes, detached)
}

//! The second machine shares the protocol sources and supplies its own declaration and CPU tests.

use std::fs;
use std::path::{Path, PathBuf};

/// The files of that workspace's crates that are its own.
const OWN: [&str; 3] = [
    "lean_vm_core/src/cpu/forged.rs",
    "lean_vm_core/src/cpu/tests.rs",
    "verifier/src/machine.rs",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn walk(path: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(path).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            walk(&entry.path(), files);
        } else {
            files.push(entry.path());
        }
    }
}

/// Its crates' files that are not links to the files of the same names.
#[test]
fn only_the_declaration_and_cpu_tests_are_its_own() {
    let second = root().join("two_carriers/crates");
    let mut files = Vec::new();
    walk(&second, &mut files);
    let mut own: Vec<_> = (files.iter())
        .map(|file| file.strip_prefix(&second).unwrap())
        .filter(|name| {
            let source = root().join("crates").join(name);
            !source.is_file() || second.join(name).canonicalize().unwrap() != source.canonicalize().unwrap()
        })
        .map(|name| name.to_str().unwrap())
        .collect();
    own.sort_unstable();
    assert_eq!(own, OWN);
}

/// A declaration's text without its `SET` table, that table's shared column and relation, and the module's header.
fn but_set(crates: &str) -> Vec<String> {
    let text = fs::read_to_string(root().join(crates).join("verifier/src/machine.rs")).unwrap();
    let (_, text) = text.split_once("/// The declaration").expect("a declaration");
    let (before, rest) = text.split_once("            // SET").expect("a SET table");
    let (_, after) = rest.split_once("            // DEREF").expect("a DEREF table");
    (before.lines().chain(after.lines()))
        .filter(|line| {
            !["q_set over ", "relation blank("]
                .iter()
                .any(|own| line.trim().starts_with(own))
        })
        .map(str::to_owned)
        .collect()
}

#[test]
fn only_set_is_declared_otherwise() {
    assert_eq!(but_set("two_carriers/crates"), but_set("crates"));
}

/// The dependencies of a workspace taken from elsewhere, by name.
fn pinned(manifest: &str) -> toml::Table {
    let manifest: toml::Table = toml::from_str(&fs::read_to_string(root().join(manifest)).unwrap()).unwrap();
    let dependencies = manifest["workspace"]["dependencies"].as_table().unwrap().clone();
    dependencies
        .into_iter()
        .filter(|(_, dependency)| dependency.get("path").is_none())
        .collect()
}

#[test]
fn its_dependencies_are_pinned_alike() {
    let ours = pinned("Cargo.toml");
    let theirs = pinned("two_carriers/Cargo.toml");
    let differing: Vec<_> = theirs
        .iter()
        .filter(|(name, spec)| ours.get(*name) != Some(spec))
        .collect();
    assert_eq!(differing, Vec::<(&String, &toml::Value)>::new());
}

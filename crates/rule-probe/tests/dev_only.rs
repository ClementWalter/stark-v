//! No release artefact links the crate that removes rules.

use std::fs;
use std::path::{Path, PathBuf};

/// Every manifest of the repository outside build output and vendored code.
fn manifests(directory: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).expect("directory").flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if path.is_dir() {
            if !["target", "external", ".git", "node_modules"]
                .contains(&name.to_string_lossy().as_ref())
            {
                manifests(&path, found);
            }
        } else if name == "Cargo.toml" {
            found.push(path);
        }
    }
}

/// Tables of a manifest that name `rule-probe` as a dependency.
fn tables_naming_the_probe(manifest: &str) -> Vec<String> {
    let mut table = String::new();
    let mut naming = Vec::new();
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            table = line.trim_matches(['[', ']']).to_owned();
        } else if line.starts_with("rule-probe") && !naming.contains(&table) {
            naming.push(table.clone());
        }
    }
    naming
}

#[test]
fn only_dev_dependencies_name_the_probe() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = Vec::new();
    manifests(&root, &mut found);
    // The workspace table only says where the crate is.
    let allowed = ["dev-dependencies", "workspace.dependencies"];
    let offenders: Vec<String> = found
        .iter()
        .flat_map(|path| {
            let manifest = fs::read_to_string(path).expect("manifest");
            tables_naming_the_probe(&manifest)
                .into_iter()
                .filter(|table| !allowed.contains(&table.as_str()))
                .map(|table| format!("{}: [{table}]", path.display()))
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(offenders, Vec::<String>::new());
}

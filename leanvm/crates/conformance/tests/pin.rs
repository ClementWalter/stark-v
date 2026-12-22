//! The submodule and the git dependencies are one revision of the reference.

use std::path::Path;
use std::process::Command;

#[test]
fn submodule_is_the_pinned_revision() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let head = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root.join("reference"))
        .output()
        .expect("git runs");
    let head = String::from_utf8(head.stdout).expect("a revision is text");
    let manifest: toml::Table = std::fs::read_to_string(root.join("Cargo.toml"))
        .expect("the workspace manifest")
        .parse()
        .expect("valid TOML");
    let revisions: Vec<&str> = manifest["workspace"]["dependencies"]
        .as_table()
        .expect("a table")
        .values()
        .filter_map(|dependency| dependency.get("rev")?.as_str())
        .filter(|&rev| rev != head.trim())
        .collect();
    assert_eq!(revisions, Vec::<&str>::new(), "submodule at {head}");
}

//! For every shared package name, our lock includes every registry version and checksum in the reference. The benchmark
//! builds each prover from its own lockfile, so a version of ours alone would be timed as a difference of the provers.

use std::collections::BTreeSet;
use std::path::Path;

use rstest::rstest;
use toml::Table;

/// A package of the registry: its name, version and checksum.
type Package = (String, String, String);

/// A lockfile's registry packages, without the workspace's own and the git ones.
fn registry_packages(lockfile: &str) -> BTreeSet<Package> {
    let lockfile: Table = lockfile.parse().expect("a lockfile is TOML");
    let packages = lockfile["package"].as_array().expect("a lockfile lists its packages");
    let field = |package: &toml::Value, name: &str| Some(package.get(name)?.as_str()?.to_owned());
    packages
        .iter()
        .filter_map(|package| {
            Some((
                field(package, "name")?,
                field(package, "version")?,
                field(package, "checksum")?,
            ))
        })
        .collect()
}

/// The reference's packages of which ours locks another version only.
fn disagreements(ours: &str, reference: &str) -> Vec<Package> {
    let ours = registry_packages(ours);
    let shared: BTreeSet<&String> = ours.iter().map(|(name, ..)| name).collect();
    registry_packages(reference)
        .into_iter()
        .filter(|package| shared.contains(&package.0) && !ours.contains(package))
        .collect()
}

fn read(lockfile: &str) -> String {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::read_to_string(workspace.join(lockfile)).expect("the lockfile is checked out")
}

/// On a failure, `cargo update <name> --precise <version>` pins each package listed.
#[test]
fn shared_packages_are_locked_at_the_references_versions() {
    let disagreements = disagreements(&read("Cargo.lock"), &read("reference/Cargo.lock"));
    assert_eq!(disagreements, Vec::<Package>::new());
}

/// One locked package.
fn locked(name: &str, version: &str) -> String {
    format!("[[package]]\nname = \"{name}\"\nversion = \"{version}\"\nchecksum = \"of-{name}-{version}\"\n")
}

#[rstest]
#[case::same_version(&[("a", "1.0.0")], &[("a", "1.0.0")], 0)]
#[case::other_version(&[("a", "1.0.1")], &[("a", "1.0.0")], 1)]
#[case::one_more_major_version(&[("a", "1.0.0"), ("a", "2.0.0")], &[("a", "1.0.0")], 0)]
#[case::package_not_shared(&[("b", "1.0.0")], &[("a", "1.0.0")], 0)]
fn a_disagreement_is_a_shared_package_at_another_version(
    #[case] ours: &[(&str, &str)],
    #[case] reference: &[(&str, &str)],
    #[case] expected: usize,
) {
    let lockfile = |packages: &[(&str, &str)]| -> String { packages.iter().map(|(n, v)| locked(n, v)).collect() };
    assert_eq!(disagreements(&lockfile(ours), &lockfile(reference)).len(), expected);
}

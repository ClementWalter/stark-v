//! Exercise the same renderer Cargo runs before compiling aggregation.

#[path = "../render.rs"]
mod render;

#[test]
fn compiler_input_matches_the_pin() {
    assert_eq!(
        include_str!(concat!(env!("OUT_DIR"), "/lean_ethereum.py")),
        render::TEMPLATE
    );
}

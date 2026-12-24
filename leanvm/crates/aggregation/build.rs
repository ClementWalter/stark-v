//! Bake the declared machine into the source consumed by the guest compiler.

mod render;

fn main() {
    let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(output.join("lean_ethereum.py"), render::source()).unwrap();
}

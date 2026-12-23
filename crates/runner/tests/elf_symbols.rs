//! The runner takes the memory layout from the linker symbols of the ELF alone.

use prover::e2e::{ensure_guest_built, guest_bin_dir};
use rstest::{fixture, rstest};
use runner::{ElfError, load_elf};

#[fixture]
fn elf() -> Vec<u8> {
    ensure_guest_built();
    std::fs::read(guest_bin_dir().join("fib_input")).expect("guest ELF is built")
}

/// Changes the last letter of `name` in the string table.
fn rename_symbol(elf: &mut [u8], name: &str) {
    let entry = format!("\0{name}\0").into_bytes();
    let start = elf
        .windows(entry.len())
        .position(|window| window == entry)
        .expect("the linker script defines the symbol");
    elf[start + name.len()] = b'!';
}

#[rstest]
#[case("__global_pointer$")]
#[case("__stack_top")]
#[case("__stack_bottom")]
#[case("__text_start")]
#[case("__text_len")]
#[case("__data_start")]
#[case("__data_len")]
#[case("__halt_flag")]
#[case("__output_len")]
#[case("__output_data")]
#[case("__output_end")]
#[case("__input_start")]
#[case("__input_end")]
#[case("__input_len")]
fn an_elf_without_a_layout_symbol_is_refused(elf: Vec<u8>, #[case] name: &str) {
    let mut elf = elf;
    rename_symbol(&mut elf, name);
    assert!(matches!(
        load_elf(&elf),
        Err(ElfError::MissingSymbol(missing)) if missing == name
    ));
}

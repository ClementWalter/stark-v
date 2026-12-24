//! Records compiled AIR dimensions for the DSL propagation check.

use recursion::profile::frozen_protocol_profile;
use recursion::universal_relations::UniversalRelations;

fn main() {
    let profile = frozen_protocol_profile().expect("valid frozen profile");
    let vm = profile.vm_program();
    let recursion = profile.recursion_program();
    // Read the committed tree independently of interaction and preprocessing widths.
    let dimensions = format!(
        "{} {} {} {} {} {} {:?}",
        vm.column_log_sizes()[1].len(),
        vm.air_instruction_count(),
        UniversalRelations::arity("program_access"),
        recursion.column_log_sizes()[1].len(),
        recursion.air_instruction_count(),
        UniversalRelations::arity("pow_check"),
        profile.manifest().protocol_id(),
    );
    let path = std::env::args_os().nth(1).expect("dimensions output path");
    std::fs::write(path, dimensions).expect("write dimensions");
}

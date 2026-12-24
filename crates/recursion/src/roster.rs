//! The one ordered list of universal AIR components.
//!
//! List order is the commitment, interaction, claimed-sum, and composition
//! order of every recursion proof, so moving an entry changes the protocol.
//! Code addresses components by field name and never by position.

use stwo::core::fields::qm31::SecureField;
use stwo_constraint_framework::FrameworkEval;

use crate::universal_relations::UniversalRelations;
use crate::universal_witness::UniversalTrace;
use crate::wire::ProofKind;

/// Consumer of the instantiated universal roster.
pub(crate) trait RosterVisitor<D> {
    fn component<E: FrameworkEval + Clone + Sync + 'static>(
        &mut self,
        name: &'static str,
        data: D,
        eval: E,
    );

    /// Receives the Poseidon2 permutation, whose nested rounds make a formal
    /// expression forest exponential and need the dynamic-relation evaluator.
    fn dynamic_component(
        &mut self,
        name: &'static str,
        data: D,
        eval: air::poseidon2::component::air::Eval,
    );
}

/// `[]` components have the generated `eval`; `[vm]` and `[vm_dynamic]` ones
/// are shared with the VM and take only its relation bundle.
macro_rules! visit_component {
    ([] $($module:ident)::+, $visitor:expr, $name:expr, $data:expr, $log_size:expr, $kind:expr, $relations:expr) => {
        $visitor.component($name, $data, $($module)::+::eval($log_size, $kind, $relations))
    };
    ([vm] $($module:ident)::+, $visitor:expr, $name:expr, $data:expr, $log_size:expr, $kind:expr, $relations:expr) => {
        $visitor.component(
            $name,
            $data,
            $($module)::+::air::Eval { log_size: $log_size, relations: $relations.vm.clone() },
        )
    };
    ([vm_dynamic] $($module:ident)::+, $visitor:expr, $name:expr, $data:expr, $log_size:expr, $kind:expr, $relations:expr) => {
        $visitor.dynamic_component(
            $name,
            $data,
            $($module)::+::air::Eval { log_size: $log_size, relations: $relations.vm.clone() },
        )
    };
}

macro_rules! component_interaction {
    ([] $($module:ident)::+, $trace:expr, $fixed:expr, $kind:expr, $relations:expr) => {
        $($module)::+::gen_interaction_trace($trace, $fixed, $kind, $relations)
    };
    ([$shared:ident] $($module:ident)::+, $trace:expr, $fixed:expr, $kind:expr, $relations:expr) => {
        $($module)::+::witness::gen_interaction_trace($trace, &$relations.vm)
    };
}

// Shared VM entries already name the component module.
macro_rules! component_width {
    ([] $($module:ident)::+, $width:ident) => { $($module)::+::component::$width };
    ([$shared:ident] $($module:ident)::+, $width:ident) => { $($module)::+::$width };
}

macro_rules! universal_roster {
    ($($(#[$kind:ident])? $name:ident => $($module:ident)::+),+ $(,)?) => {
        /// Canonical component order: commitment, interaction, and composition order.
        pub const UNIVERSAL_COMPONENT_NAMES: [&str; UNIVERSAL_COMPONENT_COUNT] =
            [$(stringify!($name)),+];

        /// Number of universal components and interaction claimed sums.
        pub const UNIVERSAL_COMPONENT_COUNT: usize = [$(stringify!($name)),+].len();

        pub(crate) const TRACE_COLUMN_COUNT: usize =
            0 $(+ component_width!([$($kind)?] $($module)::+, TRACE_COLUMN_COUNT))+;
        pub(crate) const FIXED_COLUMN_COUNT: usize =
            0 $(+ component_width!([$($kind)?] $($module)::+, FIXED_COLUMN_COUNT))+;

        /// Path segments of the module that authors each component's AIR.
        pub const UNIVERSAL_COMPONENT_MODULES: [&[&str]; UNIVERSAL_COMPONENT_COUNT] =
            [$(&[$(stringify!($module)),+]),+];

        /// One value per universal component, in canonical order.
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct PerComponent<T> {
            $(pub $name: T),+
        }

        /// Builds every component in canonical order and hands each one to
        /// `visitor` together with its entry of `data`.
        pub(crate) fn visit_universal_components<D>(
            visitor: &mut impl RosterVisitor<D>,
            log_sizes: &UniversalComponentLogSizes,
            proof_kind: ProofKind,
            relations: &UniversalRelations,
            data: PerComponent<D>,
        ) {
            $(visit_component!(
                [$($kind)?] $($module)::+, visitor, stringify!($name), data.$name,
                log_sizes.$name, proof_kind, relations
            );)+
        }

        /// Generates every interaction trace and claimed sum from the
        /// committed and fixed columns, returning each pair to the caller
        /// as soon as its interaction trace is complete.
        pub(crate) fn gen_universal_interactions(
            original: PerComponent<UniversalTrace>,
            fixed: PerComponent<UniversalTrace>,
            proof_kind: ProofKind,
            relations: &UniversalRelations,
            mut finish_component: impl FnMut(UniversalTrace, UniversalTrace),
        ) -> (PerComponent<UniversalTrace>, PerComponent<SecureField>) {
            $(let $name = {
                let original_columns = original.$name;
                let fixed_columns = fixed.$name;
                let interaction = component_interaction!(
                    [$($kind)?] $($module)::+,
                    &original_columns, &fixed_columns, proof_kind, relations
                );
                finish_component(original_columns, fixed_columns);
                interaction
            };)+
            (
                PerComponent { $($name: $name.0),+ },
                PerComponent { $($name: $name.1),+ },
            )
        }

        impl PerComponent<u32> {
            pub(crate) const fn log_sizes(self) -> [u32; UNIVERSAL_COMPONENT_COUNT] {
                [$(self.$name),+]
            }
        }

        impl<T> PerComponent<T> {
            pub fn from_array(values: [T; UNIVERSAL_COMPONENT_COUNT]) -> Self {
                let [$($name),+] = values;
                Self { $($name),+ }
            }

            pub fn into_array(self) -> [T; UNIVERSAL_COMPONENT_COUNT] {
                [$(self.$name),+]
            }

            pub const fn as_ref(&self) -> PerComponent<&T> {
                PerComponent { $($name: &self.$name),+ }
            }

            pub fn as_mut(&mut self) -> PerComponent<&mut T> {
                PerComponent { $($name: &mut self.$name),+ }
            }
        }
    };
}

universal_roster! {
    control => crate::control_air,
    transcript_air => crate::transcript_air,
    transcript_binding => crate::transcript_binding_air,
    transcript_state => crate::transcript_state_air,
    transcript_word => crate::transcript_word_air,
    transcript_payload => crate::transcript_payload_air,
    pow_check => crate::pow::pow_check_dsl,
    pow_frame => crate::pow::pow_frame_dsl,
    relation_challenge => crate::relation_challenge_air,
    verifier_randomness => crate::verifier_randomness_air,
    statement_input => crate::statement_input_air,
    statement_semantics_input => crate::statement_semantics_input_air,
    vm_public_claim_input => crate::vm_public_claim_input_air,
    vm_public_claim_hash => crate::vm_public_claim_hash_air,
    vm_public_io_hash => crate::vm_public_io_hash_air,
    vm_public_claim_semantics_input => crate::vm_public_claim_semantics_input_air,
    vm_public_logup_input => crate::vm_public_logup_input_air,
    vm_public_logup_control => crate::vm_public_logup_control_air,
    vm_air_composition_input => crate::vm_air_composition_input_air,
    vm_air_composition_control => crate::vm_air_composition_control_air,
    query_bits => crate::query_position_air::query_bits_dsl,
    query_mapping => crate::query_position_air::query_mapping_dsl,
    merkle_root => crate::merkle_root_air,
    trace_merkle => crate::trace_merkle_air,
    pcs_deep_input => crate::pcs_deep_input_air,
    fri_merkle_leaf => crate::fri_merkle_air::fri_merkle_leaf_dsl,
    fri_merkle_node => crate::fri_merkle_air::fri_merkle_node_dsl,
    fri_merkle_anchor => crate::fri_merkle_air::fri_merkle_anchor_dsl,
    fri_verifier_control => crate::fri_verifier_control_air,
    fri_verifier_input => crate::fri_verifier_input_air,
    qm31_mul => crate::qm31_mul,
    qm31_inv => crate::qm31_inv,
    linear_ops => crate::linear_ops,
    merkle_path => crate::merkle_path,
    #[vm_dynamic]
    poseidon2 => air::poseidon2::component,
    #[vm]
    range_check_8_8 => prover::components::lookups::range_check_8_8,
}

/// Per-component table log sizes.
pub type UniversalComponentLogSizes = PerComponent<u32>;

impl<T> PerComponent<T> {
    pub fn from_fn(value: impl FnMut(usize) -> T) -> Self {
        Self::from_array(core::array::from_fn(value))
    }

    pub fn iter(&self) -> core::array::IntoIter<&T, UNIVERSAL_COMPONENT_COUNT> {
        self.as_ref().into_array().into_iter()
    }

    pub fn iter_mut(&mut self) -> core::array::IntoIter<&mut T, UNIVERSAL_COMPONENT_COUNT> {
        self.as_mut().into_array().into_iter()
    }
}

impl<T> IntoIterator for PerComponent<T> {
    type Item = T;
    type IntoIter = core::array::IntoIter<T, UNIVERSAL_COMPONENT_COUNT>;

    fn into_iter(self) -> Self::IntoIter {
        self.into_array().into_iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_fields_follow_the_canonical_order() {
        let positions = PerComponent::from_fn(|index| index);
        assert_eq!(
            [
                positions.control,
                positions.pow_frame,
                positions.range_check_8_8
            ],
            ["control", "pow_frame", "range_check_8_8"].map(|name| {
                UNIVERSAL_COMPONENT_NAMES
                    .iter()
                    .position(|candidate| *candidate == name)
                    .expect("fixture names are in the roster")
            })
        );
    }

    #[test]
    fn iteration_follows_the_canonical_order() {
        let positions = PerComponent::from_fn(|index| index);
        assert!(positions.iter().copied().eq(0..UNIVERSAL_COMPONENT_COUNT));
    }
}

//! Canonical relation registry for the recursion universal AIR.
//!
//! One list fixes the draw order, and that order is load-bearing beyond the
//! proof itself: a recursion child's transcript replays one
//! `DrawRelationChallenge` step per registry entry, so the recursion control
//! plan's challenge count and the self-program's formal parameter binding are
//! both indexed by this registry. Reordering or renaming an entry changes
//! what every recursion verifier must replay.
//!
//! The VM relations are drawn first as one bundle: the shared Poseidon2 and
//! byte-range components take the whole VM `Relations`, whose order is fixed
//! by `Relations::DESCRIPTORS`.

use core::ops::Deref;

use prover::relations::{RelationDescriptor, Relations};
use stwo::core::channel::Channel;
use stwo_constraint_framework::relation;

macro_rules! universal_relations {
    ($($(#[$doc:meta])* $name:ident: $relation:ident($size:tt)),+ $(,)?) => {
        $(relation!($relation, $size);)+

        /// Every relation drawn by the universal AIR, in canonical draw order.
        ///
        /// Dereferences to the VM bundle, so a component names a VM relation
        /// and a recursion relation the same way.
        #[derive(Clone)]
        pub struct UniversalRelations {
            pub vm: Relations,
            $($(#[$doc])* pub $name: $relation,)+
        }

        /// Recursion relations with their registry field names, in draw order.
        const LOCAL_RELATIONS: &[(&str, RelationDescriptor)] = &[$((
            stringify!($name),
            RelationDescriptor { name: stringify!($relation), size: $size },
        )),+];

        impl UniversalRelations {
            pub fn dummy() -> Self {
                Self { vm: Relations::dummy(), $($name: $relation::dummy()),+ }
            }

            /// Draws every relation in registry order.
            pub fn draw(channel: &mut impl Channel) -> Self {
                // Struct fields are evaluated in the order written here.
                Self { vm: Relations::draw(channel), $($name: $relation::draw(channel)),+ }
            }
        }
    };
}

universal_relations! {
    /// Node claim on a decommitment path: tree, depth, index, and digest words.
    /// Path rows consume their own claim and emit the on-path child's; the
    /// verifier's root terms anchor each path.
    merkle_node: MerkleNodeRelation(11),
    /// Circuit values: (circuit_id, node_id, value words). Emitted by the row
    /// computing a node (with multiplicity = its use count) or by fixed input and
    /// constant anchors, and consumed once per use.
    wire: WireRelation(6),
    /// One mandatory verifier step: verifier, sequence, tag, and four arguments.
    verifier_step: VerifierStepRelation(7),
    /// State tuple: verifier, hash session, step, and the complete 16-word state.
    hash_state: HashStateRelation(19),
    /// Data tuple: verifier, hash session, step, and the exact eight-word rate chunk.
    hash_data: HashDataRelation(11),
    /// Output tuple: verifier, hash session, final call, purpose bit, and rate output.
    hash_output: HashOutputRelation(12),
    /// Control tuple fixes every call coordinate and frame-boundary selector.
    hash_call_control: HashCallControlRelation(7),
    /// One padded frame word: verifier, hash session, word index, and value.
    transcript_frame_word: TranscriptFrameWordRelation(4),
    /// One verified final rate output: verifier, hash session, and eight words.
    transcript_frame_output: TranscriptFrameOutputRelation(10),
    /// One PoW operation: verifier, control coordinates, draw coordinates, and output.
    transcript_pow_frame: TranscriptPowFrameRelation(14),
    /// Persistent digest state: verifier, operation boundary, and eight words.
    transcript_digest_state: TranscriptDigestStateRelation(10),
    /// One protocol draw: verifier, control coordinates, and eight output words.
    transcript_draw_output: TranscriptDrawOutputRelation(15),
    /// One typed payload word scoped by verifier and exact control coordinates.
    transcript_payload_word: TranscriptPayloadWordRelation(9),
    /// One shared verifier input word: verifier, source, item, limb, and value.
    verifier_input_word: VerifierInputWordRelation(5),
    /// One proof-of-work check: verifier, kind, call, required bits, and word.
    pow_check: PowCheckRelation(5),
    /// Scoped word: verifier, consumer scope, challenge, word index, and value.
    relation_challenge_word: RelationChallengeWordRelation(5),
    /// Typed word: verifier, semantic kind, item, word index, and value.
    verifier_randomness_word: VerifierRandomnessWordRelation(5),
    /// One scoped canonical statement word: scope, word index, and value.
    statement_word: StatementWordRelation(3),
    /// One fixed claim word, separated by its only permitted consumer.
    vm_public_claim_word: VmPublicClaimWordRelation(3),
    /// One range-checked byte of a fixed u16 claim word: word, byte index, value.
    vm_public_claim_byte: VmPublicClaimByteRelation(3),
    /// One public-IO hash stream word: input/output kind, stream index, and value.
    vm_public_io_word: VmPublicIoWordRelation(3),
    /// Internal state tuple: fixed step and the complete 16-word state.
    vm_public_claim_hash_state: VmPublicClaimHashStateRelation(17),
    /// Internal state tuple: IO kind, fixed step, and the complete state.
    vm_public_io_hash_state: VmPublicIoHashStateRelation(18),
    /// Final application digest tuple: IO kind, limb, and digest word.
    vm_public_io_digest: VmPublicIoDigestRelation(3),
    /// Canonical query bits: verifier, raw-query index, and all 31 bits.
    query_bits: QueryBitsRelation(33),
    /// Individually typed canonical bits consumed by arithmetic verifier circuits.
    query_bit_value: QueryBitValueRelation(4),
    /// Routed position: verifier, purpose, item, raw query, position, and fold offset.
    query_position: QueryPositionRelation(6),
    /// Verifier, tree, query, step, and the complete Poseidon2 state.
    trace_leaf_hash_state: TraceLeafHashStateRelation(20),
    /// Verifier, tree, original column, raw query, and authenticated value.
    trace_query_value: TraceQueryValueRelation(5),
    /// The first FRI layer consumes each secure DEEP answer through four typed words.
    pcs_deep_answer_word: PcsDeepAnswerWordRelation(4),
    /// One chained leaf sponge state: verifier, layer, query, packed leaf, step, state.
    fri_merkle_leaf_state: FriMerkleLeafStateRelation(21),
    /// One authenticated secure word: verifier, layer, query, offset, limb, value.
    fri_merkle_value_word: FriMerkleValueWordRelation(6),
    /// One routed local-subtree root: verifier, layer, query, root position.
    fri_merkle_route: FriMerkleRouteRelation(4),
    /// The external path's exact endpoint, separated from internal node claims.
    fri_merkle_local_root: FriMerkleLocalRootRelation(11),
    /// Routed scalar: verifier, query-purpose, item, query, field, value.
    fri_verifier_route_word: FriVerifierRouteWordRelation(6),
}

/// Total relation challenges drawn for one recursion verification.
pub const UNIVERSAL_RELATION_COUNT: usize = Relations::DESCRIPTORS.len() + LOCAL_RELATIONS.len();

impl UniversalRelations {
    /// One descriptor per drawn relation, in the exact order [`Self::draw`]
    /// consumes them from the channel.
    pub const DESCRIPTORS: [RelationDescriptor; UNIVERSAL_RELATION_COUNT] = {
        let mut descriptors = [RelationDescriptor { name: "", size: 0 }; UNIVERSAL_RELATION_COUNT];
        let vm_count = Relations::DESCRIPTORS.len();
        let mut index = 0;
        while index < UNIVERSAL_RELATION_COUNT {
            descriptors[index] = if index < vm_count {
                Relations::DESCRIPTORS[index]
            } else {
                LOCAL_RELATIONS[index - vm_count].1
            };
            index += 1;
        }
        descriptors
    };

    /// Tuple size of the relation held by `field`, checked at compile time by
    /// every component that declares it.
    pub const fn arity(field: &str) -> usize {
        Self::descriptor(field).size
    }

    /// The field selects the same formal name and width used by the recorder.
    pub(crate) const fn descriptor(field: &str) -> RelationDescriptor {
        let mut index = 0;
        while index < LOCAL_RELATIONS.len() {
            if same_name(LOCAL_RELATIONS[index].0, field) {
                return LOCAL_RELATIONS[index].1;
            }
            index += 1;
        }
        index = 0;
        while index < Relations::DESCRIPTORS.len() {
            // VM relation types share the name of their bundle field.
            if same_name(Relations::DESCRIPTORS[index].name, field) {
                return Relations::DESCRIPTORS[index];
            }
            index += 1;
        }
        panic!("relation is not in the universal registry")
    }
}

impl Deref for UniversalRelations {
    type Target = Relations;

    fn deref(&self) -> &Relations {
        &self.vm
    }
}

const fn same_name(left: &str, right: &str) -> bool {
    let (left, right) = (left.as_bytes(), right.as_bytes());
    if left.len() != right.len() {
        return false;
    }
    let mut index = 0;
    while index < left.len() {
        if left[index] != right[index] {
            return false;
        }
        index += 1;
    }
    true
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use stwo_constraint_framework::FrameworkEval;
    use stwo_constraint_framework::expr::ExprEvaluator;

    use super::super::wire::ProofKind;
    use super::*;
    use crate::roster::{PerComponent, RosterVisitor, visit_universal_components};

    /// Relations drawn inside a shared struct that no roster component
    /// combines: the VM `Relations` bundle is drawn atomically (its components
    /// take the whole struct), so the relations only VM-side tables use come
    /// along unused. The narrow `poseidon2` relation joins them: every
    /// universal hash row is an atomic `poseidon2_io` row, so the narrow and
    /// wide emission lanes stay at zero multiplicity in the recursion AIR.
    const DRAWN_BUT_UNUSED: [&str; 11] = [
        "registers_state",
        "memory_access",
        "program_access",
        "journal",
        "merkle",
        "poseidon2",
        "bitwise",
        "range_check_20",
        "range_check_8_11",
        "range_check_8_8_4",
        "range_check_m31",
    ];

    #[test]
    fn registry_has_forty_eight_unique_relations() {
        let descriptors = UniversalRelations::DESCRIPTORS;
        let names: HashSet<_> = descriptors.iter().map(|entry| entry.name).collect();
        assert_eq!(
            (descriptors.len(), names.len()),
            (UNIVERSAL_RELATION_COUNT, UNIVERSAL_RELATION_COUNT)
        );
    }

    #[test]
    fn registry_opens_with_the_vm_relation_layout() {
        let descriptors = UniversalRelations::DESCRIPTORS;
        assert_eq!(
            &descriptors[..Relations::DESCRIPTORS.len()],
            &Relations::DESCRIPTORS[..]
        );
    }

    fn collect_usage(usage: &mut HashMap<String, usize>, evaluator: &ExprEvaluator) {
        let mut scan = |expr: &stwo_constraint_framework::expr::ExtExpr| {
            for param in expr.collect_variables().ext_params {
                if let Some(name) = param.strip_suffix("_z") {
                    usage.entry(name.to_owned()).or_insert(1);
                } else if let Some((name, index)) = param.rsplit_once("_alpha") {
                    if let Ok(index) = index.parse::<usize>() {
                        usage
                            .entry(name.to_owned())
                            .and_modify(|size| *size = (*size).max(index + 1))
                            .or_insert(index + 1);
                    }
                }
            }
        };
        // Relation combines are stored as extension intermediates and only
        // referenced by name from fractions and constraints, so the scan must
        // cover the intermediate bodies themselves.
        for constraint in &evaluator.constraints {
            scan(constraint);
        }
        for ext_intermediate in evaluator.ext_intermediates.values() {
            scan(ext_intermediate);
        }
        for fraction in &evaluator.logup.fracs {
            scan(&fraction.numerator);
            scan(&fraction.denominator);
        }
    }

    #[derive(Default)]
    struct UsageCollector(HashMap<String, usize>);

    impl RosterVisitor<()> for UsageCollector {
        fn component<E: FrameworkEval + Clone + Sync + 'static>(
            &mut self,
            _name: &'static str,
            (): (),
            eval: E,
        ) {
            collect_usage(&mut self.0, &eval.evaluate(ExprEvaluator::new()));
        }

        // The formal evaluator is exponential on the Poseidon2 permutation.
        fn dynamic_component(
            &mut self,
            _name: &'static str,
            (): (),
            _eval: air::poseidon2::component::air::Eval,
        ) {
        }
    }

    fn universal_relation_usage() -> HashMap<String, usize> {
        let mut collector = UsageCollector::default();
        visit_universal_components(
            &mut collector,
            &PerComponent::from_fn(|_| 5),
            ProofKind::SegmentLeaf,
            &UniversalRelations::dummy(),
            PerComponent::default(),
        );
        collector.0
    }

    // The poseidon2 permutation nests its round expressions without shared
    // intermediates, so the formal-forest evaluator is exponential for it;
    // its VM relations are covered by the authoritative DESCRIPTORS registry.
    #[test]
    fn poseidon2_relations_are_covered_by_the_vm_registry() {
        let descriptors = UniversalRelations::DESCRIPTORS;
        for name in ["poseidon2", "poseidon2_io"] {
            assert!(
                Relations::DESCRIPTORS
                    .iter()
                    .any(|entry| entry.name == name)
                    && descriptors[..Relations::DESCRIPTORS.len()]
                        .iter()
                        .any(|entry| entry.name == name),
                "poseidon2 relation {name} is not in the registry prefix"
            );
        }
    }

    #[test]
    fn every_component_relation_is_registered_with_enough_alpha_powers() {
        let descriptors = UniversalRelations::DESCRIPTORS;
        let usage = universal_relation_usage();
        for (name, needed) in &usage {
            let entry = descriptors
                .iter()
                .find(|entry| entry.name == name)
                .unwrap_or_else(|| panic!("relation {name} used by a component is unregistered"));
            assert!(
                entry.size >= *needed,
                "relation {name} needs {needed} alpha powers, registry has {}",
                entry.size
            );
        }
    }

    #[test]
    fn only_shared_struct_passengers_are_registered_but_unused() {
        let descriptors = UniversalRelations::DESCRIPTORS;
        let usage = universal_relation_usage();
        let mut unused: Vec<&str> = descriptors
            .iter()
            .map(|entry| entry.name)
            .filter(|name| !usage.contains_key(*name))
            .collect();
        unused.sort_unstable();
        let mut expected = DRAWN_BUT_UNUSED;
        expected.sort_unstable();
        assert_eq!(unused, expected);
    }

    #[test]
    fn field_names_do_not_shadow_vm_relations() {
        assert!(LOCAL_RELATIONS.iter().all(|(field, _)| {
            Relations::DESCRIPTORS
                .iter()
                .all(|descriptor| descriptor.name != *field)
        }));
    }
}

//! The generated fixed tables schedule no LogUp entry on a padding row.
//!
//! Many multiplicities are products of fixed columns. The constraints do not
//! relate those columns to each other, so the tables themselves must hold a
//! zero multiplicity wherever the row mask or the enabler is zero.

use std::collections::{BTreeMap, BTreeSet};

use num_traits::Zero;
use rstest::rstest;
use stwo::core::fields::m31::{BaseField, P};
use stwo::core::poly::circle::CanonicCoset;
use stwo::prover::backend::Column;
use stwo::prover::poly::circle::CircleEvaluation;
use stwo_constraint_framework::FrameworkEval;

use crate::padding_analysis::{Gate, analyze_padding};
use crate::query_position_air::query_mapping_dsl;
use crate::roster::{RosterVisitor, visit_universal_components};
use crate::transcript_payload_air;
use crate::universal_relations::UniversalRelations;
use crate::universal_witness::{UniversalPreprocessing, UniversalTrace};
use crate::wire::ProofKind;

/// Entries with a nonzero multiplicity on a switched-off row.
struct ScheduleCheck {
    kind: ProofKind,
    active: BTreeSet<String>,
}

impl ScheduleCheck {
    fn inspect<E: FrameworkEval>(&mut self, name: &'static str, table: &UniversalTrace, eval: &E) {
        let analysis = analyze_padding(eval, Some(self.kind));
        assert_eq!(analysis.fixed.len(), table.len(), "{name} fixed columns");
        let mut columns = BTreeMap::new();
        for entry in analysis.entries {
            // A kind may use rows of another kind's schedule.
            let Some(multiplicity) = entry.multiplicity.filter(|_| entry.gate != Gate::KindMask)
            else {
                continue;
            };
            if multiplicity == Default::default() {
                continue;
            }
            for var in entry
                .off_when_zero
                .iter()
                .chain([&multiplicity])
                .flat_map(|p| p.vars())
            {
                let position = analysis.fixed.iter().position(|&fixed| fixed == var);
                columns
                    .entry(var)
                    .or_insert_with(|| table[position.expect("fixed variable")].values.to_cpu());
            }
            let is_active_padding = |row: &usize| {
                entry
                    .off_when_zero
                    .iter()
                    .all(|gate| gate.on_row(&columns, *row).is_zero())
                    && !multiplicity.on_row(&columns, *row).is_zero()
            };
            let rows = table[0].values.len();
            if let Some(row) = (0..rows).find(is_active_padding) {
                self.active.insert(format!(
                    "{name} entry {} on {:?} at row {row}, {:?}",
                    entry.index, entry.gate, self.kind
                ));
            }
        }
    }
}

impl RosterVisitor<&UniversalTrace> for ScheduleCheck {
    fn component<E: FrameworkEval + Clone + Sync + 'static>(
        &mut self,
        name: &'static str,
        table: &UniversalTrace,
        eval: E,
    ) {
        self.inspect(name, table, &eval);
    }

    fn dynamic_component(
        &mut self,
        name: &'static str,
        table: &UniversalTrace,
        eval: air::poseidon2::component::air::Eval,
    ) {
        self.inspect(name, table, &eval);
    }
}

#[test]
fn fixed_tables_schedule_no_entry_on_a_padding_row() {
    let profile = crate::profile::frozen_protocol_profile().expect("frozen profile is valid");
    let tables = UniversalPreprocessing::new(&profile)
        .and_then(|fixed| {
            fixed.preprocessed_components(&profile.recursion_program().column_log_sizes()[0])
        })
        .expect("universal preprocessing is valid");
    let mut active = BTreeSet::new();
    for kind in [
        ProofKind::SegmentLeaf,
        ProofKind::BinaryNode,
        ProofKind::EmptyLeaf,
    ] {
        let mut check = ScheduleCheck {
            kind,
            active: BTreeSet::new(),
        };
        visit_universal_components(
            &mut check,
            &crate::profile::recursion_component_log_sizes(),
            kind,
            &UniversalRelations::dummy(),
            tables.as_ref(),
        );
        active.extend(check.active);
    }
    assert!(active.is_empty(), "{active:#?}");
}

#[test]
fn an_entry_scheduled_outside_the_row_mask_is_reported() {
    let eval = query_mapping_dsl::eval(4, ProofKind::SegmentLeaf, &UniversalRelations::dummy());
    let analysis = analyze_padding(&eval, Some(ProofKind::SegmentLeaf));
    let row_mask = analysis
        .entries
        .iter()
        .find(|entry| entry.gate == Gate::RowMask)
        .map(|entry| entry.off_when_zero[0].vars())
        .expect("the component has a row mask");
    let columns = analysis
        .fixed
        .iter()
        .map(|var| u32::from(!row_mask.contains(var)));
    let columns = columns.collect::<Vec<_>>();
    // Every column but the row mask is set on all rows.
    let domain = CanonicCoset::new(4).circle_domain();
    let table = columns
        .into_iter()
        .map(|value| {
            let values = (0..16).map(|_| BaseField::from(value)).collect();
            CircleEvaluation::new(domain, values)
        })
        .collect();
    let mut check = ScheduleCheck {
        kind: ProofKind::SegmentLeaf,
        active: BTreeSet::new(),
    };
    check.inspect("query_mapping", &table, &eval);
    assert!(!check.active.is_empty());
}

/// Entries reported when every payload row lies outside the row mask.
fn payload_entries_off_the_row_mask(use_count: u32) -> usize {
    let eval =
        transcript_payload_air::eval(4, ProofKind::SegmentLeaf, &UniversalRelations::dummy());
    let domain = CanonicCoset::new(4).circle_domain();
    let table = transcript_payload_air::preprocessed_column_ids()
        .iter()
        .map(|column| {
            let value = match column.id.as_str() {
                "recursion_transcript_payload_row_mask" => 0,
                "recursion_transcript_payload_input_use_count" => use_count,
                _ => 1,
            };
            let values = (0..16).map(|_| BaseField::from(value)).collect();
            CircleEvaluation::new(domain, values)
        })
        .collect();
    let mut check = ScheduleCheck {
        kind: ProofKind::SegmentLeaf,
        active: BTreeSet::new(),
    };
    check.inspect("transcript_payload", &table, &eval);
    let on_row_mask = |entry: &&String| entry.contains("on RowMask");
    check.active.iter().filter(on_row_mask).count()
}

#[rstest]
#[case::emitted_for_three_readers(3)]
#[case::consumed(P - 1)]
fn a_fixed_use_count_outside_the_row_mask_is_reported(#[case] use_count: u32) {
    assert_eq!(
        payload_entries_off_the_row_mask(use_count),
        payload_entries_off_the_row_mask(0) + 1
    );
}

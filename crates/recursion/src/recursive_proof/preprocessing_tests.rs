//! Fixed columns prepared for another protocol or another geometry are refused.

use rstest::rstest;

use super::*;
use crate::profile::frozen_protocol_profile;
use crate::test_fixtures::digest;

/// Verdict on the frozen preprocessing after `change`.
fn verdict_after(change: fn(&mut RecursionPreprocessing)) -> Result<(), String> {
    let profile = frozen_protocol_profile().expect("frozen profile is valid");
    let mut preprocessing = RecursionPreprocessing::without_fixed_columns(&profile);
    change(&mut preprocessing);
    validate_preprocessing(&profile, &preprocessing).map_err(|error| error.to_string())
}

const GEOMETRY: RecursionProofError =
    RecursionProofError::Geometry("preprocessing differs from the frozen recursion AIR");

#[rstest]
#[case::protocol(|fixed: &mut RecursionPreprocessing| fixed.protocol = ProtocolId::from(digest(90)), RecursionProofError::ProtocolMismatch)]
#[case::table_size(|fixed: &mut RecursionPreprocessing| fixed.component_log_sizes.control += 1, GEOMETRY)]
#[case::column_size(|fixed: &mut RecursionPreprocessing| fixed.column_log_sizes[3][0] += 1, GEOMETRY)]
#[case::column_name(|fixed: &mut RecursionPreprocessing| fixed.ids.swap(0, 1), GEOMETRY)]
fn preprocessing_of_another_profile_is_refused(
    #[case] change: fn(&mut RecursionPreprocessing),
    #[case] expected: RecursionProofError,
) {
    assert_eq!(verdict_after(change), Err(expected.to_string()));
}

#[test]
fn the_frozen_preprocessing_is_accepted() {
    assert_eq!(verdict_after(|_| ()), Ok(()));
}

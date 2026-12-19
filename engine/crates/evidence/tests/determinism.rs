//! Any order of the same records gives the same evidence view.

mod support;

use hypertrial_evidence::evidence;
use proptest::prelude::*;
use std::collections::BTreeSet;
use support::*;

/// A deterministic shuffle of `values` from `seed`.
fn shuffled(mut values: Vec<serde_json::Value>, seed: u64) -> Vec<serde_json::Value> {
    let mut state = seed | 1;
    for i in (1..values.len()).rev() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let j = (state % (i as u64 + 1)) as usize;
        values.swap(i, j);
    }
    values
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn the_view_does_not_depend_on_record_order(seed in any::<u64>()) {
        let base = evidence(
            &fixture_network(),
            &network_of(&without_results(&fixture_values())),
            &same_symbols(REV, REV),
            &BTreeSet::new(),
        )
        .expect("evidence");
        let values = shuffled(fixture_values(), seed);
        let other = evidence(
            &network_of(&values),
            &network_of(&shuffled(without_results(&fixture_values()), seed)),
            &same_symbols(REV, REV),
            &BTreeSet::new(),
        )
        .expect("evidence");
        prop_assert_eq!(base, other);
    }
}

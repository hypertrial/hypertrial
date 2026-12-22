//! Any order of the same inputs gives the same output.

mod support;

use hypertrial_decision::{
    ImplementationRuns, ProposedMatch, RevisionFacts, carry_over, judge_proposals, judge_search,
    source_candidates,
};
use proptest::prelude::*;
use std::collections::BTreeMap;
use support::*;

fn shuffled<T: Clone>(mut items: Vec<T>, seed: u64) -> Vec<T> {
    let mut state = seed | 1;
    for i in (1..items.len()).rev() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let j = (state % (i as u64 + 1)) as usize;
        items.swap(i, j);
    }
    items
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn carry_proposals_and_search_do_not_depend_on_input_order(seed in any::<u64>()) {
        let previous = fixture_values();
        let mut current = next_revision(&previous);
        for name in ["claim-x", "claim-y"] {
            let mut claim = value_of(&current, "claim-size-bounded");
            claim["id"] = serde_json::json!(name);
            claim["status"] = serde_json::json!("proposed");
            current.push(claim);
        }
        let facts = RevisionFacts::new(
            revision(REV),
            revision(NEW_REV),
            symbols(&[DEQUEUE]),
            runs(&[("check-full-enqueue", passing())]),
        );
        let base_carry = carry_over(&network_of(&previous), &network_of(&current), &same_symbols(REV, NEW_REV), &facts)
            .expect("carried");
        let shuffled_carry = carry_over(
            &network_of(&shuffled(previous.clone(), seed)),
            &network_of(&shuffled(current.clone(), seed)),
            &same_symbols(REV, NEW_REV),
            &facts,
        )
        .expect("carried");
        prop_assert_eq!(&base_carry, &shuffled_carry);

        let proposals = vec![
            ProposedMatch { edge: id("edge-a"), new_claim: id("claim-x"), orphan: id("claim-full-rejects"), runs: runs(&[("check-full-enqueue", passing())]) },
            ProposedMatch { edge: id("edge-b"), new_claim: id("claim-y"), orphan: id("claim-size-bounded"), runs: BTreeMap::new() },
        ];
        let network = network_of(&current);
        let forward = judge_proposals(&network, &base_carry, &proposals).expect("judged");
        let backward = judge_proposals(&network, &base_carry, &shuffled(proposals, seed)).expect("judged");
        prop_assert_eq!(forward, backward);

        let impls = vec![
            ImplementationRuns { implementation: "alpha".to_owned(), results: runs(&[("check-full-enqueue", passing())]) },
            ImplementationRuns { implementation: "beta".to_owned(), results: runs(&[("check-full-enqueue", failing())]) },
        ];
        let forward = judge_search(&network, &impls).expect("judged");
        let backward = judge_search(&network, &shuffled(impls, seed)).expect("judged");
        prop_assert_eq!(forward, backward);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn source_candidates_do_not_depend_on_record_order(seed in any::<u64>()) {
        let mut values = fixture_values();
        let mut doc = value_of(&values, "source-spec-capacity");
        doc["id"] = serde_json::json!("source-spec-capacity-b");
        doc["path"] = serde_json::json!("docs/spec-b.md");
        values.push(doc);
        let mut claim = value_of(&values, "claim-full-rejects");
        claim["id"] = serde_json::json!("claim-full-rejects-b");
        values.push(claim);
        values.push(serde_json::json!({
            "type": "cites",
            "id": "edge-full-b-cites-spec",
            "revision": REV,
            "provenance": "engine",
            "from": "claim-full-rejects-b",
            "to": "source-spec-capacity-b"
        }));
        let base = source_candidates(&network_of(&values));
        prop_assert_eq!(base.len(), 1);
        prop_assert_eq!(source_candidates(&network_of(&shuffled(values, seed))), base);
    }
}

//! Every decision function gives the same answer whatever order its inputs come in, and the same answer twice.

mod support;

use hypertrial_contracts::{Network, Record, RunOutcome};
use hypertrial_decision::{
    CheckFacts, RevisionFacts, SearchRun, carry_over, corroborate, judge_search,
    sources_disagree_candidates,
};
use hypertrial_evidence::Changes;
use proptest::prelude::*;
use std::collections::BTreeMap;
use support::{NEW_REV, fixture_values, id, symbol};

/// Permutes `items` by sorting on random keys. Every order is reachable.
fn permuted<T: Clone>(items: &[T], keys: &[u64]) -> Vec<T> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|&index| keys.get(index).copied().unwrap_or(0));
    order
        .into_iter()
        .filter_map(|index| items.get(index).cloned())
        .collect()
}

fn network_from(values: &[serde_json::Value]) -> Network {
    Network::new(
        values
            .iter()
            .map(|value| Record::from_value(value).expect("valid record"))
            .collect(),
    )
    .expect("valid network")
}

fn outcome(index: u8) -> RunOutcome {
    [RunOutcome::Passed, RunOutcome::Failed, RunOutcome::Error][usize::from(index % 3)]
}

proptest! {
    #[test]
    fn the_decision_outputs_do_not_depend_on_input_order(
        keys in proptest::collection::vec(any::<u64>(), 15),
        run_keys in proptest::collection::vec(any::<u64>(), 3),
        old in any::<u8>(),
        new in any::<u8>(),
    ) {
        let values = fixture_values();
        let shuffled = permuted(&values, &keys);
        let network = network_from(&values);
        let reordered = network_from(&shuffled);

        // The status rule.
        let changes = Changes::default();
        let claim = id("claim-full-rejects");
        let first = corroborate(&network, &claim, &changes).expect("the claim");
        prop_assert_eq!(&first, &corroborate(&reordered, &claim, &changes).expect("the claim"));
        prop_assert_eq!(&first, &corroborate(&network, &claim, &changes).expect("the claim"));

        // Carry-over, with the facts in both orders of construction.
        let facts = RevisionFacts {
            revision: hypertrial_contracts::Revision::new(NEW_REV).expect("revision"),
            resolving: [symbol("waiting_queue.WaitingQueue.enqueue"), symbol("waiting_queue.WaitingQueue")].into_iter().collect(),
            checks: BTreeMap::from([(id("check-full-enqueue"), CheckFacts { old_outcome: outcome(old), new_outcome: Some(outcome(new)) })]),
        };
        let report = carry_over(&network, &facts).expect("facts");
        prop_assert_eq!(&report, &carry_over(&reordered, &facts).expect("facts"));

        // The search for useless implementations, with its runs in shuffled order.
        let runs = vec![
            SearchRun { implementation: "empty".to_owned(), claim: claim.clone(), obligations: BTreeMap::from([(id("obligation-size-unchanged"), outcome(old))]) },
            SearchRun { implementation: "identity".to_owned(), claim: claim.clone(), obligations: BTreeMap::from([(id("obligation-size-unchanged"), outcome(new))]) },
            SearchRun { implementation: "constant".to_owned(), claim: claim.clone(), obligations: BTreeMap::from([(id("obligation-size-unchanged"), outcome(old ^ new))]) },
        ];
        let judged = judge_search(&network, &runs).expect("runs");
        let shuffled_runs = permuted(&runs, &run_keys);
        prop_assert_eq!(&judged, &judge_search(&network, &shuffled_runs).expect("runs"));

        // Candidate findings.
        let candidates = sources_disagree_candidates(&network);
        prop_assert_eq!(&candidates, &sources_disagree_candidates(&reordered));
        prop_assert_eq!(candidates, sources_disagree_candidates(&network));
    }
}

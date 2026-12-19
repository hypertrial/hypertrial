//! Every list is the same whatever order the records were given in, and whatever the changes are.

mod support;

use hypertrial_contracts::{Network, Record};
use hypertrial_evidence::{Changes, evidence};
use proptest::prelude::*;
use serde_json::Value;
use support::{ENQUEUE, fixture_values, id, symbols};

/// Permutes `items` by sorting them on random keys. Every order is reachable.
fn permuted<T: Clone>(items: &[T], keys: &[u64]) -> Vec<T> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|&index| keys.get(index).copied().unwrap_or(0));
    order
        .into_iter()
        .filter_map(|index| items.get(index).cloned())
        .collect()
}

fn network_from(values: &[Value]) -> Network {
    Network::new(
        values
            .iter()
            .map(|value| Record::from_value(value).expect("valid record"))
            .collect(),
    )
    .expect("valid network")
}

proptest! {
    #[test]
    fn the_evidence_view_does_not_depend_on_the_order_of_the_records(
        keys in proptest::collection::vec(any::<u64>(), 15),
        changed in proptest::sample::subsequence(
            vec![
                "claim-full-rejects",
                "assumption-single-thread",
                "source-spec-capacity",
                "claim-size-bounded",
            ],
            0..=4,
        ),
    ) {
        let values = fixture_values();
        let shuffled = permuted(&values, &keys);
        let changes = Changes {
            records: changed.iter().map(|text| id(text)).collect(),
            symbols: symbols(&[ENQUEUE]),
        };
        let inventory = symbols(&[ENQUEUE, "waiting_queue.WaitingQueue.dequeue"]);
        let original = evidence(&network_from(&values), &changes, &inventory);
        let reordered = evidence(&network_from(&shuffled), &changes, &inventory);
        prop_assert_eq!(&original, &reordered);
        // Asking twice gives the same answer.
        prop_assert_eq!(original, evidence(&network_from(&values), &changes, &inventory));
    }
}

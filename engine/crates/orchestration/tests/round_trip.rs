//! Records, logs and networks round-trip through the store byte for byte.

mod common;

use common::*;
use hypertrial_contracts::{
    Basis, Digest, LineRange, Network, Record, RelPath, Source, SourceRole,
};
use proptest::prelude::*;
use std::fs;

#[test]
fn fixture_network_loads_back_and_is_byte_identical() {
    let (_dir, state, store) = fresh();
    let records = fixture_records();
    let (manifest, digest) = commit(&store, &records);

    let (network, loaded) = store.load_network(&revision()).expect("load");
    assert_eq!(network, network_of(&records));
    assert_eq!(loaded, manifest);
    assert_eq!(store.head(&revision()).expect("head"), Some(digest));

    for record in &records {
        let stored = store
            .get_record(&record.digest().expect("digest"))
            .expect("get record");
        assert_eq!(stored, *record);
    }
    let on_disk = fs::read(
        target_dir(&state)
            .join("networks")
            .join(format!("{digest}.json")),
    )
    .expect("manifest file");
    assert_eq!(on_disk, manifest.canonical_bytes().expect("canonical"));
    assert!(store.verify().ok());
}

#[test]
fn the_fixture_log_is_stored_under_its_digest() {
    let (_dir, _state, store) = fresh();
    let digest = store.put_log(TEST_LOG).expect("put log");
    assert_eq!(digest, Digest::of_bytes(TEST_LOG));
    assert_eq!(store.get_log(&digest).expect("get log"), TEST_LOG);
}

/// A claim with a basis and a guarantee drawn from the generator, plus one source.
fn build(claims: &[(String, String, bool, u64)]) -> Vec<Record> {
    let mut records = vec![Record::Source(Source {
        common: engine_common("src-0001"),
        path: RelPath::new("waiting_queue/queue.py").expect("path"),
        lines: LineRange::new(1, 5).expect("lines"),
        role: SourceRole::Code,
        content_digest: Digest::of_bytes(b"def enqueue(): ..."),
    })];
    for (id, guarantee, inferred, micro) in claims {
        let basis = if *inferred {
            Basis::Inferred
        } else {
            Basis::Stated
        };
        records.push(claim(id, guarantee, basis, *micro));
    }
    records
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// Any network the constructors accept round-trips through the store unchanged, and its manifest is byte-stable.
    #[test]
    fn any_valid_network_round_trips(
        claims in prop::collection::btree_map(
            "[a-z][a-z0-9]{0,8}",
            ("[a-z]{1,8}( [a-z]{1,8}){0,3}", any::<bool>(), 0u64..1_000_000),
            1..6,
        ),
    ) {
        let claims: Vec<(String, String, bool, u64)> = claims
            .into_iter()
            .map(|(id, (text, inferred, micro))| (id, text, inferred, micro))
            .collect();
        let records = build(&claims);
        let (_dir, _state, store) = fresh();
        let (manifest, _digest) = commit(&store, &records);

        let (network, loaded) = store.load_network(&revision()).expect("load");
        prop_assert_eq!(&network, &Network::new(records.clone()).expect("valid"));
        prop_assert_eq!(&loaded, &manifest);
        prop_assert_eq!(
            loaded.canonical_bytes().expect("canonical"),
            manifest.canonical_bytes().expect("canonical")
        );
        for record in &records {
            let stored = store.get_record(&record.digest().expect("digest")).expect("get");
            prop_assert_eq!(stored.canonical_bytes().expect("c"), record.canonical_bytes().expect("c"));
        }
    }
}

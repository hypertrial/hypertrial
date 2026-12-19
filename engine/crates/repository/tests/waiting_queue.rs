//! The real target: `waiting-queue` at revision 246b8b2. It runs only when `HYPERTRIAL_WAITING_QUEUE` names a checkout
//! of that repository, and otherwise prints the reason and passes without testing anything.

use hypertrial_contracts::{LineRange, Symbol};
use hypertrial_repository::{Python, Repository, Resolution, SymbolIndex, SymbolKind};
use std::path::PathBuf;

const REVISION: &str = "246b8b2f94f7004707a42582b1560eba41178ea7";

#[test]
fn waiting_queue_enqueue_resolves_at_the_pinned_revision() {
    let Some(checkout) = std::env::var_os("HYPERTRIAL_WAITING_QUEUE") else {
        eprintln!(
            "skipped: HYPERTRIAL_WAITING_QUEUE is not set; point it at a waiting-queue checkout"
        );
        return;
    };
    let repository = Repository::open(&PathBuf::from(checkout)).expect("the checkout opens");
    let revision = repository.pin(REVISION).expect("the revision exists");
    let out = tempfile::tempdir().expect("temp dir");
    let snapshot = repository
        .export(&revision, &out.path().join("snapshot"))
        .expect("the tree exports");
    let index = SymbolIndex::build(&snapshot, &[&Python]).expect("indexes");

    assert!(index.faults().is_empty(), "{:?}", index.faults());
    // The package re-exports WaitingQueue from its queue module, and the class is generic (PEP 695).
    let expected = LineRange::new(36, 44).expect("the enqueue body spans lines 36 to 44");
    for name in [
        "waiting_queue.WaitingQueue.enqueue",
        "waiting_queue.queue.WaitingQueue.enqueue",
    ] {
        let resolution = index.resolve(&Symbol::new(name).expect("a valid symbol"));
        match resolution {
            Resolution::Defined(definition) => {
                assert_eq!(
                    definition.symbol.as_str(),
                    "waiting_queue.queue.WaitingQueue.enqueue",
                    "{name}"
                );
                assert_eq!(definition.kind, SymbolKind::Method, "{name}");
                assert_eq!(
                    definition.path.as_str(),
                    "src/waiting_queue/queue.py",
                    "{name}"
                );
                assert_eq!(definition.lines, expected, "{name}");
            }
            other => panic!("{name} should resolve, got {other:?}"),
        }
    }
}

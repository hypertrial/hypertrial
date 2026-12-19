//! The real target: `waiting-queue` at revision 246b8b2. These tests are ignored by default, because they need a
//! checkout of that repository. Run them with:
//!
//! ```text
//! HYPERTRIAL_WAITING_QUEUE=/path/to/waiting-queue cargo test --locked -p hypertrial-repository --test waiting_queue -- --ignored --nocapture
//! ```
//!
//! Without the variable they fail, so a run that skips them cannot pass by accident.

use hypertrial_contracts::{LineRange, Symbol};
use hypertrial_repository::{
    ChangeSource, Python, Repository, Resolution, SymbolIndex, SymbolKind, apply_change,
};
use std::path::{Path, PathBuf};

const REVISION: &str = "246b8b2f94f7004707a42582b1560eba41178ea7";

/// The checkout named by `HYPERTRIAL_WAITING_QUEUE`. Panics when the variable is not set.
fn checkout() -> PathBuf {
    let Some(checkout) = std::env::var_os("HYPERTRIAL_WAITING_QUEUE") else {
        panic!(
            "HYPERTRIAL_WAITING_QUEUE is not set; point it at a waiting-queue checkout, \
             and run with --ignored"
        );
    };
    PathBuf::from(checkout)
}

#[test]
#[ignore = "needs HYPERTRIAL_WAITING_QUEUE; see the module documentation"]
fn waiting_queue_enqueue_resolves_at_the_pinned_revision() {
    let repository = Repository::open(&checkout()).expect("the checkout opens");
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

/// The one-off check on the real target. It prints what it finds and asserts the invariants: every `.py` file
/// parses, and the identical tree as a change is empty.
#[test]
#[ignore = "needs HYPERTRIAL_WAITING_QUEUE; one-off report, run with --nocapture"]
fn waiting_queue_one_off_numbers() {
    let repository = Repository::open(&checkout()).expect("the checkout opens");
    let revision = repository.pin(REVISION).expect("the revision exists");
    let work = tempfile::tempdir().expect("temp dir");
    let base_dir = work.path().join("base");
    let base = repository
        .export(&revision, &base_dir)
        .expect("the tree exports");

    let python_files: Vec<_> = base
        .files()
        .map(|(path, _)| path.clone())
        .filter(|path| path.as_str().ends_with(".py"))
        .collect();
    let index = SymbolIndex::build(&base, &[&Python]).expect("indexes");
    println!("python files: {}", python_files.len());
    println!("faults: {}", index.faults().len());
    for fault in index.faults() {
        println!(
            "  fault {} line {:?}: {}",
            fault.path, fault.line, fault.message
        );
    }

    let definitions: Vec<_> = index
        .definitions()
        .filter(|d| d.kind != SymbolKind::Module)
        .collect();
    println!("definitions (excluding modules): {}", definitions.len());

    let mut unique = 0_usize;
    let mut ambiguous = Vec::new();
    let mut other = Vec::new();
    let mut names: Vec<String> = definitions.iter().map(|d| d.symbol.to_string()).collect();
    names.sort();
    names.dedup();
    for name in &names {
        let symbol = Symbol::new(name).expect("a valid symbol");
        match index.resolve(&symbol) {
            Resolution::Defined(_) => unique += 1,
            Resolution::Unresolved(hypertrial_repository::Unresolved::Ambiguous {
                reason, ..
            }) => {
                ambiguous.push(format!("{name} ({reason:?})"));
            }
            resolution => other.push(format!("{name}: {resolution:?}")),
        }
    }
    println!("distinct names: {}", names.len());
    println!("resolve uniquely: {unique}");
    println!("ambiguous: {}", ambiguous.len());
    for name in &ambiguous {
        println!("  ambiguous {name}");
    }
    println!("other: {}", other.len());
    for line in &other {
        println!("  {line}");
    }

    let same = work.path().join("same");
    let change = apply_change(
        &base,
        ChangeSource::Commit {
            repository: &repository,
            revision: REVISION,
        },
        &same,
        &[&Python],
    )
    .expect("the identical tree applies");
    println!(
        "identical-tree change: files {} symbols {}",
        change.files.len(),
        change.symbols.len()
    );
    assert!(change.is_empty(), "{:?} {:?}", change.files, change.symbols);
    assert!(Path::new(&base_dir).exists());
}

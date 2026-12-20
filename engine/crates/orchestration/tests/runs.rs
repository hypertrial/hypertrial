//! Run directories: the typed API the loops write through, the lock it needs, and how `verify` reads a run directory.
//! A run directory holds the journal and the index, and nothing else the store checks.

mod common;

use common::*;
use hypertrial_contracts::{Cost, RecordId, Text};
use hypertrial_orchestration::Error;
use hypertrial_orchestration::ports::IdKind;
use hypertrial_orchestration::store::{JournalEntry, RunDir, Store, TransferOutcome};
use std::fs;

/// Allocates run 1 from the store's counter, as a loop does, and returns its directory.
/// A run's first line, which the index rules admit.
const RUN_LINE: &str = r#"{"kind":"run","run":"run-0001","build":"b","search":"off"}"#;

fn run_on(store: &Store) -> RunDir<'_> {
    assert_eq!(
        store.allocate_id(IdKind::Run).expect("run id").as_str(),
        "run-0001"
    );
    store.run_dir(&run_one()).expect("run dir")
}

fn intent() -> JournalEntry {
    JournalEntry::Intent {
        call: call_id(1),
        stage: Text::new("claims-stated").expect("stage"),
        worst_case: Cost::from_micro_dollars(5_000),
    }
}

fn transfer() -> JournalEntry {
    JournalEntry::Transfer {
        call: call_id(1),
        stage: Text::new("claims-stated").expect("stage"),
        model: Text::new("claude-haiku-5-5").expect("model"),
        outcome: TransferOutcome::Replied,
        charged: Cost::from_micro_dollars(1_200),
    }
}

#[test]
fn a_run_directory_takes_only_run_identifiers() {
    let (_dir, _state, store) = fresh();
    assert!(matches!(
        store.run_dir(&RecordId::new("clm-0001").expect("id")),
        Err(Error::Corrupt { .. })
    ));
    for name in ["run-1", "run-00001x", "run"] {
        assert!(
            matches!(
                store.run_dir(&RecordId::new(name).expect("id")),
                Err(Error::Corrupt { .. })
            ),
            "accepted {name}"
        );
    }
    let run = run_on(&store);
    assert_eq!(run.id(), &run_one());
}

#[test]
fn nothing_is_created_until_the_first_write() {
    let (_dir, state, store) = fresh();
    let run = run_on(&store);
    assert!(run.journal_entries().expect("empty").is_empty());
    assert!(run.index_lines().expect("empty").is_empty());
    assert!(!run_dir_of(&state, "run-0001").exists());

    run.append_index("{\"reply\":1}").expect("append");
    assert!(run_dir_of(&state, "run-0001").join("index.jsonl").is_file());
}

#[test]
fn index_lines_round_trip_in_order() {
    let (_dir, _state, store) = fresh();
    let run = run_on(&store);
    for line in ["{\"a\":1}", "stage record", "{\"b\":[2,3]}"] {
        run.append_index(line).expect("append");
    }
    assert!(store.take_repairs().is_empty(), "no torn line was removed");
    assert_eq!(
        run.index_lines().expect("lines"),
        vec!["{\"a\":1}", "stage record", "{\"b\":[2,3]}"]
    );
}

#[test]
fn an_index_line_that_is_empty_or_breaks_a_line_is_refused() {
    let (_dir, _state, store) = fresh();
    let run = run_on(&store);
    for line in ["", "a\nb", "a\rb"] {
        assert!(
            matches!(run.append_index(line), Err(Error::Encode { .. })),
            "accepted {line:?}"
        );
    }
    assert!(run.index_lines().expect("lines").is_empty());
}

#[test]
fn a_torn_index_line_is_a_notice_to_verify_and_an_error_to_read_until_an_append_removes_it() {
    let (_dir, state, store) = fresh();
    let run = run_on(&store);
    run.append_index(RUN_LINE).expect("append");
    let index = run_dir_of(&state, "run-0001").join("index.jsonl");
    let mut torn = format!("{RUN_LINE}\n").into_bytes();
    torn.extend_from_slice(b"{\"kind\":\"void\",\"ke");
    fs::write(&index, torn).expect("tear");

    let report = store.verify();
    assert!(report.ok(), "faults: {:?}", report.faults);
    assert!(
        report.notices.iter().any(|notice| {
            notice.path == "runs/run-0001/index.jsonl" && notice.reason.contains("torn")
        }),
        "notices: {:?}",
        report.notices
    );
    assert!(matches!(run.index_lines(), Err(Error::Corrupt { .. })));
    assert_eq!(
        run.index_lines_tolerant().expect("lines"),
        (vec![RUN_LINE.to_owned()], true),
        "a resume reads the lines before the tear"
    );

    run.append_index(r#"{"kind":"void","key":"a"}"#)
        .expect("append after the tear");
    let notices = store.take_repairs();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].path, "runs/run-0001/index.jsonl");
    assert_eq!(
        run.index_lines().expect("lines"),
        vec![RUN_LINE, r#"{"kind":"void","key":"a"}"#]
    );
}

#[test]
fn writes_need_the_exclusive_lock() {
    let (_dir, state, store) = fresh();
    drop(store);
    let reader = Store::open_read_only(&state, TARGET).expect("read only");
    let run = reader.run_dir(&run_one()).expect("run dir");
    assert!(matches!(
        run.append_journal(&intent()),
        Err(Error::ReadOnly { .. })
    ));
    assert!(matches!(run.append_index("x"), Err(Error::ReadOnly { .. })));
    assert!(
        !run_dir_of(&state, "run-0001").exists(),
        "a refused write creates nothing"
    );
}

#[test]
fn a_journal_and_an_index_in_a_run_directory_verify_clean() {
    let (_dir, state, store) = fresh();
    let run = run_on(&store);
    run.append_journal(&intent()).expect("intent");
    run.append_journal(&transfer()).expect("transfer");
    run.append_index(RUN_LINE).expect("index");
    drop(run);

    let report = store.verify();
    assert!(report.ok(), "faults: {:?}", report.faults);
    assert!(report.notices.is_empty(), "notices: {:?}", report.notices);
    drop(store);
    let reader = Store::open_read_only(&state, TARGET).expect("read only");
    assert!(reader.verify().ok());
}

#[test]
fn a_malformed_journal_line_is_a_fault_and_a_torn_one_is_a_notice() {
    let (_dir, state, store) = fresh();
    let run = run_on(&store);
    let journal = run_dir_of(&state, "run-0001").join("journal.jsonl");
    plant(&journal, b"{\"not\":\"an entry\"}\n");

    let report = store.verify();
    assert!(
        report
            .faults
            .iter()
            .any(|fault| fault.path == "runs/run-0001/journal.jsonl"),
        "faults: {:?}",
        report.faults
    );
    assert!(matches!(run.journal_entries(), Err(Error::Corrupt { .. })));

    plant(&journal, b"");
    run.append_journal(&intent()).expect("intent");
    run.append_index(RUN_LINE).expect("the run line");
    let mut torn = fs::read(&journal).expect("read");
    torn.extend_from_slice(b"{\"ki");
    fs::write(&journal, torn).expect("tear");
    let report = store.verify();
    assert!(report.ok(), "faults: {:?}", report.faults);
    assert!(
        report
            .notices
            .iter()
            .any(|notice| notice.path == "runs/run-0001/journal.jsonl"
                && notice.reason.contains("torn")),
        "notices: {:?}",
        report.notices
    );
}

#[test]
fn other_files_in_a_run_directory_are_notices_not_faults() {
    let (_dir, state, store) = fresh();
    run_on(&store).append_index(RUN_LINE).expect("index");
    let run = run_dir_of(&state, "run-0001");
    plant(&run.join("run.json"), b"{}");
    plant(&run.join("notes").join("a.txt"), b"x");

    let report = store.verify();
    assert!(report.ok(), "faults: {:?}", report.faults);
    for path in ["runs/run-0001/run.json", "runs/run-0001/notes"] {
        assert!(
            report.notices.iter().any(|notice| notice.path == path),
            "{path} is not noticed: {:?}",
            report.notices
        );
    }
}

#[test]
fn an_entry_in_runs_that_is_not_a_run_directory_is_a_fault() {
    let (_dir, state, store) = fresh();
    let runs = target_dir(&state).join("runs");
    fs::create_dir_all(runs.join("clm-0001")).expect("dir");
    plant(&runs.join("run-0001"), b"a file, not a directory");

    let report = store.verify();
    for path in ["runs/clm-0001", "runs/run-0001"] {
        assert!(
            report
                .faults
                .iter()
                .any(|fault| fault.path == path && fault.reason == "unexpected entry"),
            "{path} is not faulted: {:?}",
            report.faults
        );
    }
}

#[cfg(unix)]
#[test]
fn a_symbolic_link_in_a_run_directory_is_a_fault() {
    let (dir, state, store) = fresh();
    let elsewhere = dir.path().join("elsewhere.jsonl");
    plant(&elsewhere, b"");
    let run = run_dir_of(&state, "run-0001");
    fs::create_dir_all(&run).expect("run dir");
    std::os::unix::fs::symlink(&elsewhere, run.join("journal.jsonl")).expect("link");

    let report = store.verify();
    assert!(
        report
            .faults
            .iter()
            .any(|fault| fault.path == "runs/run-0001/journal.jsonl"
                && fault.reason.contains("symbolic link")),
        "faults: {:?}",
        report.faults
    );
    assert!(run_on(&store).journal_entries().is_err());
}

#[cfg(unix)]
#[test]
fn a_run_directory_that_is_a_symbolic_link_is_refused() {
    let (dir, state, store) = fresh();
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).expect("elsewhere");
    let runs = target_dir(&state).join("runs");
    fs::create_dir_all(&runs).expect("runs");
    std::os::unix::fs::symlink(&elsewhere, runs.join("run-0001")).expect("link");

    assert!(matches!(
        store.run_dir(&run_one()),
        Err(Error::Symlink { .. })
    ));
    assert!(!store.verify().ok());
    assert_eq!(
        fs::read_dir(&elsewhere).expect("read").count(),
        0,
        "nothing written through the link"
    );
}

#[test]
fn a_journal_or_index_that_is_not_a_regular_file_is_a_fault_and_refused_on_read_and_append() {
    let (_dir, state, store) = fresh();
    let run = run_on(&store);
    let run_path = run_dir_of(&state, "run-0001");
    fs::create_dir_all(run_path.join("journal.jsonl")).expect("journal as a directory");
    fs::create_dir_all(run_path.join("index.jsonl")).expect("index as a directory");

    let report = store.verify();
    for path in ["runs/run-0001/journal.jsonl", "runs/run-0001/index.jsonl"] {
        assert!(
            report
                .faults
                .iter()
                .any(|fault| fault.path == path && fault.reason == "not a regular file"),
            "{path} is not faulted: {:?}",
            report.faults
        );
    }
    assert!(matches!(run.journal_entries(), Err(Error::Corrupt { .. })));
    assert!(matches!(run.index_lines(), Err(Error::Corrupt { .. })));
    assert!(matches!(
        run.append_journal(&intent()),
        Err(Error::Corrupt { .. })
    ));
    assert!(matches!(run.append_index("{}"), Err(Error::Corrupt { .. })));
    assert!(
        run_path.join("journal.jsonl").is_dir(),
        "the directory is left in place"
    );
}

#[test]
fn run_names_the_allocator_never_issues_are_faults_and_refused_by_run_dir() {
    let (_dir, state, store) = fresh();
    let runs = target_dir(&state).join("runs");
    for name in ["run-0000", "run-00001", "run-1"] {
        fs::create_dir_all(runs.join(name)).expect("dir");
    }

    let report = store.verify();
    for name in ["run-0000", "run-00001", "run-1"] {
        let path = format!("runs/{name}");
        assert!(
            report
                .faults
                .iter()
                .any(|fault| fault.path == path && fault.reason == "unexpected entry"),
            "{path} is not faulted: {:?}",
            report.faults
        );
    }
    for name in ["run-0000", "run-00001", "run-1"] {
        let id = RecordId::new(name).expect("id");
        assert!(
            matches!(store.run_dir(&id), Err(Error::Corrupt { .. })),
            "{name} is accepted"
        );
    }
}

#[test]
fn verify_faults_an_index_line_that_is_not_a_json_object() {
    let (_dir, _state, store) = fresh();
    let run = run_on(&store);
    run.append_index(RUN_LINE).expect("append");
    run.append_index("[1,2]").expect("append");
    run.append_index("not json").expect("append");

    let report = store.verify();
    for number in [2, 3] {
        let reason = format!("line {number}: an index line is not a JSON object");
        assert!(
            report
                .faults
                .iter()
                .any(|fault| fault.path == "runs/run-0001/index.jsonl" && fault.reason == reason),
            "{reason} is not faulted: {:?}",
            report.faults
        );
    }
}

#[test]
fn verify_faults_a_stage_named_twice_a_stage_with_no_name_and_a_stage_with_no_log() {
    let (_dir, _state, store) = fresh();
    let run = run_on(&store);
    let log = store.put_log(b"{}").expect("a log");
    run.append_index(&format!(
        r#"{{"kind":"stage","stage":"claims","log":"{log}"}}"#
    ))
    .expect("append");
    run.append_index(&format!(
        r#"{{"kind":"stage","stage":"claims","log":"{log}"}}"#
    ))
    .expect("append");
    run.append_index(&format!(r#"{{"kind":"stage","log":"{log}"}}"#))
        .expect("append");
    run.append_index(r#"{"kind":"stage","stage":"edges"}"#)
        .expect("append");

    let report = store.verify();
    for reason in [
        "line 2: stage claims is complete twice",
        "line 3: an entry lacks the text field `stage`",
        "line 4: an entry lacks the text field `log`",
    ] {
        assert!(
            report
                .faults
                .iter()
                .any(|fault| fault.path == "runs/run-0001/index.jsonl" && fault.reason == reason),
            "{reason} is not faulted: {:?}",
            report.faults
        );
    }
}

#[test]
fn verify_faults_a_second_complete_entry() {
    let (_dir, _state, store) = fresh();
    let run = run_on(&store);
    let complete = format!(
        r#"{{"kind":"complete","network":"{}","manifest":"{}"}}"#,
        "0".repeat(64),
        "1".repeat(64)
    );
    run.append_index(&complete).expect("append");
    run.append_index(&complete).expect("append");

    let report = store.verify();
    assert!(
        report.faults.iter().any(|fault| {
            fault.path == "runs/run-0001/index.jsonl"
                && fault.reason == "line 2: the run is complete twice"
        }),
        "{:?}",
        report.faults
    );
}

#[test]
fn verify_faults_a_run_line_that_names_another_run_than_its_directory() {
    let (_dir, _state, store) = fresh();
    let run = run_on(&store);
    run.append_index(r#"{"kind":"run","run":"run-0002","build":"b","search":"off"}"#)
        .expect("the run line");
    drop(run);
    let report = store.verify();
    assert!(
        report
            .faults
            .iter()
            .any(|fault| fault.path == "runs/run-0001/index.jsonl"
                && fault.reason == "line 1: the run line names another run"),
        "{:?}",
        report.faults
    );
}

#[test]
fn verify_faults_an_index_with_entries_and_no_run_line() {
    let (_dir, _state, store) = fresh();
    let run = run_on(&store);
    run.append_index(r#"{"kind":"void","key":"a"}"#)
        .expect("a line");
    drop(run);
    let report = store.verify();
    assert!(
        report
            .faults
            .iter()
            .any(|fault| fault.path == "runs/run-0001/index.jsonl"
                && fault.reason == "the index has entries but no run line"),
        "{:?}",
        report.faults
    );
}

#[test]
fn verify_faults_four_index_lines_that_build_resume_would_refuse() {
    let digest = "0".repeat(64);
    let cases = [
        (
            r#"{"kind":"other"}"#.to_owned(),
            r#"an index entry has the kind "other""#.to_owned(),
        ),
        (
            format!(r#"{{"kind":"reply","call":"call-run-0001-1","log":"{digest}"}}"#),
            "an entry lacks the text field `key`".to_owned(),
        ),
        (
            r#"{"kind":"check_begun","check":"c","result":"call-run-0001-1","nonce":"n"}"#
                .to_owned(),
            "check c began twice".to_owned(),
        ),
        (RUN_LINE.to_owned(), "the index names two runs".to_owned()),
    ];
    for (line, reason) in cases {
        let (_dir, _state, store) = fresh();
        let run = run_on(&store);
        run.append_index(RUN_LINE).expect("the run line");
        run.append_index(&line).expect("the line");
        if line.contains("check_begun") {
            run.append_index(&line).expect("the second begin");
        }
        drop(run);
        let report = store.verify();
        let number = if line.contains("check_begun") { 3 } else { 2 };
        let reason = format!("line {number}: {reason}");
        assert!(
            report
                .faults
                .iter()
                .any(|fault| fault.path == "runs/run-0001/index.jsonl" && fault.reason == reason),
            "{reason} is not faulted: {:?}",
            report.faults
        );
    }
}

#[test]
fn verify_faults_a_journal_with_entries_and_no_index_run_line() {
    for index in [None, Some("")] {
        let (_dir, state, store) = fresh();
        let run = run_on(&store);
        run.append_journal(&intent()).expect("the intent");
        if let Some(text) = index {
            fs::write(run_dir_of(&state, "run-0001").join("index.jsonl"), text).expect("the index");
        }
        drop(run);
        let report = store.verify();
        assert!(
            report
                .faults
                .iter()
                .any(|fault| fault.path == "runs/run-0001/index.jsonl"
                    && fault.reason == "the journal has entries and the index has no run line"),
            "index {index:?}: {:?}",
            report.faults
        );
    }
}

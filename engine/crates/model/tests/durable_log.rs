//! The durable gateway: `Gateway::open` reads the log file, so a restarted run needs nothing but the file. Offline,
//! against the fake provider.

mod support;

use hypertrial_contracts::{Cost, RecordId};
use hypertrial_model::fake::{FakeProvider, Step};
use hypertrial_model::{
    AllowRule, CallError, Gateway, Included, OpenError, Part, PriceTable, ProviderError, Request,
    Usage, create_dir_durably, read_log, take_synced_directories,
};
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use support::request;

const ONE_DOLLAR: u64 = 1_000_000;

/// The tests in this binary take turns. A lock is held on an open file, and a process spawned while it is held can
/// briefly share that file until its own exec closes it. A test that spawns a child (or any test whose lock would be
/// shared by it) therefore must not overlap another test that holds a log lock.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn log_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hypertrial-model-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file = dir.join("transfer.jsonl");
    let _ = std::fs::remove_file(&file);
    file
}

fn open(file: &Path, cap: u64, steps: Vec<Step>) -> Result<Gateway, OpenError> {
    let provider = FakeProvider::new("fake");
    for step in steps {
        provider.push(step);
    }
    Gateway::open(
        Box::new(provider),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(cap),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        file,
    )
}

fn answer(input_tokens: u64) -> Step {
    Step::Answer {
        text: "{\"answer\": true}".to_owned(),
        usage: Usage {
            input_tokens,
            output_tokens: 1,
            ..Usage::default()
        },
    }
}

fn request_with(id: &str) -> Request {
    let mut request = request();
    request.call_id = RecordId::new(id).expect("id");
    request
}

fn lines(file: &Path) -> usize {
    std::fs::read_to_string(file).expect("log").lines().count()
}

#[test]
fn a_reopened_log_keeps_its_spend_and_refuses_a_reused_call_id_without_writing() {
    let _serial = serial();
    let file = log_file("spend");
    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("open");
    let done = gateway.call(&request_with("call-1")).expect("first call");
    drop(gateway);
    let before = lines(&file);

    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("reopen");
    assert_eq!(
        gateway.budget().spent().micro_dollars(),
        done.cost.micro_dollars()
    );
    assert!(matches!(
        gateway.call(&request_with("call-1")),
        Err(CallError::DuplicateCallId(_))
    ));
    assert_eq!(lines(&file), before, "a refused duplicate writes nothing");
}

#[test]
fn a_bound_violation_stays_exhausted_after_a_restart_until_the_cap_is_overridden() {
    let _serial = serial();
    let file = log_file("bound");
    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(100_000)]).expect("open");
    assert!(matches!(
        gateway.call(&request_with("call-1")),
        Err(CallError::BoundExceeded { .. })
    ));
    drop(gateway);

    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("reopen");
    assert_eq!(gateway.budget().remaining().micro_dollars(), 0);
    assert!(matches!(
        gateway.call(&request_with("call-2")),
        Err(CallError::OverBudget(_))
    ));
    gateway
        .override_cap(Cost::from_micro_dollars(10 * ONE_DOLLAR))
        .expect("override");
    drop(gateway);

    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("reopen after override");
    assert!(gateway.call(&request_with("call-3")).is_ok());
}

/// The spend a log holds counts against the cap of a reopened gateway, to the micro-dollar: a call whose worst case is the
/// remainder goes, and one a micro-dollar above it is refused.
#[test]
fn a_reopened_gateway_counts_the_spend_its_log_holds_against_the_cap() {
    let _serial = serial();
    let file = log_file("reopen-spend");
    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("open");
    gateway
        .call(&request_with("call-1"))
        .expect("the first call");
    let held = gateway.budget().spent().micro_dollars();
    drop(gateway);
    assert!(held > 0, "the first call spent something");
    let probe = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("reopen");
    let worst = probe
        .worst_case(&request_with("call-2"))
        .expect("the worst case")
        .micro_dollars();
    drop(probe);

    let short = open(&file, held + worst - 1, vec![answer(10)]).expect("reopen short");
    assert!(
        matches!(
            short.call(&request_with("call-2")),
            Err(CallError::OverBudget(_))
        ),
        "the log's spend leaves a micro-dollar less than the worst case"
    );
    drop(short);

    let exact = open(&file, held + worst, vec![answer(10)]).expect("reopen exact");
    assert!(
        exact.call(&request_with("call-3")).is_ok(),
        "the remainder is exactly the worst case"
    );
}

#[test]
fn a_log_with_an_attempt_above_the_retry_limit_is_refused_on_open() {
    let _serial = serial();
    let file = log_file("attempts");
    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("open");
    gateway.call(&request_with("call-1")).expect("call");
    drop(gateway);
    let text = std::fs::read_to_string(&file)
        .expect("log")
        .replace("\"attempt\":1", "\"attempt\":4294967295");
    std::fs::write(&file, text).expect("rewrite");
    assert!(open(&file, 10 * ONE_DOLLAR, vec![]).is_err());
}

#[test]
fn an_unknown_field_inside_a_nested_record_refuses_the_log() {
    let _serial = serial();
    let file = log_file("nested");
    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("open");
    gateway.call(&request_with("call-1")).expect("call");
    drop(gateway);
    let text = std::fs::read_to_string(&file)
        .expect("log")
        .replace("\"usage\":{", "\"usage\":{\"extra\":1,");
    std::fs::write(&file, text).expect("rewrite");
    assert!(open(&file, 10 * ONE_DOLLAR, vec![]).is_err());
}

#[test]
fn a_refusal_naming_another_model_is_malformed_and_charged_the_worst_case() {
    let _serial = serial();
    let file = log_file("refusal");
    let provider = FakeProvider::new("fake");
    provider.push(Step::Fail(ProviderError::Refused {
        usage: Some(Usage {
            input_tokens: 5,
            output_tokens: 1,
            ..Usage::default()
        }),
        model: Some("some-other-model".to_owned()),
    }));
    let gateway = Gateway::open(
        Box::new(provider),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(10 * ONE_DOLLAR),
        AllowRule::with_globs(&["src/**"]).expect("glob"),
        &file,
    )
    .expect("open");
    match gateway.call(&request_with("call-1")) {
        Err(CallError::Provider { error, cost, .. }) => {
            assert!(
                matches!(error, ProviderError::Malformed { usage: None, .. }),
                "{error:?}"
            );
            assert!(cost.micro_dollars() > 0);
        }
        other => panic!("expected a provider error, got {other:?}"),
    }
}

#[test]
fn a_second_open_of_a_held_log_is_refused_and_the_lock_is_released_on_drop() {
    let _serial = serial();
    let file = log_file("lock");
    let gateway = open(&file, 10 * ONE_DOLLAR, vec![]).expect("open");
    assert!(matches!(
        open(&file, 10 * ONE_DOLLAR, vec![]),
        Err(OpenError::Locked)
    ));
    drop(gateway);
    open(&file, 10 * ONE_DOLLAR, vec![]).expect("reopen after the drop");
}

#[test]
fn a_child_process_is_refused_while_the_log_is_held() {
    let _serial = serial();
    if let Ok(file) = std::env::var("HYPERTRIAL_MODEL_LOCK_CHILD") {
        let refused = matches!(
            open(Path::new(&file), 10 * ONE_DOLLAR, vec![]),
            Err(OpenError::Locked)
        );
        assert!(refused, "the child opened a log that another gateway holds");
        return;
    }
    let file = log_file("child-lock");
    let gateway = open(&file, 10 * ONE_DOLLAR, vec![]).expect("open");
    let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "a_child_process_is_refused_while_the_log_is_held",
        ])
        .env("HYPERTRIAL_MODEL_LOCK_CHILD", &file)
        .status()
        .expect("run the child");
    assert!(status.success(), "the child was not refused");
    drop(gateway);
}

#[test]
fn a_failed_reply_over_the_bound_is_a_bound_violation() {
    let _serial = serial();
    let file = log_file("failed-bound");
    let gateway = open(
        &file,
        10 * ONE_DOLLAR,
        vec![Step::Fail(ProviderError::Refused {
            usage: Some(Usage {
                input_tokens: 100_000,
                output_tokens: 1,
                ..Usage::default()
            }),
            model: Some("claude-haiku-5-5".to_owned()),
        })],
    )
    .expect("open");
    assert!(matches!(
        gateway.call(&request_with("call-1")),
        Err(CallError::BoundExceeded {
            completion: None,
            ..
        })
    ));
    assert_eq!(gateway.budget().remaining().micro_dollars(), 0);
}

fn collect_objects(value: &Value, pointer: String, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            out.push(pointer.clone());
            for (name, item) in map {
                collect_objects(item, format!("{pointer}/{name}"), out);
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                collect_objects(item, format!("{pointer}/{index}"), out);
            }
        }
        _ => {}
    }
}

#[test]
fn an_unknown_key_at_any_object_in_a_logged_entry_is_refused() {
    let _serial = serial();
    let file = log_file("walk");
    let rule = AllowRule::with_globs(&["src/**"])
        .expect("glob")
        .with_predicate(|inclusion| matches!(inclusion, Included::Record(_) | Included::Path(_)));
    let provider = FakeProvider::new("fake");
    provider.push(answer(10));
    let gateway = Gateway::open(
        Box::new(provider),
        Arc::new(PriceTable::builtin().expect("builtin prices")),
        Cost::from_micro_dollars(10 * ONE_DOLLAR),
        rule,
        &file,
    )
    .expect("open");
    let mut call = request_with("call-1");
    call.messages[0].parts.push(Part::Source {
        source: Included::Record(RecordId::new("claim-1").expect("id")),
        bytes: "x".to_owned(),
    });
    gateway.call(&call).expect("call");
    drop(gateway);

    let text = std::fs::read_to_string(&file).expect("log");
    let mut checked = 0;
    for line in text.lines() {
        let root: Value = serde_json::from_str(line).expect("a logged line is JSON");
        assert!(read_log(&format!("{line}\n")).is_ok(), "{line}");
        let mut pointers = Vec::new();
        collect_objects(&root, String::new(), &mut pointers);
        for pointer in pointers {
            checked += 1;
            let mut edited = root.clone();
            edited
                .pointer_mut(&pointer)
                .and_then(Value::as_object_mut)
                .expect("an object")
                .insert("unexpected_key".to_owned(), Value::from(1));
            let changed = format!("{}\n", serde_json::to_string(&edited).expect("json"));
            assert!(
                read_log(&changed).is_err(),
                "an unknown key at {pointer:?} was accepted: {changed}"
            );
        }
    }
    assert!(checked >= 10, "only {checked} objects were checked");
}

#[test]
fn a_log_renamed_while_held_stops_the_holders_next_call_before_anything_is_sent() {
    let _serial = serial();
    let file = log_file("renamed");
    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("open");
    gateway.call(&request_with("call-1")).expect("first call");
    let moved = file.with_file_name("moved.jsonl");
    std::fs::rename(&file, &moved).expect("rename");
    let before = lines(&moved);
    assert!(matches!(
        gateway.call(&request_with("call-2")),
        Err(CallError::Log { .. })
    ));
    assert_eq!(
        lines(&moved),
        before,
        "nothing was written to the moved log"
    );
}

#[test]
fn a_log_moved_between_runs_starts_a_new_ledger() {
    let _serial = serial();
    let file = log_file("moved-between-runs");
    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("open");
    gateway.call(&request_with("call-1")).expect("first call");
    drop(gateway);
    std::fs::rename(&file, file.with_file_name("moved.jsonl")).expect("rename");
    let fresh = open(&file, 10 * ONE_DOLLAR, vec![]).expect("a new log");
    assert_eq!(fresh.budget().spent().micro_dollars(), 0);
}

#[test]
fn a_symbolic_link_to_the_log_is_refused_without_creating_its_target() {
    let _serial = serial();
    let file = log_file("symlink");
    let link = file.with_file_name("link.jsonl");
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&file, &link).expect("symlink");
    assert!(matches!(
        open(&link, 10 * ONE_DOLLAR, vec![]),
        Err(OpenError::Replaced)
    ));
    assert!(!file.exists(), "the target was created through the link");
}

#[test]
fn opening_a_log_syncs_its_directory_before_any_record_and_again_on_reopen() {
    let _serial = serial();
    let file = log_file("dirsync");
    let directory = file.parent().expect("a directory").to_path_buf();
    take_synced_directories();
    let gateway = open(&file, 10 * ONE_DOLLAR, vec![answer(10)]).expect("open creates the log");
    assert!(file.exists(), "the open created the log");
    assert_eq!(lines(&file), 0, "the open wrote no record");
    assert_eq!(
        take_synced_directories(),
        vec![directory.clone()],
        "the open synced the log's directory before it returned"
    );
    gateway
        .call(&request_with("call-1"))
        .expect("the first call writes its records to the synced log");
    assert!(lines(&file) > 0);
    drop(gateway);

    open(&file, 10 * ONE_DOLLAR, vec![]).expect("reopen");
    assert_eq!(take_synced_directories(), vec![directory]);
}

/// A fresh directory under the temporary directory, named for the test. It is made writable and removed when the guard
/// is dropped. A directory an earlier run left behind is made writable first, so it can be removed.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("hypertrial-model-{name}-{}", std::process::id()));
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A fresh directory the process can write to and search but not read, so it cannot be opened to sync it. The test
/// needs a user who cannot read it: root can, and then the caller fails, since no sync can fail for root.
fn write_only(name: &str) -> Scratch {
    let dir = Scratch::new(name);
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o300)).expect("chmod");
    assert!(
        std::fs::File::open(dir.path()).is_err(),
        "this test needs a process that cannot read a directory without read permission: run the suite as a normal \
         user, since root can read it and no sync can fail"
    );
    dir
}

#[test]
fn creating_a_nested_directory_syncs_the_parent_of_each_level_it_creates() {
    let _serial = serial();
    let base = Scratch::new("nested");
    let nested = base.path().join("a").join("b").join("c");
    take_synced_directories();
    create_dir_durably(&nested).expect("create");
    assert!(nested.is_dir());
    assert_eq!(
        take_synced_directories(),
        vec![
            base.path().to_path_buf(),
            base.path().join("a"),
            base.path().join("a").join("b"),
        ],
        "each created level's parent was synced, outermost first"
    );
    create_dir_durably(&nested).expect("an existing directory is left as it is");
    assert!(
        take_synced_directories().is_empty(),
        "nothing is created, so nothing is synced"
    );
}

#[test]
fn a_directory_that_cannot_be_synced_refuses_the_open_and_the_creation() {
    let _serial = serial();
    let dir = write_only("unsyncable");
    let file = dir.path().join("transfer.jsonl");
    match open(&file, 10 * ONE_DOLLAR, vec![]) {
        Err(OpenError::Ledger(error)) => assert!(
            error.to_string().contains("cannot be synced"),
            "the reason names the sync: {error}"
        ),
        other => panic!("an open whose directory cannot be synced was accepted: {other:?}"),
    }
    let child = dir.path().join("child");
    let error = create_dir_durably(&child).expect_err("the parent cannot be synced");
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
}

#[test]
fn a_path_through_dot_dot_is_created_and_each_parent_is_synced() {
    let _serial = serial();
    let base = Scratch::new("dotdot");
    let x = base.path().join("x");
    take_synced_directories();
    create_dir_durably(&x.join("..").join("y")).expect("x/.. names the directory x");
    assert!(base.path().join("y").is_dir());
    assert_eq!(
        take_synced_directories(),
        vec![base.path().to_path_buf(), x.clone(), x.join("..")],
        "one sync for each parent: base for x, which is created; x for x/.., which already exists; and x/.. for y, \
         which is created inside it. Only x and y are created."
    );
}

#[test]
fn create_dir_durably_refuses_a_file_a_dangling_link_or_a_link_to_a_file() {
    let _serial = serial();
    let base = Scratch::new("not-a-directory");
    let file = base.path().join("file");
    std::fs::write(&file, b"x").expect("file");
    let dangling = base.path().join("dangling");
    std::os::unix::fs::symlink(base.path().join("missing"), &dangling).expect("link");
    let to_file = base.path().join("to-file");
    std::os::unix::fs::symlink(&file, &to_file).expect("link");
    for path in [&file, &dangling, &to_file] {
        let error = create_dir_durably(path).expect_err("not a directory");
        assert_eq!(
            error.kind(),
            std::io::ErrorKind::NotADirectory,
            "{}",
            path.display()
        );
    }
}

#[test]
fn create_dir_durably_accepts_a_link_to_a_directory_without_syncing_anything() {
    let _serial = serial();
    let base = Scratch::new("link-to-dir");
    let dir = base.path().join("dir");
    std::fs::create_dir(&dir).expect("dir");
    let link = base.path().join("link");
    std::os::unix::fs::symlink(&dir, &link).expect("link");
    take_synced_directories();
    create_dir_durably(&link).expect("a link to a directory is a directory");
    assert!(
        take_synced_directories().is_empty(),
        "the link exists, so nothing is created or synced"
    );
}

#[test]
fn concurrent_creators_of_one_nested_directory_all_succeed() {
    let _serial = serial();
    let base = Scratch::new("racing");
    // Each round starts six creators at once on the same new path. A creator that finds a level already made by another
    // takes the already-exists branch, which is accepted when the level is a directory. Interleaving is not forced, so
    // passing does not by itself prove the branch ran; the `x/..` test above is the deterministic case.
    for round in 0..40 {
        let nested = base.path().join(round.to_string()).join("a").join("b");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(6));
        let creators: Vec<_> = (0..6)
            .map(|_| {
                let barrier = std::sync::Arc::clone(&barrier);
                let nested = nested.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    create_dir_durably(&nested)
                })
            })
            .collect();
        for creator in creators {
            creator
                .join()
                .expect("a creator does not panic")
                .expect("every creator succeeds");
        }
        assert!(nested.is_dir());
    }
}

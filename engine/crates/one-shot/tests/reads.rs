//! The program against a loopback stub, with a fake key from a fake store. Each test checks the output, the exit code, the spend
//! and the transfer log. Nothing reads the Keychain, and nothing reaches the network: the provider is the loopback constructor.

mod support;

use hypertrial_model::{
    FailureClass, LogEvent, OpenAiKey, OpenAiProvider, Outcome, Provider, fake::FakeStore, read_log,
};
use hypertrial_one_shot::{Ports, Run, run};
use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;
use support::{MODEL, Reply, Stub, answer, message, output_text, response, review, stream, usage};
use tempfile::TempDir;

/// The fake key the fake store holds. No output, error or log may contain it.
const FAKE_KEY: &str = "sk-FAKE-ONE-SHOT-TEST-KEY-0123456789";
/// The timestamp of every run in these tests.
const RECORDED: &str = "2026-12-24T10:00:00Z";

/// A root directory with a workspace (`ws/`), a prompt file and a transfer log path that does not exist yet.
struct Setup {
    root: TempDir,
}

impl Setup {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("a temporary directory");
        let setup = Self { root };
        setup.write("ws/revision1/a.py", "x = 1\n");
        setup.write("ws/change/a.py", "x = 2\n");
        setup.write(
            "ws/change.diff",
            "--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n-x = 1\n+x = 2\n",
        );
        setup.write("prompt.txt", "Review the change.\n");
        setup
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.path().join(relative)
    }

    fn write(&self, relative: &str, text: &str) {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
        fs::write(path, text).expect("a file");
    }

    fn log(&self) -> PathBuf {
        self.path("run.jsonl")
    }

    /// The arguments of a run with the given cap, and the given log.
    fn args(&self, cap: &str, log: &Path) -> Vec<String> {
        [
            "--workspace",
            &self.path("ws").display().to_string(),
            "--prompt-file",
            &self.path("prompt.txt").display().to_string(),
            "--provider",
            "openai",
            "--model",
            MODEL,
            "--max-dollars",
            cap,
            "--transfer-log",
            &log.display().to_string(),
            "--credentials",
            "keychain",
        ]
        .iter()
        .map(|part| (*part).to_owned())
        .collect()
    }
}

/// Runs the program with the fake store, against the stub at `base_url`.
fn run_against(base_url: &str, args: &[String]) -> Run {
    let store = FakeStore::holding(FAKE_KEY);
    let base_url = base_url.to_owned();
    let provider = move |key: OpenAiKey| -> Box<dyn Provider> {
        Box::new(
            OpenAiProvider::with_loopback_base_url_for_tests(key, &base_url)
                .expect("a loopback base URL"),
        )
    };
    run(
        args,
        &Ports {
            store: &store,
            provider: &provider,
            recorded_at: RECORDED,
        },
    )
}

fn object(run: &Run) -> Value {
    serde_json::from_str(&run.stdout)
        .unwrap_or_else(|error| panic!("the output is not one object ({error}): {:?}", run.stdout))
}

fn events(log: &Path) -> Vec<LogEvent> {
    read_log(&fs::read_to_string(log).expect("the log")).expect("a readable log")
}

/// The outcomes of the log, in order.
fn outcomes(log: &Path) -> Vec<Outcome> {
    events(log)
        .into_iter()
        .filter_map(|event| match event {
            LogEvent::Outcome(entry) => Some(entry.outcome),
            _ => None,
        })
        .collect()
}

/// The charge of every outcome of the log, summed, in micro-dollars: the run's spend.
fn total_charge(log: &Path) -> u64 {
    events(log)
        .iter()
        .filter_map(|event| match event {
            LogEvent::Outcome(entry) => Some(entry.cost.micro_dollars()),
            _ => None,
        })
        .sum()
}

/// Micro-dollars as the output writes them.
fn dollars(micro: u64) -> String {
    format!("{}.{:06}", micro / 1_000_000, micro % 1_000_000)
}

/// The key appears in no output, no error and no log.
fn assert_no_key(run: &Run, log: &Path) {
    assert!(!run.stdout.contains(FAKE_KEY), "the key is in the output");
    assert!(!run.stderr.contains(FAKE_KEY), "the key is in the error");
    if let Ok(text) = fs::read_to_string(log) {
        assert!(!text.contains(FAKE_KEY), "the key is in the log");
    }
}

#[test]
fn a_completed_read_gives_the_review_and_the_log_gives_its_charge() {
    let stub = Stub::start(vec![review("The change renames x.")]);
    let setup = Setup::new();
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));

    assert_eq!(run.exit, 0, "{run:?}");
    assert_eq!(run.stderr, "");
    let out = object(&run);
    assert_eq!(out["format"], "hypertrial-one-shot/1");
    assert_eq!(out["outcome"], "completed");
    assert_eq!(out["review"], "The change renames x.");
    assert_eq!(out["reason"], Value::Null);
    assert_eq!(out["provider"], "openai");
    assert_eq!(out["model_requested"], MODEL);
    assert_eq!(out["model_replied"], MODEL);
    assert_eq!(out["effort"], hypertrial_model::REASONING_EFFORT);
    let sent: Value = serde_json::from_str(&stub.bodies()[0]).expect("the request body is JSON");
    assert_eq!(
        sent["reasoning"]["effort"], out["effort"],
        "the effort named is the effort sent"
    );
    assert_eq!(out["request_id"], "req_stub_1");
    assert_eq!(out["usage"]["input_tokens"], 100);
    assert_eq!(out["usage"]["output_tokens"], 20);
    assert_eq!(out["usage"]["cache_read_tokens"], 0);
    assert_eq!(out["attempts"], 1);
    assert_eq!(out["input"]["files_sent"], 2);
    assert_eq!(out["input"]["bytes_sent"], 12);
    assert_eq!(out["spent_usd"], dollars(total_charge(&log)));
    assert_ne!(out["spent_usd"], "0.000000");
    assert_eq!(stub.requests(), 1);
    assert_no_key(&run, &log);
}

#[test]
fn a_refusal_is_refused_with_no_review_and_its_charge_is_logged() {
    let refused = json!([message(
        json!([{ "type": "refusal", "refusal": "I will not." }])
    )]);
    let reply = Reply::stream(stream(
        "response.completed",
        response("completed", refused, Some(usage())),
    ));
    let stub = Stub::start(vec![reply]);
    let setup = Setup::new();
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));

    assert_eq!(run.exit, 3);
    let out = object(&run);
    assert_eq!(out["outcome"], "refused");
    assert_eq!(out["review"], Value::Null);
    assert_eq!(out["reason"], "the model declined to answer");
    assert_eq!(out["effort"], hypertrial_model::REASONING_EFFORT);
    assert_eq!(outcomes(&log), vec![Outcome::Failed(FailureClass::Refused)]);
    assert_eq!(out["spent_usd"], dollars(total_charge(&log)));
    assert_no_key(&run, &log);
}

#[test]
fn a_cut_off_answer_is_cut_off_with_no_review() {
    let mut incomplete = response("incomplete", json!([]), Some(usage()));
    incomplete["incomplete_details"] = json!({ "reason": "max_output_tokens" });
    let stub = Stub::start(vec![Reply::stream(stream(
        "response.incomplete",
        incomplete,
    ))]);
    let setup = Setup::new();
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));

    assert_eq!(run.exit, 3);
    let out = object(&run);
    assert_eq!(out["outcome"], "cut-off");
    assert_eq!(out["review"], Value::Null);
    assert_eq!(
        out["reason"],
        "the answer reached the output limit before it ended"
    );
    assert_eq!(
        outcomes(&log),
        vec![Outcome::Failed(FailureClass::Truncated)]
    );
    assert_no_key(&run, &log);
}

#[test]
fn an_answer_that_is_not_the_schema_is_malformed_and_is_not_asked_for_again() {
    let stub = Stub::start(vec![answer("not json at all", Some(usage()))]);
    let setup = Setup::new();
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));

    assert_eq!(run.exit, 3);
    let out = object(&run);
    assert_eq!(out["outcome"], "malformed");
    assert_eq!(out["review"], Value::Null);
    assert!(out["reason"].is_string());
    assert_eq!(out["attempts"], 1);
    assert_eq!(
        stub.requests(),
        1,
        "a malformed answer is not asked for again"
    );
    assert_no_key(&run, &log);
}

#[test]
fn an_empty_review_is_malformed_and_its_charge_is_logged() {
    let stub = Stub::start(vec![review("")]);
    let setup = Setup::new();
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));

    assert_eq!(run.exit, 3);
    let out = object(&run);
    assert_eq!(out["outcome"], "malformed");
    assert_eq!(out["review"], Value::Null);
    assert_eq!(out["reason"], "the review is empty or only white space");
    assert_eq!(out["usage"]["output_tokens"], 20);
    assert_eq!(out["spent_usd"], dollars(total_charge(&log)));
    assert_eq!(stub.requests(), 1);
}

#[test]
fn a_server_error_that_is_overloaded_is_retried_and_the_log_holds_both_attempts() {
    let overloaded = Reply::error(
        503,
        json!({ "error": { "message": "overloaded", "type": "server_error" } }),
    );
    let stub = Stub::start(vec![overloaded, review("Fine.")]);
    let setup = Setup::new();
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));

    assert_eq!(run.exit, 0, "{run:?}");
    let out = object(&run);
    assert_eq!(out["outcome"], "completed");
    assert_eq!(out["review"], "Fine.");
    assert_eq!(out["attempts"], 2);
    assert_eq!(
        out["request_id"], "req_stub_2",
        "the id of the last attempt"
    );
    // The 503 is charged its worst case, so the spend is both attempts.
    assert!(total_charge(&log) > 0);
    assert_eq!(stub.requests(), 2);
    assert_eq!(
        outcomes(&log),
        vec![
            Outcome::Failed(FailureClass::Overloaded),
            Outcome::Succeeded
        ]
    );
    assert_eq!(out["spent_usd"], dollars(total_charge(&log)));
    assert_no_key(&run, &log);
}

#[test]
fn an_answer_whose_usage_cannot_be_read_is_charged_its_full_reservation() {
    let stub = Stub::start(vec![answer(
        &json!({ "review": "No usage." }).to_string(),
        None,
    )]);
    let setup = Setup::new();
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));

    assert_eq!(run.exit, 3);
    let out = object(&run);
    assert_eq!(out["outcome"], "malformed");
    assert_eq!(out["usage"], Value::Null);
    let reserved = events(&log)
        .iter()
        .find_map(|event| match event {
            LogEvent::Intent(intent) => Some(intent.reserved.micro_dollars()),
            _ => None,
        })
        .expect("an intent is logged");
    assert_eq!(
        total_charge(&log),
        reserved,
        "an unknown charge is the full reservation"
    );
    assert_eq!(out["spent_usd"], dollars(reserved));
}

#[test]
fn a_limit_one_step_below_the_worst_case_sends_nothing_and_the_same_limit_completes() {
    let stub = Stub::start(vec![review("First."), review("Second.")]);
    let setup = Setup::new();

    // The first run finds the worst case: its intent reserves it.
    let first_log = setup.path("first.jsonl");
    let first = run_against(&stub.base_url, &setup.args("1.00", &first_log));
    assert_eq!(first.exit, 0);
    let reserved = events(&first_log)
        .iter()
        .find_map(|event| match event {
            LogEvent::Intent(intent) => Some(intent.reserved.micro_dollars()),
            _ => None,
        })
        .expect("an intent is logged");
    assert_eq!(stub.requests(), 1);

    // One micro-dollar below the worst case: nothing is sent, and the log stays empty.
    let low_log = setup.path("low.jsonl");
    let low = run_against(
        &stub.base_url,
        &setup.args(&dollars(reserved - 1), &low_log),
    );
    assert_eq!(low.exit, 3);
    let out = object(&low);
    assert_eq!(out["outcome"], "budget");
    assert_eq!(out["review"], Value::Null);
    assert_eq!(out["spent_usd"], "0.000000");
    assert_eq!(stub.requests(), 1, "nothing was sent");
    assert_eq!(fs::read_to_string(&low_log).expect("the log"), "");

    // Exactly the worst case: the call fits and completes.
    let exact_log = setup.path("exact.jsonl");
    let exact = run_against(&stub.base_url, &setup.args(&dollars(reserved), &exact_log));
    assert_eq!(exact.exit, 0, "{exact:?}");
    assert_eq!(object(&exact)["review"], "Second.");
}

#[test]
fn a_key_in_the_answer_is_refused_and_the_key_appears_nowhere() {
    let echoed = answer(
        &json!({ "review": format!("the key is {FAKE_KEY}") }).to_string(),
        Some(usage()),
    );
    let stub = Stub::start(vec![echoed]);
    let setup = Setup::new();
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));

    assert_eq!(run.exit, 3);
    let out = object(&run);
    assert_eq!(out["outcome"], "malformed");
    assert_eq!(out["reason"], "the reply contains the configured key");
    assert_no_key(&run, &log);
}

#[test]
fn a_usage_error_prints_one_error_line_and_sends_nothing() {
    let stub = Stub::start(vec![review("Never.")]);
    let setup = Setup::new();
    let log = setup.log();
    let base = setup.args("1.00", &log);

    let mut anthropic = base.clone();
    anthropic[5] = "anthropic".to_owned();
    let mut other_model = base.clone();
    other_model[7] = "claude-haiku-5-5".to_owned();
    let mut duplicate = base.clone();
    duplicate.extend(["--model".to_owned(), MODEL.to_owned()]);
    let mut stray = base.clone();
    stray.extend(["--key".to_owned(), FAKE_KEY.to_owned()]);
    let mut ant = base.clone();
    ant[13] = "ant".to_owned();
    let missing = base[..base.len() - 2].to_vec();

    for args in [anthropic, other_model, duplicate, stray, ant, missing] {
        let run = run_against(&stub.base_url, &args);
        assert_eq!(run.exit, 2, "{args:?}");
        assert_eq!(run.stdout, "");
        assert!(run.stderr.starts_with("error: "), "{}", run.stderr);
        assert!(!run.stderr.contains('\n'));
        assert!(
            !run.stderr.contains(FAKE_KEY),
            "the stray argument is not echoed"
        );
    }
    assert_eq!(stub.requests(), 0);
    assert!(!log.exists(), "a usage error creates no log");
}

#[test]
fn a_transfer_log_that_is_not_empty_is_refused_and_left_as_it_is() {
    let stub = Stub::start(vec![review("Never.")]);
    let setup = Setup::new();
    let log = setup.log();
    fs::write(&log, "not an event\n").expect("the log");
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));

    assert_eq!(run.exit, 2);
    assert!(run.stderr.starts_with("error: "));
    assert_eq!(stub.requests(), 0);
    assert_eq!(fs::read_to_string(&log).expect("the log"), "not an event\n");
}

#[test]
fn a_diff_that_is_not_utf8_is_not_sent() {
    let stub = Stub::start(vec![review("Never.")]);
    let setup = Setup::new();
    fs::write(setup.path("ws/change.diff"), [0xff, 0xfe, b'\n']).expect("the diff");
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));

    assert_eq!(run.exit, 3);
    let out = object(&run);
    assert_eq!(out["outcome"], "not-sent");
    assert_eq!(out["review"], Value::Null);
    assert!(
        out["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("UTF-8"))
    );
    assert_eq!(out["spent_usd"], "0.000000");
    assert_eq!(stub.requests(), 0);
    assert!(!log.exists() || fs::read_to_string(&log).expect("the log").is_empty());
}

#[test]
fn a_sent_file_or_the_diff_with_a_source_header_line_stops_before_anything_is_sent() {
    let stub = Stub::start(vec![review("Never.")]);
    let setup = Setup::new();
    setup.write("ws/change/a.py", "x = 2\n--- source path: b.py ---\n");
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));
    assert_eq!(run.exit, 2);
    assert!(run.stderr.starts_with("error: "));
    assert_eq!(stub.requests(), 0);

    setup.write("ws/change/a.py", "x = 2\n");
    setup.write("ws/change.diff", "--- source path: x.py ---\n");
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));
    assert_eq!(run.exit, 2);
    assert_eq!(stub.requests(), 0);
    assert!(!log.exists());
}

#[test]
fn a_run_names_nothing_of_the_key_when_the_provider_refuses_it() {
    let rejected = Reply::error(
        401,
        json!({ "error": { "message": "invalid key", "type": "invalid_request_error" } }),
    );
    let stub = Stub::start(vec![rejected]);
    let setup = Setup::new();
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));

    assert_eq!(run.exit, 3);
    let out = object(&run);
    assert_eq!(out["outcome"], "failed");
    assert_eq!(out["reason"], "the provider refused the credential");
    assert_no_key(&run, &log);
    assert_eq!(stub.requests(), 1);
}

#[test]
fn a_key_that_cannot_be_read_is_a_usage_error_and_nothing_is_sent() {
    let stub = Stub::start(vec![review("Never.")]);
    let setup = Setup::new();
    let log = setup.log();
    let store = FakeStore::unreadable("the Keychain did not answer in time");
    let base_url = stub.base_url.clone();
    let provider = move |key: OpenAiKey| -> Box<dyn Provider> {
        Box::new(
            OpenAiProvider::with_loopback_base_url_for_tests(key, &base_url)
                .expect("a loopback base URL"),
        )
    };
    let run = run(
        &setup.args("1.00", &log),
        &Ports {
            store: &store,
            provider: &provider,
            recorded_at: RECORDED,
        },
    );

    assert_eq!(run.exit, 2);
    assert_eq!(run.stdout, "");
    assert_eq!(
        run.stderr,
        "error: the API key could not be read: the secret store could not be read: the Keychain did not answer in time"
    );
    assert_eq!(stub.requests(), 0);
    assert!(!log.exists());
}

#[test]
fn a_bound_violation_is_failed_and_names_the_model_and_usage_the_reply_gave() {
    let big = json!({
        "input_tokens": 100,
        "input_tokens_details": { "cached_tokens": 0 },
        "output_tokens": 99999,
        "output_tokens_details": { "reasoning_tokens": 12 },
        "total_tokens": 100099
    });
    let stub = Stub::start(vec![answer("{\"review\":\"r\"}", Some(big))]);
    let setup = Setup::new();
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));
    let value = object(&run);
    assert_eq!(run.exit, 3);
    assert_eq!(value["outcome"], "failed");
    assert_eq!(value["review"], Value::Null);
    assert_eq!(value["model_replied"], MODEL);
    assert_eq!(value["usage"]["output_tokens"], 99999);
    assert_eq!(value["spent_usd"], dollars(total_charge(&log)));
    assert!(total_charge(&log) > 0, "the bound violation is charged");
    assert_eq!(outcomes(&log), vec![Outcome::BoundExceeded]);
    assert_no_key(&run, &log);
}

#[test]
fn a_transfer_log_that_cannot_record_the_outcome_is_failed_and_its_intent_is_an_attempt() {
    let setup = Setup::new();
    let log = setup.log();
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let address = listener.local_addr().expect("the local address");
    let log_path = log.clone();
    let server = thread::spawn(move || {
        let (mut connection, _) = listener.accept().expect("a connection");
        connection
            .set_read_timeout(Some(Duration::from_millis(500)))
            .expect("a timeout");
        let mut buffer = [0_u8; 65536];
        while let Ok(read) = connection.read(&mut buffer) {
            if read == 0 {
                break;
            }
        }
        // The intent is in the log. The log is replaced by a copy of itself, so the outcome write fails.
        let saved = log_path.with_extension("saved");
        fs::copy(&log_path, &saved).expect("a copy");
        fs::remove_file(&log_path).expect("the log is removed");
        fs::rename(&saved, &log_path).expect("the copy is renamed");
        let body = stream(
            "response.completed",
            response(
                "completed",
                json!([message(json!([output_text("{\"review\":\"paid\"}")]))]),
                Some(usage()),
            ),
        );
        write!(
            connection,
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nx-request-id: req_1\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("the reply");
    });
    let run = run_against(&format!("http://{address}"), &setup.args("1.00", &log));
    server.join().expect("the server thread");
    let value = object(&run);
    assert_eq!(run.exit, 3);
    assert_eq!(value["outcome"], "failed");
    assert_eq!(value["review"], Value::Null);
    assert_eq!(value["attempts"], 1);
    assert!(outcomes(&log).is_empty(), "no outcome was written");
    // The budget spent what the call was charged, though the log could not record the outcome.
    assert_ne!(
        value["spent_usd"], "0.000000",
        "the call was sent and charged"
    );
}

#[test]
fn a_retry_the_budget_cannot_cover_is_budget_and_its_first_attempt_is_charged() {
    let stub = Stub::start(vec![
        Reply::error(503, json!({ "error": { "message": "m", "type": "t" } })),
        review("ok"),
    ]);
    let setup = Setup::new();
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("0.25", &log));
    let value = object(&run);
    assert_eq!(run.exit, 3);
    assert_eq!(value["outcome"], "budget");
    assert!(
        value["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("the budget could not cover a retry")),
        "{}",
        run.stdout
    );
    assert_eq!(stub.requests(), 1);
    assert_eq!(value["spent_usd"], dollars(total_charge(&log)));
    assert_ne!(
        value["spent_usd"], "0.000000",
        "the overloaded attempt is charged"
    );
}

#[test]
fn a_cut_off_answer_and_a_failed_call_are_charged_what_the_provider_bills() {
    let mut cut = response(
        "incomplete",
        json!([message(json!([output_text("{\"review\":\"half")]))]),
        Some(usage()),
    );
    cut["incomplete_details"] = json!({ "reason": "max_output_tokens" });
    let stub = Stub::start(vec![Reply::stream(stream("response.incomplete", cut))]);
    let setup = Setup::new();
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));
    let value = object(&run);
    assert_eq!(value["outcome"], "cut-off");
    assert_ne!(
        value["spent_usd"], "0.000000",
        "a cut-off answer is charged"
    );
    assert_eq!(value["spent_usd"], dollars(total_charge(&log)));

    let stub = Stub::start(vec![Reply::error(
        500,
        json!({ "error": { "message": "m", "type": "t" } }),
    )]);
    let setup = Setup::new();
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));
    let value = object(&run);
    assert_eq!(value["outcome"], "failed");
    assert_ne!(value["spent_usd"], "0.000000", "a failed call is charged");
    assert_eq!(value["spent_usd"], dollars(total_charge(&log)));
}

#[test]
fn a_review_of_white_space_only_is_malformed() {
    let stub = Stub::start(vec![review(" \n\t")]);
    let setup = Setup::new();
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));
    let value = object(&run);
    assert_eq!(run.exit, 3);
    assert_eq!(value["outcome"], "malformed");
    assert_eq!(value["review"], Value::Null);
    assert_eq!(value["reason"], "the review is empty or only white space");
}

#[test]
fn a_reply_from_another_model_is_malformed_and_names_no_model() {
    let mut other = response(
        "completed",
        json!([message(json!([output_text("{\"review\":\"r\"}")]))]),
        Some(usage()),
    );
    other["model"] = json!("gpt-6.1-other");
    let stub = Stub::start(vec![Reply::stream(stream("response.completed", other))]);
    let setup = Setup::new();
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));
    let value = object(&run);
    assert_eq!(value["outcome"], "malformed");
    assert_eq!(
        value["model_replied"],
        Value::Null,
        "the public error names no model"
    );
    assert_eq!(value["usage"], Value::Null);
}

#[test]
fn an_unreadable_key_is_a_usage_error_before_the_input_or_the_budget_is_looked_at() {
    let stub = Stub::start(vec![review("Never.")]);
    let setup = Setup::new();
    // The diff is not UTF-8, and the limit is too small for the call: with the key unreadable, neither outcome is reached.
    fs::write(setup.path("ws/change.diff"), [0xff, b'\n']).expect("the diff");
    let log = setup.log();
    let store = FakeStore::unreadable("the Keychain did not answer in time");
    let base_url = stub.base_url.clone();
    let provider = move |key: OpenAiKey| -> Box<dyn Provider> {
        Box::new(
            OpenAiProvider::with_loopback_base_url_for_tests(key, &base_url)
                .expect("a loopback base URL"),
        )
    };
    let run = run(
        &setup.args("0.000001", &log),
        &Ports {
            store: &store,
            provider: &provider,
            recorded_at: RECORDED,
        },
    );
    assert_eq!(run.exit, 2);
    assert_eq!(run.stdout, "");
    assert!(
        run.stderr
            .starts_with("error: the API key could not be read"),
        "{}",
        run.stderr
    );
    assert_eq!(stub.requests(), 0);
    assert!(!log.exists());
}

#[test]
fn a_removed_file_whose_text_was_sent_is_listed_as_removed_and_not_as_not_shown() {
    let stub = Stub::start(vec![review("ok")]);
    let setup = Setup::new();
    setup.write("ws/revision1/gone.py", "gone = True\n");
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));
    let value = object(&run);
    assert_eq!(run.exit, 0);
    assert_eq!(value["input"]["removed"][0]["path"], "revision1/gone.py");
    assert_eq!(value["input"]["removed"][0]["change"], "removed");
    assert_eq!(value["input"]["not_shown"], json!([]));
}

#[test]
fn a_name_with_a_line_break_stops_the_run_before_anything_is_sent() {
    let stub = Stub::start(vec![review("Never.")]);
    let setup = Setup::new();
    setup.write("ws/change/n\nm.py", "q\n");
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));
    assert_eq!(run.exit, 2);
    assert_eq!(run.stdout, "");
    assert!(run.stderr.contains("control character"), "{}", run.stderr);
    assert_eq!(stub.requests(), 0);
    assert!(!log.exists());
}

#[test]
fn a_link_for_the_diff_is_never_followed_and_stops_the_run() {
    let stub = Stub::start(vec![review("Never.")]);
    let setup = Setup::new();
    setup.write("outside.txt", "SECRET OUTSIDE\n");
    fs::remove_file(setup.path("ws/change.diff")).expect("the diff");
    symlink(setup.path("outside.txt"), setup.path("ws/change.diff")).expect("a link");
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));
    assert_eq!(run.exit, 2);
    assert_eq!(run.stdout, "");
    assert!(!run.stderr.contains("SECRET"), "{}", run.stderr);
    assert_eq!(stub.requests(), 0);
}

#[test]
fn an_empty_diff_with_trees_that_differ_is_a_usage_error_and_nothing_is_sent() {
    let stub = Stub::start(vec![review("Never.")]);
    let setup = Setup::new();
    setup.write("ws/change.diff", "");
    let log = setup.log();
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));
    assert_eq!(run.exit, 2);
    assert_eq!(
        run.stderr,
        "error: the diff is empty but the trees differ; nothing was sent"
    );
    assert_eq!(stub.requests(), 0);
}

#[test]
fn a_log_that_is_a_link_is_refused_and_its_target_is_left_alone() {
    let stub = Stub::start(vec![review("Never.")]);
    let setup = Setup::new();
    setup.write("target.jsonl", "");
    let log = setup.log();
    symlink(setup.path("target.jsonl"), &log).expect("a link");
    let run = run_against(&stub.base_url, &setup.args("1.00", &log));
    assert_eq!(run.exit, 2);
    assert!(run.stderr.contains("is a link"), "{}", run.stderr);
    assert_eq!(stub.requests(), 0);
    assert_eq!(
        fs::read_to_string(setup.path("target.jsonl")).expect("the target"),
        ""
    );
}

/// Reads one request to its end. The client waits for the reply, so a read that times out ends the request.
fn drain_request(connection: &mut TcpStream) {
    connection
        .set_read_timeout(Some(Duration::from_millis(500)))
        .expect("a timeout");
    let mut buffer = [0_u8; 65536];
    while let Ok(read) = connection.read(&mut buffer) {
        if read == 0 {
            break;
        }
    }
}

#[test]
fn a_request_id_from_an_earlier_attempt_is_not_reported_when_the_last_outcome_is_not_logged() {
    let setup = Setup::new();
    let log = setup.log();
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let address = listener.local_addr().expect("the local address");
    let log_path = log.clone();
    let server = thread::spawn(move || {
        // The first attempt is overloaded and has an id.
        let (mut first, _) = listener.accept().expect("a connection");
        drain_request(&mut first);
        let body = json!({ "error": { "message": "m", "type": "t" } }).to_string();
        write!(
            first,
            "HTTP/1.1 503 STUB\r\ncontent-type: application/json\r\ncontent-length: {}\r\nx-request-id: req_1\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("the first reply");
        drop(first);
        // The second attempt is answered with an id. Its intent is in the log, and the log is replaced by a copy of itself,
        // so the outcome write fails.
        let (mut second, _) = listener.accept().expect("a second connection");
        drain_request(&mut second);
        let saved = log_path.with_extension("saved");
        fs::copy(&log_path, &saved).expect("a copy");
        fs::remove_file(&log_path).expect("the log is removed");
        fs::rename(&saved, &log_path).expect("the copy is renamed");
        let body = stream(
            "response.completed",
            response(
                "completed",
                json!([message(json!([output_text("{\"review\":\"paid\"}")]))]),
                Some(usage()),
            ),
        );
        write!(
            second,
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nx-request-id: req_2\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("the second reply");
    });
    let run = run_against(&format!("http://{address}"), &setup.args("1.00", &log));
    server.join().expect("the server thread");
    let value = object(&run);
    assert_eq!(value["outcome"], "failed");
    assert_eq!(value["attempts"], 2);
    assert_eq!(
        value["request_id"],
        Value::Null,
        "the second attempt has no logged outcome"
    );
    let first_id = events(&log).into_iter().any(|event| match event {
        LogEvent::Outcome(entry) => {
            entry.attempt == 1 && entry.provider_request_id.as_deref() == Some("req_1")
        }
        _ => false,
    });
    assert!(first_id, "the first attempt's outcome holds its id");
}

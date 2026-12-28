//! Opt-in synthetic scenario with real isolated Python observations.
use super::*;
use hypertrial_adapters::{
    AdapterError, PYTHON_SOURCE, RunInputs,
    checker::{Checker, PythonTrace},
};
use hypertrial_orchestration::ports::NonceSource;
use hypertrial_runner::{DockerRunner, RunError};
use std::sync::atomic::{AtomicU64, Ordering};

// Synthetic fixture only. Real owner sessions use OS randomness.
#[derive(Default)]
struct FixtureNonces(AtomicU64);
impl NonceSource for FixtureNonces {
    fn next_nonce(&self) -> String {
        format!("{:064x}", self.0.fetch_add(1, Ordering::Relaxed))
    }
}

struct Actual {
    image: String,
    work: PathBuf,
}
impl CheckRunner for Actual {
    fn environment(&self) -> RunEnvironment {
        RunEnvironment {
            harness_sha256: Digest::of_bytes(PYTHON_SOURCE),
            image_id: self.image.clone(),
        }
    }
    fn run_check(
        &self,
        snapshot: &Snapshot,
        check: &hypertrial_contracts::Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        let work =
            tempfile::tempdir_in(&self.work).map_err(|e| CheckRunError::new(e.to_string()))?;
        let run = PythonTrace {
            image: &self.image,
            snapshot: snapshot.root(),
            work: work.path(),
            check,
            inputs: RunInputs {
                purpose: inputs.purpose,
                result_id: &inputs.result_id,
                revision: &inputs.revision,
                package: PACKAGE,
                nonce: &inputs.nonce,
                subjects: &inputs.subjects,
            },
        }
        .execute(&DockerRunner::new())
        .map_err(|e| match e {
            AdapterError::Runner {
                error: RunError::RunnerUnavailable(reason),
                ..
            } => CheckRunError::unavailable(reason.to_string()),
            other => CheckRunError::new(other.to_string()),
        })?
        .into_evidence();
        Ok(CheckOutcome {
            result: run.result,
            log: run.log,
        })
    }
}
struct FailAfter<'a> {
    actual: &'a Actual,
    models: &'a FakeModel,
    immediately: bool,
}
impl CheckRunner for FailAfter<'_> {
    fn environment(&self) -> RunEnvironment {
        self.actual.environment()
    }
    fn run_check(
        &self,
        s: &Snapshot,
        c: &hypertrial_contracts::Check,
        i: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        if self.immediately || !self.models.requests().is_empty() {
            Err(CheckRunError::unavailable("synthetic runner outage"))
        } else {
            self.actual.run_check(s, c, i)
        }
    }
}

// Two stated claims share the stable README source. The code can change without
// silently losing the independent requirement. These are test-only replies.
fn supported_model(two_cases: bool) -> FakeModel {
    let model = FakeModel::new();
    let mut stated = stated_reply();
    stated["claims"].as_array_mut().unwrap().push(json!({
        "subject": "waiting_queue.WaitingQueue",
        "condition": "an item is enqueued",
        "guarantee": "the size is at most the capacity",
        "citations": [{"path":"README.md", "start":3, "end":3,
            "quote":"A waiting queue holds at most `capacity` items."}],
        "assumptions": []
    }));
    model.script("claims-stated", ok("call-stated", 10_000, stated));
    model.script(
        "claims-inferred",
        ok("call-inferred", 8_000, json!({"claims":[]})),
    );
    model.script("edges", ok("call-edges", 2_000, edges_reply(&[(1, 2)])));
    let mut obligations = obligations_reply();
    obligations["obligations"][0]["claim"] = json!(2);
    obligations["obligations"][1]["claim"] = json!(2);
    obligations["obligations"][2]["claim"] = json!(1);
    model.script("obligations", ok("call-obligations", 6_000, obligations));
    model.script(
        "fidelity",
        ok(
            "call-fidelity-1",
            3_000,
            fidelity_reply(&["part_of_claim"], true),
        ),
    );
    model.script(
        "fidelity",
        ok(
            "call-fidelity-2",
            3_000,
            fidelity_reply(
                &[
                    "part_of_claim",
                    if two_cases {
                        "part_of_claim"
                    } else {
                        "stronger"
                    },
                ],
                true,
            ),
        ),
    );
    let mut checks = enqueue_reply();
    if two_cases {
        // A silent rejection returns None without inserting. The ordinary
        // control checks only the return value, so that defect would make it
        // pass. Require the deliberately wrong insertion as well.
        let mut control = enqueue_control();
        control["steps"][2]["observations"] = size(2);
        checks["checks"][0]["failing_control"] = json!(control.to_string());
        // Exercise a distinct size-preservation failure at a different capacity.
        let prefix = || {
            vec![
                step(INIT, json!([2]), returns(Value::Null), json!([])),
                step(ENQUEUE, json!(["first"]), returns(Value::Null), size(1)),
                step(ENQUEUE, json!(["second"]), returns(Value::Null), size(2)),
            ]
        };
        let mut body = prefix();
        body.push(step(
            ENQUEUE,
            json!(["third"]),
            raises("waiting_queue.QueueFull"),
            size(2),
        ));
        let mut control = prefix();
        control.push(step(
            ENQUEUE,
            json!(["third"]),
            returns(Value::Null),
            json!([]),
        ));
        checks["checks"].as_array_mut().unwrap().push(check_item(
            2,
            trace(body),
            trace(control),
            trace(prefix()),
        ));
    }
    model.script("checks", ok("call-checks", 5_000, checks));
    model
}

/// Retains a new synthetic history with real isolated check logs. No provider call occurs.
#[test]
#[ignore = "requires an isolated Hypertrial runner and pinned local Python image"]
fn vm_history_has_real_checks_empty_commits_regression_and_resume() {
    let image = std::env::var("HYPERTRIAL_ADAPTERS_TEST_IMAGE").expect("pinned image");
    let supported = std::env::var_os("HYPERTRIAL_SUPPORTED_SCENARIO").is_some();
    let two_cases = std::env::var_os("HYPERTRIAL_SYNTHETIC_TWO_CASES").is_some();
    assert!(
        !two_cases || supported,
        "two-case fixture requires supported scenario"
    );
    let output = PathBuf::from(std::env::var_os("DEMO_OUT").expect("new output path"));
    fs::create_dir(&output).expect("DEMO_OUT must not already exist");
    let fx = Fixture::new(&[(
        "test_existing.py",
        r#"import unittest
from waiting_queue import QueueFull, WaitingQueue

class QueueTests(unittest.TestCase):
    def test_reject_full(self):
        queue = WaitingQueue(1)
        queue.enqueue("a")
        with self.assertRaises(QueueFull):
            queue.enqueue("b")
        self.assertEqual(queue.size, 1)
"#,
    )]);
    let repo = Repository::open(&fx.repo).unwrap();
    let nonces = FixtureNonces::default();
    let runner = Actual {
        image,
        work: fx.scratch.clone(),
    };
    let model = if supported {
        supported_model(two_cases)
    } else {
        happy_model()
    };
    let built = build(&BuildInput {
        repo: &fx.repo,
        revision: &fx.revision,
        package: PACKAGE,
        scratch: &fx.scratch,
        store: &fx.store,
        state: &fx.state,
        target: TARGET,
        resume: None,
        max_cost: Cost::from_micro_dollars(5_000_000),
        models: &model,
        checks: &runner,
        nonces: &nonces,
        search: Search::Off,
    })
    .unwrap();
    assert!(
        built.stopped.is_none(),
        "build stopped: {:?}",
        built.stopped
    );
    verify_ledger(&fx.store, &built.run, built.model_cost);
    copy_tree(&fx.repo, &output.join("trees").join(&fx.revision));
    let mut base = fx.revision();
    let mut versions = vec![fx.revision.clone()];
    let mut summaries = Vec::new();
    let code = fx.repo.join("waiting_queue/__init__.py");
    let readme = fx.repo.join("README.md");
    let original_readme = fs::read(&readme).unwrap();
    for n in 1..=7 {
        match n {
            3 if two_cases => replace(
                &code,
                "raise QueueFull(item)",
                "if self.capacity == 1:\n                return None\n            self._items.append(item)\n            raise QueueFull(item)",
            ),
            3 => replace(
                &code,
                "raise QueueFull(item)",
                "self._items.append(item)\n            raise QueueFull(item)",
            ),
            4 if two_cases => replace(
                &code,
                "if self.capacity == 1:\n                return None\n            self._items.append(item)\n            raise QueueFull(item)",
                "raise QueueFull(item)",
            ),
            4 => replace(
                &code,
                "self._items.append(item)\n            raise QueueFull(item)",
                "raise QueueFull(item)",
            ),
            5 if supported => fs::remove_file(&readme).unwrap(),
            6 if supported => fs::write(&readme, &original_readme).unwrap(),
            5 => replace(
                &code,
                "self._items.append(item)",
                "self._items.extend([item])",
            ),
            6 => replace(
                &code,
                "self._items.extend([item])",
                "self._items.append(item)",
            ),
            7 => replace(
                &code,
                "self._items.append(item)",
                "self._items.extend((item,))",
            ),
            _ => (),
        }
        git(&fx.repo, &["add", "-A"]);
        git(
            &fx.repo,
            &[
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                &format!("synthetic-{n}"),
            ],
        );
        let sha = git(&fx.repo, &["rev-parse", "HEAD"]);
        let revision = Revision::new(&sha).unwrap();
        assert_eq!(git(&fx.repo, &["rev-parse", "HEAD^1"]), base.as_str());
        let snapshot = repo
            .export(&base, &fx.scratch.join(format!("base-vm-{n}")))
            .unwrap();
        let previous_head = fx.store.head(&base).unwrap().unwrap();
        let models = FakeModel::new();
        script(&models);
        let languages = languages();
        let attempt = Cell::new(0usize);
        let call = |store: &Store,
                    check_runner: &dyn CheckRunner,
                    resume: Option<&RecordId>,
                    extension: bool| {
            let next = attempt.get() + 1;
            attempt.set(next);
            let ports = Ports {
                runner: check_runner,
                nonces: &nonces,
                languages: &languages,
            };
            let extend = Extend {
                store,
                models: &models,
                package: PACKAGE,
                max_cost: Cost::from_micro_dollars(5_000_000),
                max_new_obligations: 40,
                resume,
            };
            revise(
                store,
                &base,
                &snapshot,
                ChangeSource::Commit {
                    repository: &repo,
                    revision: &sha,
                },
                &fx.scratch.join(format!("next-vm-{n}-{next}")),
                &ports,
                if extension { Some(&extend) } else { None },
            )
        };
        if n == 7 {
            // The interruption can leave unreferenced logs. Preserve that state
            // in a separate fork so production sweep can examine a clean history.
            let fork_path = output.join("interruption-state");
            copy_tree(&fx.state, &fork_path);
            let fork = Store::open(&fork_path, TARGET).unwrap();
            let Err(ReviseError::Unavailable { run: Some(run), .. }) = call(
                &fork,
                &FailAfter {
                    actual: &runner,
                    models: &models,
                    immediately: false,
                },
                None,
                true,
            ) else {
                panic!("first outage must retain run")
            };
            let paid = models.requests();
            assert!(!paid.is_empty());
            assert_eq!(fork.head(&base).unwrap(), Some(previous_head));
            assert_eq!(fork.head(&revision).unwrap(), None);
            assert!(matches!(
                call(&fork, &runner, None, true),
                Err(ReviseError::Resume { .. })
            ));
            assert!(matches!(call(&fork,
                &FailAfter { actual: &runner, models: &models, immediately: true },
                Some(&run), true), Err(ReviseError::Unavailable { run: Some(ref same), .. }) if *same == run));
            assert_eq!(models.requests().len(), paid.len());
            let resumed = made(call(&fork, &runner, Some(&run), true).expect("explicit resume"));
            assert_eq!(resumed.new_checks.as_ref().expect("new checks").run, run);
            for prior in &paid {
                assert_eq!(
                    models
                        .requests()
                        .iter()
                        .filter(|later| later.stage == prior.stage && later.parts == prior.parts)
                        .count(),
                    1,
                    "a previously answered request was repeated"
                );
            }
            verify_ledger(&fork, &run, resumed.model_cost);
            verify_graph(&fork, &revision, &base, previous_head);
            assert!(fork.verify().ok());
        }
        let report = made(call(&fx.store, &runner, None, false).expect("review"));
        assert_eq!(report.base, base);
        assert_eq!(report.revision, revision);
        assert_eq!(fx.store.head(&revision).unwrap(), Some(report.network));
        verify_graph(&fx.store, &revision, &base, previous_head);
        if n == 3 {
            assert!(
                !report.findings.is_empty(),
                "real bug must produce a finding"
            );
        }
        summaries.push(json!({"revision":sha,"network":report.network,"findings":report.findings.len(),"synthetic":true}));
        copy_tree(&fx.repo, &output.join("trees").join(&sha));
        versions.push(sha);
        base = revision;
    }
    fs::write(
        output.join("scenario.json"),
        serde_json::to_vec_pretty(&json!({
            "synthetic":true,"supported_regression":supported,"two_cases":two_cases,"defect_revision":3,
            "missing_source_revision": if supported { Some(5) } else { None },
            "restored_source_revision": if supported { Some(6) } else { None }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        output.join("revisions.json"),
        serde_json::to_vec_pretty(&versions).unwrap(),
    )
    .unwrap();
    fs::write(
        output.join("summary.json"),
        serde_json::to_vec_pretty(&summaries).unwrap(),
    )
    .unwrap();
    let verified = fx.store.verify();
    assert!(
        verified.ok(),
        "main synthetic store has faults: {:?}",
        verified.faults
    );
    assert!(
        verified.notices.is_empty(),
        "main synthetic store has notices: {:?}",
        verified.notices
    );
    copy_tree(&fx.state, &output.join("state"));
    let status = Command::new("git")
        .args(["clone", "--quiet", "--no-hardlinks", "--local"])
        .arg(&fx.repo)
        .arg(output.join("repo"))
        .status()
        .unwrap();
    assert!(status.success());
}

/// Fast control for the source-support distinction without a runner or model call.
#[test]
fn supported_history_keeps_documentation_until_it_is_removed() {
    let fx = Fixture::new(&[]);
    let repo = Repository::open(&fx.repo).unwrap();
    let nonces = FixtureNonces::default();
    let runner = Runner::default();
    let model = supported_model(false);
    let built = build(&BuildInput {
        repo: &fx.repo,
        revision: &fx.revision,
        package: PACKAGE,
        scratch: &fx.scratch,
        store: &fx.store,
        state: &fx.state,
        target: TARGET,
        resume: None,
        max_cost: Cost::from_micro_dollars(5_000_000),
        models: &model,
        checks: &runner,
        nonces: &nonces,
        search: Search::Off,
    })
    .unwrap();
    assert!(
        built.stopped.is_none(),
        "build stopped: {:?}; requests: {:#?}",
        built.stopped,
        model.requests()
    );
    let (network, _) = fx.store.load_network(&fx.revision()).unwrap();
    let claims: Vec<_> = network
        .records()
        .filter_map(|r| {
            if let Record::Claim(c) = r {
                Some(c)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(claims.len(), 2);
    assert!(
        claims
            .iter()
            .all(|claim| claim.basis() == hypertrial_contracts::Basis::Stated)
    );
    let code = fx.repo.join("waiting_queue/__init__.py");
    let readme = fx.repo.join("README.md");
    let contents = fs::read(&readme).unwrap();
    let mut base = fx.revision();
    for n in 1..=6 {
        match n {
            3 => replace(
                &code,
                "raise QueueFull(item)",
                "self._items.append(item)\n            raise QueueFull(item)",
            ),
            4 => replace(
                &code,
                "self._items.append(item)\n            raise QueueFull(item)",
                "raise QueueFull(item)",
            ),
            5 => fs::remove_file(&readme).unwrap(),
            6 => fs::write(&readme, &contents).unwrap(),
            _ => (),
        }
        git(&fx.repo, &["add", "-A"]);
        git(
            &fx.repo,
            &[
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                &format!("supported-offline-{n}"),
            ],
        );
        let sha = git(&fx.repo, &["rev-parse", "HEAD"]);
        let revision = Revision::new(&sha).unwrap();
        let snapshot = repo
            .export(&base, &fx.scratch.join(format!("supported-base-{n}")))
            .unwrap();
        let checker = ByRevision((n == 3).then_some(revision.clone()));
        let languages = languages();
        let ports = Ports {
            runner: &checker,
            nonces: &nonces,
            languages: &languages,
        };
        let report = made(
            revise(
                &fx.store,
                &base,
                &snapshot,
                ChangeSource::Commit {
                    repository: &repo,
                    revision: &sha,
                },
                &fx.scratch.join(format!("supported-next-{n}")),
                &ports,
                None,
            )
            .unwrap(),
        );
        if n == 3 {
            assert!(!report.findings.is_empty());
            assert!(report.missing_sources.is_empty());
        }
        if n == 5 {
            assert!(!report.missing_sources.is_empty());
        }
        if n == 6 {
            assert!(report.missing_sources.is_empty());
        }
        base = revision;
    }
}

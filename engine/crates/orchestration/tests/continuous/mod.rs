//! Scripted chronological review of a synthetic commit history. This exercises
//! orchestration and accounting. Its fakes do not measure real bug detection.
use super::*;
use hypertrial_contracts::Record;
use hypertrial_orchestration::revise::Extend;
use std::cell::Cell;
use std::collections::BTreeSet;

struct ByRevision(Option<Revision>);
impl CheckRunner for ByRevision {
    fn environment(&self) -> RunEnvironment {
        Runner::default().environment()
    }
    fn run_check(
        &self,
        snap: &Snapshot,
        check: &hypertrial_contracts::Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        if self.0.as_ref() == Some(&inputs.revision) {
            Runner::with(&[(ENQUEUE_STEPS, Plan::FailBody)]).run_check(snap, check, inputs)
        } else {
            Runner::default().run_check(snap, check, inputs)
        }
    }
}

struct Down<'a> {
    models: &'a FakeModel,
    always: bool,
}
impl CheckRunner for Down<'_> {
    fn environment(&self) -> RunEnvironment {
        Runner::default().environment()
    }
    fn run_check(
        &self,
        snap: &Snapshot,
        check: &hypertrial_contracts::Check,
        inputs: &CheckInputs,
    ) -> Result<CheckOutcome, CheckRunError> {
        if self.always || !self.models.requests().is_empty() {
            Err(CheckRunError::unavailable("synthetic runner outage"))
        } else {
            Runner::default().run_check(snap, check, inputs)
        }
    }
}

fn script(models: &FakeModel) {
    for _ in 0..12 {
        models.script("checks-change", ok("call-propose", 1_000, enqueue_reply()));
        models.script("check-review",ok("call-review",1_000,json!({"reviews":[{"check":1,"tests_obligation":true,"only_required":true,"reason":""}]})));
    }
}

fn verify_ledger(store: &Store, run: &RecordId, expected_cost: Cost) {
    let entries = store.run_dir(run).unwrap().journal_entries().unwrap();
    let mut intents = BTreeSet::new();
    let mut transfers = BTreeSet::new();
    let mut total = 0;
    for entry in entries {
        match entry {
            JournalEntry::Intent { call, .. } => assert!(intents.insert(call), "duplicate intent"),
            JournalEntry::Transfer { call, charged, .. } => {
                assert!(transfers.insert(call), "duplicate transfer");
                total += charged.micro_dollars();
            }
            _ => panic!("unknown journal entry"),
        }
    }
    assert_eq!(
        intents, transfers,
        "a finished run has no unresolved charge"
    );
    assert_eq!(total, expected_cost.micro_dollars());
}

fn verify_graph(store: &Store, revision: &Revision, previous: &Revision, previous_head: Digest) {
    let (network, manifest) = store.load_network(revision).unwrap();
    assert_eq!(manifest.revision, *revision);
    let prior = manifest
        .previous
        .expect("every change names its predecessor");
    assert_eq!(prior.revision, *previous);
    assert_eq!(prior.network, previous_head);
    let records: Vec<_> = network.records().collect();
    let ids: BTreeSet<_> = records.iter().map(|r| r.id().to_string()).collect();
    assert!(records.iter().any(|r| matches!(r, Record::Claim(_))));
    assert!(records.iter().any(|r| matches!(r, Record::Check(_))));
    assert!(records.iter().any(|r| matches!(r, Record::Result(_))));
    assert!(records.iter().any(|r| matches!(r, Record::Cites(_))));
    assert!(records.iter().any(|r| matches!(r, Record::Derives(_))));
    assert!(records.iter().any(|r| matches!(r, Record::Discharges(_))));
    assert!(records.iter().any(|r| matches!(r, Record::Evidences(_))));
    for record in records {
        assert_eq!(
            record.common().revision,
            *revision,
            "records must be scoped to the reviewed revision"
        );
        if let Some(edge) = record.endpoints()
            && !matches!(record, Record::Succeeds(_))
        {
            assert!(ids.contains(&edge.from.to_string()), "missing edge source");
            assert!(ids.contains(&edge.to.to_string()), "missing edge target");
        }
    }
    assert_no_faults(store, "chronological review");
}

/// Seven actual Git commits with fake reviews. The third and fourth deliberately
/// receive scripted failing results. Two outages on the seventh must retain its
/// journal and the prior network until an explicit resume completes.
#[test]
fn synthetic_commit_history_survives_two_outages_and_resumes() {
    let fx = Fixture::new(&[]);
    let repo = Repository::open(&fx.repo).unwrap();
    let nonces = CounterNonce::default();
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
        models: &happy_model(),
        checks: &Runner::default(),
        nonces: &nonces,
        search: Search::Off,
    })
    .unwrap();
    assert!(built.stopped.is_none());
    verify_ledger(&fx.store, &built.run, built.model_cost);
    assert_no_faults(&fx.store, "base");
    let output = std::env::var_os("DEMO_OUT").map(PathBuf::from);
    if let Some(out) = &output {
        fs::create_dir(out).expect("DEMO_OUT must be a new directory");
        copy_tree(&fx.repo, &out.join("trees").join(&fx.revision));
    }
    let mut base = fx.revision();
    let mut versions = vec![fx.revision.clone()];
    let mut summaries = Vec::new();
    let code = fx.repo.join("waiting_queue/__init__.py");
    for n in 1..=7 {
        let (old, new) = match n {
            1 => (
                "len(self._items) >= self.capacity",
                "self.capacity <= len(self._items)",
            ),
            2 => ("self._items.append(item)", "self._items.extend([item])"),
            3 => (
                "self.capacity <= len(self._items)",
                "self.capacity < len(self._items)",
            ),
            4 => (
                "self.capacity < len(self._items)",
                "self.capacity <= len(self._items)",
            ),
            5 => ("self._items.extend([item])", "self._items.append(item)"),
            6 => (
                "self.capacity <= len(self._items)",
                "len(self._items) >= self.capacity",
            ),
            _ => ("self._items.append(item)", "self._items.extend((item,))"),
        };
        replace(&code, old, new);
        git(&fx.repo, &["add", "-A"]);
        git(
            &fx.repo,
            &[
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                &format!("change-{n}"),
            ],
        );
        let sha = git(&fx.repo, &["rev-parse", "HEAD"]);
        let revision = Revision::new(&sha).unwrap();
        assert_eq!(git(&fx.repo, &["rev-parse", "HEAD^1"]), base.as_str());
        let snapshot = repo
            .export(&base, &fx.scratch.join(format!("base-{n}")))
            .unwrap();
        let previous_head = fx.store.head(&base).unwrap().unwrap();
        let models = FakeModel::new();
        script(&models);
        let runner = ByRevision(match n {
            3 => Some(revision.clone()),
            4 => Some(base.clone()),
            _ => None,
        });
        let languages = languages();
        let attempt = Cell::new(0usize);
        let call = |check_runner: &dyn CheckRunner, resume: Option<&RecordId>| {
            let next = attempt.get() + 1;
            attempt.set(next);
            let ports = Ports {
                runner: check_runner,
                nonces: &nonces,
                languages: &languages,
            };
            let extend = Extend {
                store: &fx.store,
                models: &models,
                package: PACKAGE,
                max_cost: Cost::from_micro_dollars(5_000_000),
                max_new_obligations: 40,
                resume,
            };
            revise(
                &fx.store,
                &base,
                &snapshot,
                ChangeSource::Commit {
                    repository: &repo,
                    revision: &sha,
                },
                &fx.scratch.join(format!("next-{n}-{next}")),
                &ports,
                Some(&extend),
            )
        };
        let result = if n == 7 {
            let first = call(
                &Down {
                    models: &models,
                    always: false,
                },
                None,
            );
            let Err(ReviseError::Unavailable { run: Some(run), .. }) = first else {
                panic!("first outage lost the run: {first:?}")
            };
            assert!(
                !models.requests().is_empty(),
                "the outage follows a recorded request"
            );
            let paid_requests = models.requests();
            let paid = paid_requests.len();
            assert_eq!(fx.store.head(&base).unwrap(), Some(previous_head));
            assert_eq!(fx.store.head(&revision).unwrap(), None);
            let fresh = call(&runner, None);
            assert!(
                matches!(fresh, Err(ReviseError::Resume { .. })),
                "fresh restart: {fresh:?}"
            );
            assert_eq!(models.requests().len(), paid);
            let second = call(
                &Down {
                    models: &models,
                    always: true,
                },
                Some(&run),
            );
            assert!(
                matches!(second, Err(ReviseError::Unavailable { run: Some(ref same), .. }) if *same == run),
                "second outage: {second:?}"
            );
            assert_eq!(models.requests().len(), paid);
            assert_eq!(fx.store.head(&base).unwrap(), Some(previous_head));
            assert_eq!(fx.store.head(&revision).unwrap(), None);
            let report = made(call(&runner, Some(&run)).expect("explicit resume"));
            assert_eq!(report.new_checks.as_ref().unwrap().run, run);
            let all = models.requests();
            for prior in &paid_requests {
                assert_eq!(
                    all.iter()
                        .filter(|later| later.stage == prior.stage && later.parts == prior.parts)
                        .count(),
                    1,
                    "a previously answered request was repeated"
                );
            }
            report
        } else {
            made(call(&runner, None).expect("review"))
        };
        let step = result.new_checks.as_ref().expect("new checks");
        assert!(step.stopped.is_none(), "revision {n}: {step:?}");
        assert!(step.malformed.is_empty(), "revision {n}: {step:?}");
        assert_eq!(step.not_asked, 0, "revision {n} omitted obligations");
        assert_eq!(step.not_filled, 0, "revision {n} omitted subjects");
        assert_eq!(result.base, base);
        assert_eq!(result.revision, revision);
        assert_eq!(fx.store.head(&revision).unwrap(), Some(result.network));
        verify_graph(&fx.store, &revision, &base, previous_head);
        verify_ledger(&fx.store, &step.run, result.model_cost);
        if n == 3 {
            assert!(
                !result.findings.is_empty(),
                "the scripted regression must be reported"
            );
        }
        if n != 4 {
            assert!(!step.checks.is_empty(), "revision {n} must keep a check");
        }
        summaries.push(
            json!({"revision":sha,"network":result.network,"run":step.run,
            "findings":result.findings.len(),"kept_checks":step.checks.len(),"synthetic":true}),
        );
        if let Some(out) = &output {
            copy_tree(&fx.repo, &out.join("trees").join(&sha));
        }
        versions.push(sha);
        base = revision;
    }
    if let Some(out) = &output {
        fs::write(
            out.join("revisions.json"),
            serde_json::to_vec_pretty(&versions).unwrap(),
        )
        .unwrap();
        fs::write(
            out.join("summary.json"),
            serde_json::to_vec_pretty(&summaries).unwrap(),
        )
        .unwrap();
        copy_tree(&fx.state, &out.join("state"));
    }
}

mod vm_scenario;

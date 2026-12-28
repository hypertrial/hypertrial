//! Explicit, read-only advisory reruns of a pinned network.
use crate::{checks::DockerChecks, ports::OsNonce};
use hypertrial_contracts::{
    Digest, Network, Purpose, Record, RecordId, Revision, RunOutcome, Symbol,
};
use hypertrial_orchestration::{
    ports::{CheckInputs, CheckRunner, NonceSource},
    report::stored_report,
    store::Store,
};
use hypertrial_repository::{Repository, Snapshot};
use hypertrial_runner::ImageRef;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, File},
    io::Write,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::ExitCode,
    time::{SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const FORMAT: &str = "hypertrial-sweep/1";
const TIMING_LIMIT: usize = 16 * 1024 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Timing {
    format: String,
    target: String,
    revision: String,
    network: String,
    intake_ms: u64,
    budget_seconds: u32,
    first_result_ms: Option<u64>,
    first_result_status: Option<String>,
    #[serde(default)]
    first_result: Option<Value>,
    #[serde(default)]
    first_result_sha256: Option<String>,
}

fn now_ms() -> Result<u64> {
    Ok(u64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}

fn timing_dir(state: &Path, create: bool) -> Result<Option<PathBuf>> {
    let meta = state.symlink_metadata()?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err("invalid sweep state directory".into());
    }
    let path = state.join("sweep-timing-v1");
    if create {
        match fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => File::open(state)?.sync_all()?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
    }
    match path.symlink_metadata() {
        Ok(meta)
            if meta.is_dir()
                && !meta.file_type().is_symlink()
                && meta.permissions().mode() & 0o077 == 0 =>
        {
            Ok(Some(path))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !create => Ok(None),
        _ => Err("invalid private sweep timing directory".into()),
    }
}

fn timing_path(dir: &Path, target: &str, revision: &Revision, network: Digest) -> Result<PathBuf> {
    let key = serde_json_canonicalizer::to_vec(&json!([target, revision, network]))?;
    Ok(dir.join(format!("{}.json", Digest::of_bytes(&key))))
}

fn read_timing(
    path: &Path,
    target: &str,
    revision: &Revision,
    network: Digest,
) -> Result<Option<Timing>> {
    let m = match path.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !m.is_file() || m.permissions().mode() & 0o077 != 0 || m.len() > TIMING_LIMIT as u64 {
        return Err("invalid sweep timing record".into());
    }
    let bytes = fs::read(path)?;
    let value: Timing = serde_json::from_slice(&bytes)?;
    if bytes != serde_json_canonicalizer::to_vec(&value)?
        || value.format != "hypertrial-sweep-timing/1"
        || value.target != target
        || value.revision != revision.as_str()
        || value.network != network.to_string()
        || !(1..=86400).contains(&value.budget_seconds)
        || value.first_result_ms.is_some() != value.first_result_status.is_some()
        || value.first_result_ms.is_some() != value.first_result.is_some()
        || value.first_result_ms.is_some() != value.first_result_sha256.is_some()
        || value.first_result_ms.is_some_and(|n| n < value.intake_ms)
        || value
            .first_result_status
            .as_deref()
            .is_some_and(|s| !matches!(s, "advisory" | "incomplete"))
    {
        return Err("invalid sweep timing contents".into());
    }
    if let Some(result) = &value.first_result {
        validate_result(&value, result)?;
        if value.first_result_sha256.as_deref()
            != Some(
                Digest::of_bytes(&serde_json_canonicalizer::to_vec(result)?)
                    .to_string()
                    .as_str(),
            )
        {
            return Err("sweep result digest mismatch".into());
        }
    }
    Ok(Some(value))
}

fn save_timing(path: &Path, value: &Timing) -> Result<()> {
    let dir = path.parent().ok_or("missing timing directory")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let bytes = serde_json_canonicalizer::to_vec(value)?;
    if bytes.len() > TIMING_LIMIT {
        return Err("sweep timing record too large".into());
    }
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

fn start_timing(dir: &Path, a: &Args, budget: u32, now: u64) -> Result<(PathBuf, Timing)> {
    let path = timing_path(dir, &a.target, &a.revision, a.network)?;
    let value = match read_timing(&path, &a.target, &a.revision, a.network)? {
        Some(value) if now >= value.intake_ms && value.first_result_ms.is_none_or(|n| now >= n) => {
            value
        }
        Some(_) => return Err("clock moved backwards since sweep intake".into()),
        None => {
            let value = Timing {
                format: "hypertrial-sweep-timing/1".into(),
                target: a.target.clone(),
                revision: a.revision.to_string(),
                network: a.network.to_string(),
                intake_ms: now,
                budget_seconds: budget,
                first_result_ms: None,
                first_result_status: None,
                first_result: None,
                first_result_sha256: None,
            };
            save_timing(&path, &value)?;
            value
        }
    };
    Ok((path, value))
}

fn validate_result(value: &Timing, result: &Value) -> Result<()> {
    if result["format"] != FORMAT
        || result["target"] != value.target
        || result["revision"] != value.revision
        || result["network"] != value.network
        || result["status"].as_str() != value.first_result_status.as_deref()
        || !result["observations"].is_array()
    {
        return Err("invalid pinned sweep result".into());
    }
    for observation in result["observations"].as_array().unwrap() {
        if observation["check"].as_str().is_none()
            || observation["result"]["id"].as_str().is_none()
            || !matches!(
                observation["result"]["outcome"].as_str(),
                Some("passed" | "failed")
            )
        {
            return Err("invalid sweep observation".into());
        }
    }
    Ok(())
}

fn finish_timing(path: &Path, value: &mut Timing, result: &Value, now: u64) -> Result<Value> {
    if now < value.intake_ms || value.first_result_ms.is_some_and(|n| now < n) {
        return Err("clock moved backwards during sweep".into());
    }
    if value.first_result_ms.is_none() {
        value.first_result_ms = Some(now);
        value.first_result_status = Some(
            result["status"]
                .as_str()
                .ok_or("missing result status")?
                .to_string(),
        );
        validate_result(value, result)?;
        value.first_result_sha256 =
            Some(Digest::of_bytes(&serde_json_canonicalizer::to_vec(result)?).to_string());
        value.first_result = Some(result.clone());
        save_timing(path, value)?;
    }
    Ok(timing_value(value))
}

fn timing_value(value: &Timing) -> Value {
    let elapsed = value.first_result_ms.map(|n| n - value.intake_ms);
    json!({"intake_ms":value.intake_ms,"budget_seconds":value.budget_seconds,
        "first_result_ms":value.first_result_ms,"first_result_status":value.first_result_status,
        "initial_elapsed_ms":elapsed,"initial_within_budget":elapsed.map(|n| n <= u64::from(value.budget_seconds) * 1000),
        "first_result_sha256":value.first_result_sha256,
        "observations":value.first_result.as_ref().and_then(|r|r["observations"].as_array()).map(|items|items.iter().map(|o|json!({"check":o["check"],"outcome":o["result"]["outcome"],"result_id":o["result"]["id"],"failure_sha256":o["failure_sha256"]})).collect::<Vec<_>>()).unwrap_or_default(),
        "confirmation_ms":null,"delivery_ms":null,"timely_delivery":null})
}

// Match the evidence fields used by confirmation. A malformed or ambiguous
// failure cannot receive timely-delivery credit.
pub(crate) fn failure_fingerprint(
    check: &hypertrial_contracts::Check,
    log: &Value,
) -> Option<String> {
    let runs = log["runs"].as_array()?;
    let mut bodies = runs.iter().filter(|run| run["role"] == "body");
    let body = bodies.next()?;
    if bodies.next().is_some() || body["outcome"] != "failed" {
        return None;
    }
    let steps = body["report"]["steps"].as_array()?;
    if steps.len() != check.body.steps().len() {
        return None;
    }
    let mut found = None;
    for (index, step) in steps.iter().enumerate() {
        if step["index"] != index || !step["round"].is_null() {
            return None;
        }
        if !step["last_mismatch"].is_null() {
            if found.is_some()
                || step["status"] != "mismatched"
                || step["last_mismatch"] != index
                || step["call"].is_null()
                || !step["observations"].is_array()
                || !step["reached"].is_array()
                || !step["mismatch_reached"].is_array()
            {
                return None;
            }
            found = Some(
                json!({"step":check.body.steps()[index],"call":step["call"],"observations":step["observations"],"reached":step["reached"],"mismatch_reached":step["mismatch_reached"]}),
            );
        }
    }
    let bytes = serde_json_canonicalizer::to_vec(&found?).ok()?;
    Some(Digest::of_bytes(&bytes).to_string())
}

/// Read timing for the exact intake without creating or changing it.
pub(crate) fn change_timing(
    state: &Path,
    target: &str,
    revision: &Revision,
    network: Digest,
) -> Result<Option<Value>> {
    let Some(dir) = timing_dir(state, false)? else {
        return Ok(None);
    };
    // Writers publish complete records by atomic rename. Readers therefore do
    // not need the job lock and can observe an intake while a sweep runs.
    Ok(read_timing(
        &timing_path(&dir, target, revision, network)?,
        target,
        revision,
        network,
    )?
    .as_ref()
    .map(timing_value))
}

struct Args {
    state: PathBuf,
    target: String,
    revision: Revision,
    network: Digest,
    source: PathBuf,
    repo: bool,
    image: String,
    tier: Tier,
    max_runs: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tier {
    Fast,
    Deep,
    Change,
    Nightly,
    Release,
}
impl Tier {
    fn name(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Deep => "deep",
            Self::Change => "change",
            Self::Nightly => "nightly",
            Self::Release => "release",
        }
    }
    fn selects_all(self) -> bool {
        matches!(self, Self::Deep | Self::Nightly | Self::Release)
    }
}
impl Args {
    fn parse(args: &[OsString]) -> Result<Self> {
        let [
            _,
            state,
            target,
            revision,
            network,
            kind,
            source,
            image_flag,
            image,
            tier_flag,
            tier,
            cap_flag,
            cap,
        ] = args
        else {
            return Err("usage: hypertrial sweep STATE TARGET REVISION NETWORK --repo|--snapshot PATH --image ID --tier fast|deep|change|nightly|release --max-runs COUNT".into());
        };
        let target = target.to_str().ok_or("invalid target")?;
        crate::commands::valid_target(target).map_err(|e| e.message)?;
        let repo = match kind.to_str() {
            Some("--repo") => true,
            Some("--snapshot") => false,
            _ => return Err("expected --repo or --snapshot".into()),
        };
        let tier = match tier.to_str() {
            Some("fast") => Tier::Fast,
            Some("deep") => Tier::Deep,
            Some("change") => Tier::Change,
            Some("nightly") => Tier::Nightly,
            Some("release") => Tier::Release,
            _ => return Err("expected fast or deep".into()),
        };
        if image_flag != "--image" || tier_flag != "--tier" || cap_flag != "--max-runs" {
            return Err("invalid sweep flags".into());
        }
        let image = image.to_str().ok_or("invalid image")?;
        if !matches!(ImageRef::parse(image)?, ImageRef::Id(_)) {
            return Err("expected local image ID".into());
        }
        let max_runs = cap.to_str().ok_or("invalid run cap")?.parse()?;
        if !(3..=192).contains(&max_runs) {
            return Err("run cap must be between 3 and 192".into());
        }
        Ok(Self {
            state: state.into(),
            target: target.into(),
            revision: Revision::new(revision.to_str().ok_or("invalid revision")?)?,
            network: Digest::from_hex(network.to_str().ok_or("invalid network")?)?,
            source: source.into(),
            repo,
            image: image.into(),
            tier,
            max_runs,
        })
    }
}

// A whole-tree and support-graph comparison is intentionally conservative.
// Ignore only execution-specific records and the revision stamp. A changed or
// unavailable graph selects all checks. No skipped check is a fresh pass.
fn graph(network: &Network) -> Result<Vec<Vec<u8>>> {
    let mut rows = Vec::new();
    for r in network.records() {
        if matches!(
            r,
            Record::Result(_) | Record::Evidences(_) | Record::Succeeds(_)
        ) {
            continue;
        }
        let mut v = serde_json::to_value(r)?;
        v.as_object_mut()
            .ok_or("invalid record")?
            .remove("revision");
        rows.push(serde_json_canonicalizer::to_vec(&v)?);
    }
    rows.sort();
    Ok(rows)
}
fn clear(report: &Value) -> bool {
    ["findings", "gaps", "suspected"].iter().all(|key| {
        report
            .get(*key)
            .is_some_and(|v| v.as_array().is_some_and(Vec::is_empty))
    }) && ["unchecked", "missing_sources", "sources_cut_off"]
        .iter()
        .all(|key| {
            report
                .get(*key)
                .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
        })
        && report.get("error").is_some_and(Value::is_null)
        && report.get("new_checks").is_none_or(Value::is_null)
}
// Every linked result must be a qualifying pass. Missing evidence and mixed
// old outcomes both keep the check selected.
fn all_pass(network: &Network, get_log: impl Fn(&Digest) -> Option<Vec<u8>>) -> bool {
    checks(network).iter().all(|(check, subjects)| {
        let results: Vec<_> = network
            .records()
            .filter_map(|r| match r {
                Record::Evidences(e) if e.to.id() == &check.common.id => network.get(e.from.id()),
                _ => None,
            })
            .collect();
        !results.is_empty()
            && results.iter().all(|r| {
                let Record::Result(result) = r else {
                    return false;
                };
                if result.outcome != RunOutcome::Passed
                    || !result.counts_as_evidence()
                    || result.artifact != hypertrial_contracts::Artifact::Source
                    || !matches!(
                        result.correspondence,
                        hypertrial_contracts::Correspondence::Tested
                            | hypertrial_contracts::Correspondence::Proved
                    )
                    || result.coverage.degree() == hypertrial_contracts::CoverageDegree::None
                    || !result.coverage.gaps().is_empty()
                {
                    return false;
                }
                let Some(bytes) = get_log(&result.log_digest) else {
                    return false;
                };
                if Digest::of_bytes(&bytes) != result.log_digest {
                    return false;
                }
                let Ok(log): std::result::Result<Value, _> = serde_json::from_slice(&bytes) else {
                    return false;
                };
                log["result"] == result.common.id.as_str()
                    && log["revision"] == result.common.revision.as_str()
                    && qualifies(&log, subjects)
            })
    })
}
fn fast_unchanged(
    store: &Store,
    network: &Network,
    manifest: &hypertrial_orchestration::store::NetworkManifest,
    report: &Value,
) -> bool {
    let Some(prev) = &manifest.previous else {
        return false;
    };
    let Ok(Some(head)) = store.head(&prev.revision) else {
        return false;
    };
    if head != prev.network {
        return false;
    }
    let Ok((parent, prior_manifest)) = store.load_network(&prev.revision) else {
        return false;
    };
    if prior_manifest.snapshot_digest != manifest.snapshot_digest || !clear(report) {
        return false;
    }
    let Ok(prior) = stored_report(store, &prev.revision) else {
        return false;
    };
    let Ok(prior): std::result::Result<Value, _> = serde_json::from_slice(&prior) else {
        return false;
    };
    if prior["format"] != hypertrial_orchestration::report::FORMAT
        || prior["network"] != prev.network.to_string()
        || prior["revision"] != prev.revision.as_str()
        || !clear(&prior)
        || report["environment"] != prior["environment"]
    {
        return false;
    }
    all_pass(network, |d| store.get_log(d).ok())
        && all_pass(&parent, |d| store.get_log(d).ok())
        && matches!((graph(network),graph(&parent)),(Ok(a),Ok(b)) if a==b)
}
fn within_cap(checks: usize, cap: usize) -> bool {
    checks.checked_mul(3).is_some_and(|needed| needed <= cap)
}

fn checks(network: &Network) -> Vec<(hypertrial_contracts::Check, Vec<Symbol>)> {
    let subjects: BTreeMap<_, _> = network
        .records()
        .filter_map(|r| {
            if let Record::Claim(c) = r {
                Some((c.common.id.clone(), c.subject().clone()))
            } else {
                None
            }
        })
        .collect();
    let mut obligations: BTreeMap<RecordId, BTreeSet<Symbol>> = BTreeMap::new();
    let mut links: BTreeMap<RecordId, Vec<RecordId>> = BTreeMap::new();
    for r in network.records() {
        match r {
            Record::Derives(e) => {
                if let Some(s) = subjects.get(e.from.id()) {
                    obligations
                        .entry(e.to.id().clone())
                        .or_default()
                        .insert(s.clone());
                }
            }
            Record::Discharges(e) => links
                .entry(e.from.id().clone())
                .or_default()
                .push(e.to.id().clone()),
            _ => {}
        }
    }
    network
        .records()
        .filter_map(|r| {
            if let Record::Check(c) = r {
                Some((
                    c.clone(),
                    links
                        .get(&c.common.id)
                        .into_iter()
                        .flatten()
                        .filter_map(|id| obligations.get(id))
                        .flatten()
                        .cloned()
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect(),
                ))
            } else {
                None
            }
        })
        .collect()
}

// A deep sweep cannot report that every claim was checked if any claim lacks
// a direct obligation discharged by a check in the pinned network.
fn claims_without_checks(network: &Network) -> Vec<String> {
    let discharges: BTreeSet<_> = network
        .records()
        .filter_map(|record| match record {
            Record::Discharges(edge)
                if matches!(network.get(edge.from.id()), Some(Record::Check(_))) =>
            {
                Some(edge.to.id().clone())
            }
            _ => None,
        })
        .collect();
    network
        .records()
        .filter_map(|record| match record {
            Record::Claim(claim) => {
                let obligations: Vec<_> = network
                    .records()
                    .filter_map(|r| match r {
                        Record::Derives(edge) if edge.from.id() == &claim.common.id => {
                            Some(edge.to.id())
                        }
                        _ => None,
                    })
                    .collect();
                (obligations.is_empty() || obligations.iter().any(|id| !discharges.contains(*id)))
                    .then(|| claim.common.id.to_string())
            }
            _ => None,
        })
        .collect()
}
// Each direct subject must be reached by body, witness and the first mismatch
// of the control. An otherwise passing check may not cover a shared subject.
fn qualifies(log: &Value, subjects: &[Symbol]) -> bool {
    let Some(runs) = log["runs"].as_array().filter(|r| r.len() == 3) else {
        return false;
    };
    let get = |role: &str| {
        let mut it = runs.iter().filter(|r| r["role"] == role);
        let first = it.next()?;
        it.next().is_none().then_some(first)
    };
    let (Some(body), Some(witness), Some(control)) = (get("body"), get("witness"), get("control"))
    else {
        return false;
    };
    let reached = |value: &Value, subject: &Symbol| {
        value.as_array().is_some_and(|xs| {
            xs.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| Symbol::new(s).ok())
                .any(|s| s.is_within(subject))
        })
    };
    let Some(first) = control["report"]["steps"]
        .as_array()
        .and_then(|s| s.iter().find(|step| step["status"] == "mismatched"))
    else {
        return false;
    };
    !subjects.is_empty()
        && control["outcome"] == "failed"
        && witness["outcome"] == "passed"
        && subjects.iter().all(|s| {
            reached(&body["report"]["reached"], s)
                && reached(&witness["report"]["reached"], s)
                && reached(&first["mismatch_reached"], s)
        })
}
fn execute(a: &Args) -> Result<Value> {
    let store = Store::open_read_only(&a.state, &a.target)?;
    let verified = store.verify();
    if !verified.ok() || !verified.notices.is_empty() {
        return Err("store integrity is incomplete".into());
    }
    if store.head(&a.revision)? != Some(a.network) {
        return Err("network does not match current revision head".into());
    }
    let (network, manifest) = store.load_network(&a.revision)?;
    if matches!(a.tier, Tier::Nightly | Tier::Release) {
        let uncovered = claims_without_checks(&network);
        if !uncovered.is_empty() {
            return Err(format!(
                "all-claim sweep incomplete: {} claims lack an executable check",
                uncovered.len()
            )
            .into());
        }
    }
    let report: Value = serde_json::from_slice(&stored_report(&store, &a.revision)?)?;
    if report["format"] != hypertrial_orchestration::report::FORMAT
        || report["revision"] != a.revision.as_str()
        || report["network"] != a.network.to_string()
    {
        return Err("report pin mismatch".into());
    }
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("snapshot");
    let snapshot = if a.repo {
        Repository::open(&a.source)?.export(&a.revision, &root)?
    } else {
        Snapshot::copy_directory(&a.source, &root)?
    };
    if snapshot.digest() != manifest.snapshot_digest {
        return Err("source snapshot mismatch".into());
    }
    let baseline = DockerChecks::new(
        a.image.clone(),
        "validation".into(),
        temp.path().join("validation"),
    )?
    .environment();
    if report["environment"]["harness_sha256"] != baseline.harness_sha256.to_string()
        || report["environment"]["image_id"] != baseline.image_id
    {
        return Err("stored checker pins do not match".into());
    }
    let unchanged = !a.tier.selects_all() && fast_unchanged(&store, &network, &manifest, &report);
    let all = checks(&network);
    let selected = if unchanged { Vec::new() } else { all };
    if !within_cap(selected.len(), a.max_runs) {
        return Err("selected checks exceed run cap; no checks started".into());
    }
    let nonces = OsNonce::new()?;
    let initial = hypertrial_adapters::snapshot_digest(snapshot.root())?;
    let mut observations = Vec::new();
    let mut attempted = 0usize;
    for (check, subjects) in selected {
        let attempt = || -> Result<Value> {
            let packages: BTreeSet<_> = subjects
                .iter()
                .filter_map(|s| s.as_str().split('.').next())
                .collect();
            let Some(package) = packages
                .iter()
                .next()
                .filter(|_| packages.len() == 1 && !subjects.is_empty())
            else {
                return Err("check subjects have no unique package".into());
            };
            if !hypertrial_adapters::is_package_name(package) {
                return Err("unsupported package name".into());
            }
            let nonce = nonces.next_nonce();
            let inputs = CheckInputs {
                result_id: RecordId::new(&format!("sweep-{}", &nonce[..48]))?,
                revision: a.revision.clone(),
                nonce,
                subjects: subjects.clone(),
                purpose: Purpose::Base,
            };
            let runner =
                DockerChecks::new(a.image.clone(), (*package).into(), temp.path().join("work"))?;
            let result = runner
                .run_check(&snapshot, &check, &inputs)
                .map_err(|e| e.to_string())?;
            result.validate_against(&inputs)?;
            let log: Value = serde_json::from_slice(&result.log)?;
            if result.result.outcome == RunOutcome::Error
                || !result.result.counts_as_evidence()
                || !qualifies(&log, &subjects)
            {
                return Err("check hygiene or subject coverage is incomplete".into());
            }
            let failure = failure_fingerprint(&check, &log);
            Ok(
                json!({"check":check.common.id,"subjects":subjects,"result":result.result,"log":log,"failure_sha256":failure}),
            )
        };
        attempted += 1;
        match attempt() {
            Ok(observation) => observations.push(observation),
            Err(error) => return Ok(incomplete(a, &observations, attempted, &error.to_string())),
        }
    }
    if hypertrial_adapters::snapshot_digest(snapshot.root()).ok() != Some(initial) {
        return Ok(incomplete(
            a,
            &observations,
            attempted,
            "source snapshot changed during sweep",
        ));
    }
    Ok(
        json!({"format":FORMAT,"target":a.target,"revision":a.revision,"network":a.network,"snapshot":manifest.snapshot_digest,"tier":a.tier.name(),"selection":if unchanged {"unchanged_snapshot_and_support"}else{"all_checks_conservative"},"max_runs":a.max_runs,"completed_checks":observations.len(),"attempted_checks":attempted,"completed_container_runs":observations.len()*3,"observations":observations,"status":"advisory","permitted_to_block":false,"model_calls":0,"freshness":"unassessed"}),
    )
}
fn incomplete(a: &Args, observations: &[Value], attempted: usize, error: &str) -> Value {
    json!({"format":FORMAT,"target":a.target,"revision":a.revision,"network":a.network,
        "status":"incomplete","error":error,"attempted_checks":attempted,"completed_checks":observations.len(),
        "completed_container_runs":observations.len()*3,"observations":observations,"permitted_to_block":false})
}
pub(super) fn run(args: &[OsString]) -> ExitCode {
    match run_guarded(args) {
        Ok(v) => {
            println!("{v}");
            if v["status"] == "incomplete" {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => {
            eprintln!(
                "{}",
                json!({"format":FORMAT,"status":"incomplete","error":e.to_string(),"permitted_to_block":false})
            );
            ExitCode::from(1)
        }
    }
}

fn run_guarded(args: &[OsString]) -> Result<Value> {
    let a = Args::parse(args)?;
    crate::commands::reject_source_overlap(&a.state.join("sweep-timing-v1"), &a.source)?;
    let dir = timing_dir(&a.state, true)?.ok_or("missing sweep timing directory")?;
    // Advisory locking serializes sweep jobs across all targets in this state.
    // The guard remains alive through the final timing write.
    let guard = File::open(&dir)?;
    guard.try_lock()?;
    let (budget, nightly) = crate::review::schedule_policy(&a.state)?;
    if a.tier == Tier::Nightly && !nightly {
        return Err("nightly sweeps are disabled in owner settings".into());
    }
    let timing = if a.tier == Tier::Change {
        Some(start_timing(&dir, &a, budget, now_ms()?)?)
    } else {
        None
    };
    let mut result = match execute(&a) {
        Ok(result) => result,
        Err(error) => incomplete(&a, &[], 0, &error.to_string()),
    };
    if let Some((path, mut timing)) = timing {
        result["timing"] = finish_timing(&path, &mut timing, &result, now_ms()?)?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fingerprint_distinguishes_mismatches_of_the_same_check() {
        let rows: Vec<Value> = serde_json::from_str(include_str!(
            "../../contracts/tests/fixtures/waiting_queue.json"
        ))
        .unwrap();
        let check = rows
            .into_iter()
            .filter_map(|v| Record::from_value(&v).ok())
            .find_map(|r| match r {
                Record::Check(c) => Some(c),
                _ => None,
            })
            .unwrap();
        let count = check.body.steps().len();
        assert!(count > 0);
        let mut steps: Vec<Value> = (0..count)
            .map(|i| json!({"index":i,"round":null,"last_mismatch":null,"status":"passed"}))
            .collect();
        steps[0] = json!({"index":0,"round":null,"last_mismatch":0,"status":"mismatched","call":"queue.put","observations":["one"],"reached":["queue.put"],"mismatch_reached":["queue.put"]});
        let mut log = json!({"runs":[{"role":"body","outcome":"failed","report":{"steps":steps}}]});
        let first = failure_fingerprint(&check, &log).unwrap();
        log["runs"][0]["report"]["steps"][0]["observations"] = json!(["two"]);
        assert_ne!(failure_fingerprint(&check, &log).unwrap(), first);
        log["runs"][0]["report"]["steps"][0]["last_mismatch"] = json!(1);
        assert!(failure_fingerprint(&check, &log).is_none());
    }
    #[test]
    fn sweep_rejects_checkout_overlap_before_creating_timing_files() -> Result<()> {
        use std::os::unix::fs::symlink;
        for alias in [false, true] {
            let root = tempfile::tempdir()?;
            let checkout = root.path().join("sweep-timing-v1");
            fs::create_dir(&checkout)?;
            let source = if alias {
                let link = root.path().join("source-link");
                symlink(&checkout, &link)?;
                link
            } else {
                checkout.clone()
            };
            let args = [
                "sweep".into(),
                root.path().into(),
                "queue".into(),
                "a".repeat(40).into(),
                "b".repeat(64).into(),
                "--snapshot".into(),
                source.into_os_string(),
                "--image".into(),
                format!("sha256:{}", "c".repeat(64)).into(),
                "--tier".into(),
                "change".into(),
                "--max-runs".into(),
                "3".into(),
            ];
            assert!(run_guarded(&args).is_err());
            assert_eq!(fs::read_dir(checkout)?.count(), 0);
        }
        Ok(())
    }
    #[test]
    fn refuse_unpinned_images_and_too_small_or_large_caps() {
        let revision = "a".repeat(40);
        let network = "b".repeat(64);
        let image = format!("sha256:{}", "c".repeat(64));
        let base = vec![
            "sweep",
            "/tmp/a",
            "target",
            &revision,
            &network,
            "--snapshot",
            "/tmp/b",
            "--image",
            "ubuntu:latest",
            "--tier",
            "fast",
            "--max-runs",
            "3",
        ];
        let args: Vec<OsString> = base.iter().map(OsString::from).collect();
        assert!(Args::parse(&args).is_err());
        let mut valid = args.clone();
        valid[8] = image.into();
        assert!(Args::parse(&valid).is_ok());
        for tier in ["fast", "deep", "change", "nightly", "release"] {
            valid[10] = tier.into();
            assert_eq!(Args::parse(&valid).unwrap().tier.name(), tier);
        }
        valid[10] = "unbounded".into();
        assert!(Args::parse(&valid).is_err());
        valid[10] = "fast".into();
        valid[12] = "2".into();
        assert!(Args::parse(&valid).is_err());
        valid[12] = "193".into();
        assert!(Args::parse(&valid).is_err());
    }
    #[test]
    fn fast_graph_includes_all_relevant_support_and_ignores_revision_only() {
        let data: Vec<Value> = serde_json::from_str(include_str!(
            "../../contracts/tests/fixtures/waiting_queue.json"
        ))
        .unwrap();
        let network = |items: &[Value]| {
            Network::new(
                items
                    .iter()
                    .map(|v| Record::from_value(v).unwrap())
                    .collect(),
            )
            .unwrap()
        };
        let first = network(&data);
        let mut moved = data.clone();
        for row in &mut moved {
            row["revision"] = json!("a".repeat(40));
        }
        let second = network(&moved);
        assert_eq!(graph(&first).unwrap(), graph(&second).unwrap());
        moved[0]["provenance"]["prompt_version"] = json!("different");
        assert_ne!(graph(&first).unwrap(), graph(&network(&moved)).unwrap());
        let selected = checks(&first);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].0.common.id.as_str(), "check-full-enqueue");
        assert_eq!(
            selected[0].1.iter().map(Symbol::as_str).collect::<Vec<_>>(),
            ["waiting_queue.WaitingQueue.enqueue"]
        );
        assert!(within_cap(1, 3));
        assert!(!within_cap(2, 3));
        assert!(!within_cap(usize::MAX, 192));
    }
    #[test]
    fn all_claims_require_a_discharge_link_to_a_check() {
        let mut data: Vec<Value> = serde_json::from_str(include_str!(
            "../../contracts/tests/fixtures/waiting_queue.json"
        ))
        .unwrap();
        let build = |data: &[Value]| {
            Network::new(
                data.iter()
                    .map(|v| Record::from_value(v).unwrap())
                    .collect(),
            )
            .unwrap()
        };
        let before = claims_without_checks(&build(&data));
        let mut extra = data
            .iter()
            .find(|r| r["type"] == "obligation")
            .unwrap()
            .clone();
        extra["id"] = json!("obligation-extra");
        let mut link = data
            .iter()
            .find(|r| r["type"] == "derives")
            .unwrap()
            .clone();
        link["id"] = json!("edge-extra-derives");
        link["to"] = json!("obligation-extra");
        data.push(extra);
        data.push(link);
        assert!(claims_without_checks(&build(&data)).len() > before.len());
        data.retain(|v| v["type"] != "discharges");
        let after = claims_without_checks(&build(&data));
        assert!(after.len() > before.len());
    }
    #[test]
    fn fast_requires_every_linked_result_to_be_a_qualifying_pass() {
        let mut data: Vec<Value> = serde_json::from_str(include_str!(
            "../../contracts/tests/fixtures/waiting_queue.json"
        ))
        .unwrap();
        let subject = "waiting_queue.WaitingQueue.enqueue";
        let log = json!({"result":"result-full-enqueue-r1","revision":"246b8b2f94f7004707a42582b1560eba41178ea7","runs":[{"role":"body","report":{"reached":[subject]}},{"role":"witness","outcome":"passed","report":{"reached":[subject]}},{"role":"control","outcome":"failed","report":{"steps":[{"status":"mismatched","mismatch_reached":[subject]}]}}]});
        let bytes = serde_json::to_vec(&log).unwrap();
        let row = data.iter_mut().find(|r| r["type"] == "result").unwrap();
        row["coverage"]["gaps"] = json!([]);
        row["log_digest"] = json!(Digest::of_bytes(&bytes));
        let make = |rows: &[Value]| {
            Network::new(
                rows.iter()
                    .map(|r| Record::from_value(r).unwrap())
                    .collect(),
            )
            .unwrap()
        };
        assert!(all_pass(&make(&data), |_| Some(bytes.clone())));
        assert!(!all_pass(&make(&data), |_| None));
        data.iter_mut().find(|r| r["type"] == "result").unwrap()["outcome"] = json!("failed");
        assert!(!all_pass(&make(&data), |_| Some(bytes.clone())));
    }
    #[test]
    fn partial_report_keeps_completed_observations_without_counting_attempted_containers() {
        let a = Args {
            state: "state".into(),
            target: "t".into(),
            revision: Revision::new(&"a".repeat(40)).unwrap(),
            network: Digest::of_bytes(b"n"),
            source: "src".into(),
            repo: false,
            image: format!("sha256:{}", "c".repeat(64)),
            tier: Tier::Deep,
            max_runs: 6,
        };
        let v = incomplete(&a, &[json!({"check":"first"})], 2, "runner unavailable");
        assert_eq!(v["status"], "incomplete");
        assert_eq!(v["attempted_checks"], 2);
        assert_eq!(v["completed_checks"], 1);
        assert_eq!(v["completed_container_runs"], 3);
        assert!(v.get("actual_runs").is_none());
        assert_eq!(v["observations"][0]["check"], "first");
    }
    #[test]
    fn real_adapter_golden_log_satisfies_the_hygiene_rule() {
        let log: Value = serde_json::from_str(include_str!(
            "../../adapters/tests/fixtures/normal_run_log.json"
        ))
        .unwrap();
        assert!(qualifies(
            &log,
            &[Symbol::new("stubpkg.core.double").unwrap()]
        ));
    }
    #[test]
    fn incomplete_reports_are_not_clean() {
        let clean = json!({"findings":[],"gaps":[],"suspected":[],"error":null});
        assert!(clear(&clean));
        assert!(!clear(&json!({"findings":[],"error":null})));
        for (field, value) in [
            ("findings", json!([{}])),
            ("unchecked", json!([{}])),
            ("missing_sources", json!([{}])),
            ("error", json!({})),
            ("new_checks", json!({})),
            ("gaps", Value::Null),
        ] {
            let mut report = clean.clone();
            report[field] = value;
            assert!(!clear(&report));
        }
    }
    #[test]
    fn timing_preserves_first_result_and_boundary_for_each_network() -> Result<()> {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        let root = tempfile::tempdir()?;
        let dir = timing_dir(root.path(), true)?.unwrap();
        let a = Args {
            state: root.path().into(),
            target: "waiting-queue".into(),
            revision: Revision::new(&"a".repeat(40))?,
            network: Digest::of_bytes(b"network"),
            source: root.path().into(),
            repo: false,
            image: format!("sha256:{}", "a".repeat(64)),
            tier: Tier::Change,
            max_runs: 3,
        };
        let (path, mut timing) = start_timing(&dir, &a, 120, 10_000)?;
        let running = File::open(&dir)?;
        running.try_lock()?;
        let pending = change_timing(root.path(), &a.target, &a.revision, a.network)?.unwrap();
        drop(running);
        assert_eq!(pending["intake_ms"], 10_000);
        assert!(pending["first_result_ms"].is_null());
        assert!(pending["timely_delivery"].is_null());
        let first = json!({"format":FORMAT,"target":a.target,"revision":a.revision,"network":a.network,"status":"advisory","observations":[{"check":"check-a","result":{"id":"result-a","outcome":"failed"}}]});
        let result = finish_timing(&path, &mut timing, &first, 130_000)?;
        assert_eq!(
            result["observations"][0],
            json!({"check":"check-a","result_id":"result-a","outcome":"failed","failure_sha256":null})
        );
        assert_eq!(result["initial_elapsed_ms"], 120_000);
        assert_eq!(result["initial_within_budget"], true);
        let (_, mut again) = start_timing(&dir, &a, 30, 140_000)?;
        let unchanged = finish_timing(&path, &mut again, &first, 150_000)?;
        assert_eq!(unchanged["first_result_ms"], 130_000);
        assert_eq!(unchanged["budget_seconds"], 120);
        assert_eq!(unchanged["first_result_status"], "advisory");
        let mut damaged: Value = serde_json::from_slice(&fs::read(&path)?)?;
        damaged["first_result"]["observations"][0]["result"]["outcome"] = json!("passed");
        fs::write(&path, serde_json_canonicalizer::to_vec(&damaged)?)?;
        assert!(change_timing(root.path(), &a.target, &a.revision, a.network).is_err());
        assert!(start_timing(&dir, &a, 120, 9_999).is_err());
        assert!(
            change_timing(
                root.path(),
                &a.target,
                &a.revision,
                Digest::of_bytes(b"replacement")
            )?
            .is_none()
        );

        let other = Args {
            network: Digest::of_bytes(b"other"),
            ..a
        };
        let (other_path, mut other_time) = start_timing(&dir, &other, 120, 10_000)?;
        let incomplete = json!({"format":FORMAT,"target":other.target,"revision":other.revision,"network":other.network,"status":"incomplete","observations":[]});
        let late = finish_timing(&other_path, &mut other_time, &incomplete, 130_001)?;
        assert_eq!(late["initial_within_budget"], false);
        assert!(late["timely_delivery"].is_null());
        Ok(())
    }
    #[test]
    fn timing_rejects_tampering_and_same_state_concurrent_sweeps() -> Result<()> {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        let root = tempfile::tempdir()?;
        let dir = timing_dir(root.path(), true)?.unwrap();
        let guard = File::open(&dir)?;
        guard.try_lock()?;
        assert!(File::open(&dir)?.try_lock().is_err());
        let revision = Revision::new(&"b".repeat(40))?;
        let network = Digest::of_bytes(b"n");
        assert!(change_timing(root.path(), "target", &revision, network)?.is_none());
        drop(guard);
        let path = timing_path(&dir, "target", &revision, network)?;
        fs::write(&path, b"{}")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        assert!(change_timing(root.path(), "target", &revision, network).is_err());
        Ok(())
    }
    #[test]
    fn disabled_nightly_stops_before_store_or_runner_access() -> Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("snapshot");
        fs::create_dir(&source)?;
        let args: Vec<OsString> = [
            OsString::from("sweep"),
            root.path().as_os_str().to_owned(),
            "queue".into(),
            "a".repeat(40).into(),
            "b".repeat(64).into(),
            "--snapshot".into(),
            source.into_os_string(),
            "--image".into(),
            format!("sha256:{}", "c".repeat(64)).into(),
            "--tier".into(),
            "nightly".into(),
            "--max-runs".into(),
            "3".into(),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            run_guarded(&args).unwrap_err().to_string(),
            "nightly sweeps are disabled in owner settings"
        );
        Ok(())
    }
    #[test]
    fn subject_specific_hygiene_rejects_unrelated_first_mismatch_and_missing_witness() {
        let s = Symbol::new("pkg.Queue.put").unwrap();
        let mut log = json!({"runs":[{"role":"body","report":{"reached":["pkg.Queue.put"]}}, {"role":"witness","outcome":"passed","report":{"reached":["pkg.Queue.put"]}}, {"role":"control","outcome":"failed","report":{"steps":[{"status":"mismatched","mismatch_reached":["pkg.Queue.put"]}]}}]});
        assert!(qualifies(&log, std::slice::from_ref(&s)));
        log["runs"][2]["report"]["steps"] = json!([{"status":"mismatched","mismatch_reached":[]},{"status":"mismatched","mismatch_reached":["pkg.Queue.put"]}]);
        assert!(!qualifies(&log, std::slice::from_ref(&s)));
        log["runs"][1]["report"]["reached"] = json!([]);
        assert!(!qualifies(&log, &[s]));
    }
    #[test]
    #[ignore = "requires the isolated Hypertrial VM and pinned local Python image"]
    fn synthetic_queue_uses_the_real_sweep_hygiene() {
        let image = std::env::var("HYPERTRIAL_ADAPTERS_TEST_IMAGE").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let code = dir.path().join("code");
        std::fs::create_dir_all(code.join("waiting_queue")).unwrap();
        std::fs::write(
            code.join("waiting_queue/__init__.py"),
            r#"class QueueFull(Exception):
    pass
class WaitingQueue:
    def __init__(self, capacity):
        self.capacity = capacity
        self.size = 0
    def enqueue(self, item):
        if self.size >= self.capacity:
            raise QueueFull()
        self.size += 1
"#,
        )
        .unwrap();
        let snapshot = Snapshot::copy_directory(&code, &dir.path().join("snapshot")).unwrap();
        let data: Vec<Value> = serde_json::from_str(include_str!(
            "../../contracts/tests/fixtures/waiting_queue.json"
        ))
        .unwrap();
        let network = Network::new(
            data.iter()
                .map(|v| Record::from_value(v).unwrap())
                .collect(),
        )
        .unwrap();
        let entries = checks(&network);
        assert_eq!(entries.len(), 1);
        let (check, subjects) = &entries[0];
        let inputs = CheckInputs {
            result_id: RecordId::new("sweep-example").unwrap(),
            revision: check.common.revision.clone(),
            nonce: OsNonce::new().unwrap().next_nonce(),
            subjects: subjects.clone(),
            purpose: Purpose::Base,
        };
        let runner =
            DockerChecks::new(image, "waiting_queue".into(), dir.path().join("work")).unwrap();
        let outcome = runner.run_check(&snapshot, check, &inputs).unwrap();
        outcome.validate_against(&inputs).unwrap();
        assert_eq!(outcome.result.outcome, RunOutcome::Passed);
        assert!(outcome.result.counts_as_evidence());
        assert!(qualifies(
            &serde_json::from_slice(&outcome.log).unwrap(),
            subjects
        ));
    }
}

//! Personal feedback is separate from claim decisions. Only a private, verified
//! case can enter this journal. Authority remains with the trusted local owner.
pub(super) mod export;
pub(super) mod policy;
mod prior;
pub(super) mod registry;
use super::{
    Digest, Operation, Request, Result, Scope, Store, Value, confirmation, dossier, graph::Review,
    journal, json, reviewer_keys,
};
use hypertrial_contracts::Record;
use hypertrial_decision::review::{
    Answer, Assessment, Authority, Candidate, Category, Triage,
    feedback::{Event, Kind, VERSION},
};
use hypertrial_orchestration::{
    delivery::{self, Finding, Verifier},
    feedback,
};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File},
    io::{self, IsTerminal, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Response {
    finding: String,
    tip: String,
    seconds: u32,
}

// Packet members serialize their concrete type, without the outer Record tag.
fn member(packet: &Value, key: &str, kind: &str) -> Result<Record> {
    let mut value = packet[key].clone();
    if value
        .as_object_mut()
        .ok_or("missing packet record")?
        .insert("type".into(), json!(kind))
        .is_some()
    {
        return Err("unexpected record tag".into());
    }
    Ok(Record::from_value(&value)?)
}
fn now_ms() -> Result<u64> {
    Ok(u64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}

#[cfg(test)]
thread_local! {
    static TEST_WEEK: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
struct TestWeekGuard(Option<u64>);

#[cfg(test)]
impl TestWeekGuard {
    fn set(week: u64) -> Self {
        Self(TEST_WEEK.replace(Some(week)))
    }
}

#[cfg(test)]
impl Drop for TestWeekGuard {
    fn drop(&mut self) {
        TEST_WEEK.set(self.0);
    }
}

fn week() -> Result<u64> {
    #[cfg(test)]
    if let Some(value) = TEST_WEEK.get() {
        return Ok(value);
    }
    Ok((SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() / 86400 + 3) / 7)
}
fn hash(value: &Value) -> Result<Digest> {
    Ok(Digest::of_bytes(&serde_json_canonicalizer::to_vec(value)?))
}
fn field(value: &Value, key: &str) -> Result<Digest> {
    Ok(Digest::from_hex(
        value[key].as_str().ok_or("missing digest")?,
    )?)
}
fn dir(scope: &Scope, create: bool) -> Result<Option<PathBuf>> {
    let path = registry::owner_path(&scope.state)?;
    crate::commands::reject_source_overlap(&scope.state.join("owner-feedback-v1"), &scope.source)?;
    crate::commands::reject_source_overlap(&path, &scope.source)?;
    if create
        && let Err(e) = fs::DirBuilder::new().mode(0o700).create(&path)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    match fs::symlink_metadata(&path) {
        Ok(m) if m.is_dir() && m.permissions().mode() & 0o077 == 0 => Ok(Some(path)),
        Err(e) if e.kind() == io::ErrorKind::NotFound && !create => Ok(None),
        _ => Err("private feedback directory required".into()),
    }
}
pub(super) fn reconcile_feedback(args: &[OsString]) -> Result<()> {
    let [_, root] = args else {
        return Err("reconcile-feedback OWNER_STATE".into());
    };
    reviewer_keys::reconcile(Path::new(root))?;
    let path = registry::owner_dir(Path::new(root), false)?;
    let lock = File::open(&path)?;
    lock.try_lock()?;
    policy::reconcile_marker(&path)?;
    registry::reconcile_marker(&path)?;
    let policy = policy::read(&path)?;
    feedback::reconcile(&path, usize::MAX, &|event| {
        receipt(&path, event).is_ok_and(|v| {
            let limit = v["weekly_limit"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok());
            limit.is_some_and(|n| {
                (1..=1000).contains(&n) && policy.as_ref().is_none_or(|p| p.limit(event.week) == n)
            })
        })
    })?;
    let ledger = load(&path)?;
    println!(
        "{}",
        json!({"format":"hypertrial-feedback-reconciliation/1","tip":ledger.tip,"weekly_limit":ledger.limit})
    );
    Ok(())
}

fn event_pin(event: &Event) -> Result<Digest> {
    let mut e = event.clone();
    e.id = Digest::of_bytes(b"");
    Ok(Digest::of_bytes(&feedback::encode(&e)?))
}
fn receipt(dir: &Path, event: &Event) -> Result<Value> {
    let path = dir.join(format!("{}.json", event.id));
    let meta = fs::symlink_metadata(&path)?;
    if !meta.is_file() || meta.len() > 65536 || meta.permissions().mode() & 0o077 != 0 {
        return Err("invalid feedback receipt".into());
    }
    let bytes = fs::read(path)?;
    let v: Value = serde_json::from_slice(&bytes)?;
    if Digest::of_bytes(&bytes) != event.id
        || hash(&v)? != event.id
        || v["format"] != "hypertrial-feedback-receipt/1"
        || field(&v, "event")? != event_pin(event)?
    {
        return Err("feedback receipt does not match event".into());
    }
    Ok(v)
}
fn retain(
    dir: &Path,
    event: &mut Event,
    mut body: Value,
    confirm: impl FnOnce(&Value) -> Result<()>,
) -> Result<()> {
    body["format"] = json!("hypertrial-feedback-receipt/1");
    body["event"] = json!(event_pin(event)?);
    let bytes = serde_json_canonicalizer::to_vec(&body)?;
    if bytes.len() > 65536 {
        return Err("feedback receipt too large".into());
    }
    confirm(&body)?;
    if week()? != event.week {
        return Err("week changed during confirmation".into());
    }
    event.id = Digest::of_bytes(&bytes);
    let path = dir.join(format!("{}.json", event.id));
    if path.try_exists()? {
        receipt(dir, event)?;
        return Ok(());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}
struct Checked<'a> {
    dir: &'a Path,
    attested: Vec<(Digest, Digest)>,
}
impl Verifier for Checked<'_> {
    fn finding(&self, f: &Finding<'_>, bytes: &[u8]) -> bool {
        self.attested
            .contains(&(f.candidate.id, Digest::of_bytes(bytes)))
    }
    fn queue(&self, findings: &[Finding<'_>]) -> bool {
        findings
            .iter()
            .map(|f| (f.candidate.id, f.disposition_digest))
            .eq(self.attested.iter().copied())
    }
    fn event(&self, event: &Event) -> bool {
        receipt(self.dir, event).is_ok()
    }
}
struct Ledger {
    tip: Digest,
    sequence: u64,
    limit: Option<usize>,
    issued: BTreeMap<u64, usize>,
    replay_limit: usize,
    items: BTreeMap<Digest, Value>,
    order: Vec<Digest>,
    changes: std::collections::BTreeSet<Digest>,
    disabled: bool,
    approved_break_disabled: bool,
}
fn load(dir: &Path) -> Result<Ledger> {
    #[cfg(test)]
    super::summary_tests::READS.set(super::summary_tests::READS.get() + 1);
    let events = RefCell::new(Vec::new());
    let (tip, report) = feedback::read(dir, usize::MAX, &|e| {
        if let Ok(r) = receipt(dir, e) {
            events.borrow_mut().push((e.clone(), r));
            true
        } else {
            false
        }
    })?;
    let mut ledger = Ledger {
        tip,
        sequence: 1,
        limit: None,
        issued: BTreeMap::new(),
        replay_limit: 0,
        items: BTreeMap::new(),
        order: Vec::new(),
        changes: Default::default(),
        disabled: report.category(Category::BehaviorChanged).disabled,
        approved_break_disabled: report.category(Category::BreaksApprovedClaim).disabled,
    };
    let policy = policy::read(dir)?;
    let now = week()?;
    let mut prefix = Sha256::new();
    for (e, mut r) in events.into_inner() {
        if field(&r, "feedback_tip")?.as_bytes().as_slice() != prefix.clone().finalize().as_slice()
        {
            return Err("feedback receipt belongs to another journal history".into());
        }
        prefix.update(feedback::encode(&e)?);
        prefix.update(b"\n");
        let limit = usize::try_from(r["weekly_limit"].as_u64().ok_or("missing limit")?)?;
        if !(1..=1000).contains(&limit)
            || e.week > now
            || policy.as_ref().map_or_else(
                || ledger.limit.is_some_and(|old| old != limit),
                |p| p.limit(e.week) != limit,
            )
        {
            return Err("inconsistent attention limit".into());
        }
        ledger.limit = Some(limit);
        ledger.replay_limit = ledger.replay_limit.max(limit);
        ledger.sequence = e.sequence.checked_add(1).ok_or("sequence overflow")?;
        match e.kind {
            Kind::Shown {
                finding,
                category: category @ (Category::BehaviorChanged | Category::BreaksApprovedClaim),
                confirmation,
            } => {
                let count = ledger.issued.entry(e.week).or_insert(0usize);
                *count += 1;
                if (category == Category::BreaksApprovedClaim)
                    != (r["category"] == "breaks_approved_claim")
                    || *count > limit
                    || field(&r, "finding")? != finding
                    || field(&r, "disposition")? != confirmation
                {
                    return Err("unverified presentation".into());
                }
                // Only an acknowledged terminal write has a delivery time.
                let ack =
                    policy::read_private::<Value>(&dir.join(format!("delivery-{}.json", e.id)))?;
                if let Some(ack) = ack {
                    if field(&ack, "presentation")? != e.id
                        || field(&ack, "finding")? != finding
                        || !ack["delivery_ms"].is_u64()
                    {
                        return Err("invalid presentation acknowledgement".into());
                    }
                    r["delivery_ms"] = ack["delivery_ms"].clone();
                }
                r["answer"] = Value::Null;
                ledger.order.push(finding);
                ledger.items.insert(finding, r);
            }
            Kind::Answered {
                finding,
                answer,
                seconds,
            } => {
                let item = ledger
                    .items
                    .get_mut(&finding)
                    .ok_or("missing presentation")?;
                if field(&r, "finding")? != finding
                    || ["target", "revision", "network", "claim"]
                        .iter()
                        .any(|k| r[*k] != item[*k])
                {
                    return Err("response scope mismatch".into());
                }
                item["answer"] = json!(match answer {
                    Answer::Fix => "fix",
                    Answer::NotUseful => "not_useful",
                });
                item["seconds"] = json!(seconds);
            }
            Kind::Reenabled {
                category: category @ (Category::BehaviorChanged | Category::BreaksApprovedClaim),
                revision,
            } => {
                if (category == Category::BreaksApprovedClaim)
                    != (r["category"] == "breaks_approved_claim")
                    || r["operation"] != "reenable_feedback"
                    || field(&r, "category_revision")? != revision
                    || !ledger.changes.insert(revision)
                {
                    return Err("duplicate or unverified category revision".into());
                }
            }
            _ => return Err("unsupported personal feedback action".into()),
        }
    }
    if let Some(policy) = policy {
        ledger.limit = Some(policy.limit(now));
    }
    ledger.replay_limit = ledger.replay_limit.max(ledger.limit.unwrap_or(3));
    Ok(ledger)
}
type Pins = std::collections::BTreeSet<(String, Digest)>;

// Historical feedback stops at a revision replaced by a new network. Its
// contents are never interpreted as responses to the replacement.
fn ancestry(scope: &Scope, store: &Store) -> Result<(Pins, bool)> {
    let mut pins = Pins::new();
    let mut revision = scope.revision.clone();
    let mut network = scope.network;
    loop {
        if pins.len() >= 256
            || store.head(&revision)? != Some(network)
            || !pins.insert((revision.to_string(), network))
        {
            return Ok((pins, false));
        }
        let manifest = store.network_manifest(&network)?;
        if manifest.revision != revision {
            return Err("feedback manifest mismatch".into());
        }
        let Some(previous) = manifest.previous else {
            return Ok((pins, true));
        };
        revision = previous.revision;
        network = previous.network;
    }
}

fn delivery_timing(item: &Value) -> Option<Value> {
    let t = &item["intake"];
    let intake = t["intake_ms"].as_u64()?;
    let limit = t["budget_seconds"].as_u64()?.checked_mul(1000)?;
    let confirmation = item["confirmation_ms"].as_u64()?;
    let delivery = item["delivery_ms"].as_u64()?;
    let elapsed = delivery.checked_sub(intake)?;
    if delivery < confirmation {
        return None;
    }
    // A timely no-op, unrelated result or passing rerun cannot earn credit
    // for a different finding. The receipt already binds this intake to the
    // project's exact revision and network.
    let fingerprint = item["failure_sha256"]
        .as_str()
        .filter(|s| Digest::from_hex(s).is_ok());
    let matched = fingerprint.is_some()
        && item["check"].is_string()
        && t["observations"].as_array().is_some_and(|rows| {
            let mut matching = rows.iter().filter(|row| row["check"] == item["check"]);
            matching.next().is_some_and(|row| {
                row["outcome"] == "failed" && row["failure_sha256"].as_str() == fingerprint
            }) && matching.next().is_none()
        });
    let timely = matched
        && t["first_result_status"] == "advisory"
        && t["first_result_ms"]
            .as_u64()
            .is_some_and(|first| first >= intake && first <= delivery)
        && elapsed <= limit;
    Some(
        json!({"confirmation_ms":confirmation,"delivery_ms":delivery,
        "confirmation_elapsed_ms":confirmation.checked_sub(intake)?,
        "delivery_elapsed_ms":elapsed,"timely_delivery":timely}),
    )
}

// A personal summary must describe one journal tip, including the weekly usage.
pub(super) fn projection(
    scope: &Scope,
    store: &Store,
    owner: bool,
) -> Result<(Value, Option<Value>)> {
    let path = dir(scope, false)?;
    let guard = path.as_ref().map(File::open).transpose()?;
    if let Some(lock) = &guard {
        lock.try_lock_shared()?;
    }
    let ledger = path.as_deref().map(load).transpose()?;
    let settings = owner
        .then(|| policy::view_locked(scope, path.as_deref().zip(ledger.as_ref())))
        .transpose()?;
    let feedback = match ledger {
        Some(ledger) if ledger.limit.is_some() => history(scope, store, &ledger)?,
        _ => Value::Null,
    };
    Ok((feedback, settings))
}

fn history(scope: &Scope, store: &Store, ledger: &Ledger) -> Result<Value> {
    let (revisions, complete) = ancestry(scope, store)?;
    let mut items = Vec::new();
    for id in &ledger.order {
        let item = &ledger.items[id];
        if item["target"] != scope.target
            || !revisions.contains(&(
                item["revision"]
                    .as_str()
                    .ok_or("missing revision")?
                    .to_owned(),
                field(item, "network")?,
            ))
        {
            continue;
        }
        let mut row = json!({});
        for key in [
            "finding",
            "category",
            "claim",
            "check",
            "revision",
            "network",
            "suggested_fix",
            "impact",
            "rank",
            "answer",
            "seconds",
            "case",
            "receipt",
        ] {
            row[key] = item[key].clone();
        }
        row["timing"] = json!(delivery_timing(item));
        row["current"] = json!(
            item["network"] == scope.network.to_string()
                && item["revision"] == scope.revision.as_str()
        );
        items.push(row);
    }
    Ok(
        json!({"tip":ledger.tip,"weekly_limit":ledger.limit,"items":items,"behavior_changed_disabled":ledger.disabled,"approved_break_disabled":ledger.approved_break_disabled,"history_complete":complete}),
    )
}

pub(super) fn answer(
    scope: &Scope,
    review: &Review,
    _store: &Store,
    req: &Request,
    owner: &str,
) -> Result<Value> {
    answer_with(scope, review, req, owner, confirmation::attest)
}
fn answer_with(
    scope: &Scope,
    review: &Review,
    req: &Request,
    owner: &str,
    confirm: impl FnOnce(&Value) -> Result<()>,
) -> Result<Value> {
    let response = req.feedback.as_ref().ok_or("missing feedback pins")?;
    let finding = Digest::from_hex(&response.finding)?;
    let claim = req.claim.as_ref().ok_or("missing claim")?;
    let reason = req.reason.as_deref().unwrap_or_default().trim();
    if !review.holds.is_empty()
        || reason.is_empty()
        || reason.len() > 4096
        || reason.chars().any(char::is_control)
        || response.seconds == 0
        || response.seconds > 86400
    {
        return Err("held review or invalid reason or duration".into());
    }
    let log = journal::read(scope, &review.history)?.digest;
    if req.expected_log.as_deref() != Some(log.to_string().as_str()) {
        return Err("stale decision log".into());
    }
    let path = dir(scope, false)?.ok_or("no presented findings")?;
    let lock = File::open(&path)?;
    lock.try_lock()?;
    let ledger = load(&path)?;
    let item = ledger.items.get(&finding).ok_or("unknown finding")?;
    if ledger.tip != Digest::from_hex(&response.tip)?
        || !item["answer"].is_null()
        || item["claim"] != *claim
        || item["target"] != scope.target
        || item["revision"] != scope.revision.as_str()
        || item["network"] != scope.network.to_string()
    {
        return Err("stale, answered or unrelated finding".into());
    }
    let answer = match req.operation {
        Operation::Fix => Answer::Fix,
        Operation::NotUseful => Answer::NotUseful,
        _ => return Err("invalid feedback operation".into()),
    };
    let mut event = Event {
        version: VERSION,
        id: Digest::of_bytes(b""),
        week: week()?,
        sequence: ledger.sequence,
        kind: Kind::Answered {
            finding,
            answer,
            seconds: response.seconds,
        },
    };
    let limit = ledger.limit.ok_or("missing attention limit")?;
    let body = json!({"operation":req.operation,"owner":owner,"reason":reason,"finding":finding,"claim":claim,"check":item["check"],
        "statement":review.claims[claim]["statement"],"suggested_fix":item["suggested_fix"],
        "scope":"Record this response only. No patch, claim approval, publication or enforcement.",
        "receipt":item["receipt"],"weekly_limit":limit,"seconds":response.seconds,"target":scope.target,"revision":scope.revision,
        "network":scope.network,"expected_log":log,"feedback_tip":ledger.tip});
    retain(&path, &mut event, body, confirm)?;
    scope.revalidate()?;
    let _decision = journal::guard_decision(scope, &review.history, log)?;
    let tip = delivery::record_response(
        &path,
        ledger.tip,
        ledger.replay_limit,
        &event,
        &Checked {
            dir: &path,
            attested: Vec::new(),
        },
    )?;
    Ok(json!({"recorded":req.operation,"finding":finding,"tip":tip}))
}

fn reenable_with(
    category: Category,
    path: &Path,
    expected: Digest,
    revision: Digest,
    owner: &str,
    confirm: impl FnOnce(&Value) -> Result<()>,
) -> Result<Value> {
    let lock = File::open(path)?;
    lock.try_lock()?;
    let ledger = load(path)?;
    let (disabled, name, label) = match category {
        Category::BehaviorChanged => (ledger.disabled, "behavior_changed", "Behavior changed"),
        Category::BreaksApprovedClaim => (
            ledger.approved_break_disabled,
            "breaks_approved_claim",
            "Breaks an approved claim",
        ),
        _ => return Err("unsupported feedback category".into()),
    };
    if !disabled || ledger.tip != expected || ledger.changes.contains(&revision) {
        return Err("category is active, stale tip or already reviewed revision".into());
    }
    let limit = ledger.limit.ok_or("missing attention limit")?;
    let mut event = Event {
        version: VERSION,
        id: Digest::of_bytes(b""),
        week: week()?,
        sequence: ledger.sequence,
        kind: Kind::Reenabled { category, revision },
    };
    let body = json!({"operation":"reenable_feedback","owner":owner,"target":"All targets in this local state",
        "claim":label,"category":name,"category_revision":revision,"feedback_tip":expected,"weekly_limit":limit,
        "scope":"I independently reviewed this revision of the selected category. Resume advisory delivery across this state. Preserve weekly usage and reset recent category performance. No enforcement."});
    retain(path, &mut event, body, confirm)?;
    let tip = feedback::append(path, expected, &event, ledger.replay_limit, &|e| {
        receipt(path, e).is_ok()
    })?;
    Ok(
        json!({"recorded":"reenable_feedback","tip":tip,"permitted_to_block":false,"permitted_to_publish":false}),
    )
}

pub(super) fn reenable(args: &[OsString]) -> Result<()> {
    let [prefix @ .., flag, revision, tip] = args else {
        return Err("missing category revision and feedback tip".into());
    };
    let category = match flag.to_str() {
        Some("--category-revision") => Category::BehaviorChanged,
        Some("--approved-break-revision") => Category::BreaksApprovedClaim,
        _ => return Err("expected a reviewed category revision".into()),
    };
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err("category changes require an interactive terminal and pins".into());
    }
    let scope = Scope::parse(prefix)?;
    let store = scope.pinned()?;
    scope.load(&store)?;
    let path = dir(&scope, false)?.ok_or("no active feedback journal")?;
    let revision = Digest::from_hex(revision.to_str().ok_or("category revision")?)?;
    let expected = Digest::from_hex(tip.to_str().ok_or("feedback tip")?)?;
    eprintln!(
        "Resume a revised category across all targets in this state. Enter your name for attribution."
    );
    let mut name = String::new();
    io::stdin().read_line(&mut name)?;
    let owner = name.trim();
    if owner.is_empty() || owner.len() > 80 || owner.chars().any(char::is_control) {
        return Err("invalid owner".into());
    }
    println!(
        "{}",
        reenable_with(
            category,
            &path,
            expected,
            revision,
            &format!("owner/{owner}"),
            |body| {
                confirmation::attest(body)?;
                scope.revalidate()
            }
        )?
    );
    Ok(())
}

pub(super) fn present(args: &[OsString]) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err("presentation requires an interactive owner terminal".into());
    }
    if args[0] == "register-review" {
        return registry::register(args);
    }
    let [_, root] = args else {
        return Err("use register-review for each target, then present OWNER_STATE".into());
    };
    eprintln!(
        "Enter your name for attribution. Confirm only after independently checking both reviewer identities, independence and receipt."
    );
    let mut owner = String::new();
    io::stdin().read_line(&mut owner)?;
    let owner = owner.trim();
    if owner.is_empty() || owner.len() > 80 || owner.chars().any(char::is_control) {
        return Err("presentation cancelled".into());
    }
    let owner = format!("owner/{owner}");
    let root = Path::new(root);
    let result = registry::present(root, &owner, confirmation::attest)?;
    let mut out = io::stdout().lock();
    writeln!(out, "{result}")?;
    out.flush()?;
    if out.is_terminal() {
        let delivered = now_ms()?;
        let path = registry::owner_dir(root, false)?;
        let guard = File::open(&path)?;
        guard.try_lock()?;
        let id = field(&result, "presentation")?;
        let finding = field(&result, "finding")?;
        let ledger = load(&path)?;
        let Some(item) = ledger.items.get(&finding) else {
            return Err("missing presentation".into());
        };
        if hash(&{
            let mut prior = item.clone();
            let map = prior
                .as_object_mut()
                .ok_or("missing presentation receipt")?;
            for key in ["answer", "seconds", "delivery_ms"] {
                map.remove(key);
            }
            prior
        })? != id
        {
            return Err("presentation receipt changed".into());
        }
        policy::save(
            &path.join(format!("delivery-{id}.json")),
            &json!({"presentation":id,"finding":finding,"delivery_ms":delivered}),
        )?;
    }
    Ok(())
}

struct Case<'a> {
    dir: &'a Path,
    case: Digest,
    receipt: Digest,
}

#[cfg(test)]
struct Presentation<'a> {
    dir: &'a Path,
    case: Digest,
    receipt: Digest,
    limit: usize,
    owner: &'a str,
}

#[cfg(test)]
fn present_with(
    scope: &Scope,
    input: &Presentation<'_>,
    confirm: impl FnOnce(&Value) -> Result<()>,
) -> Result<Value> {
    let limit = input.limit;
    if !(1..=1000).contains(&limit) {
        return Err("weekly limit outside supported range".into());
    }
    let cases = [Case {
        dir: input.dir,
        case: input.case,
        receipt: input.receipt,
    }];
    present_batch(scope, &cases, limit, input.owner, confirm)
}

struct Prepared {
    stored_id: String,
    pending_previous: Option<hypertrial_contracts::CheckResult>,
    previous: Option<hypertrial_contracts::CheckResult>,
    confirmed_ms: Option<u64>,
    scope: Scope,
    finding: Digest,
    pin: Digest,
    evidence: Digest,
    original: hypertrial_contracts::CheckResult,
    fresh: hypertrial_contracts::CheckResult,
    disposition: hypertrial_orchestration::confirmation::reviews::Disposition,
    verdict: Value,
    claim: String,
    check: String,
    failure_sha256: Option<String>,
    statement: Value,
    original_check: Value,
    case: Digest,
    receipt: Digest,
}
impl Prepared {
    fn category(&self) -> Category {
        if self.previous.is_some() {
            Category::BreaksApprovedClaim
        } else {
            Category::BehaviorChanged
        }
    }
    fn label(&self) -> &'static str {
        if self.previous.is_some() {
            "breaks_approved_claim"
        } else {
            "behavior_changed"
        }
    }
}
/// A request-local snapshot for validating every case against the same source.
pub(super) struct PacketContext {
    network: hypertrial_contracts::Network,
    snapshot: Digest,
    adapter_tree: Digest,
    records: Digest,
}

impl PacketContext {
    pub(super) fn new(scope: &Scope, store: &Store) -> Result<Self> {
        let (network, manifest) = store.load_network(&scope.revision)?;
        let tmp = tempfile::tempdir()?;
        let tree = scope.snapshot(&tmp.path().join("confirmed"))?;
        if tree.digest() != manifest.snapshot_digest {
            return Err("changed source".into());
        }
        Self::from_verified(network, &tree)
    }

    pub(super) fn from_verified(
        network: hypertrial_contracts::Network,
        tree: &hypertrial_repository::Snapshot,
    ) -> Result<Self> {
        let records = Digest::of_bytes(&serde_json_canonicalizer::to_vec(
            &network.records().collect::<Vec<_>>(),
        )?);
        Ok(Self {
            network,
            snapshot: tree.digest(),
            adapter_tree: hypertrial_adapters::snapshot_digest(tree.root())?,
            records,
        })
    }
}

// Shared by signed delivery and local observations. This verifies the actual
// pinned source and both archived runs before either workflow can use a case.
pub(super) fn validate_packet(
    scope: &Scope,
    context: &PacketContext,
    review: &Review,
    header: &Value,
    packet: &Value,
) -> Result<(
    hypertrial_contracts::Claim,
    hypertrial_contracts::Check,
    hypertrial_contracts::CheckResult,
    hypertrial_contracts::CheckResult,
    hypertrial_contracts::CheckResult,
)> {
    if !review.holds.is_empty()
        || header["holds"] != json!([])
        || header["target"] != scope.target
        || header["network"] != scope.network.to_string()
        || packet["network_revision"] != scope.revision.as_str()
        || packet["format"] != "hypertrial-confirmation/1"
        || packet["triage"]["category"] != "code"
        || packet["image"] != review.report["environment"]["image_id"]
        || packet["harness"] != review.report["environment"]["harness_sha256"]
    {
        return Err("incomplete review or changed confirmation scope".into());
    }
    let network = &context.network;
    if packet["snapshot"] != context.snapshot.to_string()
        || field(packet, "network_records_sha256")? != context.records
    {
        return Err("confirmation evidence changed".into());
    }
    let record = |key: &str, kind: &str| -> Result<Record> {
        let r = member(packet, key, kind)?;
        if r.common().revision != scope.revision || network.get(r.id()) != Some(&r) {
            return Err("packet record not current".into());
        }
        Ok(r)
    };
    let Record::Claim(claim) = record("claim", "claim")? else {
        return Err("missing claim".into());
    };
    let Record::Check(check) = record("original_check", "check")? else {
        return Err("missing check".into());
    };
    let Record::Result(stored) = record("stored_result", "result")? else {
        return Err("missing stored result".into());
    };
    let cid = claim.common.id.as_str();
    let check_id = check.common.id.as_str();
    if hash(&packet["stored_log"])?!=stored.log_digest || !network.records().any(|r|matches!(r,Record::Evidences(e) if e.from.id()==&stored.common.id && e.to.id()==&check.common.id))
        || !review.report["findings"].as_array().is_some_and(|items|items.iter().any(|f|f["kind"]=="behavior_changed"&&f["claim"]==cid&&f["checks"].as_array().is_some_and(|checks|checks.iter().any(|id|id==check_id)))) {
        return Err("not the reported behavior change".into());
    }
    let run = |key: &str, log: &str| -> Result<_> {
        let Record::Result(result) = member(packet, key, "result")? else {
            return Err("expected an execution".into());
        };
        if result.common.revision != scope.revision
            || result.log_digest != hash(&packet[log])?
            || packet[log]["result"] != result.common.id.as_str()
        {
            return Err("unbound reproduction".into());
        }
        Ok(result)
    };
    let original = run("original_result", "original_log")?;
    let fresh = run("fresh_result", "fresh_log")?;
    let Record::Check(minimized) = member(packet, "minimized_check", "check")? else {
        return Err("missing reproducer".into());
    };
    if field(packet, "adapter_tree")? != context.adapter_tree
        || stored.outcome != hypertrial_contracts::RunOutcome::Failed
        || stored.common.id == original.common.id
        || stored.common.id == fresh.common.id
        || original.common.id == fresh.common.id
        || packet["stored_log"]["result"] != stored.common.id.as_str()
        || packet["stored_log"]["purpose"] != "changed"
    {
        return Err("changed source or failure evidence".into());
    }
    hypertrial_orchestration::confirmation::verify_archived_mismatch(
        packet,
        claim.subject(),
        &check,
        &minimized,
        &original,
        &fresh,
    )?;
    Ok((claim, check, stored, original, fresh))
}

fn prepare(
    scope: &Scope,
    store: &Store,
    review: &Review,
    input: &Case<'_>,
    keys: Option<&reviewer_keys::Registry>,
) -> Result<Prepared> {
    let context = PacketContext::new(scope, store)?;
    prepare_with_context(scope, store, review, input, keys, &context)
}

fn prepare_with_context(
    scope: &Scope,
    store: &Store,
    review: &Review,
    input: &Case<'_>,
    keys: Option<&reviewer_keys::Registry>,
    context: &PacketContext,
) -> Result<Prepared> {
    let (summary, packet, disposition) = match keys {
        Some(keys) => dossier::verified_signed_loaded(input.dir, input.case, input.receipt, keys)?,
        #[cfg(test)]
        None => dossier::verified(input.dir, input.case, input.receipt)?,
        #[cfg(not(test))]
        None => return Err("reviewer registry required".into()),
    };
    let header = &summary["scope"];
    if !disposition.eligible_for_owner_review() {
        return Err("independent signed assessment required".into());
    }
    let (claim, check, stored, original, fresh) =
        validate_packet(scope, context, review, header, &packet)?;
    let cid = claim.common.id.as_str();
    let check_id = check.common.id.as_str();
    let evidence = field(header, "packet")?;
    let verdict = &summary["disposition"];
    let pin = hash(verdict)?;
    let finding = hash(&json!([
        scope.target,
        scope.revision,
        scope.network,
        cid,
        check_id,
        stored.common.id
    ]))?;
    let pass = prior::passing_predecessor(scope, store, review, &claim, &check)?;
    let stored_id = stored.common.id.to_string();
    let (previous, pending_previous) = if prior::supported(
        review,
        cid,
        &std::collections::BTreeSet::from([stored_id.clone()]),
    ) {
        (pass, None)
    } else {
        (None, pass)
    };
    Ok(Prepared {
        stored_id,
        pending_previous,
        previous,
        confirmed_ms: None,
        scope: scope.clone(),
        finding,
        pin,
        evidence,
        original,
        fresh,
        disposition,
        verdict: verdict.clone(),
        claim: cid.to_owned(),
        check: check_id.to_owned(),
        failure_sha256: crate::sweep::failure_fingerprint(&check, &packet["stored_log"]),
        statement: serde_json::to_value(claim.statement())?,
        original_check: packet["original_check"].clone(),
        case: input.case,
        receipt: input.receipt,
    })
}

#[cfg(test)]
fn present_batch(
    scope: &Scope,
    inputs: &[Case<'_>],
    limit: usize,
    owner: &str,
    confirm: impl FnOnce(&Value) -> Result<()>,
) -> Result<Value> {
    if !(1..=1000).contains(&limit) || inputs.is_empty() || inputs.len() > 32 {
        return Err("invalid batch or weekly limit".into());
    }
    let store = scope.pinned()?;
    let review = scope.load(&store)?;
    let prepared: Vec<_> = inputs
        .iter()
        .map(|c| prepare(scope, &store, &review, c, None))
        .collect::<Result<_>>()?;
    let path = dir(scope, true)?.ok_or("missing feedback directory")?;
    let lock = File::open(&path)?;
    lock.try_lock()?;
    present_prepared(&path, &prepared, limit, owner, None, confirm)
}

fn candidate(p: &Prepared) -> Result<Candidate<'_>> {
    let reviewer = |name: &str| -> Result<Assessment> {
        Ok(Assessment {
            reviewer: Digest::of_bytes(
                p.verdict[name]["reviewer"]
                    .as_str()
                    .ok_or("missing reviewer")?
                    .as_bytes(),
            ),
            packet: p.evidence,
            blind: name == "first",
            confirmed: p.verdict[name]["verdict"] == "code_violation",
        })
    };
    let check = hash(&p.original_check)?;
    Ok(Candidate {
        id: p.finding,
        category: p.category(),
        cause: Triage::Code,
        authority: if p.previous.is_some() {
            Authority::Personal
        } else {
            Authority::None
        },
        check,
        previous: p.previous.as_ref().map(|value| (check, value)),
        failure: &p.original,
        fresh: &p.fresh,
        same_violation: true,
        minimized: p.evidence,
        reviews: [reviewer("first")?, reviewer("second")?],
        suggested_fix: p.verdict["second"]["suggested_fix"]
            .as_str()
            .ok_or("missing fix")?,
    })
}

// The caller holds the exclusive owner lock. Replay verifies earlier weeks
// against their original policy. Only this week's allowance controls selection.
fn present_prepared(
    path: &Path,
    prepared: &[Prepared],
    limit: usize,
    owner: &str,
    inventory: Option<Digest>,
    confirm: impl FnOnce(&Value) -> Result<()>,
) -> Result<Value> {
    let mut findings = Vec::new();
    for p in prepared {
        findings.push(Finding {
            candidate: candidate(p)?,
            disposition: &p.disposition,
            disposition_digest: p.pin,
        });
    }
    let ledger = load(path)?;
    if ledger.limit.is_some_and(|n| n != limit) {
        return Err("weekly limit differs from the owner journal".into());
    }
    let current_week = week()?;
    let verifier = Checked {
        dir: path,
        attested: prepared.iter().map(|p| (p.finding, p.pin)).collect(),
    };
    if ledger.issued.get(&current_week).copied().unwrap_or(0) >= limit {
        return Err("no finding eligible within weekly limit".into());
    }
    let replay_limit = ledger.replay_limit.max(limit);
    let delivery = delivery::preview(path, replay_limit, current_week, &findings, &verifier)?;
    if delivery.journal != ledger.tip {
        return Err("stale journal tip".into());
    }
    let selected = next_eligible(&delivery.items)?;
    let chosen = prepared
        .iter()
        .find(|p| p.finding == selected.finding)
        .ok_or("missing ranked finding")?;
    let mut event = Event {
        version: VERSION,
        id: Digest::of_bytes(b""),
        week: current_week,
        sequence: ledger.sequence,
        kind: Kind::Shown {
            finding: chosen.finding,
            category: chosen.category(),
            confirmation: chosen.pin,
        },
    };
    let scope = &chosen.scope;
    let queue:Vec<_>=prepared.iter().map(|p|json!({"finding":p.finding,"category":p.label(),"case":p.case,"receipt":p.receipt,"packet":p.evidence,"disposition":p.pin,"claim":p.claim,"statement":p.statement,"check":p.check,"impact":p.verdict["priority"],"suggested_fix":p.verdict["second"]["suggested_fix"],"reviewers":[p.verdict["first"]["reviewer"],p.verdict["second"]["reviewer"]]})).collect();
    let intake =
        crate::sweep::change_timing(&scope.state, &scope.target, &scope.revision, scope.network)?;
    let body = json!({"operation":"present_reviewed_finding","category":chosen.label(),"prior_pass":chosen.previous.as_ref().map(|p| &p.common.id),"confirmation_ms":chosen.confirmed_ms,"intake":intake,"target":scope.target,"revision":scope.revision,"network":scope.network,"claim":chosen.claim,"statement":chosen.statement,"check":chosen.check,"failure_sha256":chosen.failure_sha256,"case":chosen.case,"receipt":chosen.receipt,"packet":chosen.evidence,"disposition":chosen.pin,"owner":owner,"weekly_limit":limit,"week":current_week,"feedback_tip":ledger.tip,"finding":chosen.finding,"impact":chosen.verdict["priority"],"rank":selected.rank,"inventory":inventory,"queue_binding":queue_binding(&queue)?,"scope":"I checked this selected reproduction, reviewer identities, first-review blinding, independence and suggested fix. I am confirming this finding only. Authorize this one advisory presentation.","reviewers":[chosen.verdict["first"]["reviewer"],chosen.verdict["second"]["reviewer"]],"suggested_fix":chosen.verdict["second"]["suggested_fix"]});
    retain(path, &mut event, body, confirm)?;
    let tip = delivery::record_shown(
        path,
        ledger.tip,
        replay_limit,
        event.week,
        event.id,
        event.sequence,
        &findings,
        chosen.finding,
        &verifier,
    )?;
    Ok(
        json!({"format":"hypertrial-presentation/1","category":chosen.label(),"presentation":event.id,"target":scope.target,"revision":scope.revision,"finding":chosen.finding,"claim":chosen.claim,"check":chosen.check,"rank":selected.rank,"suggested_fix":chosen.verdict["second"]["suggested_fix"],"tip":tip,"permitted_to_block":false,"permitted_to_publish":false}),
    )
}

fn queue_binding(queue: &[Value]) -> Result<Value> {
    Ok(json!({"queue_sha256":hash(&json!(queue))?,"queue_count":queue.len()}))
}

fn next_eligible(
    ranks: &[hypertrial_orchestration::delivery::Item],
) -> Result<&hypertrial_orchestration::delivery::Item> {
    ranks
        .iter()
        .find(|r| !r.deferred)
        .ok_or_else(|| "no finding eligible within weekly limit".into())
}

#[cfg(test)]
mod tests;

//! Personal feedback is separate from claim decisions. Only a private, verified
//! case can enter this journal. Authority remains with the trusted local owner.
use super::{
    Digest, Operation, Request, Result, Scope, Store, Value, confirmation, dossier, graph::Review,
    journal, json,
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
fn week() -> Result<u64> {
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
    let path = scope.state.canonicalize()?.join("owner-feedback-v1");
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
    attested: Option<(Digest, Digest)>,
}
impl Verifier for Checked<'_> {
    fn finding(&self, f: &Finding<'_>, bytes: &[u8]) -> bool {
        self.attested == Some((f.candidate.id, Digest::of_bytes(bytes)))
    }
    fn queue(&self, findings: &[Finding<'_>]) -> bool {
        matches!(findings,[one] if self.attested==Some((one.candidate.id,one.disposition_digest)))
    }
    fn event(&self, event: &Event) -> bool {
        receipt(self.dir, event).is_ok()
    }
}
struct Ledger {
    tip: Digest,
    sequence: u64,
    limit: Option<usize>,
    items: BTreeMap<Digest, Value>,
    order: Vec<Digest>,
    changes: std::collections::BTreeSet<Digest>,
    disabled: bool,
}
fn load(dir: &Path) -> Result<Ledger> {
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
        items: BTreeMap::new(),
        order: Vec::new(),
        changes: Default::default(),
        disabled: report.category(Category::BehaviorChanged).disabled,
    };
    let mut issued = BTreeMap::new();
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
            || ledger.limit.replace(limit).is_some_and(|old| old != limit)
        {
            return Err("inconsistent attention limit".into());
        }
        ledger.sequence = e.sequence.checked_add(1).ok_or("sequence overflow")?;
        match e.kind {
            Kind::Shown {
                finding,
                category: Category::BehaviorChanged,
                confirmation,
            } => {
                let count = issued.entry(e.week).or_insert(0usize);
                *count += 1;
                if *count > limit
                    || field(&r, "finding")? != finding
                    || field(&r, "disposition")? != confirmation
                {
                    return Err("unverified presentation".into());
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
                category: Category::BehaviorChanged,
                revision,
            } => {
                if r["operation"] != "reenable_feedback"
                    || field(&r, "category_revision")? != revision
                    || !ledger.changes.insert(revision)
                {
                    return Err("duplicate or unverified category revision".into());
                }
            }
            _ => return Err("unsupported personal feedback action".into()),
        }
    }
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

pub(super) fn projection(scope: &Scope, store: &Store) -> Result<Value> {
    let Some(path) = dir(scope, false)? else {
        return Ok(Value::Null);
    };
    let lock = File::open(&path)?;
    lock.try_lock_shared()?;
    let ledger = load(&path)?;
    let (revisions, complete) = ancestry(scope, store)?;
    let mut items = Vec::new();
    if ledger.limit.is_none() {
        return Ok(Value::Null);
    }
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
        row["current"] = json!(
            item["network"] == scope.network.to_string()
                && item["revision"] == scope.revision.as_str()
        );
        items.push(row);
    }
    Ok(
        json!({"tip":ledger.tip,"weekly_limit":ledger.limit,"items":items,"behavior_changed_disabled":ledger.disabled,"history_complete":complete}),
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
    let _decision = journal::guard_decision(scope, &review.history, log)?;
    let tip = delivery::record_response(
        &path,
        ledger.tip,
        limit,
        &event,
        &Checked {
            dir: &path,
            attested: None,
        },
    )?;
    Ok(json!({"recorded":req.operation,"finding":finding,"tip":tip}))
}

fn reenable_with(
    path: &Path,
    expected: Digest,
    revision: Digest,
    owner: &str,
    confirm: impl FnOnce(&Value) -> Result<()>,
) -> Result<Value> {
    let lock = File::open(path)?;
    lock.try_lock()?;
    let ledger = load(path)?;
    if !ledger.disabled || ledger.tip != expected || ledger.changes.contains(&revision) {
        return Err("category is active, stale tip or already reviewed revision".into());
    }
    let limit = ledger.limit.ok_or("missing attention limit")?;
    let mut event = Event {
        version: VERSION,
        id: Digest::of_bytes(b""),
        week: week()?,
        sequence: ledger.sequence,
        kind: Kind::Reenabled {
            category: Category::BehaviorChanged,
            revision,
        },
    };
    let body = json!({"operation":"reenable_feedback","owner":owner,"target":"All targets in this local state",
        "claim":"Behavior changed","category_revision":revision,"feedback_tip":expected,"weekly_limit":limit,
        "scope":"I independently reviewed this revision of the behavior-change category. Resume advisory delivery across this state. Preserve weekly usage and reset recent category performance. No enforcement."});
    retain(path, &mut event, body, confirm)?;
    let tip = feedback::append(path, expected, &event, limit, &|e| receipt(path, e).is_ok())?;
    Ok(
        json!({"recorded":"reenable_feedback","tip":tip,"permitted_to_block":false,"permitted_to_publish":false}),
    )
}

pub(super) fn reenable(args: &[OsString]) -> Result<()> {
    let [prefix @ .., flag, revision, tip] = args else {
        return Err("missing category revision and feedback tip".into());
    };
    if flag != "--category-revision" || !io::stdin().is_terminal() || !io::stderr().is_terminal() {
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
            &path,
            expected,
            revision,
            &format!("owner/{owner}"),
            confirmation::attest
        )?
    );
    Ok(())
}

pub(super) fn present(args: &[OsString]) -> Result<()> {
    let [
        prefix @ ..,
        flag,
        case_path,
        case,
        receipt,
        limit_flag,
        limit,
    ] = args
    else {
        return Err("missing case pins".into());
    };
    if flag != "--case"
        || limit_flag != "--weekly-limit"
        || !io::stdin().is_terminal()
        || !io::stderr().is_terminal()
    {
        return Err(
            "presentation requires an interactive owner terminal, case pins and weekly limit"
                .into(),
        );
    }
    let scope = Scope::parse(prefix)?;
    eprintln!(
        "Enter your name for attribution. Confirm only after independently checking both reviewer identities, independence and receipt."
    );
    let mut owner = String::new();
    io::stdin().read_line(&mut owner)?;
    let owner = owner.trim();
    if owner.is_empty() || owner.len() > 80 || owner.chars().any(char::is_control) {
        return Err("presentation cancelled".into());
    }
    let input = Presentation {
        dir: Path::new(case_path),
        case: Digest::from_hex(case.to_str().ok_or("case")?)?,
        receipt: Digest::from_hex(receipt.to_str().ok_or("receipt")?)?,
        limit: limit.to_str().ok_or("limit")?.parse()?,
        owner: &format!("owner/{owner}"),
    };
    println!("{}", present_with(&scope, &input, confirmation::attest)?);
    Ok(())
}

struct Presentation<'a> {
    dir: &'a Path,
    case: Digest,
    receipt: Digest,
    limit: usize,
    owner: &'a str,
}

fn present_with(
    scope: &Scope,
    input: &Presentation<'_>,
    confirm: impl FnOnce(&Value) -> Result<()>,
) -> Result<Value> {
    let limit = input.limit;
    if !(1..=1000).contains(&limit) {
        return Err("weekly limit outside supported range".into());
    }
    let store = scope.pinned()?;
    let review = scope.load(&store)?;
    let (summary, packet, disposition) = dossier::verified(input.dir, input.case, input.receipt)?;
    let header = &summary["scope"];
    if !review.holds.is_empty()
        || header["holds"] != json!([])
        || !disposition.eligible_for_owner_review()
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
    let (network, manifest) = store.load_network(&scope.revision)?;
    let records: Vec<_> = network.records().collect();
    if packet["snapshot"] != manifest.snapshot_digest.to_string()
        || field(&packet, "network_records_sha256")?
            != Digest::of_bytes(&serde_json_canonicalizer::to_vec(&records)?)
    {
        return Err("confirmation evidence changed".into());
    }
    let record = |key: &str, kind: &str| -> Result<Record> {
        let r = member(&packet, key, kind)?;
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
        let Record::Result(result) = member(&packet, key, "result")? else {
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
    let Record::Check(minimized) = member(&packet, "minimized_check", "check")? else {
        return Err("missing reproducer".into());
    };
    let tmp = tempfile::tempdir()?;
    let tree = scope.snapshot(&tmp.path().join("confirmed"))?;
    if tree.digest() != manifest.snapshot_digest
        || field(&packet, "adapter_tree")? != hypertrial_adapters::snapshot_digest(tree.root())?
        || stored.outcome != hypertrial_contracts::RunOutcome::Failed
        || stored.common.id == original.common.id
        || stored.common.id == fresh.common.id
        || packet["stored_log"]["result"] != stored.common.id.as_str()
        || packet["stored_log"]["purpose"] != "changed"
    {
        return Err("changed source or failure evidence".into());
    }
    hypertrial_orchestration::confirmation::verify_archived_mismatch(
        &packet,
        claim.subject(),
        &check,
        &minimized,
        &original,
        &fresh,
    )?;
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
    let assessment = |name: &str| -> Result<Assessment> {
        let reviewer = verdict[name]["reviewer"]
            .as_str()
            .ok_or("missing reviewer")?;
        Ok(Assessment {
            reviewer: Digest::of_bytes(reviewer.as_bytes()),
            packet: evidence,
            blind: name == "first",
            confirmed: verdict[name]["verdict"] == "code_violation",
        })
    };
    let fix = verdict["second"]["suggested_fix"]
        .as_str()
        .ok_or("missing fix")?;
    let candidate = Candidate {
        id: finding,
        category: Category::BehaviorChanged,
        cause: Triage::Code,
        authority: Authority::None,
        check: hash(&packet["original_check"])?,
        previous: None,
        failure: &original,
        fresh: &fresh,
        same_violation: true,
        minimized: evidence,
        reviews: [assessment("first")?, assessment("second")?],
        suggested_fix: fix,
    };
    let findings = [Finding {
        candidate,
        disposition: &disposition,
        disposition_digest: pin,
    }];
    let path = dir(scope, true)?.ok_or("missing feedback directory")?;
    let lock = File::open(&path)?;
    lock.try_lock()?;
    let ledger = load(&path)?;
    if ledger.limit.is_some_and(|n| n != limit) {
        return Err("weekly limit differs from the owner journal".into());
    }
    let mut event = Event {
        version: VERSION,
        id: Digest::of_bytes(b""),
        week: week()?,
        sequence: ledger.sequence,
        kind: Kind::Shown {
            finding,
            category: Category::BehaviorChanged,
            confirmation: pin,
        },
    };
    let body = json!({"operation":"present_reviewed_finding","target":scope.target,"revision":scope.revision,"network":scope.network,
        "claim":cid,"statement":claim.statement(),"check":check_id,"case":input.case,"receipt":input.receipt,"packet":evidence,"disposition":pin,"owner":input.owner,
        "weekly_limit":limit,"week":event.week,"feedback_tip":ledger.tip,"finding":finding,"impact":verdict["priority"],"rank":1,
        "scope":"I attest this is the entire confirmed queue for this pinned revision. I independently checked this reproduction, both reviewer identities, first-review blinding, independence and the suggested fix. Authorize one advisory presentation only.",
        "reviewers":[verdict["first"]["reviewer"],verdict["second"]["reviewer"]],"suggested_fix":fix});
    // Only one candidate is accepted per command. Check remaining attention before
    // asking the owner to attest the external evidence and authorizing delivery.
    let (_, report) = feedback::read(&path, limit, &|e| receipt(&path, e).is_ok())?;
    let ranks = report
        .rank(event.week, std::slice::from_ref(&findings[0].candidate))
        .ok_or("invalid ranking")?;
    if !matches!(ranks.as_slice(),[one] if !one.deferred && one.id==finding && one.rank==1) {
        return Err("not eligible within the weekly attention limit".into());
    }
    retain(&path, &mut event, body, confirm)?;
    let verifier = Checked {
        dir: &path,
        attested: Some((finding, pin)),
    };
    let tip = delivery::record_shown(
        &path,
        ledger.tip,
        limit,
        event.week,
        event.id,
        event.sequence,
        &findings,
        finding,
        &verifier,
    )?;
    Ok(
        json!({"format":"hypertrial-presentation/1","finding":finding,"claim":cid,"check":check_id,"rank":ranks[0].rank,"suggested_fix":fix,"tip":tip,"permitted_to_block":false,"permitted_to_publish":false}),
    )
}

#[cfg(test)]
mod tests;

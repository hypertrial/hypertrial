//! Separate owner and agent activity from immutable evidence. A directory lock plus
//! optimistic version prevents silent overwrites from stale clients or tabs.
use super::lineage::History;
use super::{Digest, Operation, Request, Result, Scope, graph::Review};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::{
    fs::{self, File},
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const LIMIT: u64 = 16 * 1024 * 1024;
// Once ordinary space fills, only one revocation per claim can follow.
// A 4096-byte reason can double in JSON. Reserve ample room for pins and actor.
fn capacity(scope: &Scope, op: Operation) -> u64 {
    if op == Operation::Revoke {
        LIMIT.saturating_add((scope.claim_count as u64).saturating_mul(16384))
    } else {
        LIMIT
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    target: String,
    revision: String,
    network: String,
    claim: String,
    operation: Operation,
    actor: String,
    reason: String,
    at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    confirmation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scope: Option<String>,
}

pub(super) fn decision_scope(op: Operation) -> &'static str {
    if op == Operation::DelegateQuote {
        "Allow one agent approval of this exact documentation quote on this revision only. Never authorizes blocking"
    } else if op == Operation::ApproveIntent {
        "Approve the intent at this revision only. Does not certify behavior or authorize blocking"
    } else if op == Operation::Approve {
        "This revision and descendants with unchanged supported meaning"
    } else {
        "This revision and its continuing decision history"
    }
}

pub(super) struct Log {
    inherited: BTreeMap<String, String>,
    pub(super) entries: Vec<Entry>,
    pub(super) digest: Digest,
}

fn confirmed(e: &Entry) -> bool {
    e.confirmation
        .as_deref()
        .is_some_and(|s| Digest::from_hex(s).is_ok())
        && e.scope.as_deref() == Some(decision_scope(e.operation))
}

impl Log {
    fn decision(&self, claim: &str) -> Option<&Entry> {
        use Operation::{Approve, ApproveIntent, DelegateQuote, Reject, Revoke};
        self.entries.iter().rev().find(|e| {
            e.claim == claim
                && matches!(
                    e.operation,
                    Approve | ApproveIntent | DelegateQuote | Reject | Revoke
                )
        })
    }
    pub(super) fn intent(&self, claim: &str) -> bool {
        self.decision(claim)
            .is_some_and(|e| e.operation == Operation::ApproveIntent && confirmed(e))
    }
    pub(super) fn delegation(&self, claim: &str) -> Option<bool> {
        let authorization = self.decision(claim)?;
        if authorization.operation != Operation::DelegateQuote || !confirmed(authorization) {
            return None;
        }
        Some(
            self.entries
                .iter()
                .rev()
                .take_while(|e| e.claim != claim || e.operation != Operation::DelegateQuote)
                .any(|e| e.claim == claim && e.operation == Operation::ApproveQuote),
        )
    }
    pub(super) fn origin(&self, claim: &str) -> Option<&str> {
        if let Some(e) = self.decision(claim) {
            return (e.operation == Operation::Approve
                && e.confirmation
                    .as_deref()
                    .is_some_and(|s| Digest::from_hex(s).is_ok()))
            .then_some(e.revision.as_str());
        }
        self.inherited.get(claim).map(String::as_str)
    }
    fn approved(&self, claim: &str) -> bool {
        self.origin(claim).is_some()
    }
    fn inherit(&mut self, prior: &Log, ids: &std::collections::BTreeSet<String>) {
        for claim in ids {
            if self.decision(claim).is_some() {
                continue;
            }
            if let Some(entry) = prior.decision(claim) {
                self.inherited.remove(claim);
                if entry.scope.as_deref() == Some(decision_scope(Operation::Approve))
                    && prior.approved(claim)
                {
                    self.inherited.insert(claim.clone(), entry.revision.clone());
                }
            }
        }
    }
}

fn location(scope: &Scope) -> PathBuf {
    scope
        .state
        .join("review-v1")
        .join(format!("{}.{}.json", scope.target, scope.network))
}

fn read_file(path: &Path, scope: &Scope) -> Result<Log> {
    let bytes = match path.symlink_metadata() {
        Ok(m) if m.is_file() && m.len() <= capacity(scope, Operation::Revoke) => fs::read(path)?,
        Ok(_) => return Err("unsafe or oversized review log".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => b"[]".to_vec(),
        Err(e) => return Err(e.into()),
    };
    let entries: Vec<Entry> = serde_json::from_slice(&bytes)?;
    if entries.iter().any(|e| {
        e.target != scope.target
            || e.revision != scope.revision.as_str()
            || e.network != scope.network.to_string()
    }) || serde_json_canonicalizer::to_vec(&entries)? != bytes
    {
        return Err("invalid review log or target".into());
    }
    Ok(Log {
        inherited: BTreeMap::new(),
        entries,
        digest: Digest::of_bytes(&bytes),
    })
}

fn combined(scope: &Scope, history: &History) -> Result<Log> {
    let mut log = read_file(&location(scope), scope)?;
    if !history.0.is_empty() {
        let mut pins = vec![(scope.network, log.digest)];
        for (ancestor, ids) in history.0.iter().rev() {
            let prior = read_file(&location(ancestor), ancestor)?;
            pins.push((ancestor.network, prior.digest));
            log.inherit(&prior, ids);
        }
        log.digest = Digest::of_bytes(&serde_json_canonicalizer::to_vec(&pins)?);
    }
    Ok(log)
}

pub(super) fn read(scope: &Scope, history: &History) -> Result<Log> {
    let path = location(scope);
    let dir = path.parent().ok_or("missing parent")?;
    match dir.symlink_metadata() {
        Ok(m) if m.is_dir() => {
            let guard = File::open(dir)?;
            guard.try_lock_shared()?;
            return combined(scope, history);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err("invalid review directory".into()),
    }
    combined(scope, history)
}

fn open_lock(scope: &Scope) -> Result<File> {
    let path = location(scope);
    let dir = path.parent().ok_or("missing parent")?;
    if let Err(e) = fs::DirBuilder::new().mode(0o700).create(dir)
        && e.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    if !dir.symlink_metadata()?.is_dir() {
        return Err("invalid review directory".into());
    }
    Ok(File::open(dir)?)
}

// Keep the shared guard alive until the caller has appended its pinned response.
pub(super) fn guard_decision(scope: &Scope, history: &History, expected: Digest) -> Result<File> {
    let guard = open_lock(scope)?;
    guard.try_lock_shared()?;
    if combined(scope, history)?.digest != expected {
        return Err("decision changed".into());
    }
    Ok(guard)
}

fn save(scope: &Scope, history: &History, expected: &str, entry: Entry) -> Result<()> {
    let path = location(scope);
    let dir = path.parent().ok_or("missing parent")?;
    let lock = open_lock(scope)?;
    lock.try_lock()?;
    let mut log = combined(scope, history)?;
    if log.digest.to_string() != expected {
        return Err("review changed; refresh before submitting".into());
    }
    use Operation::{Approve, ApproveIntent, DelegateQuote, Reject, Revoke};
    let delegated = log.delegation(&entry.claim);
    let active = log.approved(&entry.claim) || delegated.is_some() || log.intent(&entry.claim);
    match entry.operation {
        Revoke if !active => return Err("no current decision to revoke".into()),
        Operation::ApproveQuote if delegated != Some(false) => {
            return Err("an unused owner delegation is required".into());
        }
        Approve | ApproveIntent | DelegateQuote | Reject if active => {
            return Err("revoke the current approval first".into());
        }
        _ => {}
    }
    let limit = capacity(scope, entry.operation);
    log.entries.push(entry);
    let bytes = serde_json_canonicalizer::to_vec(&log.entries)?;
    if bytes.len() as u64 > limit {
        return Err("review log full".into());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&path)?;
    lock.sync_all()?;
    Ok(())
}

pub(super) fn record(
    scope: &Scope,
    review: &Review,
    req: &Request,
    owner: Option<&str>,
) -> Result<()> {
    record_with(scope, review, req, owner, |scope, req, statement, actor| {
        let pin = super::confirmation::require(scope, req, statement, actor)?;
        scope.revalidate()?;
        Ok(pin)
    })
}

fn record_with(
    scope: &Scope,
    review: &Review,
    req: &Request,
    owner: Option<&str>,
    confirm: impl FnOnce(&Scope, &Request, &serde_json::Value, &str) -> Result<Digest>,
) -> Result<()> {
    use Operation::*;
    let claim = req.claim.as_ref().ok_or("claim is required")?;
    let expected = req
        .expected_log
        .as_deref()
        .ok_or("expected_log is required")?;
    let reason = req.reason.as_deref().unwrap_or_default().trim();
    if reason.is_empty() || reason.len() > 4096 || reason.chars().any(char::is_control) {
        return Err("provide a single line reason of at most 4096 bytes".into());
    }
    let actor = match req.operation {
        Fix | NotUseful => return Err("feedback requires a confirmed finding".into()),
        RequestRuling | ProposeAmendment | ApproveQuote => "agent",
        _ => owner.ok_or("only the interactive owner can decide")?,
    };
    let statement = if matches!(req.operation, DelegateQuote | ApproveQuote) {
        review
            .direct_quote(claim)
            .ok_or("no exact current documentation quote")?
    } else {
        review.claims[claim]["statement"].clone()
    };
    if matches!(req.operation, Approve | DelegateQuote | ApproveQuote) {
        let c = &review.claims[claim];
        if !review.holds.is_empty()
            || c["approval_ready"] != true
            || c["status"] != "corroborated"
            || c["unqualified_records"]
                .as_array()
                .is_none_or(|a| !a.is_empty())
            || c["evidence_count"].as_u64().unwrap_or(0) == 0
        {
            return Err(
                "approval requires complete corroboration; record an intent ruling separately"
                    .into(),
            );
        }
    }
    let confirmation = if !matches!(
        req.operation,
        RequestRuling | ProposeAmendment | ApproveQuote
    ) {
        if read(scope, &review.history)?.digest.to_string() != expected {
            return Err("stale decision".into());
        }
        Some(confirm(scope, req, &statement, actor)?)
    } else {
        None
    };
    let entry = Entry {
        scope: confirmation
            .as_ref()
            .map(|_| decision_scope(req.operation).to_string()),
        confirmation: confirmation.map(|d| d.to_string()),
        claim: claim.clone(),
        operation: req.operation,
        actor: actor.into(),
        target: scope.target.clone(),
        revision: scope.revision.to_string(),
        network: scope.network.to_string(),
        reason: reason.into(),
        at: crate::ports::format_utc(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs()),
    };
    save(scope, &review.history, expected, entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hypertrial_contracts::Revision;
    use serde_json::json;
    #[test]
    fn contested_journal_read_remains_unavailable() {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let scope = Scope {
            state: dir.path().into(),
            target: "queue".into(),
            revision: Revision::new(&"a".repeat(40)).unwrap(),
            network: Digest::of_bytes(b"test"),
            source: dir.path().into(),
            repo: false,
            claim_count: 1,
        };
        let journal = dir.path().join("review-v1");
        fs::create_dir(&journal).unwrap();
        let guard = File::open(journal).unwrap();
        guard.try_lock().unwrap();
        let error = read(&scope, &History::default()).err().unwrap();
        assert!(format!("{error:?}").contains("WouldBlock"), "{error:?}");
        drop(guard);
        assert!(read(&scope, &History::default()).is_ok());
    }

    #[test]
    fn a_terminal_name_alone_never_grants_a_personal_decision() {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let scope = Scope {
            state: dir.path().to_path_buf(),
            target: "queue".into(),
            revision: Revision::new(&"a".repeat(40)).unwrap(),
            network: Digest::of_bytes(b"fixture"),
            source: dir.path().into(),
            repo: false,
            claim_count: 1,
        };
        let mut view = Review::default();
        view.claims.insert(
            "claim".into(),
            json!({"status":"corroborated","approval_ready":true,
            "unqualified_records":[],"evidence_count":1}),
        );
        let mut req = Request {
            format: super::super::FORMAT.into(),
            operation: Operation::Approve,
            allow_held_feedback: false,
            proof_policy: None,
            feedback: None,
            settings: None,
            claim: Some("claim".into()),
            reason: Some("Synthetic test".into()),
            expected_log: Some(read(&scope, &view.history).unwrap().digest.to_string()),
        };
        let name = Some("owner/test");
        for op in [
            Operation::Approve,
            Operation::ApproveIntent,
            Operation::Reject,
            Operation::Revoke,
            Operation::Intended,
            Operation::Bug,
        ] {
            req.operation = op;
            let err = record_with(&scope, &view, &req, name, |_, _, _, _| {
                Err("unauthenticated".into())
            })
            .unwrap_err();
            assert_eq!(err.to_string(), "unauthenticated");
        }
        for op in [Operation::Fix, Operation::NotUseful] {
            req.operation = op;
            assert!(
                record_with(&scope, &view, &req, name, |_, _, _, _| panic!(
                    "no confirmation for incomplete feedback"
                ))
                .is_err()
            );
        }
        assert!(read(&scope, &view.history).unwrap().entries.is_empty());
        req.operation = Operation::Approve;
        record_with(&scope, &view, &req, name, |_, _, _, _| {
            Ok(Digest::of_bytes(b"synthetic"))
        })
        .unwrap();
        let log = read(&scope, &view.history).unwrap();
        assert!(log.approved("claim"));
        req.expected_log = Some(log.digest.to_string());
        view.holds.insert("store_notices".into());
        assert!(
            record_with(&scope, &view, &req, name, |_, _, _, _| panic!(
                "unavailable"
            ))
            .is_err()
        );
        req.operation = Operation::Revoke;
        record_with(&scope, &view, &req, name, |_, _, _, _| {
            Ok(Digest::of_bytes(b"synthetic"))
        })
        .unwrap();
        assert!(!read(&scope, &view.history).unwrap().approved("claim"));
    }

    #[test]
    fn inherited_approval_is_revocable_and_part_of_the_concurrency_pin() {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let scope = |ch: &str| Scope {
            state: dir.path().to_path_buf(),
            target: "queue".into(),
            revision: Revision::new(&ch.repeat(40)).unwrap(),
            network: Digest::of_bytes(ch.as_bytes()),
            source: dir.path().into(),
            repo: false,
            claim_count: 1,
        };
        let parent = scope("a");
        let child = scope("b");
        let prior = History::default();
        let history = History(vec![(
            parent.clone(),
            ["c".to_string()].into_iter().collect(),
        )]);
        let entry = |scope: &Scope, op: Operation| Entry {
            target: scope.target.clone(),
            revision: scope.revision.to_string(),
            network: scope.network.to_string(),
            claim: "c".into(),
            operation: op,
            actor: "test".into(),
            reason: "Synthetic".into(),
            at: "fixture".into(),
            confirmation: Some(Digest::of_bytes(b"fixture").to_string()),
            scope: Some(decision_scope(op).to_string()),
        };
        let write = |scope: &Scope, h: &History, op: Operation| {
            let log = read(scope, h).unwrap();
            save(scope, h, &log.digest.to_string(), entry(scope, op)).unwrap();
        };
        let near_limit = LIMIT - 1;
        let mut longest = entry(&child, Operation::Revoke);
        longest.reason = "\"".repeat(4096);
        let after =
            near_limit + serde_json_canonicalizer::to_vec(&longest).unwrap().len() as u64 + 1;
        assert!(after > capacity(&child, Operation::RequestRuling));
        assert!(after <= capacity(&child, Operation::Revoke));
        write(&parent, &prior, Operation::Approve);
        let inherited = read(&child, &history).unwrap();
        assert_eq!(inherited.origin("c"), Some(parent.revision.as_str()));
        assert!(inherited.entries.is_empty());
        assert!(!read(&child, &prior).unwrap().approved("c"));
        write(&parent, &prior, Operation::Revoke);
        assert!(!read(&child, &history).unwrap().approved("c"));
        assert!(
            save(
                &child,
                &history,
                &inherited.digest.to_string(),
                entry(&child, Operation::Reject)
            )
            .is_err()
        );
        write(&parent, &prior, Operation::Approve);
        write(&child, &history, Operation::Revoke);
        assert!(!read(&child, &history).unwrap().approved("c"));
        assert!(read(&parent, &prior).unwrap().approved("c"));
    }

    #[test]
    fn quotes_require_unused_delegation_and_rulings_do_not_grant_evidence() {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        use Operation::*;
        let dir = tempfile::tempdir().unwrap();
        let scope = Scope {
            state: dir.path().into(),
            target: "queue".into(),
            revision: Revision::new(&"a".repeat(40)).unwrap(),
            network: Digest::of_bytes(b"test"),
            source: dir.path().into(),
            repo: false,
            claim_count: 1,
        };
        let history = History::default();
        let entry = |op: Operation| Entry {
            target: scope.target.clone(),
            revision: scope.revision.to_string(),
            network: scope.network.to_string(),
            claim: "c".into(),
            operation: op,
            actor: "test".into(),
            reason: "synthetic".into(),
            at: "test".into(),
            confirmation: (op != ApproveQuote).then(|| Digest::of_bytes(b"synthetic").to_string()),
            scope: Some(decision_scope(op).into()),
        };
        let log = || read(&scope, &history).unwrap();
        let write = |op| save(&scope, &history, &log().digest.to_string(), entry(op));
        assert!(write(ApproveQuote).is_err());
        write(DelegateQuote).unwrap();
        assert_eq!(log().delegation("c"), Some(false));
        write(ApproveQuote).unwrap();
        assert_eq!(log().delegation("c"), Some(true));
        assert!(!log().approved("c"));
        assert!(write(ApproveQuote).is_err());
        write(Revoke).unwrap();
        assert!(write(ApproveQuote).is_err());
        write(DelegateQuote).unwrap();
        assert_eq!(log().delegation("c"), Some(false));
        write(Revoke).unwrap();
        write(ApproveIntent).unwrap();
        assert!(log().intent("c"));
        assert!(!log().approved("c"));
        assert!(write(ApproveQuote).is_err());
        write(Revoke).unwrap();
        assert!(!log().intent("c"));
    }
}

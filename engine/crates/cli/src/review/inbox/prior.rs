//! A fresh failure suspends corroboration. It can still break a personally
//! approved rule whose meaning, earlier support and previous pass are pinned.
//! Never promote an intent ruling, a delegated quote or a stale approval.
use super::*;
use hypertrial_contracts::{Check, CheckResult, Claim, Network};

fn check_pin(check: &Check) -> Result<Digest> {
    hash(&json!([
        check.method,
        check.body,
        check.witness,
        check.failing_control
    ]))
}

fn linked(network: &Network, claim: &Claim, check: &Check) -> bool {
    network.records().any(|edge| {
        matches!(edge, Record::Derives(d)
        if d.from.id() == &claim.common.id && network.records().any(|other|matches!(other,
            Record::Discharges(e) if e.from.id() == &check.common.id && e.to.id() == d.to.id())))
    })
}

pub(super) fn passing_predecessor(
    scope: &Scope,
    store: &Store,
    review: &Review,
    claim: &Claim,
    check: &Check,
) -> Result<Option<CheckResult>> {
    let cid = claim.common.id.as_str();
    let Some((parent, preserved)) = review.history.0.first() else {
        return Ok(None);
    };
    let active = journal::read(scope, &review.history)?;
    if !preserved.contains(cid)
        || active.origin(cid).is_none()
        || parent.revision == scope.revision
        || store.head(&parent.revision)? != Some(parent.network)
    {
        return Ok(None);
    }
    let (network, _) = store.load_network(&parent.revision)?;
    let Some(Record::Check(previous)) = network.get(&check.common.id) else {
        return Ok(None);
    };
    if !linked(&network, claim, previous) || check_pin(previous)? != check_pin(check)? {
        return Ok(None);
    }
    let report: Value =
        serde_json::from_slice(&super::super::stored_report(store, &parent.revision)?)?;
    if report["network"] != parent.network.to_string()
        || report["environment"] != review.report["environment"]
    {
        return Ok(None);
    }
    let mut results = network.records().filter_map(|r| {
        let Record::Evidences(e) = r else {
            return None;
        };
        if e.to.id() != &previous.common.id {
            return None;
        }
        let Record::Result(result) = network.get(e.from.id())? else {
            return None;
        };
        Some(result)
    });
    let Some(result) = results.next() else {
        return Ok(None);
    };
    if results.next().is_some()
        || result.common.revision != parent.revision
        || !result.counts_as_evidence()
    {
        return Ok(None);
    }
    let log = store.get_log(&result.log_digest)?;
    if Digest::of_bytes(&log) != result.log_digest
        || !super::super::graph::trace_qualifies(
            &serde_json::to_value(result)?,
            claim.subject(),
            &log,
        )
    {
        return Ok(None);
    }
    Ok(Some(result.clone()))
}

pub(super) fn supported(
    review: &Review,
    claim: &str,
    failures: &std::collections::BTreeSet<String>,
) -> bool {
    review.claims[claim]["unqualified_records"]
        .as_array()
        .is_some_and(|gaps| {
            gaps.iter().all(|gap| {
                gap.as_str()
                    .is_some_and(|id| id == claim || failures.contains(id))
            })
        })
}

pub(super) fn qualify_siblings(review: &Review, items: &mut [Prepared]) {
    let mut by_claim = BTreeMap::<String, std::collections::BTreeSet<String>>::new();
    for p in items.iter() {
        by_claim
            .entry(p.claim.clone())
            .or_default()
            .insert(p.stored_id.clone());
    }
    for p in items {
        if supported(review, &p.claim, &by_claim[&p.claim]) && p.previous.is_none() {
            p.previous = p.pending_previous.take();
        }
    }
}

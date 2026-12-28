//! Only exact continuations through pinned preceding heads can carry a decision.
//! Current qualification remains a separate check.
use super::{Result, Scope, Store, Value, json};
use hypertrial_contracts::{Network, Record, RecordId};
use hypertrial_decision::{ClaimPair, PreservationHold, SupportKind, compare_preservation};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct History(pub(super) Vec<(Scope, BTreeSet<String>)>);

fn label(kind: &SupportKind) -> &'static str {
    match kind {
        SupportKind::Obligation => "obligation",
        SupportKind::Check => "check",
        SupportKind::Source => "source",
        SupportKind::Assumption => "assumption",
        SupportKind::Dependency => "dependency",
    }
}

fn reason(hold: &PreservationHold) -> Value {
    use PreservationHold::*;
    match hold {
        IdentityChanged => json!({"reason":"identity_changed"}),
        CurrentClaimMissing => json!({"reason":"claim_missing"}),
        SuccessorUnverified => json!({"reason":"successor_unverified"}),
        DependencySuccessorUnverified { claim } => {
            json!({"reason":"dependency_successor_unverified","claim":claim})
        }
        ClaimChanged { claim } => json!({"reason":"claim_changed","claim":claim}),
        SupportSetChanged {
            owner,
            kind,
            target,
        } => {
            json!({"reason":"support_set_changed","owner":owner,"kind":label(kind),"target":target})
        }
        SupportChanged { kind, target } => {
            json!({"reason":"support_changed","kind":label(kind),"target":target})
        }
    }
}

// A missing source keeps its old digest when restamped. Compare the pinned
// report as well, so restoring bytes later cannot bridge a gap in support.
fn missing(report: &Value) -> Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    if let Some(entries) = report.get("missing_sources") {
        for entry in entries.as_array().ok_or("invalid missing sources")? {
            for id in entry["claims"]
                .as_array()
                .ok_or("missing affected claims")?
            {
                ids.insert(id.as_str().ok_or("invalid affected claim")?.to_string());
            }
        }
    }
    Ok(ids)
}

impl History {
    pub(super) fn load(
        scope: &Scope,
        store: &Store,
        current: &Network,
        claims: &mut BTreeMap<String, Value>,
    ) -> Result<Self> {
        let mut child = Cow::Borrowed(current);
        let mut history = Self::default();
        let mut candidates: BTreeSet<RecordId> = child
            .records()
            .filter(|r| matches!(r, Record::Claim(_)))
            .map(|r| r.id().clone())
            .collect();
        let mut seen = BTreeSet::from([scope.revision.to_string()]);
        let mut previous = store.network_manifest(&scope.network)?.previous;
        while let Some(pin) = previous {
            if candidates.is_empty()
                || !seen.insert(pin.revision.to_string())
                || store.head(&pin.revision)? != Some(pin.network)
            {
                break;
            }
            let (parent, manifest) = store.load_network(&pin.revision)?;
            let pairs: Vec<_> = candidates
                .iter()
                .filter(|id| matches!(parent.get(id), Some(Record::Claim(_))))
                .map(|id| ClaimPair {
                    current: id.clone(),
                    previous: id.clone(),
                })
                .collect();
            if pairs.is_empty() {
                break;
            }
            let report: Value =
                serde_json::from_slice(&super::stored_report(store, &pin.revision)?)?;
            if report["network"] != pin.network.to_string()
                || report["revision"] != pin.revision.as_str()
                || report["format"] != hypertrial_orchestration::report::FORMAT
            {
                return Err("history report does not match review pins".into());
            }
            let unsupported = missing(&report)?;
            candidates.clear();
            for comparison in compare_preservation(&parent, &child, &pairs)? {
                let id = comparison.pair.current;
                if unsupported.contains(&id.to_string()) {
                    if let Some(c) = claims.get_mut(&id.to_string()) {
                        c["continuity_break"] = json!({"previous_revision":pin.revision,"current_revision":child.revision(),"reasons":[{"reason":"prior_source_support_lost"}]});
                    }
                } else if comparison.holds.is_empty() {
                    candidates.insert(id);
                } else if let Some(c) = claims.get_mut(&id.to_string()) {
                    c["continuity_break"] = json!({"previous_revision":pin.revision,"current_revision":child.revision(),"reasons":comparison.holds.iter().map(reason).collect::<Vec<_>>()});
                }
            }
            if candidates.is_empty() {
                break;
            }
            let mut prior = scope.clone();
            prior.claim_count = parent
                .records()
                .filter(|r| matches!(r, Record::Claim(_)))
                .count();
            prior.revision = pin.revision;
            prior.network = pin.network;
            history
                .0
                .push((prior, candidates.iter().map(ToString::to_string).collect()));
            child = Cow::Owned(parent);
            previous = manifest.previous;
        }
        Ok(history)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn historical_loss_names_direct_and_indirect_consumers() {
        let report = json!({"missing_sources":[{"claims":["direct","indirect"],"reason":"file_missing"},{"claims":["direct"],"reason":"content_changed"}]});
        let held = missing(&report).unwrap();
        assert_eq!(
            held,
            BTreeSet::from(["direct".to_string(), "indirect".to_string()])
        );
        assert!(missing(&json!({"missing_sources":[{}]})).is_err());
        assert!(missing(&json!({})).unwrap().is_empty());
    }
}

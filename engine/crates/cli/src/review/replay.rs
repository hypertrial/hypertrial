//! Read a bounded chronological index of stored observations. Do not derive a
//! fresh verdict from them or look up children, siblings or unrelated runs.
use super::{Result, Scope, Store, Value, json, stored_report};
use hypertrial_contracts::Digest;
use std::collections::BTreeSet;

const LIMIT: usize = 256;

fn count(report: &Value, key: &str) -> Result<Option<usize>> {
    report
        .get(key)
        .map(|v| {
            v.as_array()
                .map(Vec::len)
                .ok_or_else(|| "malformed history entry".into())
        })
        .transpose()
}

pub(super) fn history(scope: &Scope, store: &Store) -> Result<Value> {
    let mut revision = scope.revision.clone();
    let mut network = scope.network;
    let mut visited = BTreeSet::new();
    let mut entries = Vec::new();
    let older = loop {
        if !visited.insert(revision.clone()) || store.head(&revision)? != Some(network) {
            return Err("history cycle or superseded network".into());
        }
        let manifest = store.network_manifest(&network)?;
        if manifest.revision != revision {
            return Err("history revision mismatch".into());
        }
        if entries.len() == LIMIT {
            break Some(json!({"revision":revision,"network":network}));
        }
        let bytes = stored_report(store, &revision)?;
        let report: Value = serde_json::from_slice(&bytes)?;
        if report["network"] != network.to_string()
            || report["revision"] != revision.as_str()
            || report["format"] != hypertrial_orchestration::report::FORMAT
        {
            return Err("history report does not match its pins".into());
        }
        entries.push(json!({
            "revision":revision,"network":network,"snapshot":manifest.snapshot_digest,
            "report_sha256":Digest::of_bytes(&bytes),
            "findings":count(&report,"findings")?.ok_or("missing findings")?,
            "gaps":count(&report,"gaps")?.ok_or("missing gaps")?,
            "questions":count(&report,"suspected")?.ok_or("missing questions")?,
            "unchecked":count(&report,"unchecked")?,
            "missing_sources":count(&report,"missing_sources")?,
            "sources_cut_off":count(&report,"sources_cut_off")?,
            "reported_spend_usd":report["spent_usd"],
            "stopped":!report["error"].is_null(),
        }));
        let Some(previous) = manifest.previous else {
            break None;
        };
        network = previous.network;
        revision = previous.revision;
    };
    entries.reverse();
    Ok(json!({"basis":"stored_reports_only","rerun":false,"older":older,"entries":entries}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn absence_is_distinct_from_zero_or_malformed_evidence() {
        assert_eq!(count(&json!({}), "unchecked").unwrap(), None);
        assert_eq!(
            count(&json!({"unchecked":[]}), "unchecked").unwrap(),
            Some(0)
        );
        assert!(count(&json!({"unchecked":false}), "unchecked").is_err());
    }
}

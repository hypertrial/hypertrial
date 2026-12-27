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

fn review_limits(report: &Value) -> Result<(Option<usize>, bool)> {
    let new_checks = match report.get("new_checks") {
        None | Some(Value::Null) => None,
        Some(value) if value.is_object() => Some(value),
        _ => return Err("malformed new checks".into()),
    };
    let mut pairs: Vec<&Value> = Vec::new();
    let mut present = false;
    for value in [
        report.get("sources_cut_off"),
        new_checks.and_then(|v| v.get("sources_cut_off")),
    ]
    .into_iter()
    .flatten()
    {
        present = true;
        for pair in value.as_array().ok_or("malformed cutoff list")? {
            let valid = ["claims", "sources"].iter().all(|key| {
                pair.get(*key)
                    .and_then(Value::as_array)
                    .is_some_and(|items| items.len() == 2 && items.iter().all(Value::is_string))
            });
            if !valid {
                return Err("malformed cutoff pair".into());
            }
            if !pairs.contains(&pair) {
                pairs.push(pair);
            }
        }
    }
    let mut stopped = false;
    for (value, nested) in [
        (report.get("error"), false),
        (new_checks.and_then(|v| v.get("stopped")), true),
    ] {
        if let Some(value) = value.filter(|v| !v.is_null()) {
            if !value.is_object()
                || !value["stage"].is_string()
                || !value["reason"].is_string()
                || (nested && value["unfinished"].as_u64().is_none())
                || (!nested && value.get("spent").is_none())
            {
                return Err("malformed stopped notice".into());
            }
            stopped = true;
        }
    }
    Ok((present.then_some(pairs.len()), stopped))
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
        let (sources_cut_off, stopped) = review_limits(&report)?;
        entries.push(json!({
            "revision":revision,"network":network,"snapshot":manifest.snapshot_digest,
            "report_sha256":Digest::of_bytes(&bytes),
            "findings":count(&report,"findings")?.ok_or("missing findings")?,
            "gaps":count(&report,"gaps")?.ok_or("missing gaps")?,
            "questions":count(&report,"suspected")?.ok_or("missing questions")?,
            "unchecked":count(&report,"unchecked")?,
            "missing_sources":count(&report,"missing_sources")?,
            "sources_cut_off":sources_cut_off,
            "reported_spend_usd":report["spent_usd"],
            "stopped":stopped,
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

    #[test]
    fn nested_limits_and_stops_are_visible_and_duplicate_pairs_count_once() {
        let pair = json!({"claims":["a","b"],"sources":["a.md","b.md"]});
        assert_eq!(review_limits(&json!({})).unwrap(), (None, false));
        assert_eq!(
            review_limits(&json!({"sources_cut_off":[]})).unwrap(),
            (Some(0), false)
        );
        assert_eq!(review_limits(&json!({"sources_cut_off":[pair.clone()],"new_checks":{"sources_cut_off":[pair],"stopped":{"stage":"search","reason":"budget","unfinished":2}}})).unwrap(), (Some(1), true));
        assert_eq!(
            review_limits(&json!({"error":{"stage":"build","reason":"budget","spent":"1"}}))
                .unwrap(),
            (None, true)
        );
        assert!(review_limits(&json!({"new_checks":{"sources_cut_off":false}})).is_err());
        assert!(review_limits(&json!({"new_checks":{"stopped":true}})).is_err());
        assert!(review_limits(&json!({"sources_cut_off":[{}]})).is_err());
    }
}

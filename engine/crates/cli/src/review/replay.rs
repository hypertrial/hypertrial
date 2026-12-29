//! Read a bounded chronological index of stored observations. Do not derive a
//! fresh verdict from them or look up children, siblings or unrelated runs.
use super::{Result, Scope, Store, Value, json, stored_report};
use hypertrial_contracts::Digest;
use std::collections::{BTreeMap, BTreeSet};

#[path = "observations.rs"]
mod observations;

const LIMIT: usize = 256;

const MAX_PROJECTED_TEST_ROWS: usize = 65_536;
const MAX_PROJECTED_TEST_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct TestBudget {
    rows: usize,
    bytes: usize,
}

impl TestBudget {
    fn include(&mut self, onboarding: &Value) -> Result<()> {
        let tests = onboarding["existing_tests"]["tests"]
            .as_array()
            .ok_or("missing tests")?;
        let claims = match onboarding.get("claims") {
            None => 1,
            Some(value) => value
                .as_object()
                .filter(|items| (2..=16).contains(&items.len()))
                .ok_or("invalid claim count")?
                .len(),
        };
        let rows = tests
            .len()
            .checked_mul(claims)
            .ok_or("test row budget overflow")?;
        let bytes = serde_json::to_vec(tests)?
            .len()
            .checked_mul(claims)
            .ok_or("test byte budget overflow")?;
        self.rows = self
            .rows
            .checked_add(rows)
            .ok_or("test row budget overflow")?;
        self.bytes = self
            .bytes
            .checked_add(bytes)
            .ok_or("test byte budget overflow")?;
        if self.rows > MAX_PROJECTED_TEST_ROWS || self.bytes > MAX_PROJECTED_TEST_BYTES {
            return Err("test history exceeds the projection limit".into());
        }
        Ok(())
    }
}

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
    let mut observed = Vec::new();
    let mut budget = TestBudget::default();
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
        if let Some(onboarding) = report.get("onboarding") {
            budget.include(onboarding)?;
        }
        let observation = observations::read_all(scope, store, &revision, &report)?;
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
        observed.push(observation);
        let Some(previous) = manifest.previous else {
            break None;
        };
        network = previous.network;
        revision = previous.revision;
    };
    entries.reverse();
    observed.reverse();
    let repo = if scope.repo {
        Some(hypertrial_repository::Repository::open(&scope.source)?)
    } else {
        None
    };
    let mut prior = BTreeMap::new();
    let mut prior_revision = None;
    for (entry, next) in entries.iter_mut().zip(observed) {
        if let Some(items) = next {
            let revision = hypertrial_contracts::Revision::new(
                entry["revision"].as_str().ok_or("missing revision")?,
            )?;
            let adjacent = match (&repo, &prior_revision) {
                (Some(repo), Some(previous)) => repo.parents(&revision)?.first() == Some(previous),
                _ => false,
            };
            let mut next_prior = BTreeMap::new();
            let mut projected = serde_json::Map::new();
            for (id, mut item) in items {
                observations::compare(prior.get(&id), &mut item, adjacent);
                let difference = item.value["difference"].clone();
                let value = std::mem::replace(&mut item.value, json!({"difference":difference}));
                projected.insert(id.clone(), value);
                next_prior.insert(id, item);
            }
            if projected.len() == 1 && projected.contains_key("draft-claim") {
                entry["observation"] = projected["draft-claim"].clone();
            } else {
                entry["observations"] = Value::Object(projected);
            }
            prior = next_prior;
            prior_revision = Some(revision);
        } else {
            prior.clear();
            prior_revision = None;
        }
    }
    Ok(json!({"basis":"stored_reports_only","rerun":false,"older":older,"entries":entries}))
}

// The summary and history APIs share the same validated projection.
pub(super) fn observation_history(scope: &Scope, store: &Store) -> Result<Value> {
    project_observations(&history(scope, store)?)
}

pub(super) fn observation_histories(scope: &Scope, store: &Store) -> Result<Value> {
    project_multi(&history(scope, store)?)
}

fn project_multi(history: &Value) -> Result<Value> {
    if !history["older"].is_null() {
        return Err("observation history exceeds the review limit".into());
    }
    let rows = history["entries"]
        .as_array()
        .filter(|v| !v.is_empty())
        .ok_or("missing history")?;
    let mut histories: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (index, entry) in rows.iter().enumerate() {
        let observations = entry["observations"]
            .as_object()
            .filter(|m| !m.is_empty())
            .ok_or("history entry has no verified observations")?;
        let revision = entry["revision"].as_str().ok_or("missing revision")?;
        let network = entry["network"].as_str().ok_or("missing network")?;
        if index > 0
            && (observations.len() != histories.len()
                || observations.keys().any(|id| !histories.contains_key(id)))
        {
            return Err("claim history differs across revisions".into());
        }
        for (id, observation) in observations {
            if !observation.is_object() {
                return Err("invalid observation".into());
            }
            histories
                .entry(id.clone())
                .or_default()
                .push(json!({"revision":revision,"network":network,"observation":observation}));
        }
    }
    Ok(json!(histories))
}

fn project_observations(history: &Value) -> Result<Value> {
    if !history["older"].is_null() {
        return Err("observation history exceeds the review limit".into());
    }
    let rows = history["entries"].as_array().ok_or("missing history")?;
    let observations: Result<Vec<_>> = rows
        .iter()
        .map(|entry| {
            let observation = entry
                .get("observation")
                .filter(|value| value.is_object())
                .ok_or("history entry has no verified onboarding observation")?;
            let revision = entry["revision"].as_str().ok_or("missing revision")?;
            let network = entry["network"].as_str().ok_or("missing network")?;
            Ok(json!({"revision":revision,"network":network,"observation":observation}))
        })
        .collect();
    Ok(json!(observations?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_budget_is_cumulative_and_counts_every_claim() {
        let mut budget = TestBudget::default();
        let row = json!({"id":"test", "outcome":"passed"});
        let onboarding =
            json!({"existing_tests":{"tests":vec![row;4096]}, "claims":{"a":{},"b":{}}});
        for _ in 0..8 {
            budget.include(&onboarding).unwrap();
        }
        assert!(budget.include(&onboarding).is_err());
        let mut bytes = TestBudget::default();
        let huge = json!({"existing_tests":{"tests":[{"id":"a".repeat(1024),"outcome":"passed"}]}, "claims":{"a":{},"b":{}}});
        bytes.bytes = MAX_PROJECTED_TEST_BYTES - 1;
        assert!(bytes.include(&huge).is_err());
        let mut overflow = TestBudget {
            rows: usize::MAX,
            bytes: 0,
        };
        assert!(overflow.include(&huge).is_err());
    }

    #[test]
    fn observation_projection_holds_on_missing_or_truncated_history() {
        let row = json!({"revision":"r","network":"n","observation":{"outcome":"passed"}});
        assert_eq!(
            project_observations(&json!({"older":null,"entries":[row.clone()]})).unwrap(),
            json!([row])
        );
        assert!(
            project_observations(&json!({"older":{"revision":"earlier"},"entries":[row.clone()]}))
                .is_err()
        );
        assert!(
            project_observations(
                &json!({"older":null,"entries":[row,{"revision":"later","network":"n"}]})
            )
            .is_err()
        );
    }

    #[test]
    fn multiple_histories_require_the_same_claims_in_every_revision() {
        let a = json!({"revision":"a","network":"n1","observations":{
            "draft-1-claim":{"outcome":"passed"},"draft-2-claim":{"outcome":"failed"}}});
        let b = json!({"revision":"b","network":"n2","observations":{
            "draft-1-claim":{"outcome":"passed"},"draft-2-claim":{"outcome":"passed"}}});
        let projected =
            project_multi(&json!({"older":null,"entries":[a.clone(),b.clone()]})).unwrap();
        assert_eq!(projected["draft-1-claim"][0]["revision"], "a");
        assert_eq!(
            projected["draft-2-claim"][0]["observation"]["outcome"],
            "failed"
        );
        assert_eq!(
            projected["draft-2-claim"][1]["observation"]["outcome"],
            "passed"
        );
        let mut missing = b.clone();
        missing["observations"]
            .as_object_mut()
            .unwrap()
            .remove("draft-2-claim");
        assert!(project_multi(&json!({"older":null,"entries":[a.clone(),missing]})).is_err());
        let mut extra = b.clone();
        extra["observations"]["draft-3-claim"] = json!({});
        assert!(project_multi(&json!({"older":null,"entries":[a.clone(),extra]})).is_err());
        assert!(
            project_multi(&json!({"older":{"revision":"prior"},"entries":[a.clone(),b.clone()]}))
                .is_err()
        );
        assert!(
            project_multi(&json!({"older":null,"entries":[a,{"revision":"b","network":"n2"}]}))
                .is_err()
        );
    }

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

//! Project a validated network into the two directions used during review.
//! A predecessor ID must never be followed into this revision as a local endpoint.
mod trust;
use super::{Result, Value, json};
use hypertrial_contracts::{Network, Record};
use hypertrial_decision::{Corroboration, corroborate_built};
use hypertrial_repository::{Python, Resolution, Snapshot, SymbolIndex};
use std::collections::{BTreeMap, BTreeSet};

type Links = BTreeMap<String, BTreeSet<String>>;

#[derive(Default)]
pub(super) struct Review {
    pub(super) history: super::lineage::History,
    pub(super) report: Value,
    pub(super) previous: Option<Value>,
    pub(super) claims: BTreeMap<String, Value>,
    pub(super) holds: BTreeSet<String>,
    records: BTreeMap<String, Value>,
    support: Links,
    dependents: Links,
    citations: BTreeMap<String, String>,
}

fn closure(index: &Links, start: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![start];
    while let Some(next) = stack.pop() {
        if seen.insert(next.to_string())
            && let Some(children) = index.get(next)
        {
            stack.extend(children.iter().map(String::as_str));
        }
    }
    seen
}

impl Review {
    pub(super) fn read(network: &Network, snapshot: &Snapshot, report: Value) -> Result<Self> {
        let mut view = Self {
            report,
            ..Self::default()
        };
        // Verify the stored status using the same evidence rule as a check. A
        // digest alone cannot establish that every obligation actually passed.
        let index = SymbolIndex::build(snapshot, &[&Python])?;
        let mut resolving = BTreeSet::new();
        let mut invalid = BTreeSet::new();
        for record in network.records() {
            let id = record.id().to_string();
            let value = serde_json::to_value(record)?;
            match record {
                Record::Claim(c) => {
                    if matches!(index.resolve(c.subject()), Resolution::Defined(_)) {
                        resolving.insert(c.subject().clone());
                    }
                    view.claims.insert(id.clone(), value.clone());
                }
                Record::Source(source) => {
                    match snapshot.read_source(source.path.as_str(), Some(source.lines)) {
                        Ok(s) if s.content_digest == source.content_digest => {
                            view.citations.insert(id.clone(), s.text);
                        }
                        _ => {
                            invalid.insert(id.clone());
                        }
                    }
                }
                Record::Result(r)
                    if !r.counts_as_evidence()
                        || r.outcome != hypertrial_contracts::RunOutcome::Passed =>
                {
                    invalid.insert(id.clone());
                }
                _ => {}
            }
            if let Some(ends) = record.endpoints() {
                let (from, to) = match record {
                    Record::Discharges(_) | Record::Evidences(_) => (ends.to, ends.from),
                    _ => (ends.from, ends.to),
                };
                view.support
                    .entry(from.to_string())
                    .or_default()
                    .insert(id.clone());
                if !matches!(record, Record::Succeeds(_)) {
                    view.support
                        .entry(id.clone())
                        .or_default()
                        .insert(to.to_string());
                }
                if matches!(record, Record::DependsOn(_)) {
                    view.dependents
                        .entry(to.to_string())
                        .or_default()
                        .insert(from.to_string());
                }
            }
            view.records.insert(id, value);
        }
        let eligible: BTreeSet<_> = if view.claims.is_empty() {
            BTreeSet::new()
        } else {
            corroborate_built(network, network, &resolving, true)?
                .into_iter()
                .filter_map(|(id, outcome)| {
                    matches!(outcome, Corroboration::Moved(_)).then(|| id.to_string())
                })
                .collect()
        };
        // A green result on a consumer cannot stand in for a missing result
        // on one of its premises. Check every premise before taking closure.
        for (id, claim) in &view.claims {
            // Require the claim's own citation. A dependency's quote cannot
            // independently establish what was intended for this claim.
            let direct_citation = view.support.get(id).into_iter().flatten().any(|edge| {
                view.records[edge]["type"] == "cites"
                    && view
                        .support
                        .get(edge)
                        .into_iter()
                        .flatten()
                        .any(|k| view.citations.contains_key(k))
            });
            if !eligible.contains(id) || claim["status"] != "corroborated" || !direct_citation {
                invalid.insert(id.clone());
            }
        }
        for (id, claim) in &mut view.claims {
            let ids = closure(&view.support, id);
            let gaps: Vec<_> = ids.intersection(&invalid).collect();
            claim["approval_ready"] = json!(gaps.is_empty());
            claim["unqualified_records"] = json!(gaps);
            claim["evidence_count"] = json!(
                ids.iter()
                    .filter(|k| view.records[*k]["type"] == "result")
                    .count()
            );
        }
        let report = &view.report;
        let updates = &report["new_checks"];
        if !report["error"].is_null() || !updates["stopped"].is_null() {
            view.holds.insert("incomplete_update".into());
        }
        if report["environment"].is_null() {
            view.holds.insert("missing_environment".into());
        }
        for key in [
            "unchecked",
            "missing_sources",
            "sources_cut_off",
            "malformed",
            "no_diff",
            "inexpressible",
            "dropped",
            "not_asked",
            "not_filled",
            "sources_not_judged",
        ] {
            if [report, updates].iter().any(|v| {
                v[key].as_array().is_some_and(|a| !a.is_empty()) || v[key].as_u64().unwrap_or(0) > 0
            }) {
                view.holds.insert(key.into());
            }
        }
        Ok(view)
    }

    // Exact, complete sentence in the direct citation. A quote on an
    // assumption or dependency never qualifies the referring claim.
    pub(super) fn direct_quote(&self, id: &str) -> Option<Value> {
        let claim = self.claims.get(id)?;
        if claim["basis"] != "stated" {
            return None;
        }
        let sentence = claim["sentence"].as_str()?;
        if sentence.is_empty() {
            return None;
        }
        for edge in self.support.get(id)? {
            let r = self.records.get(edge)?;
            if r["type"] != "cites" {
                continue;
            }
            let key = r["to"].as_str()?;
            let source = self.records.get(key)?;
            let path = source["path"].as_str()?;
            let documentation = path.ends_with(".md") || path.ends_with(".rst") || path == "README";
            if documentation
                && source["role"] == "doc"
                && self
                    .citations
                    .get(key)
                    .is_some_and(|text| text.trim() == sentence)
            {
                return Some(
                    json!({"statement":claim["statement"],"quoted_sentence":sentence,"source":source}),
                );
            }
        }
        None
    }

    pub(super) fn impact(&self, id: &str) -> BTreeSet<String> {
        closure(&self.dependents, id)
    }

    pub(super) fn evidence(&self, id: &str) -> Value {
        let ids = closure(&self.support, id);
        let records: BTreeMap<_, _> = ids
            .iter()
            .filter_map(|k| self.records.get(k).map(|v| (k, v)))
            .collect();
        let citations: BTreeMap<_, _> = ids
            .iter()
            .filter_map(|k| self.citations.get(k).map(|v| (k, v)))
            .collect();
        json!({"claim":self.claims[id],"records":records,"cited_text":citations})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delegation_requires_the_whole_direct_documentation_quote() {
        let mut view = Review::default();
        let rows: Vec<Value> = serde_json::from_str(include_str!(
            "../../../contracts/tests/fixtures/waiting_queue.json"
        ))
        .unwrap();
        let claim = Record::from_value(&rows[0]).unwrap();
        let mut mismatch = serde_json::to_value(&claim).unwrap();
        mismatch["statement"]["guarantee"] = json!("unrelated meaning");
        assert!(Record::from_value(&mismatch).is_err());
        let sentence = rows[0]["sentence"].as_str().unwrap();
        view.claims
            .insert("c".into(), serde_json::to_value(&claim).unwrap());
        view.records
            .insert("edge".into(), json!({"type":"cites","to":"s"}));
        view.records
            .insert("s".into(), json!({"role":"doc","path":"docs/queue.md"}));
        view.citations.insert("s".into(), format!("{sentence}\n"));
        assert!(view.direct_quote("c").is_none());
        view.support
            .insert("c".into(), BTreeSet::from(["edge".into()]));
        assert!(view.direct_quote("c").is_some());
        view.claims.get_mut("c").unwrap()["basis"] = json!("inferred");
        assert!(view.direct_quote("c").is_none());
        view.claims.get_mut("c").unwrap()["basis"] = json!("stated");
        view.records.get_mut("s").unwrap()["role"] = json!("code");
        assert!(view.direct_quote("c").is_none());
        view.records.get_mut("s").unwrap()["role"] = json!("doc");
        view.citations
            .insert("s".into(), format!("Obsolete: {sentence}"));
        assert!(view.direct_quote("c").is_none());
    }

    #[test]
    fn impact_includes_shared_transitive_dependents_once() {
        let mut g = Links::new();
        for (a, b) in [
            ("root", "a"),
            ("root", "b"),
            ("a", "both"),
            ("b", "both"),
            ("other", "c"),
        ] {
            g.entry(a.into()).or_default().insert(b.into());
        }
        assert_eq!(
            closure(&g, "root").into_iter().collect::<Vec<_>>(),
            ["a", "b", "both", "root"]
        );
    }
}

#[cfg(test)]
mod qualifications {
    use super::*;
    use std::fs;
    const CLAIM: &str = "claim-full-rejects";

    #[test]
    fn a_stored_status_cannot_replace_checks_or_source_support() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("source");
        fs::create_dir_all(dir.join("docs")).unwrap();
        fs::create_dir_all(dir.join("waiting_queue")).unwrap();
        fs::write(
            dir.join("waiting_queue/__init__.py"),
            "class WaitingQueue:\n    def enqueue(self,item): pass\n",
        )
        .unwrap();
        fs::write(
            dir.join("waiting_queue/waiting_queue.py"),
            "# test\n".repeat(30),
        )
        .unwrap();
        fs::write(dir.join("docs/spec.md"), "Line\n".repeat(6)).unwrap();
        let snapshot = Snapshot::copy_directory(&dir, &temp.path().join("copy")).unwrap();
        let mut records: Vec<Value> = serde_json::from_str(include_str!(
            "../../../contracts/tests/fixtures/waiting_queue.json"
        ))
        .unwrap();
        for r in &mut records {
            if r["id"] == CLAIM {
                r["status"] = json!("corroborated");
            }
            if r["type"] == "source" {
                let source = snapshot
                    .read_source(r["path"].as_str().unwrap(), None)
                    .unwrap();
                r["content_digest"] = json!(source.content_digest);
            }
        }
        let eligible = |rows: &[Value]| {
            let network = Network::new(
                rows.iter()
                    .map(|v| Record::from_value(v).unwrap())
                    .collect(),
            )
            .unwrap();
            Review::read(&network, &snapshot, json!({"environment":{}}))
                .unwrap()
                .claims[CLAIM]["approval_ready"]
                == true
        };
        // The dependency cites code but has no obligation or qualifying result.
        assert!(!eligible(&records));
        records.retain(|r| r["type"] != "depends_on");
        assert!(eligible(&records));
        let mut unqualified = records.clone();
        unqualified
            .iter_mut()
            .find(|v| v["type"] == "result")
            .unwrap()["witness_reached"] = json!(false);
        assert!(!eligible(&unqualified));
        let mut stale = records.clone();
        stale
            .iter_mut()
            .find(|v| v["id"] == "source-spec-capacity")
            .unwrap()["content_digest"] = json!("0".repeat(64));
        assert!(!eligible(&stale));
        let mut extra = records
            .iter()
            .find(|v| v["type"] == "obligation")
            .unwrap()
            .clone();
        extra["id"] = json!("obligation-extra");
        let mut edge = records
            .iter()
            .find(|v| v["id"] == "edge-full-derives-size")
            .unwrap()
            .clone();
        edge["id"] = json!("derives-extra");
        edge["to"] = extra["id"].clone();
        records.extend([extra, edge]);
        assert!(!eligible(&records));
    }
}

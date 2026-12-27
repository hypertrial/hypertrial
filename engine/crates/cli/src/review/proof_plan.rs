//! Advisory selection against an already verified review. Nothing is dispatched.
use super::{Result, Value, graph::Review, json};
use hypertrial_contracts::Cost;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    revision: String,
    network: String,
    threshold_usd: String,
    budget_usd: String,
    estimates: Vec<Estimate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Estimate {
    claim: String,
    high_risk: bool,
    expected_usd: Option<String>,
}

pub(super) fn plan(policy: &Policy, view: &Review, revision: &str, network: &str) -> Result<Value> {
    if policy.revision != revision || policy.network != network {
        return Err("stale proof estimates".into());
    }
    let threshold = Cost::parse(&policy.threshold_usd)?;
    let budget = Cost::parse(&policy.budget_usd)?;
    let mut remaining = budget.micro_dollars();
    let mut estimates = BTreeMap::new();
    for row in &policy.estimates {
        let price = row.expected_usd.as_deref().map(Cost::parse).transpose()?;
        if !view.claims.contains_key(&row.claim)
            || estimates
                .insert(&row.claim, (row.high_risk, price))
                .is_some()
        {
            return Err("unknown or duplicate proof estimate".into());
        }
    }
    let mut queue = Vec::new();
    let mut held = BTreeMap::new();
    for (id, claim) in &view.claims {
        let reason = if !view.holds.is_empty() {
            "review_incomplete"
        } else if claim["approval_ready"] != true
            || claim["status"] != "corroborated"
            || claim["unqualified_records"]
                .as_array()
                .is_none_or(|v| !v.is_empty())
            || claim["evidence_count"].as_u64().unwrap_or(0) == 0
        {
            "insufficient_evidence"
        } else if let Some(&(high, Some(price))) = estimates.get(id) {
            if high || price < threshold {
                queue.push((!high, price, id));
                continue;
            }
            "at_or_above_threshold"
        } else {
            "price_unknown"
        };
        held.insert(id, reason);
    }
    queue.sort_unstable();
    let mut selected = Vec::new();
    for (ordinary, price, id) in queue {
        if let Some(next) = remaining.checked_sub(price.micro_dollars()) {
            remaining = next;
            selected.push(json!({"claim":id,"high_risk":!ordinary,"expected_usd":price}));
        } else {
            held.insert(id, "over_budget");
        }
    }
    Ok(json!({
        "basis":"caller_estimates_only", "threshold_usd":threshold, "budget_usd":budget,
        "selected":selected, "held":held,
        "estimated_total_usd":Cost::from_micro_dollars(budget.micro_dollars()-remaining),
        "remaining_usd":Cost::from_micro_dollars(remaining),
        "authorized_to_execute":false, "reserved_usd":"0.000000", "proofs_run":0
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (Policy, Review) {
        let policy = serde_json::from_value(json!({
            "revision":"r","network":"n","threshold_usd":"0.000003","budget_usd":"0.000005",
            "estimates":[
                {"claim":"z","high_risk":true,"expected_usd":"0.000004"},
                {"claim":"b","high_risk":false,"expected_usd":"0.000001"},
                {"claim":"a","high_risk":false,"expected_usd":"0.000001"},
                {"claim":"c","high_risk":false,"expected_usd":"0.000003"},
                {"claim":"d","high_risk":true,"expected_usd":null},
                {"claim":"e","high_risk":false,"expected_usd":"0.000000"}
            ]
        }))
        .unwrap();
        let mut view = Review::default();
        for id in ["a", "b", "c", "d", "e", "f", "z"] {
            view.claims.insert(
                id.to_string(),
                json!({"status":"corroborated","approval_ready":true,
                "unqualified_records":[],"evidence_count":1}),
            );
        }
        (policy, view)
    }

    #[test]
    fn risk_beats_price_but_never_the_cap() {
        let (mut p, v) = sample();
        let r = plan(&p, &v, "r", "n").unwrap();
        assert_eq!(
            r["selected"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["claim"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["z", "e", "a"]
        );
        assert_eq!(
            r["held"],
            json!({"b":"over_budget","c":"at_or_above_threshold","d":"price_unknown","f":"price_unknown"})
        );
        assert_eq!(r["estimated_total_usd"], "0.000005");
        assert_eq!(r["remaining_usd"], "0.000000");
        p.estimates.reverse();
        assert_eq!(plan(&p, &v, "r", "n").unwrap(), r);
        p.budget_usd = "0.000000".into();
        let r = plan(&p, &v, "r", "n").unwrap();
        assert_eq!(r["held"]["z"], "over_budget");
        assert_eq!(r["selected"].as_array().unwrap().len(), 1);
        assert_eq!(r["selected"][0]["claim"], "e");
        assert_eq!(r["authorized_to_execute"], false);
        assert_eq!(r["reserved_usd"], "0.000000");
    }

    #[test]
    fn price_never_overrides_a_hold() {
        let (p, mut v) = sample();
        v.claims.get_mut("e").unwrap()["unqualified_records"] = json!(["lost"]);
        assert_eq!(
            plan(&p, &v, "r", "n").unwrap()["held"]["e"],
            "insufficient_evidence"
        );
        v.holds.insert("missing_sources".into());
        let r = plan(&p, &v, "r", "n").unwrap();
        assert_eq!(r["selected"], json!([]));
        assert_eq!(r["held"].as_object().unwrap().len(), v.claims.len());
    }

    #[test]
    fn stale_malformed_unknown_and_duplicate_inputs_stop_the_plan() {
        let (mut p, v) = sample();
        assert!(plan(&p, &v, "x", "n").is_err());
        assert!(plan(&p, &v, "r", "x").is_err());
        p.estimates[0].expected_usd = Some("1e-3".into());
        assert!(plan(&p, &v, "r", "n").is_err());
        p.estimates[0].expected_usd = None;
        for id in ["missing", "a"] {
            p.estimates[0].claim = id.into();
            assert!(plan(&p, &v, "r", "n").is_err());
        }
    }
}

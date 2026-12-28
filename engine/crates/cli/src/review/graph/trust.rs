//! Correspondence requires its own evidence. A successful trace on the
//! implementation cannot establish even one edge of the formal model path.
use super::{BTreeMap, Review, Value, closure, json};

impl Review {
    pub(crate) fn trust(&self, claims: &Value) -> Value {
        let mut base = BTreeMap::<String, Value>::new();
        let mut paths = BTreeMap::new();
        for (id, claim) in claims.as_object().into_iter().flatten() {
            let personal = claim["personal_approval"] == true;
            let recorded = claim["recorded_approval"] == true;
            let mut dependencies = Vec::new();
            let mut observations = Vec::new();
            let mut pin = |key: String, kind: &str, record: &Value| {
                let node = base.entry(key.clone()).or_insert_with(
                    || json!({"kind":kind,"record":record,"claims":[],"personally_approved":[],"suspended_approvals":[]}),
                );
                node["claims"]
                    .as_array_mut()
                    .expect("constructed array")
                    .push(json!(id));
                if personal {
                    node["personally_approved"]
                        .as_array_mut()
                        .expect("constructed array")
                        .push(json!(id));
                }
                if recorded && !personal {
                    node["suspended_approvals"]
                        .as_array_mut()
                        .expect("constructed array")
                        .push(json!(id));
                }
                dependencies.push(key);
            };
            for rid in closure(&self.support, id) {
                let Some(r) = self.records.get(&rid) else {
                    continue;
                };
                match r["type"].as_str() {
                    Some(kind @ ("assumption" | "source" | "check" | "obligation")) => {
                        pin(format!("record/{rid}"), kind, r);
                    }
                    Some("result") => observations.push(json!({
                        "id":rid, "artifact":r["artifact"], "method":r["method"],
                        "coverage":r["coverage"], "correspondence":r["correspondence"],
                        "outcome":r["outcome"], "revision":r["revision"],
                        "control":r["control_outcome"], "witness":r["witness_reached"],
                        "log_digest":r["log_digest"], "freshness":"unassessed"
                    })),
                    _ => {}
                }
            }
            if !observations.is_empty() {
                for k in ["harness_sha256", "image_id"] {
                    if let Some(value) = self.report["environment"][k].as_str() {
                        pin(format!("{k}/{value}"), k, &json!(value));
                    }
                }
            }
            // This receipt covers only the onboarding trace for the pinned
            // draft. Never attribute it to another claim or a later revision.
            let receipt = &self.report["onboarding"]["receipt"];
            let pins = &receipt["pins"];
            if id == "draft-claim"
                && claim["provenance"] == "agent_draft"
                && claim["revision"].is_string()
                && claim["revision"] == pins["revision"]
                && receipt["format"] == "hypertrial-observation/1"
                && observations.iter().any(|r| r["id"] == "draft-result")
            {
                for key in [
                    "adapter_interface",
                    "dependency_lock",
                    "runner_configuration",
                    "source",
                ] {
                    if let Some(value) = pins[key]
                        .as_str()
                        .filter(|v| hypertrial_contracts::Digest::from_hex(v).is_ok())
                    {
                        pin(format!("trace/{key}/{value}"), key, &json!(value));
                    }
                }
            }
            let (links, first) = refinement(personal, &claim["approval_origin"]);
            paths.insert(id,json!({"links":links,"first_unestablished":first,"dependencies":dependencies,"observations":observations,"unqualified_records":claim["unqualified_records"],"holds":self.holds}));
        }
        json!({"format":"hypertrial-trust/1","scope":"reviewed_revision","paths":paths,"trusted_base":base})
    }
}

fn refinement(personal: bool, origin: &Value) -> (Vec<Value>, &'static str) {
    let approved = personal && origin.is_string();
    let mut links = vec![
        json!({"from":"intent","to":"claim","status":if approved{"personally_approved"}else{"unconfirmed"},"approval_revision":origin,"missing_evidence":if approved {None} else {Some("A current personal approval of this claim is required.")}}),
    ];
    for (a, b, missing) in [
        (
            "claim",
            "model",
            "The owner must accept the model and the interpretation of this claim.",
        ),
        (
            "model",
            "source",
            "The mapping must connect model transitions to this exact source and harness.",
        ),
        (
            "source",
            "executable",
            "Build provenance must connect this source and toolchain to the executable digest.",
        ),
        (
            "executable",
            "deployment",
            "Deployment evidence must identify the installed executable and environment.",
        ),
    ] {
        links.push(
            json!({"from":a,"to":b,"status":"unverified","evidence":[],"missing_evidence":missing}),
        );
    }
    (
        links,
        if approved {
            "claim_to_model"
        } else {
            "intent_to_claim"
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_dependent_claims_and_prior_decisions_appear_under_a_pin() {
        let mut view = Review::default();
        for (claim, check) in [("a", "left"), ("b", "right"), ("c", "left")] {
            view.support
                .entry(claim.into())
                .or_default()
                .insert(check.into());
            view.records
                .insert(check.into(), json!({"type":"check","id":check}));
        }
        let graph = view.trust(&json!({
            "a":{"recorded_approval":true,"personal_approval":false},
            "b":{"recorded_approval":true,"personal_approval":true,"approval_origin":"rev"},
            "c":{"recorded_approval":false,"personal_approval":false}
        }));
        let affected = &graph["trusted_base"]["record/left"];
        assert_eq!(affected["claims"], json!(["a", "c"]));
        assert_eq!(affected["suspended_approvals"], json!(["a"]));
        assert_eq!(affected["personally_approved"], json!([]));
        assert_eq!(
            graph["trusted_base"]["record/right"]["personally_approved"],
            json!(["b"])
        );
        assert!(graph["paths"]["b"]["links"][0]["missing_evidence"].is_null());
        for link in graph["paths"]["a"]["links"].as_array().unwrap() {
            assert!(link["missing_evidence"].is_string());
        }
    }

    #[test]
    fn a_passing_source_sample_never_proves_deployment() {
        let mut view = Review {
            report: json!({"environment":{"image_id":"pin","harness_sha256":"digest"}}),
            ..Review::default()
        };
        for claim in ["c", "d"] {
            view.support.insert(
                claim.into(),
                ["a".to_owned(), "r".to_owned()].into_iter().collect(),
            );
        }
        view.records
            .insert("a".into(), json!({"type":"assumption","id":"a"}));
        view.records.insert(
            "r".into(),
            json!({"type":"result","id":"r","artifact":"source","outcome":"passed"}),
        );
        let graph=view.trust(&json!({"c":{"personal_approval":true,"approval_origin":"rev"},"d":{"personal_approval":false}}));
        assert_eq!(graph["paths"]["c"]["first_unestablished"], "claim_to_model");
        assert_eq!(
            graph["paths"]["d"]["first_unestablished"],
            "intent_to_claim"
        );
        assert_eq!(graph["paths"]["c"]["links"][4]["status"], "unverified");
        assert_eq!(graph["paths"]["c"]["observations"][0]["artifact"], "source");
        assert_eq!(
            graph["trusted_base"]["record/a"]["claims"],
            json!(["c", "d"])
        );
        assert_eq!(
            graph["trusted_base"]["image_id/pin"]["personally_approved"],
            json!(["c"])
        );
    }
}

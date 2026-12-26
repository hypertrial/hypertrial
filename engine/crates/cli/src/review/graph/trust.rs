//! Correspondence requires its own evidence. A successful trace on the
//! implementation cannot establish even one edge of the formal model path.
use super::{BTreeMap, Review, Value, closure, json};

impl Review {
    pub(crate) fn trust(&self, claims: &Value) -> Value {
        let mut base = BTreeMap::<String, Value>::new();
        let mut paths = BTreeMap::new();
        for (id, claim) in claims.as_object().into_iter().flatten() {
            let personal = claim["personal_approval"] == true;
            let mut dependencies = Vec::new();
            let mut observations = Vec::new();
            let mut pin = |key: String, kind: &str, record: &Value| {
                let node = base.entry(key.clone()).or_insert_with(
                    || json!({"kind":kind,"record":record,"claims":[],"personally_approved":[]}),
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
                dependencies.push(key);
            };
            for rid in closure(&self.support, id) {
                let Some(r) = self.records.get(&rid) else {
                    continue;
                };
                match r["type"].as_str(){
                    Some("assumption"|"source")=>pin(format!("record/{rid}"),r["type"].as_str().unwrap(),r),
                    Some("result")=>observations.push(json!({"id":rid,"artifact":r["artifact"],"method":r["method"],"coverage":r["coverage"],"correspondence":r["correspondence"],"outcome":r["outcome"],"revision":r["revision"],"control":r["control_outcome"],"witness":r["witness_reached"],"log_digest":r["log_digest"]})),
                    _=>{}
                }
            }
            if !observations.is_empty() {
                for k in ["harness_sha256", "image_id"] {
                    if let Some(value) = self.report["environment"][k].as_str() {
                        pin(format!("{k}/{value}"), k, &json!(value));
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
        json!({"from":"intent","to":"claim","status":if approved{"personally_approved"}else{"unconfirmed"},"approval_revision":origin}),
    ];
    for (a, b) in [
        ("claim", "model"),
        ("model", "source"),
        ("source", "executable"),
        ("executable", "deployment"),
    ] {
        links.push(json!({"from":a,"to":b,"status":"unverified","evidence":[]}));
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

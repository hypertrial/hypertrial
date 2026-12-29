//! Projections for the read-only explorer. Dependencies come from validated edges.
use super::{Result, Scope, Value, graph, json};
use hypertrial_contracts::{Network, Record};

pub(super) fn stored(scope: &Scope, review: &graph::Review) -> Value {
    let name = scope
        .source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&scope.target);
    // Observation history currently describes the single onboarding claim.
    let observation_claim = (review.report.get("onboarding").is_some()
        && review.claims.len() == 1
        && review.claims.contains_key("draft-claim"))
    .then_some("draft-claim");
    json!({"source":"stored", "name":name, "dependencies":review.dependencies(), "observation_claim":observation_claim})
}

fn illustrative() -> Result<Value> {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../examples/python-queue/illustrative-network.json"
    ))?;
    let rows = fixture["records"]
        .as_array()
        .ok_or("missing illustrative network")?;
    let network = Network::new(
        rows.iter()
            .map(Record::from_value)
            .collect::<std::result::Result<Vec<_>, _>>()?,
    )?;
    let titles = fixture["titles"]
        .as_object()
        .ok_or("missing illustrative titles")?;
    let focus = fixture["focus"]
        .as_str()
        .ok_or("missing illustrative focus")?;
    let mut claims = Vec::new();
    let mut dependencies = Vec::new();
    for record in network.records() {
        match record {
            Record::Claim(claim) => {
                let id = claim.common.id.as_str();
                let title = titles
                    .get(id)
                    .and_then(Value::as_str)
                    .ok_or("missing illustrative title")?;
                claims.push(json!({"id":id,"title":title,"subject":claim.subject(),"condition":claim.statement().condition,"guarantee":claim.statement().guarantee}));
            }
            Record::DependsOn(edge) => {
                dependencies.push(json!({"prerequisite":edge.to.id(),"dependent":edge.from.id()}))
            }
            _ => return Err("unsupported illustrative record".into()),
        }
    }
    if !claims.iter().any(|c| c["id"] == focus) || titles.len() != claims.len() {
        return Err("illustrative focus or titles invalid".into());
    }
    Ok(json!({"focus":focus, "claims":claims, "dependencies":dependencies}))
}

pub(super) fn recording(recording: &mut Value) -> Result<()> {
    let walkthrough: Value = serde_json::from_str(include_str!(
        "../../../../examples/python-queue/walkthrough.json"
    ))?;
    recording_with(recording, &walkthrough)
}

fn recording_with(recording: &mut Value, walkthrough: &Value) -> Result<()> {
    super::server::check_recording(recording, walkthrough)?;
    let rows = recording["get_evidence"]["data"]["records"]
        .as_object()
        .ok_or("missing recorded evidence")?;
    let network = Network::new(
        rows.values()
            .map(Record::from_value)
            .collect::<std::result::Result<Vec<_>, _>>()?,
    )?;
    let claims = recording["get_guarantees"]["data"]["claims"]
        .as_object()
        .ok_or("missing recorded claims")?;
    if claims.len() != 1
        || !claims.contains_key("draft-claim")
        || network
            .records()
            .filter(|r| matches!(r, Record::Claim(_)))
            .count()
            != 1
        || network.records().any(|r| matches!(r, Record::DependsOn(_)))
    {
        return Err("recorded claim dependencies unavailable".into());
    }
    let history = recording["get_guarantees"]["data"]["observation_history"]
        .as_array()
        .ok_or("recorded history missing")?;
    let expected = walkthrough["history"]
        .as_array()
        .ok_or("walkthrough history missing")?;
    let mut sizes = Vec::new();
    for (actual, reference) in history.iter().zip(expected) {
        let observation = &actual["observation"];
        for key in [
            "outcome",
            "comparison",
            "tests",
            "control_outcome",
            "witness_reached",
            "log_sha256",
        ] {
            if observation[key] != reference[key] {
                return Err("recorded observations disagree".into());
            }
        }
        if observation["label"] != walkthrough["label"]
            || observation["draft_sha256"] != walkthrough["draft_sha256"]
            || observation["owner_approved"] != false
            || observation["independently_confirmed"] != false
            || observation["permitted_to_block"] != false
            || observation["permitted_to_publish"] != false
        {
            return Err("recorded observation provenance invalid".into());
        }
        let size = reference["observed"]
            .as_u64()
            .ok_or("missing recorded size")?;
        let expected_size = reference["expected"]
            .as_u64()
            .ok_or("missing expected size")?;
        sizes.push(size);
        if observation["outcome"] == "passed"
            && (size != expected_size || !observation["difference"].is_null())
        {
            return Err("recorded pass disagrees with size".into());
        }
        if observation["outcome"] == "failed"
            && (size == expected_size
                || observation["difference"]["observed"]
                    .as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    != Some(size)
                || observation["difference"]["expected"]
                    .as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    != Some(expected_size))
        {
            return Err("recorded mismatch disagrees".into());
        }
    }
    recording["get_guarantees"]["data"]["explorer"] = json!({
        "source":"recording",
        "name":"Prerecorded synthetic queue",
        "dependencies":[],
        "observation_claim":"draft-claim",
        "sizes":sizes,
        "example":illustrative()?
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn illustrative_network_is_valid_and_has_only_direct_edges() {
        let example = illustrative().unwrap();
        let links = example["dependencies"].as_array().unwrap();
        assert_eq!(example["claims"].as_array().unwrap().len(), 7);
        assert!(links.contains(&json!({"prerequisite":"base","dependent":"capacity"})));
        assert!(links.contains(&json!({"prerequisite":"capacity","dependent":"focus"})));
        assert!(!links.contains(&json!({"prerequisite":"base","dependent":"focus"})));
        assert!(links.contains(&json!({"prerequisite":"remaining","dependent":"report"})));
        assert!(links.contains(&json!({"prerequisite":"bounded","dependent":"report"})));
        assert!(!links.contains(&json!({"prerequisite":"capacity","dependent":"remaining"})));
    }
    #[test]
    fn recording_preserves_history_and_refuses_changed_pins_or_outcomes() {
        let mut recording: Value = serde_json::from_str(include_str!(
            "../../../../examples/python-queue/review.json"
        ))
        .unwrap();
        let original = recording["get_guarantees"]["data"]["observation_history"].clone();
        super::recording(&mut recording).unwrap();
        assert_eq!(
            &recording["get_guarantees"]["data"]["observation_history"],
            &original
        );
        assert_eq!(
            recording["get_guarantees"]["data"]["explorer"]["sizes"],
            json!([1, 2, 1])
        );
        assert_eq!(
            recording["get_guarantees"]["data"]["explorer"]["dependencies"],
            json!([])
        );
        let walkthrough: Value = serde_json::from_str(include_str!(
            "../../../../examples/python-queue/walkthrough.json"
        ))
        .unwrap();
        for bad_history in [
            json!(null),
            json!([]),
            original.as_array().unwrap()[..2].into(),
        ] {
            let mut altered = recording.clone();
            altered["get_guarantees"]["data"]["observation_history"] = bad_history;
            assert!(recording_with(&mut altered, &walkthrough).is_err());
        }
        for (index, key, changed) in [
            (0, "observed", json!(2)),
            (2, "expected", json!(2)),
            (1, "observed", json!(1)),
            (0, "observed", json!(null)),
        ] {
            let mut altered = walkthrough.clone();
            altered["history"][index][key] = changed;
            assert!(recording_with(&mut recording.clone(), &altered).is_err());
        }
        for (field, changed) in [
            ("log_sha256", json!("bad")),
            ("outcome", json!("passed")),
            ("owner_approved", json!(true)),
        ] {
            let mut altered = recording.clone();
            altered["get_guarantees"]["data"]["observation_history"][1]["observation"][field] =
                changed;
            assert!(super::recording(&mut altered).is_err(), "{field}");
        }
    }
}

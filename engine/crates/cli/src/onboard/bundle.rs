//! Parse every claim before dispatch. Stable positions identify records within
//! a bundle. Continuity also requires the draft, check and environment pins.
use super::*;
use hypertrial_contracts::{Check, LineRange};
use hypertrial_repository::Snapshot;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    format: String,
    claims: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    title: String,
    limits: String,
    draft: Value,
    sources: Vec<Citation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Citation {
    path: String,
    role: String,
    start: u32,
    end: u32,
}

pub(super) struct Plan {
    pub prefix: String,
    pub draft: Draft,
    pub check: Check,
    pub metadata: Value,
    sources: Vec<Citation>,
}

impl Plan {
    pub fn citations(&self, snapshot: &Snapshot, revision: &Revision) -> Result<Vec<Record>> {
        let mut records = Vec::new();
        let prefix = &self.prefix;
        for (i, citation) in self.sources.iter().enumerate() {
            let range = LineRange::new(citation.start, citation.end)?;
            let source = snapshot.read_source(&citation.path, Some(range))?;
            if source.text.len() > 16 * 1024 {
                return Err("source excerpt is too long".into());
            }
            let id = format!("{prefix}-source-{i}");
            records.push(Record::from_value(&json!({
                "type":"source","id":id,"revision":revision,"provenance":"engine",
                "path":citation.path,"lines":range,"role":citation.role,"content_digest":source.content_digest
            }))?);
            records.push(Record::from_value(&json!({
                "type":"cites","id":format!("{prefix}-cites-{i}"),"revision":revision,
                "provenance":"agent_draft","from":format!("{prefix}-claim"),"to":id
            }))?);
        }
        Ok(records)
    }
}

pub(super) fn plans(source: impl Read, expected: Digest, revision: &Revision) -> Result<Vec<Plan>> {
    let mut bytes = Vec::new();
    source.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT || Digest::of_bytes(&bytes) != expected {
        return Err("draft digest mismatch or draft too large".into());
    }
    let mut decoder = serde_json::Deserializer::from_slice(&bytes);
    serde::de::DeserializeSeed::deserialize(UniqueJson, &mut decoder)?;
    decoder.end()?;
    let value: Value = serde_json::from_slice(&bytes)?;
    if value["format"] != "hypertrial-drafts/1" {
        let (draft, check) = read_draft(&bytes[..], expected, revision)?;
        return Ok(vec![Plan {
            prefix: "draft".into(),
            draft,
            check,
            metadata: json!({"draft_sha256":expected}),
            sources: vec![],
        }]);
    }
    let bundle: Bundle = serde_json::from_value(value)?;
    if bundle.format != "hypertrial-drafts/1" || !(2..=16).contains(&bundle.claims.len()) {
        return Err("provide 2 to 16 drafts".into());
    }
    let mut titles = BTreeSet::new();
    let mut drafts = BTreeSet::new();
    bundle
        .claims
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            let digest = Digest::of_bytes(&serde_json_canonicalizer::to_vec(&item)?);
            let item: Item = serde_json::from_value(item)?;
            for text in [&item.limits, &item.title] {
                if text.trim().is_empty()
                    || text.trim() != text
                    || text.len() > 1024
                    || text.chars().any(char::is_control)
                {
                    return Err(
                        "provide a short title and sampling limits without control characters"
                            .into(),
                    );
                }
            }
            // Parse the original numeric types before using any canonical digest.
            // Canonical JSON alone would turn a float such as 1.0 into an integer.
            let input = serde_json::to_vec(&item.draft)?;
            let pin = Digest::of_bytes(&input);
            if !titles.insert(item.title.clone())
                || !drafts.insert(pin)
                || item.title.len() > 100
                || !(1..=8).contains(&item.sources.len())
            {
                return Err(
                    "expected distinct drafts, short unique titles and 1 to 8 sources per claim"
                        .into(),
                );
            }
            for source in &item.sources {
                LineRange::new(source.start, source.end)?;
                if !matches!(source.role.as_str(), "doc" | "code" | "test") {
                    return Err("invalid citation role".into());
                }
            }
            let prefix = format!("draft-{}", index + 1);
            let (draft, mut check) = read_draft(&input[..], pin, revision)?;
            check.common.id = RecordId::new(&format!("{prefix}-check"))?;
            Ok(Plan {
                prefix,
                draft,
                check,
                metadata: json!({"draft_sha256":digest,"title":item.title,"limits":item.limits}),
                sources: item.sources,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bundle() -> Value {
        let draft: Value = serde_json::from_str(include_str!(
            "../../../../examples/python-queue/behavior.json"
        ))
        .unwrap();
        let a = json!({"title":"Rejection","limits":"One example.","draft":draft,
            "sources":[{"path":"example.py","start":1,"end":2,"role":"code"}]});
        let mut b = a.clone();
        b["title"] = json!("Second behavior");
        b["draft"]["condition"] = json!("A second condition");
        json!({"format":"hypertrial-drafts/1","claims":[a,b]})
    }
    fn parse(value: &Value) -> Result<Vec<Plan>> {
        let bytes = serde_json::to_vec(value)?;
        plans(
            &bytes[..],
            Digest::of_bytes(&bytes),
            &Revision::new(&"a".repeat(40))?,
        )
    }
    #[test]
    fn unique_claims_and_separate_pins() {
        let mut value = bundle();
        let plans = parse(&value).unwrap();
        assert_eq!(plans.len(), 2);
        assert_ne!(plans[0].check.common.id, plans[1].check.common.id);
        assert_ne!(
            plans[0].metadata["draft_sha256"],
            plans[1].metadata["draft_sha256"]
        );
        value["claims"][1]["draft"] = value["claims"][0]["draft"].clone();
        assert!(parse(&value).is_err());
    }
    #[test]
    fn invalid_bundle_inputs_stay_invalid_before_execution() {
        for number in [json!(1.0), json!(-0.0)] {
            let mut value = bundle();
            value["claims"][0]["draft"]["body"]["steps"][0]["call"]["args"][0] = number;
            assert!(parse(&value).is_err());
        }
        for key in ["title", "limits", "sources"] {
            let mut value = bundle();
            value["claims"][1].as_object_mut().unwrap().remove(key);
            assert!(parse(&value).is_err());
        }
        let mut value = bundle();
        value["claims"][1]["sources"][0]["start"] = json!(3);
        assert!(parse(&value).is_err());
    }
}

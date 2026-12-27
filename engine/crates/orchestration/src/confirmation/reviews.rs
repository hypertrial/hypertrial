//! Staged independent review of a confirmed reproduction.
//!
//! Reviewers and their attestations must be authenticated outside this module.
//! A blind view excludes the packet's triage and earlier material, but this
//! module cannot control what a reviewer has learned through other channels.
use super::Packet;
use hypertrial_contracts::Digest;
use serde::Serialize;
use serde_json::{Value, json};
use std::fmt;

/// A review cannot be recorded or the packet could not be projected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewError(&'static str);
impl fmt::Display for ReviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for ReviewError {}

/// An assessment of the cause, independent of the owner's policy decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The reviewer found a reproducible violation in code.
    CodeViolation,
    /// The reviewer attributes the result to the harness or mapping.
    HarnessOrMapping,
    /// The model or requirement needs revision.
    ModelOrRequirement,
    /// The evidence does not settle the cause.
    Unresolved,
}

/// Ordered impact reported independently by each reviewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Impact {
    /// A critical consequence, the highest priority.
    Critical,
    /// A high consequence.
    High,
    /// A moderate consequence.
    Moderate,
    /// A low consequence.
    Low,
}
impl Impact {
    fn priority(self) -> u8 {
        match self {
            Self::Critical => 1,
            Self::High => 2,
            Self::Moderate => 3,
            Self::Low => 4,
        }
    }
}

/// Review content supplied by a distinct reviewer. The reviewer identity is a
/// stable, externally authenticated ASCII identifier, case-insensitive here.
#[derive(Debug, Clone, Serialize)]
pub struct Review {
    reviewer: String,
    evidence: Digest,
    view: Digest,
    verdict: Verdict,
    impact: Impact,
    reasoning: String,
    suggested_fix: String,
}
impl Review {
    /// Construct a review. The evidence and view digests must come from the
    /// review stage given to this reviewer, and are checked on submission.
    pub fn new(
        reviewer: &str,
        evidence: Digest,
        view: Digest,
        verdict: Verdict,
        impact: Impact,
        reasoning: &str,
        suggested_fix: &str,
    ) -> Result<Self, ReviewError> {
        if reviewer.is_empty()
            || reviewer.len() > 128
            || !reviewer
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-@".contains(&c))
        {
            return Err(ReviewError("invalid reviewer identifier"));
        }
        for text in [reasoning, suggested_fix] {
            if text.len() > 4096
                || text
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\t')
            {
                return Err(ReviewError("review text is invalid"));
            }
        }
        if reasoning.trim().is_empty() {
            return Err(ReviewError("review reasoning is required"));
        }
        Ok(Self {
            reviewer: reviewer.to_ascii_lowercase(),
            evidence,
            view,
            verdict,
            impact,
            reasoning: reasoning.to_owned(),
            suggested_fix: suggested_fix.to_owned(),
        })
    }
    fn digest(&self) -> Result<Digest, ReviewError> {
        Ok(Digest::of_bytes(
            &serde_json_canonicalizer::to_vec(self)
                .map_err(|_| ReviewError("cannot encode review"))?,
        ))
    }
}

// Reject sensitive metadata inside executable data rather than silently changing
// the meaning of a trace or observation. Free-text content still needs review.
fn clean_data(v: &Value) -> Result<Value, ReviewError> {
    match v {
        Value::Array(items) => Ok(Value::Array(
            items.iter().map(clean_data).collect::<Result<_, _>>()?,
        )),
        Value::Object(items) => {
            for key in items.keys() {
                if matches!(
                    key.to_ascii_lowercase().as_str(),
                    "provenance"
                        | "model"
                        | "model_name"
                        | "prompt"
                        | "prompt_version"
                        | "call_id"
                        | "cost"
                        | "cost_usd"
                        | "reasoning"
                        | "review"
                        | "reviews"
                        | "opinion"
                        | "opinions"
                        | "claim_status"
                ) {
                    return Err(ReviewError("sensitive metadata inside review evidence"));
                }
            }
            Ok(Value::Object(
                items
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), clean_data(v)?)))
                    .collect::<Result<_, ReviewError>>()?,
            ))
        }
        _ => Ok(v.clone()),
    }
}
fn selected(value: &Value, fields: &[&str]) -> Result<Value, ReviewError> {
    let mut out = serde_json::Map::new();
    for key in fields {
        let item = value
            .get(*key)
            .filter(|v| !v.is_null())
            .ok_or(ReviewError("packet is missing review evidence"))?;
        out.insert((*key).into(), clean_data(item)?);
    }
    Ok(Value::Object(out))
}

/// A first reviewer receives this projection. It omits triage, the original
/// check, prior reviews and any model reasoning held outside the reproduction.
/// Its fields can contain untrusted source and test data.
pub struct BlindStage {
    evidence: Digest,
    view: Vec<u8>,
    view_digest: Digest,
}
impl BlindStage {
    /// Regenerate the blind projection from an archived reproduction. Require
    /// both digests from a trusted case. No caller-supplied view is accepted.
    /// This checks the transcript, not the external identity of the operator.
    pub fn resume(
        bytes: Vec<u8>,
        evidence: Digest,
        view_digest: Digest,
    ) -> Result<Self, ReviewError> {
        if Digest::of_bytes(&bytes) != evidence {
            return Err(ReviewError("reproduction changed"));
        }
        let value: Value =
            serde_json::from_slice(&bytes).map_err(|_| ReviewError("invalid reproduction"))?;
        if serde_json_canonicalizer::to_vec(&value)
            .map_err(|_| ReviewError("invalid reproduction"))?
            != bytes
        {
            return Err(ReviewError("noncanonical reproduction"));
        }
        let stage = Self::new(&Packet {
            bytes,
            digest: evidence,
        })?;
        if stage.view_digest() != view_digest {
            return Err(ReviewError("recorded view differs from blind projection"));
        }
        Ok(stage)
    }
    /// Create an explicit blind review view from a completed packet.
    pub fn new(packet: &Packet) -> Result<Self, ReviewError> {
        if Digest::of_bytes(packet.bytes()) != packet.digest() {
            return Err(ReviewError("packet digest changed"));
        }
        let value: Value =
            serde_json::from_slice(packet.bytes()).map_err(|_| ReviewError("invalid packet"))?;
        if value["format"] != "hypertrial-confirmation/1" || value["reviews"] != json!([]) {
            return Err(ReviewError("unsupported packet"));
        }
        let mut projection = serde_json::Map::new();
        projection.insert("format".into(), json!("hypertrial-blind-review/1"));
        projection.insert("evidence".into(), json!(packet.digest()));
        for key in [
            "network_revision",
            "snapshot",
            "adapter_tree",
            "harness",
            "image",
        ] {
            projection.insert(key.into(), selected(&value, &[key])?[key].clone());
        }
        let claim = selected(&value["claim"], &["id", "subject", "statement"])?;
        let check = selected(
            &value["minimized_check"],
            &["id", "method", "body", "failing_control", "witness"],
        )?;
        let result = selected(
            &value["fresh_result"],
            &[
                "id",
                "revision",
                "outcome",
                "control_outcome",
                "witness_reached",
                "artifact",
                "method",
                "coverage",
                "correspondence",
                "log_digest",
            ],
        )?;
        let runs = value["fresh_log"]["runs"]
            .as_array()
            .ok_or(ReviewError("missing runs"))?;
        let mut observations = Vec::new();
        for run in runs {
            let mut row = selected(run, &["role", "trace_sha256", "image_id", "outcome"])?;
            let report = selected(&run["report"], &["outcome", "steps"])?;
            row["report"] = report;
            observations.push(row);
        }
        projection.insert("claim".into(), claim);
        projection.insert("minimized_check".into(), check);
        projection.insert("fresh_result".into(), result);
        projection.insert("runs".into(), Value::Array(observations));
        let view = serde_json_canonicalizer::to_vec(&Value::Object(projection))
            .map_err(|_| ReviewError("cannot encode blind view"))?;
        let view_digest = Digest::of_bytes(&view);
        Ok(Self {
            evidence: packet.digest(),
            view,
            view_digest,
        })
    }
    /// Exact canonical bytes supplied to the first reviewer.
    pub fn view(&self) -> &[u8] {
        &self.view
    }
    /// Digest of the complete confirmation packet.
    pub fn evidence_digest(&self) -> Digest {
        self.evidence
    }
    /// Digest of the blind view.
    pub fn view_digest(&self) -> Digest {
        self.view_digest
    }
    /// Record the first review after the caller confirms it used this blind
    /// view and was withheld other reviewers' opinions and model reasoning.
    pub fn record(&self, review: Review, blind_attested: bool) -> Result<SecondStage, ReviewError> {
        if !blind_attested {
            return Err(ReviewError("blind review must be attested"));
        }
        if review.evidence != self.evidence || review.view != self.view_digest {
            return Err(ReviewError("first review pins do not match"));
        }
        let first_digest = review.digest()?;
        let view = serde_json_canonicalizer::to_vec(&json!({"format":"hypertrial-second-review/1","evidence":self.evidence,"blind_view":serde_json::from_slice::<Value>(&self.view).map_err(|_| ReviewError("invalid blind view"))?,"first_review":review,"first_review_sha256":first_digest})).map_err(|_| ReviewError("cannot encode second view"))?;
        let view_digest = Digest::of_bytes(&view);
        Ok(SecondStage {
            evidence: self.evidence,
            first: review,
            view,
            view_digest,
        })
    }
}

/// The second stage is available only after the first review is recorded.
pub struct SecondStage {
    evidence: Digest,
    first: Review,
    view: Vec<u8>,
    view_digest: Digest,
}
impl SecondStage {
    /// Exact canonical bytes supplied to the second reviewer, including the first review.
    pub fn view(&self) -> &[u8] {
        &self.view
    }
    /// Digest of the complete confirmation packet.
    pub fn evidence_digest(&self) -> Digest {
        self.evidence
    }
    /// Digest of the complete second-review view.
    pub fn view_digest(&self) -> Digest {
        self.view_digest
    }
    /// Record the second review. Disagreement and inconclusive verdicts stay held.
    pub fn record(&self, second: Review) -> Result<Disposition, ReviewError> {
        if second.evidence != self.evidence || second.view != self.view_digest {
            return Err(ReviewError("second review pins do not match"));
        }
        if self.first.reviewer == second.reviewer {
            return Err(ReviewError("reviewers must be distinct"));
        }
        let hold = if self.first.verdict != Verdict::CodeViolation
            || second.verdict != Verdict::CodeViolation
        {
            Some("both reviews must identify a code violation")
        } else if self.first.suggested_fix.trim().is_empty()
            || second.suggested_fix.trim().is_empty()
        {
            Some("both reviews must suggest a fix")
        } else if self.first.impact != second.impact {
            Some("reviewers disagree on impact")
        } else {
            None
        };
        Ok(Disposition {
            evidence: self.evidence,
            first: self.first.clone(),
            second,
            hold,
        })
    }
}

/// A review outcome. Readiness means only that it may be shown for owner review.
#[derive(Serialize)]
pub struct Disposition {
    evidence: Digest,
    first: Review,
    second: Review,
    hold: Option<&'static str>,
}
impl Disposition {
    /// An unresolved reason, or none when both reviews qualify.
    pub fn hold(&self) -> Option<&'static str> {
        self.hold
    }
    /// Priority 1 is highest. Disputed cases have no rank.
    pub fn priority(&self) -> Option<u8> {
        self.hold.is_none().then(|| self.first.impact.priority())
    }
    /// This does not authorize blocking, publication, or an owner decision.
    pub fn eligible_for_owner_review(&self) -> bool {
        self.hold.is_none()
    }
    /// Produce canonical evidence for a later owner review.
    pub fn bytes(&self) -> Result<Vec<u8>, ReviewError> {
        serde_json_canonicalizer::to_vec(&json!({"format":"hypertrial-review-disposition/1","evidence":self.evidence,"first":self.first,"first_blind_attested_by_caller":true,"second":self.second,"hold":self.hold,"priority":self.priority(),"eligible_for_owner_review":self.eligible_for_owner_review(),"permitted_to_block":false,"permitted_to_publish":false})).map_err(|_| ReviewError("cannot encode disposition"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_metadata_is_held_without_altering_values() {
        for key in [
            "model",
            "prompt_version",
            "call_id",
            "cost_usd",
            "provenance",
            "opinions",
            "claim_status",
        ] {
            let data = json!({"steps":[{"value":{key:"private"}}]});
            assert!(clean_data(&data).is_err(), "{key}");
        }
        let clean = json!({"steps":[{"call":{"operation":"put","args":[1]}}]});
        assert_eq!(clean_data(&clean).unwrap(), clean);
    }
}

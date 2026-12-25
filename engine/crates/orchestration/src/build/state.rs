//! What a build carries from stage to stage: the records written so far, the records held for a later stage, and the
//! counts and lists the report needs. A stage returns a [`StageOut`]; the build journals it and then absorbs it.

use super::BuildError;
use crate::validate::contract::Unsearchable;
use hypertrial_contracts::{Claim, Digest, Record, RecordId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// A refused item, with the stage that refused it and the reason in words. The rejected list of the report is these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rejected {
    /// The stage that refused the item.
    pub stage: String,
    /// The item: a position in the reply, such as `claims[2]`, or a whole reply.
    pub item: String,
    /// Why it was refused.
    pub reason: String,
    /// The digest, in hex, of the rejected-output record that the refusal wrote under `rejected/`. A refusal the call layer
    /// did not make has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<String>,
}

/// Reads one record identifier from its text, so that the stage logs round-trip.
fn de_id<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<RecordId, D::Error> {
    let text = String::deserialize(deserializer)?;
    RecordId::new(&text).map_err(serde::de::Error::custom)
}

/// Reads a list of record identifiers from its text.
fn de_ids<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<RecordId>, D::Error> {
    let texts = Vec::<String>::deserialize(deserializer)?;
    texts
        .iter()
        .map(|text| RecordId::new(text).map_err(serde::de::Error::custom))
        .collect()
}

/// Why a search verdict is inconclusive, or held back from a gap. A verdict that is inconclusive has one or more of these, and
/// a stub run that did not run is never a gap: the Gaps bar reads these as "not evaluated".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InconclusiveReason {
    /// An obligation of the claim has no check that discharges it.
    NoCheck,
    /// A check of the claim does not count as a pass at revision 1, so the search does not run it.
    NormalNotCounting,
    /// A passing check of a subject with no corroborated claim, which the search does not run.
    NotSearched,
    /// A stub run of a check ended with the stub not reached: the body never got to the case the stub changes.
    NotReached,
    /// A stub run of a check ended with the stub not applicable to it.
    NotApplicable,
    /// Every obligation of the claim is one no check can search (O75): its subject is skipped, or it is the `__init__` of a
    /// class whose constructor is the package's, which the stub search cannot stub.
    CannotBeSearched,
    /// A stub run did not run: the runner refused it, or failed.
    RunnerError,
    /// The implementation survives the claim, but the V2-004 gate raises no survivor for it.
    HeldByGate,
}

/// One implementation's verdict against one claim, as the search judged it. The verdict is one of `fails`, `survives`,
/// `inconclusive` and `no_obligation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchEntry {
    /// The implementation, named `<kind>@<subject>`.
    pub implementation: String,
    /// The claim.
    #[serde(deserialize_with = "de_id")]
    pub claim: RecordId,
    /// The verdict, in words.
    pub verdict: String,
    /// The obligation checks that failed, sorted.
    #[serde(deserialize_with = "de_ids")]
    pub failing: Vec<RecordId>,
    /// The obligations no check tests, sorted.
    #[serde(deserialize_with = "de_ids")]
    pub unchecked: Vec<RecordId>,
    /// Why the verdict is inconclusive, sorted. Empty for any other verdict.
    #[serde(default)]
    pub reasons: Vec<InconclusiveReason>,
}

/// A survivor the V2-004 gate raises: the claim, and the implementation that passes every check of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Survivor {
    /// The claim the implementation survives.
    #[serde(deserialize_with = "de_id")]
    pub claim: RecordId,
    /// The implementation.
    pub implementation: String,
}

/// A survivor and the proposed missing claims the model gave for it. A survivor with no accepted proposal has none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    /// The claim the implementation survives.
    #[serde(deserialize_with = "de_id")]
    pub claim: RecordId,
    /// The implementation.
    pub implementation: String,
    /// The proposed claims written for the survivor, sorted.
    #[serde(deserialize_with = "de_ids")]
    pub proposed: Vec<RecordId>,
}

/// A question the build could not answer by a check, listed for a reader. It is never a finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suspected {
    /// The question, in words.
    pub question: String,
    /// The claims it concerns.
    #[serde(deserialize_with = "de_ids")]
    pub claims: Vec<RecordId>,
    /// The files it concerns, by path.
    pub sources: Vec<String>,
    /// Why it is listed.
    pub reasons: Vec<String>,
}

/// A pair of Sources Disagree that was not judged, because its answer was cut off at the output limit and so was the answer to
/// its second request, or a repair of either (O106). It is listed with its claims and its files. It is never a disagreement,
/// and never an agreement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CutOffPair {
    /// The two claims of the pair, in the order the stage sent them.
    #[serde(deserialize_with = "de_ids")]
    pub claims: Vec<RecordId>,
    /// The two files the claims cite, by path, in the same order.
    pub sources: Vec<String>,
}

/// What a stage that depends on the search did in this build. The search (S7) and the missing claims (S8) are `ran`, `off`
/// (`--no-search`) or `skipped` (the cap). Sources Disagree (S9) does not depend on the search, so it is `ran` or absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageStatus {
    /// The stage ran.
    Ran,
    /// The stage was turned off by the input.
    Off,
    /// The stage was not run, because the search it depends on was skipped for its cap.
    Skipped,
}

/// Whether the search ran, and why not when it did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SearchStatus {
    /// The search was turned off by the input.
    Off,
    /// The search was not run, because its planned stub runs exceed the cap.
    Skipped {
        /// The stub runs the search would make.
        planned: u64,
        /// The cap on stub runs.
        cap: u64,
    },
    /// The search ran its planned stub runs.
    Ran {
        /// The stub runs made.
        runs: u64,
    },
}

/// The output of one stage. Written records are stored and joined to the network. Held records wait for a later stage.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StageOut {
    /// Records the stage writes.
    pub written: Vec<Record>,
    /// Records the stage holds, not written, for a later stage.
    pub held: Vec<Record>,
    /// Items the stage refused.
    pub rejected: Vec<Rejected>,
    /// Counts the stage adds to the report, by name.
    pub counts: BTreeMap<String, u64>,
    /// Claims the stage listed as not covered by their obligations.
    pub uncovered: Vec<String>,
    /// The obligations that no check can search, with the rule that says so (O75): a subject the search cannot stub, a class
    /// no class can construct under the strict subject rule, or an `__init__` the search cannot stub.
    pub unsearchable: Vec<(RecordId, Unsearchable)>,
    /// The search's verdicts, one per implementation and claim of its subject.
    pub search: Vec<SearchEntry>,
    /// The survivors the V2-004 gate raises.
    pub survivors: Vec<Survivor>,
    /// The digest of the search result object the stage wrote.
    pub search_object: Option<Digest>,
    /// The survivors and their proposed claims.
    pub gaps: Vec<Gap>,
    /// Questions listed for a reader.
    pub suspected: Vec<Suspected>,
    /// The pairs of Sources Disagree lost to answers cut off at the output limit (O106).
    pub sources_cut_off: Vec<CutOffPair>,
}

/// A failing check whose claim is stated: the report lists it as an input to Sources Disagree, and the check is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DisagreeInput {
    /// The claim, which is stated.
    pub claim: RecordId,
    /// The obligation the check discharges.
    pub obligation: RecordId,
    /// The check.
    pub check: RecordId,
    /// The result of its run, whose outcome is `failed`.
    pub result: RecordId,
    /// The files the claim cites.
    pub sources: Vec<String>,
}

/// The build's state. Records are keyed by identifier, so a lookup is by id and the order is the identifier order.
#[derive(Debug, Default)]
pub struct State {
    /// Records written so far, by identifier.
    pub records: BTreeMap<RecordId, Record>,
    /// Records held for a later stage.
    pub held: Vec<Record>,
    /// Refused items, in the order they were refused.
    pub rejected: Vec<Rejected>,
    /// Counts, by name.
    pub counts: BTreeMap<String, u64>,
    /// Claims listed as not covered.
    pub uncovered: Vec<String>,
    /// The obligations that no check can search, by identifier (O75).
    pub unsearchable: BTreeMap<RecordId, Unsearchable>,
    /// The check runs that feed Sources Disagree.
    pub disagree: Vec<DisagreeInput>,
    /// Claims the status rule holds back, with the reasons, in claim order.
    pub holds: Vec<HeldClaim>,
    /// Whether the search ran, and why not when it did not.
    pub search_status: Option<SearchStatus>,
    /// What the missing-claim stage did. `None` when the build stopped before it.
    pub missing_status: Option<StageStatus>,
    /// What the Sources Disagree stage did. `None` when the build stopped before it.
    pub disagree_status: Option<StageStatus>,
    /// The search's verdicts.
    pub search: Vec<SearchEntry>,
    /// The survivors the V2-004 gate raises.
    pub survivors: Vec<Survivor>,
    /// The digest of the search result object, when the search ran.
    pub search_object: Option<Digest>,
    /// The survivors and their proposed claims.
    pub gaps: Vec<Gap>,
    /// Questions listed for a reader.
    pub suspected: Vec<Suspected>,
    /// The pairs of Sources Disagree lost to answers cut off at the output limit (O106).
    pub sources_cut_off: Vec<CutOffPair>,
}

/// A claim the status rule does not corroborate, with each reason it is held, in words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HeldClaim {
    /// The claim.
    pub claim: RecordId,
    /// Why it is held: each obligation without an accepted chain, each failed check, or an unresolved subject.
    pub reasons: Vec<String>,
}

impl State {
    /// Refuses a stage whose records repeat an identifier, or repeat one the state holds. A stage is checked before it is
    /// journaled, so a stage that fails here is not replayed on resume.
    pub fn check_written(&self, out: &StageOut) -> Result<(), BuildError> {
        let mut seen = BTreeSet::new();
        for record in &out.written {
            let id = record.id();
            if self.records.contains_key(id) || !seen.insert(id) {
                return Err(BuildError::Invariant(format!(
                    "record {id} was written twice"
                )));
            }
        }
        Ok(())
    }

    /// Adds a stage's output. A written record whose identifier is already present is an error, since ids are never
    /// reused.
    pub fn absorb(&mut self, out: StageOut) -> Result<(), BuildError> {
        self.check_written(&out)?;
        for record in out.written {
            self.records.insert(record.id().clone(), record);
        }
        self.held = out.held;
        self.rejected.extend(out.rejected);
        for (name, count) in out.counts {
            self.count(&name, count);
        }
        self.uncovered.extend(out.uncovered);
        self.unsearchable.extend(out.unsearchable);
        self.search.extend(out.search);
        self.survivors.extend(out.survivors);
        if out.search_object.is_some() {
            self.search_object = out.search_object;
        }
        self.gaps.extend(out.gaps);
        self.suspected.extend(out.suspected);
        self.sources_cut_off.extend(out.sources_cut_off);
        Ok(())
    }

    /// Adds `by` to the count `name`.
    pub fn count(&mut self, name: &str, by: u64) {
        let entry = self.counts.entry(name.to_owned()).or_insert(0);
        *entry = entry.saturating_add(by);
    }

    /// The claims written so far, in identifier order.
    pub fn claims(&self) -> Vec<&Claim> {
        self.records
            .values()
            .filter_map(|record| match record {
                Record::Claim(claim) => Some(claim),
                _ => None,
            })
            .collect()
    }

    /// The claim records written so far, in identifier order.
    pub fn claim_records(&self) -> Vec<Record> {
        self.records
            .values()
            .filter(|record| matches!(record, Record::Claim(_)))
            .cloned()
            .collect()
    }
}

impl StageOut {
    /// Adds `by` to the count `name`.
    pub fn count(&mut self, name: &str, by: u64) {
        let entry = self.counts.entry(name.to_owned()).or_insert(0);
        *entry = entry.saturating_add(by);
    }
}

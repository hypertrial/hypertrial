//! The engine report: one canonical JSON object for a build, a revise or a check, with the fields section 7 of
//! `docs/v2-orchestration.md` lists. It is made from the report the loop returned, so a loop and its report agree by
//! construction. [`stored_report`] reads a revision's report back from the store: a check's or a revise's report is the
//! stored file its head names, and a build's report is read from its run's manifest and stage logs (O35, O64).

use crate::Error;
use crate::build::{BuildReport, SearchReport, StageStatus, Stopped, Suspected};
use crate::revise::{CheckReport, FindingEntry, Identity, ReviseReport};
use crate::store::Store;
use hypertrial_contracts::{Cost, Digest, RecordId, Revision};
use serde::Serialize;
use serde_json::Value;

/// The format name of the engine report.
pub const FORMAT: &str = "hypertrial-engine-report/1";

/// One build or revise, as the engine reports it. Fields that a command does not produce are `null` or empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EngineReport {
    /// The format name, `hypertrial-engine-report/1`.
    pub format: &'static str,
    /// The run that made the report. A revise has none.
    pub run: Option<RecordId>,
    /// The revision the report is about.
    pub revision: Revision,
    /// The network digest of the revision, when one was written.
    pub network: Option<Digest>,
    /// What the model calls cost, in dollars.
    pub spent_usd: Cost,
    /// The findings of a revise. A build raises none.
    pub findings: Vec<FindingEntry>,
    /// The questions listed for a reader, which are never findings.
    pub suspected: Vec<Suspected>,
    /// How the claims of the base network fared. A build has none.
    pub identity: Option<Identity>,
    /// The search for useless implementations. A revise runs none.
    pub search: Option<SearchReport>,
    /// What the missing-claim stage did. It is off under `--no-search` and skipped when the search is skipped. A revise
    /// runs none.
    pub missing_claims: Option<StageStatus>,
    /// What the Sources Disagree stage did. It runs under `--no-search` too. A revise runs none.
    pub sources_disagree: Option<StageStatus>,
    /// The gaps: each survivor and the claims proposed for it, as the loop wrote them.
    pub gaps: Vec<Value>,
    /// Where a build stopped, when it did not complete.
    pub error: Option<Stopped>,
    /// The inherent limits, which every report states: what the model writes, and what a citation and a check prove.
    pub limits: [&'static str; 3],
}

/// The inherent limits of every report, as `docs/v2-orchestration.md` section 2 states them.
pub const LIMITS: [&str; 3] = [
    "the body, the failing control, the witness, the obligations and the claims are written by the model, so a passing \
     check proves only the scenario the model chose",
    "a citation proves that the quote exists in the cited lines, not that it supports the guarantee",
    "a file's role comes from its path and extension, and nothing else",
];

impl EngineReport {
    /// The report of a build.
    pub fn from_build(report: &BuildReport) -> Result<Self, serde_json::Error> {
        Ok(Self {
            format: FORMAT,
            run: Some(report.run.clone()),
            revision: report.revision.clone(),
            network: report.network,
            spent_usd: report.model_cost,
            findings: Vec::new(),
            suspected: report.suspected.clone(),
            identity: None,
            search: Some(report.search.clone()),
            missing_claims: report.missing_claims,
            sources_disagree: report.sources_disagree,
            gaps: entries(&report.gaps)?,
            error: report.stopped.clone(),
            limits: LIMITS,
        })
    }

    /// The report of a revise.
    pub fn from_revise(report: &ReviseReport) -> Result<Self, serde_json::Error> {
        Ok(Self {
            format: FORMAT,
            run: None,
            revision: report.revision.clone(),
            network: Some(report.network),
            spent_usd: report.model_cost,
            findings: report.findings.clone(),
            suspected: Vec::new(),
            identity: Some(report.identity.clone()),
            search: None,
            missing_claims: None,
            sources_disagree: None,
            gaps: entries(&report.gaps)?,
            error: None,
            limits: LIMITS,
        })
    }

    /// The report of a check. A check makes no model call and finds nothing, so its cost is zero and it has no findings.
    pub fn from_check(report: &CheckReport) -> Result<Self, serde_json::Error> {
        Ok(Self {
            format: FORMAT,
            run: None,
            revision: report.revision.clone(),
            network: Some(report.network),
            spent_usd: Cost::from_micro_dollars(0),
            findings: Vec::new(),
            suspected: Vec::new(),
            identity: None,
            search: None,
            missing_claims: None,
            sources_disagree: None,
            gaps: entries(&report.gaps)?,
            error: None,
            limits: LIMITS,
        })
    }

    /// The canonical JSON of the report: sorted keys, no insignificant whitespace, so two equal reports have the same bytes.
    pub fn canonical_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json_canonicalizer::to_vec(self)
            .map_err(|error| serde_json::Error::io(std::io::Error::other(error.to_string())))
    }
}

/// The engine report of `revision`, read from the store alone, as canonical JSON. Read-only: nothing is written.
///
/// The head of the revision decides where the report comes from. A head that a check or a revise moved names the digest
/// of the report that loop returned. The report is returned only when its bytes hash to that digest and it names the head's
/// network and the revision. A head that a build moved has no stored report: the report is read from the build's run, its
/// manifest and the logs of its stages, which hold every field of the engine report of the build. A build's run that has not
/// completed has no report yet.
///
/// Errors are typed: [`Error::NoReport`] when the revision has no head, when its report is not stored, or when its build has
/// not completed; [`Error::Corrupt`] when the stored report does not hold up.
///
/// The engine report carries the run, revision, network, spend, findings, suspected items, identity (revise only), the
/// search (build only), the two stage statuses, gaps, error and limits. Every one of these is read back. The build's
/// own report fields outside the engine report (claim and check counts, refused items, held claims, call counts) are not
/// part of the engine report and are not stored, so they are not returned.
pub fn stored_report(store: &Store, revision: &Revision) -> Result<Vec<u8>, Error> {
    let network = store.head(revision)?.ok_or_else(|| Error::NoReport {
        revision: revision.clone(),
        reason: "the revision has no head".to_owned(),
    })?;
    match store.head_report(revision)? {
        Some(digest) => store
            .read_report_for(&digest, &network, revision)
            .map_err(|error| match error {
                Error::Missing { .. } => Error::NoReport {
                    revision: revision.clone(),
                    reason: "its head names a report that is not stored".to_owned(),
                },
                other => other,
            }),
        None => {
            let not_stored = |error: Error| match error {
                Error::Missing { .. } => Error::NoReport {
                    revision: revision.clone(),
                    reason: "a record that its network or its build made is not stored".to_owned(),
                },
                other => other,
            };
            if store
                .network_manifest(&network)
                .map_err(not_stored)?
                .previous
                .is_some()
            {
                return Err(Error::NoReport {
                    revision: revision.clone(),
                    reason: "its head names no report, but a check or a revise made its network"
                        .to_owned(),
                });
            }
            let Some(manifest) = store.run_manifest_of(&network).map_err(not_stored)? else {
                return Err(Error::NoReport {
                    revision: revision.clone(),
                    reason: "the build that made its network has not completed".to_owned(),
                });
            };
            let report =
                crate::build::stored::engine_report(store, &manifest).map_err(not_stored)?;
            report.canonical_json().map_err(|source| Error::Encode {
                reason: source.to_string(),
            })
        }
    }
}

/// The entries of a list as JSON values, in order.
fn entries<T: Serialize>(items: &[T]) -> Result<Vec<Value>, serde_json::Error> {
    items.iter().map(serde_json::to_value).collect()
}

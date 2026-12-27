//! The engine report: one canonical JSON object for a build, a revise or a check, with the fields section 7 of
//! `docs/v2-orchestration.md` lists. It is made from the report the loop returned, so a loop and its report agree by
//! construction. [`stored_report`] reads a revision's report back from the store: a check's or a revise's report is the
//! stored file its head names, and a build's report is read from its run's manifest and stage logs (O35, O64).

use crate::Error;
use crate::build::{BuildReport, CutOffPair, SearchReport, StageStatus, Stopped, Suspected};
use crate::ports::RunEnvironment;
use crate::revise::{
    CheckReport, FindingEntry, Identity, MissingSourceEntry, NewChecksReport, ReviseReport,
    UncheckedEntry,
};
use crate::store::Store;
use hypertrial_contracts::{Cost, Digest, RecordId, Revision};
use serde::Serialize;
use serde_json::Value;
use std::fmt;

/// The format name of the engine report.
pub const FORMAT: &str = "hypertrial-engine-report/1";

/// The environment a check ran under: the pinned harness and the image the checks ran in. A check's and a revise's report
/// carry the environment of the runner they were given. `revise` refuses a base that was checked under another (O88).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Environment {
    /// The digest of the pinned harness.
    pub harness_sha256: Digest,
    /// The identifier of the image the checks ran in.
    pub image_id: String,
}

impl From<RunEnvironment> for Environment {
    fn from(environment: RunEnvironment) -> Self {
        Self {
            harness_sha256: environment.harness_sha256,
            image_id: environment.image_id,
        }
    }
}

impl fmt::Display for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "harness {} and image {}",
            self.harness_sha256, self.image_id
        )
    }
}

/// The environment that a stored engine report records, or `None` when it records none: a report from before the field
/// was added has no `environment` key. Fails with the reason when the field does not hold an environment.
pub(crate) fn environment_of(bytes: &[u8]) -> Result<Option<Environment>, String> {
    let value: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let environment = match value.get("environment") {
        None | Some(Value::Null) => return Ok(None),
        Some(environment) => environment,
    };
    let harness = environment
        .get("harness_sha256")
        .and_then(Value::as_str)
        .ok_or("the environment names no harness digest")?;
    let image = environment
        .get("image_id")
        .and_then(Value::as_str)
        .ok_or("the environment names no image")?;
    Ok(Some(Environment {
        harness_sha256: Digest::from_hex(harness).map_err(|error| error.to_string())?,
        image_id: image.to_owned(),
    }))
}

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
    /// The environment the checks behind the report ran under: the runner's, for a check or a revise that ran checks, and the
    /// one its head recorded, for a revise that ran none (O88). A build's is the one its run recorded, not the runner's, so a
    /// resume under another runner reports the environment that made the results (O35). It is `null` only for a build whose
    /// run recorded none. A stored report from before this field has no `environment` key at all, which `environment_of`
    /// reads as none.
    pub environment: Option<Environment>,
    /// What the model calls cost, in dollars.
    pub spent_usd: Cost,
    /// The findings of a revise. A build raises none.
    pub findings: Vec<FindingEntry>,
    /// The claims a revise could not check, each with the cause of its blocked checks (O108). Left out when there are none, so
    /// a report without them keeps its bytes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchecked: Vec<UncheckedEntry>,
    /// Sources whose support is unavailable, including dependent claims.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_sources: Vec<MissingSourceEntry>,
    /// The questions listed for a reader, which are never findings.
    pub suspected: Vec<Suspected>,
    /// The pairs of Sources Disagree that a build did not judge, because their answers were cut off at the output limit (O106).
    /// Left out when there are none, so a report without one keeps its bytes. A revise lists them in `new_checks`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources_cut_off: Vec<CutOffPair>,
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
    /// The new checks of a revise that ran the step (O96). Absent otherwise, so a revise without the step keeps its bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_checks: Option<NewChecksReport>,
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
            environment: report.environment.clone(),
            spent_usd: report.model_cost,
            findings: Vec::new(),
            unchecked: Vec::new(),
            missing_sources: Vec::new(),
            suspected: report.suspected.clone(),
            sources_cut_off: report.sources_cut_off.clone(),
            identity: None,
            search: Some(report.search.clone()),
            missing_claims: report.missing_claims,
            sources_disagree: report.sources_disagree,
            gaps: entries(&report.gaps)?,
            error: report.stopped.clone(),
            limits: LIMITS,
            new_checks: None,
        })
    }

    /// The report of a revise.
    pub fn from_revise(report: &ReviseReport) -> Result<Self, serde_json::Error> {
        Ok(Self {
            format: FORMAT,
            run: None,
            revision: report.revision.clone(),
            network: Some(report.network),
            environment: report.environment.clone(),
            spent_usd: report.model_cost,
            findings: report.findings.clone(),
            unchecked: report.unchecked.clone(),
            missing_sources: report.missing_sources.clone(),
            suspected: report.suspected.clone(),
            sources_cut_off: Vec::new(),
            identity: Some(report.identity.clone()),
            search: None,
            missing_claims: None,
            sources_disagree: None,
            gaps: entries(&report.gaps)?,
            error: None,
            limits: LIMITS,
            new_checks: report.new_checks.clone(),
        })
    }

    /// The report of a check. A check makes no model call and finds nothing, so its cost is zero and it has no findings.
    pub fn from_check(report: &CheckReport) -> Result<Self, serde_json::Error> {
        Ok(Self {
            format: FORMAT,
            run: None,
            revision: report.revision.clone(),
            network: Some(report.network),
            environment: Some(report.environment.clone()),
            spent_usd: Cost::from_micro_dollars(0),
            findings: Vec::new(),
            unchecked: Vec::new(),
            missing_sources: report.missing_sources.clone(),
            suspected: Vec::new(),
            sources_cut_off: Vec::new(),
            identity: None,
            search: None,
            missing_claims: None,
            sources_disagree: None,
            gaps: entries(&report.gaps)?,
            error: None,
            limits: LIMITS,
            new_checks: None,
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
/// of the report that loop returned. The report is returned only when its bytes hash to that digest and it names the
/// head's network and the revision. A head that a build moved has no stored report: the report is read from the build's
/// run, its manifest and the logs of its stages, which hold the fields of the engine report that a build sets. A
/// build's run that has not completed has no report yet.
///
/// Errors decide the exit code of `report`. [`Error::NoReport`] means the revision has no report yet: it has no head,
/// or its head is a build's whose run has not completed. A store fault on the path `report` reads is [`Error::Corrupt`]
/// at its file: a file that does not hold up, a head that names a network of another revision, a run manifest that
/// names another revision, network or run, a stage log or run manifest that does not parse or does not hold what the
/// report needs, a run index with a line that is not a JSON object, a stage named twice in a run index, or a stage line
/// that names no stage or no log. A torn last line is skipped, as `verify` skips it. A file the report needs that is
/// absent, such as the network or the report a head names, is [`Error::Missing`]. An I/O or encoding error is returned
/// as it is ([`Error::Io`], [`Error::Encode`]), and the CLI exits 1 for it, as for every command.
///
/// The head's network is loaded in full before the report is read, whichever loop made the head, and it must be of this
/// revision.
///
/// The engine report carries the run, revision, network, spend, findings, suspected items, identity, search, the two
/// stage statuses, gaps, error and limits. A check's or a revise's report is read back whole, from its file. A build's
/// report reads back its run, revision, network, spend, suspected items, search, the two stage statuses and gaps from
/// its manifest and stage logs. For a build the other fields are constants: `findings` is empty, `identity` is `null`,
/// `error` is `null` (only a stopped build has an error, and a stopped build has no stored report), and `limits` is
/// [`LIMITS`]. The build's own report fields outside the engine report (claim and check counts, refused items, held
/// claims, call counts) are not part of the engine report, so they are neither reconstructed nor returned.
pub fn stored_report(store: &Store, revision: &Revision) -> Result<Vec<u8>, Error> {
    let network = store.head(revision)?.ok_or_else(|| Error::NoReport {
        revision: revision.clone(),
        reason: "the revision has no head".to_owned(),
    })?;
    let (_, manifest) = store.load_network(revision)?;
    match store.head_report(revision)? {
        Some(digest) => store.read_report_for(&digest, &network, revision),
        None if manifest.previous.is_some() => Err(Error::Corrupt {
            path: store.head_path(revision),
            reason: "its head names no report, but a check or a revise made its network".to_owned(),
        }),
        None => {
            let Some(run) = store.run_manifest_of(&network)? else {
                return Err(Error::NoReport {
                    revision: revision.clone(),
                    reason: "the build that made its network has not completed".to_owned(),
                });
            };
            if run.revision != *revision {
                return Err(Error::Corrupt {
                    path: crate::build::stored::manifest_path(store, &run)?,
                    reason: "the run manifest names another revision than the head's".to_owned(),
                });
            }
            let report = crate::build::stored::engine_report(store, &run)?;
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

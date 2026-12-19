//! The engine report of a completed build, read back from the store alone. The run manifest holds the network, the spend,
//! the search setting and the statuses of the stages the search decides. The run's index names the log of each stage it
//! completed, in the order the stages ran, and each log holds that stage's output: its search verdicts, survivors, gaps
//! and suspected items. The search object under `search/` is checked to be present, since the report names its digest.
//!
//! What the build reports beyond the engine report (its claim and check counts, its refused items, its held claims and
//! its call counts) is not read here. The engine report does not carry it, and the store does not hold it.

use super::journal::stage_from_json;
use super::report::SearchReport;
use super::search::FORMULA;
use super::state::StageStatus;
use super::{BuildError, Halt};
use crate::Error;
use crate::report::{EngineReport, FORMAT, LIMITS};
use crate::store::{RunManifest, Store};
use hypertrial_contracts::Digest;
use serde_json::Value;

/// The engine report of the completed run `manifest` describes. Reads the run's index and the logs it names, and the
/// search object. Writes nothing.
pub(crate) fn engine_report(store: &Store, manifest: &RunManifest) -> Result<EngineReport, Error> {
    let stage_logs = stage_logs(store, manifest)?;
    let mut outcomes = Vec::new();
    let mut survivors = Vec::new();
    let mut gaps = Vec::new();
    let mut suspected = Vec::new();
    let mut object = None;
    for log in stage_logs {
        let bytes = store.get_log(&log)?;
        let out = stage_from_json(&bytes).map_err(|halt| unreadable(manifest, &halt))?;
        outcomes.extend(out.search);
        survivors.extend(out.survivors);
        gaps.extend(out.gaps);
        suspected.extend(out.suspected);
        if out.search_object.is_some() {
            object = out.search_object;
        }
    }
    if let Some(digest) = object {
        store.get_search(&digest)?;
    }
    let search = SearchReport {
        status: Some(status_of(manifest, "search")?),
        formula: FORMULA.to_owned(),
        outcomes,
        survivors,
        cap: cap_of(manifest)?,
        object,
    };
    Ok(EngineReport {
        format: FORMAT,
        run: Some(manifest.run.clone()),
        revision: manifest.revision.clone(),
        network: Some(manifest.network),
        spent_usd: manifest.spent,
        findings: Vec::new(),
        suspected,
        identity: None,
        search: Some(search),
        missing_claims: Some(status_of::<StageStatus>(manifest, "missing_claims")?),
        sources_disagree: Some(status_of::<StageStatus>(manifest, "sources_disagree")?),
        gaps: gaps
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<_, _>>()
            .map_err(|source| Error::Encode {
                reason: source.to_string(),
            })?,
        error: None,
        limits: LIMITS,
    })
}

/// The digests of the stage logs the run's index names, in the order the index holds them.
fn stage_logs(store: &Store, manifest: &RunManifest) -> Result<Vec<Digest>, Error> {
    let mut logs = Vec::new();
    for line in store.run_dir(&manifest.run)?.index_lines()? {
        let Ok(Value::Object(entry)) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if entry.get("kind").and_then(Value::as_str) != Some("stage") {
            continue;
        }
        let log = entry
            .get("log")
            .and_then(Value::as_str)
            .and_then(|text| Digest::from_hex(text).ok())
            .ok_or_else(|| unreadable_run(manifest, "a stage line names no log digest"))?;
        logs.push(log);
    }
    Ok(logs)
}

/// The status of one search-dependent stage, from the run manifest's status object.
fn status_of<T: serde::de::DeserializeOwned>(
    manifest: &RunManifest,
    key: &str,
) -> Result<T, Error> {
    let value = manifest
        .status
        .get(key)
        .cloned()
        .ok_or_else(|| unreadable_run(manifest, &format!("the status has no {key}")))?;
    serde_json::from_value(value).map_err(|source| unreadable_run(manifest, &source.to_string()))
}

/// The cap of the search the run was started with: `None` when the search was off.
fn cap_of(manifest: &RunManifest) -> Result<Option<u64>, Error> {
    if manifest.search == "off" {
        return Ok(None);
    }
    manifest
        .search
        .strip_prefix("on:")
        .and_then(|cap| cap.parse::<u64>().ok())
        .map(Some)
        .ok_or_else(|| unreadable_run(manifest, "the search setting is neither off nor on:<cap>"))
}

fn unreadable_run(manifest: &RunManifest, reason: &str) -> Error {
    Error::NoReport {
        revision: manifest.revision.clone(),
        reason: format!("run {}: {reason}", manifest.run),
    }
}

fn unreadable(manifest: &RunManifest, halt: &Halt) -> Error {
    let reason = match halt {
        Halt::Failed(BuildError::Record(reason)) => reason.clone(),
        Halt::Failed(error) => error.to_string(),
        Halt::Stop { reason, .. } => reason.clone(),
    };
    unreadable_run(manifest, &format!("a stage log does not parse: {reason}"))
}

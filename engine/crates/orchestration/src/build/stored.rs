//! The engine report of a completed build, read back from the store alone. The run manifest holds the network, the spend,
//! the search setting and the statuses of the stages the search decides. The run's index names the log of each stage it
//! completed, in the order the stages ran, and each log holds that stage's output: its search verdicts, survivors, gaps
//! and suspected items. The search object under `search/` is checked to be present, since the report names its digest.
//!
//! What the build reports beyond the engine report (its claim and check counts, its refused items, its held claims and
//! its call counts) is neither reconstructed nor returned here, because the engine report does not carry it.
//!
//! A file that does not hold what the report needs is a store fault, [`Error::Corrupt`] at that file. It is not a missing
//! report: only a run that has not completed has no report yet.

use super::journal::stage_from_json;
use super::report::SearchReport;
use super::search::FORMULA;
use super::state::StageStatus;
use super::{BuildError, Halt};
use crate::Error;
use crate::report::{EngineReport, Environment, FORMAT, LIMITS};
use crate::store::{RunManifest, Store};
use hypertrial_contracts::Digest;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The engine report of the completed run `manifest` describes. Reads the run's index and the logs it names, and the
/// search object. Writes nothing.
pub(crate) fn engine_report(store: &Store, manifest: &RunManifest) -> Result<EngineReport, Error> {
    let manifest_file = manifest_path(store, manifest)?;
    let stage_logs = stage_logs(store, manifest)?;
    let mut outcomes = Vec::new();
    let mut survivors = Vec::new();
    let mut gaps = Vec::new();
    let mut suspected = Vec::new();
    let mut sources_cut_off = Vec::new();
    let mut object = None;
    for log in stage_logs {
        let bytes = store.get_log(&log)?;
        let out = stage_from_json(&bytes).map_err(|halt| unreadable(store, &log, &halt))?;
        outcomes.extend(out.search);
        survivors.extend(out.survivors);
        gaps.extend(out.gaps);
        suspected.extend(out.suspected);
        sources_cut_off.extend(out.sources_cut_off);
        if out.search_object.is_some() {
            object = out.search_object;
        }
    }
    if let Some(digest) = object {
        store.get_search(&digest)?;
    }
    let search = SearchReport {
        status: Some(status_of(&manifest_file, manifest, "search")?),
        formula: FORMULA.to_owned(),
        outcomes,
        survivors,
        cap: cap_of(&manifest_file, manifest)?,
        object,
    };
    Ok(EngineReport {
        format: FORMAT,
        run: Some(manifest.run.clone()),
        revision: manifest.revision.clone(),
        network: Some(manifest.network),
        environment: Some(Environment {
            harness_sha256: manifest.harness_sha256,
            image_id: manifest.image_id.clone(),
        }),
        spent_usd: manifest.spent,
        findings: Vec::new(),
        unchecked: Vec::new(),
        missing_sources: Vec::new(),
        suspected,
        sources_cut_off,
        identity: None,
        search: Some(search),
        missing_claims: Some(status_of::<StageStatus>(
            &manifest_file,
            manifest,
            "missing_claims",
        )?),
        sources_disagree: Some(status_of::<StageStatus>(
            &manifest_file,
            manifest,
            "sources_disagree",
        )?),
        gaps: gaps
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<_, _>>()
            .map_err(|source| Error::Encode {
                reason: source.to_string(),
            })?,
        error: None,
        limits: LIMITS,
        new_checks: None,
    })
}

/// The file the run's manifest is stored at: a log, named by the digest of its canonical bytes.
pub(crate) fn manifest_path(store: &Store, manifest: &RunManifest) -> Result<PathBuf, Error> {
    Ok(store.log_path(&Digest::of_bytes(&manifest.canonical_bytes()?)))
}

/// The digests of the stage logs the run's index names, in the order the index holds them. Each index line must be a JSON
/// object, and each stage may be named once, as the journal's own reader requires. A torn last line is skipped, as
/// `verify` skips it.
fn stage_logs(store: &Store, manifest: &RunManifest) -> Result<Vec<Digest>, Error> {
    let run = store.run_dir(&manifest.run)?;
    let corrupt = |reason: &str| Error::Corrupt {
        path: run.index_path(),
        reason: reason.to_owned(),
    };
    let mut logs = Vec::new();
    let mut stages = BTreeSet::new();
    for entry in run.complete_index_entries()? {
        if entry.get("kind").and_then(Value::as_str) != Some("stage") {
            continue;
        }
        let stage = entry
            .get("stage")
            .and_then(Value::as_str)
            .ok_or_else(|| corrupt("a stage line names no stage"))?;
        if !stages.insert(stage.to_owned()) {
            return Err(corrupt(&format!("stage {stage} is complete twice")));
        }
        let log = entry
            .get("log")
            .and_then(Value::as_str)
            .and_then(|text| Digest::from_hex(text).ok())
            .ok_or_else(|| corrupt("a stage line names no log digest"))?;
        logs.push(log);
    }
    Ok(logs)
}

/// The status of one search-dependent stage, from the run manifest's status object.
fn status_of<T: serde::de::DeserializeOwned>(
    file: &Path,
    manifest: &RunManifest,
    key: &str,
) -> Result<T, Error> {
    let value = manifest
        .status
        .get(key)
        .cloned()
        .ok_or_else(|| corrupt_manifest(file, &format!("the status has no {key}")))?;
    serde_json::from_value(value).map_err(|source| corrupt_manifest(file, &source.to_string()))
}

/// The cap of the search the run was started with: `None` when the search was off.
fn cap_of(file: &Path, manifest: &RunManifest) -> Result<Option<u64>, Error> {
    if manifest.search == "off" {
        return Ok(None);
    }
    manifest
        .search
        .strip_prefix("on:")
        .and_then(|cap| cap.parse::<u64>().ok())
        .map(Some)
        .ok_or_else(|| corrupt_manifest(file, "the search setting is neither off nor on:<cap>"))
}

fn corrupt_manifest(file: &Path, reason: &str) -> Error {
    Error::Corrupt {
        path: file.to_path_buf(),
        reason: format!("the run manifest: {reason}"),
    }
}

/// A stage log that does not parse, at the file it is stored in.
fn unreadable(store: &Store, log: &Digest, halt: &Halt) -> Error {
    let reason = match halt {
        Halt::Failed(BuildError::Record(reason)) => reason.clone(),
        Halt::Failed(error) => error.to_string(),
        Halt::Stop { reason, .. } | Halt::Malformed { reason, .. } => reason.clone(),
    };
    Error::Corrupt {
        path: store.log_path(log),
        reason: format!("a stage log does not parse: {reason}"),
    }
}

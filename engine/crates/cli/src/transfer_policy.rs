//! Owner state is distinct from checkout and snapshot. The process's caller
//! controls the state directory. Never discover policies by walking a target.
use crate::{ModelSetup, model::allow_rule};
use hypertrial_contracts::Digest;
use hypertrial_model::AllowRule;
use serde::Deserialize;
use std::{collections::BTreeSet, fs, os::unix::fs::PermissionsExt};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    format: String,
    target: String,
    provider: String,
    model: String,
    body_sha256: Vec<String>,
}

const DENIED: &str = "missing or invalid owner transfer policy for this target, provider and model";

pub(super) fn load(setup: &ModelSetup<'_>) -> Result<AllowRule, String> {
    let (model, bodies) = policy(setup.state, setup.target, setup.provider.name())?;
    if model != setup.model {
        return Err(DENIED.into());
    }
    Ok(allow_rule().restrict_bodies(bodies))
}

fn policy(
    state: &std::path::Path,
    target: &str,
    provider: &str,
) -> Result<(String, BTreeSet<Digest>), String> {
    let dir = state.join("transfer-policy");
    let path = dir.join(format!("{target}.{provider}.json"));
    let directory = dir.symlink_metadata().map_err(|_| DENIED)?;
    let file = path.symlink_metadata().map_err(|_| DENIED)?;
    if !directory.is_dir()
        || directory.permissions().mode() & 0o022 != 0
        || !file.is_file()
        || file.len() > 1024 * 1024
        || file.permissions().mode() & 0o022 != 0
    {
        return Err(DENIED.into());
    }
    let bytes = fs::read(path).map_err(|_| DENIED)?;
    let policy: Policy = serde_json::from_slice(&bytes).map_err(|_| DENIED)?;
    if policy.format != "hypertrial-transfer/1"
        || policy.target != target
        || policy.provider != provider
        || policy.model.is_empty()
        || policy.body_sha256.is_empty()
    {
        return Err(DENIED.into());
    }
    let mut bodies = BTreeSet::new();
    for text in policy.body_sha256 {
        if !bodies.insert(Digest::from_hex(&text).map_err(|_| DENIED)?) {
            return Err(DENIED.into());
        }
    }
    Ok((policy.model, bodies))
}

#[cfg(test)]
pub(crate) fn fixture(setup: &ModelSetup<'_>) {
    let dir = setup.state.join("transfer-policy");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.join(format!("{}.{}.json", setup.target, setup.provider.name()));
    let policy = serde_json::json!({"format":"hypertrial-transfer/1","target":setup.target,"provider":setup.provider.name(),"model":setup.model,"body_sha256":["0".repeat(64)]});
    fs::write(&path, policy.to_string()).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

/// Describe the local file only. This never authorizes a request or lists source bytes.
pub(crate) fn summary(state: &std::path::Path, target: &str, provider: &str) -> String {
    match policy(state, target, provider) {
        Ok((_, bodies)) => format!(
            "{} exact request bodies on file. Sending disabled.",
            bodies.len()
        ),
        Err(_) => "No valid policy. Sending disabled.".into(),
    }
}

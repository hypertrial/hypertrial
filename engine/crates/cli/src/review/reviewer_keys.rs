//! Owner-controlled reviewer public keys. These keys establish possession, not independence.
use super::{Digest, Result, Value, confirmation, inbox::policy, json};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::{self, File},
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
};

const NAME: &str = "reviewer-keys-v1.json";
const REQUIRED: &str = "reviewer-keys-created-v1.json";
const MAX: u64 = 1024 * 1024;
const NAMESPACE: &str = "hypertrial-review-v1";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Entry {
    reviewer: String,
    public_key: String,
    revoked: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Registry {
    format: String,
    entries: Vec<Entry>,
    changes: Vec<Change>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Change {
    operation: String,
    reviewer: String,
    public_key: String,
    prior_registry: String,
}

fn empty() -> Registry {
    Registry {
        format: "hypertrial-reviewer-keys/1".into(),
        entries: Vec::new(),
        changes: Vec::new(),
    }
}

fn digest(registry: &Registry) -> Result<Digest> {
    Ok(Digest::of_bytes(&serde_json_canonicalizer::to_vec(
        registry,
    )?))
}

fn name(input: &str) -> Result<String> {
    if input.is_empty()
        || input.len() > 128
        || !input
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-@".contains(&c))
    {
        return Err("invalid reviewer identifier".into());
    }
    Ok(input.to_ascii_lowercase())
}

fn state_dir(state: &Path) -> Result<std::path::PathBuf> {
    let meta = fs::symlink_metadata(state)?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err("private reviewer state directory required".into());
    }
    Ok(state.canonicalize()?)
}

fn key_text(input: &str) -> Result<String> {
    let line = input.trim_end_matches(['\r', '\n']);
    if line.contains(['\r', '\n']) {
        return Err("expected one public key".into());
    }
    let fields: Vec<_> = line.split_whitespace().collect();
    if !(2..=3).contains(&fields.len())
        || fields[0] != "ssh-ed25519"
        || fields[1].len() > 256
        || !fields[1]
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+/=".contains(&c))
    {
        return Err("expected one unadorned Ed25519 public key".into());
    }
    Ok(format!("{} {}", fields[0], fields[1]))
}

fn key(input: &str) -> Result<String> {
    let key = key_text(input)?;
    fingerprint(&key)?;
    Ok(key)
}

fn fingerprint(public_key: &str) -> Result<String> {
    let mut file = tempfile::NamedTempFile::new()?;
    writeln!(file, "{public_key}")?;
    let output = Command::new("/usr/bin/ssh-keygen")
        .args(["-l", "-E", "sha256", "-f"])
        .arg(file.path())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err("invalid reviewer public key".into());
    }
    let text = std::str::from_utf8(&output.stdout)?;
    let fields: Vec<_> = text.split_whitespace().collect();
    if fields.len() < 3
        || fields[0] != "256"
        || !fields[1].starts_with("SHA256:")
        || fields.last() != Some(&"(ED25519)")
    {
        return Err("invalid reviewer public key fingerprint".into());
    }
    Ok(fields[1].to_string())
}

pub(super) fn load(state: &Path) -> Result<Registry> {
    load_optional(state)?.ok_or_else(|| "missing reviewer registry".into())
}

fn load_raw(state: &Path) -> Result<Registry> {
    let path = state.join(NAME);
    let meta = fs::symlink_metadata(&path)?;
    if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 || meta.len() > MAX {
        return Err("invalid reviewer registry".into());
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(MAX + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != meta.len() {
        return Err("reviewer registry changed".into());
    }
    let registry: Registry = serde_json::from_slice(&bytes)?;
    if registry.format != "hypertrial-reviewer-keys/1"
        || registry.entries.len() > 128
        || registry.changes.len() > 256
    {
        return Err("unknown reviewer registry".into());
    }
    let mut names = BTreeSet::new();
    let mut keys = BTreeSet::new();
    for e in &registry.entries {
        if name(&e.reviewer)? != e.reviewer
            || key_text(&e.public_key)? != e.public_key
            || !names.insert(&e.reviewer)
            || !keys.insert(fingerprint(&e.public_key)?)
        {
            return Err("invalid or duplicate reviewer entry".into());
        }
    }
    let mut history = empty();
    for change in &registry.changes {
        if change.prior_registry != digest(&history)?.to_string() {
            return Err("reviewer history changed".into());
        }
        match change.operation.as_str() {
            "enroll_reviewer"
                if !history.entries.iter().any(|e| {
                    e.reviewer == change.reviewer || e.public_key == change.public_key
                }) =>
            {
                history.entries.push(Entry {
                    reviewer: change.reviewer.clone(),
                    public_key: change.public_key.clone(),
                    revoked: false,
                })
            }
            "revoke_reviewer" => {
                let entry = history
                    .entries
                    .iter_mut()
                    .find(|e| {
                        e.reviewer == change.reviewer
                            && e.public_key == change.public_key
                            && !e.revoked
                    })
                    .ok_or("invalid reviewer revocation")?;
                entry.revoked = true;
            }
            _ => return Err("invalid reviewer history".into()),
        }
        history.changes.push(change.clone());
    }
    if history.entries != registry.entries {
        return Err("reviewer history does not match registry".into());
    }
    Ok(registry)
}

pub(super) fn load_optional(state: &Path) -> Result<Option<Registry>> {
    let state = state_dir(state)?;
    policy::require_ready(&state, NAME)?;
    let marker = policy::read_private::<bool>(&state.join(REQUIRED))?;
    if marker == Some(false) {
        return Err("invalid reviewer registry marker".into());
    }
    match fs::symlink_metadata(state.join(NAME)) {
        Ok(_) if marker == Some(true) => Ok(Some(load_raw(&state)?)),
        Ok(_) => Err("uninitialized reviewer registry, run reconcile-feedback".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && marker.is_none() => Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err("missing reviewer registry, recover the original before continuing".into())
        }
        Err(error) => Err(error.into()),
    }
}

pub(super) fn reconcile(state: &Path) -> Result<()> {
    let state = state_dir(state)?;
    let guard = File::open(&state)?;
    guard.try_lock()?;
    super::inbox::policy::finish_first(&state, NAME, REQUIRED)?;
    if !state.join(REQUIRED).try_exists()? && state.join(NAME).try_exists()? {
        load_raw(&state)?;
        super::inbox::policy::save(&state.join(REQUIRED), &true)?;
    }
    load_optional(&state)?;
    Ok(())
}

pub(super) fn generation(state: &Path) -> Result<Digest> {
    digest(&load(state)?)
}

impl Registry {
    pub(super) fn generation(&self) -> Result<Digest> {
        digest(self)
    }
}

#[derive(Debug)]
pub(super) struct Revoked;
impl std::fmt::Display for Revoked {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("reviewer key revoked")
    }
}
impl std::error::Error for Revoked {}

#[cfg(test)]
pub(super) fn verify(
    state: &Path,
    reviewer: &str,
    payload: &[u8],
    signature: &str,
    historical: bool,
) -> Result<()> {
    verify_loaded(&load(state)?, reviewer, payload, signature, historical)
}

pub(super) fn verify_loaded(
    registry: &Registry,
    reviewer: &str,
    payload: &[u8],
    signature: &str,
    historical: bool,
) -> Result<()> {
    let id = name(reviewer)?;
    let entry = registry
        .entries
        .iter()
        .find(|e| e.reviewer == id)
        .ok_or("reviewer not enrolled")?;
    if entry.revoked && !historical {
        return Err(Revoked.into());
    }
    if signature.len() > 16384
        || !signature.starts_with("-----BEGIN SSH SIGNATURE-----\n")
        || !signature.ends_with("-----END SSH SIGNATURE-----\n")
    {
        return Err("invalid reviewer signature".into());
    }
    let mut allowed = tempfile::NamedTempFile::new()?;
    writeln!(allowed, "reviewer {}", entry.public_key)?;
    let mut sig = tempfile::NamedTempFile::new()?;
    sig.write_all(signature.as_bytes())?;
    let mut child = Command::new("/usr/bin/ssh-keygen")
        .args(["-Y", "verify", "-f"])
        .arg(allowed.path())
        .args(["-I", "reviewer", "-n", NAMESPACE, "-s"])
        .arg(sig.path())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("missing signature verifier input")?
        .write_all(payload)?;
    if !child.wait()?.success() {
        return Err("reviewer signature verification failed".into());
    }
    Ok(())
}

fn change_with(
    state: &Path,
    reviewer: &str,
    new_key: Option<&str>,
    confirm: impl FnOnce(&Value) -> Result<()>,
) -> Result<()> {
    let state = state_dir(state)?;
    let lock = File::open(&state)?;
    lock.try_lock()?;
    let mut registry = load_optional(&state)?.unwrap_or_else(empty);
    let previous = digest(&registry)?;
    let reviewer = name(reviewer)?;
    let operation;
    if let Some(public_key) = new_key {
        if registry.entries.len() >= 128 {
            return Err("reviewer registry is full".into());
        }
        let public_key = key(public_key)?;
        let new_fingerprint = fingerprint(&public_key)?;
        for entry in &registry.entries {
            if entry.reviewer == reviewer || fingerprint(&entry.public_key)? == new_fingerprint {
                return Err("reviewer or key already enrolled".into());
            }
        }
        registry.entries.push(Entry {
            reviewer: reviewer.clone(),
            public_key,
            revoked: false,
        });
        operation = "enroll_reviewer";
    } else {
        let entry = registry
            .entries
            .iter_mut()
            .find(|e| e.reviewer == reviewer)
            .ok_or("reviewer not enrolled")?;
        if entry.revoked {
            return Err("reviewer already revoked".into());
        }
        entry.revoked = true;
        operation = "revoke_reviewer";
    }
    let entry = registry
        .entries
        .iter()
        .find(|e| e.reviewer == reviewer)
        .ok_or("reviewer missing")?;
    let public_key = entry.public_key.clone();
    registry.changes.push(Change {
        operation: operation.into(),
        reviewer: reviewer.clone(),
        public_key: public_key.clone(),
        prior_registry: previous.to_string(),
    });
    let next = serde_json_canonicalizer::to_vec(&registry)?;
    if next.len() as u64 > MAX {
        return Err("reviewer registry too large".into());
    }
    confirm(
        &json!({"operation":operation,"target":state.to_string_lossy(),"claim":reviewer,"public_key":public_key,"prior_registry":previous,"next_registry":Digest::of_bytes(&next),"scope":"I verified this reviewer's identity and authorize this key change. Review independence and blinding require separate verification."}),
    )?;
    super::inbox::policy::save_initialized(&state, NAME, REQUIRED, &registry)?;
    Ok(())
}

pub(super) fn run(args: &[OsString]) -> Result<()> {
    match args {
        [_, _, op, state] if op == "reconcile" => {
            reconcile(Path::new(state))?;
        }
        [_, _, op, state, reviewer, file] if op == "enroll" => {
            let mut key = String::new();
            File::open(file)?.take(1025).read_to_string(&mut key)?;
            if key.len() > 1024 { return Err("public key too large".into()); }
            change_with(Path::new(state), reviewer.to_str().ok_or("invalid reviewer")?, Some(&key), confirmation::attest)?;
        }
        [_, _, op, state, reviewer] if op == "revoke" => {
            change_with(Path::new(state), reviewer.to_str().ok_or("invalid reviewer")?, None, confirmation::attest)?;
        }
        _ => return Err("expected review-stage keys enroll STATE REVIEWER PUBLIC_KEY_FILE, keys revoke STATE REVIEWER, or keys reconcile STATE".into()),
    }
    println!("{{\"recorded\":true}}");
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::path::PathBuf;

    pub(in crate::review) fn make_key(dir: &Path, label: &str) -> PathBuf {
        let path = dir.join(label);
        let status = Command::new("/usr/bin/ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        path
    }

    pub(in crate::review) fn enroll(state: &Path, reviewer: &str, private_key: &Path) {
        let public = fs::read_to_string(private_key.with_extension("pub")).unwrap();
        change_with(state, reviewer, Some(&public), |_| Ok(())).unwrap();
    }

    pub(in crate::review) fn revoke(state: &Path, reviewer: &str) {
        change_with(state, reviewer, None, |_| Ok(())).unwrap();
    }

    pub(in crate::review) fn sign(dir: &Path, private_key: &Path, payload: &[u8]) -> String {
        let mut message = tempfile::NamedTempFile::new_in(dir).unwrap();
        message.write_all(payload).unwrap();
        let status = Command::new("/usr/bin/ssh-keygen")
            .args(["-Y", "sign", "-n", NAMESPACE, "-f"])
            .arg(private_key)
            .arg(message.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let sig_path = PathBuf::from(format!("{}.sig", message.path().display()));
        let signature = fs::read_to_string(&sig_path).unwrap();
        fs::remove_file(sig_path).unwrap();
        signature
    }

    #[test]
    fn signed_review_keys_are_unique_and_revocation_changes_generation() {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let first = make_key(tmp.path(), "first");
        let second = make_key(tmp.path(), "second");
        let state = tmp.path().join("state");
        fs::create_dir(&state).unwrap();
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
        enroll(&state, "Alice", &first);
        let first_generation = generation(&state).unwrap();
        let payload = b"a pinned review";
        let signature = sign(tmp.path(), &first, payload);
        verify(&state, "alice", payload, &signature, false).unwrap();
        assert!(verify(&state, "alice", b"altered", &signature, false).is_err());
        assert!(verify(&state, "unknown", payload, &signature, false).is_err());
        let public = fs::read_to_string(first.with_extension("pub")).unwrap();
        assert!(change_with(&state, "other", Some(&public), |_| Ok(())).is_err());
        let public = fs::read_to_string(second.with_extension("pub")).unwrap();
        assert!(change_with(&state, "ALICE", Some(&public), |_| Ok(())).is_err());
        assert!(change_with(&state, "bob", Some(&public), |_| Err("cancelled".into())).is_err());
        assert_eq!(generation(&state).unwrap(), first_generation);
        enroll(&state, "bob", &second);
        change_with(&state, "alice", None, |_| Ok(())).unwrap();
        assert_ne!(generation(&state).unwrap(), first_generation);
        assert!(verify(&state, "alice", payload, &signature, false).is_err());
        assert!(verify(&state, "alice", payload, &signature, true).is_ok());
        assert!(change_with(&state, "alice", Some(&public), |_| Ok(())).is_err());
        let original = fs::read(state.join(NAME)).unwrap();
        fs::remove_file(state.join(NAME)).unwrap();
        let first_public = fs::read_to_string(first.with_extension("pub")).unwrap();
        assert!(load_optional(&state).is_err());
        assert!(change_with(&state, "alice", Some(&first_public), |_| Ok(())).is_err());
        assert!(verify(&state, "alice", payload, &signature, false).is_err());
        fs::write(state.join(NAME), &original).unwrap();
        fs::set_permissions(state.join(NAME), fs::Permissions::from_mode(0o600)).unwrap();
        assert!(verify(&state, "alice", payload, &signature, false).is_err());
        assert!(verify(&state, "alice", payload, &signature, true).is_ok());
        let path = state.join(NAME);
        let mut registry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        registry["entries"][0]["revoked"] = json!(false);
        fs::write(path, serde_json_canonicalizer::to_vec(&registry).unwrap()).unwrap();
        assert!(generation(&state).is_err());
    }

    #[test]
    fn interrupted_first_registry_write_requires_reconciliation() -> Result<()> {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        let tmp = tempfile::tempdir()?;
        let state = tmp.path().join("state");
        fs::create_dir(&state)?;
        fs::set_permissions(&state, fs::Permissions::from_mode(0o700))?;
        let first = make_key(tmp.path(), "first");
        enroll(&state, "alice", &first);
        let registry: Value = serde_json::from_slice(&fs::read(state.join(NAME))?)?;
        fs::remove_file(state.join(NAME))?;
        fs::remove_file(state.join(REQUIRED))?;
        super::super::inbox::policy::save(&state.join(format!("{NAME}.initializing")), &registry)?;
        assert!(load_optional(&state).is_err());
        reconcile(&state)?;
        assert_eq!(load(&state)?.entries.len(), 1);
        assert!(!state.join(format!("{NAME}.initializing")).exists());
        Ok(())
    }
}

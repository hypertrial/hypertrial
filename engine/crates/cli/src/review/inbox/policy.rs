//! Changes are versioned by decision week. A later limit must never reinterpret
//! an earlier receipt or top up the current week's allowance.
use super::*;
use serde::Serialize;
use std::io::Read;

const NAME: &str = "review-policy-v1.json";
const REQUIRED: &str = "review-policy-created-v1.json";
const MAX: u64 = 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::review) struct Change {
    #[serde(deserialize_with = "digest")]
    tip: Digest,
    week: u64,
    weekly_limit: usize,
    fast_seconds: u32,
    nightly: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    owner: String,
    change: Change,
    #[serde(deserialize_with = "digest")]
    previous: Digest,
    #[serde(deserialize_with = "digest")]
    confirmation: Digest,
    body: Value,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    version: u8,
    initial: usize,
    history: Vec<Entry>,
}

impl Policy {
    pub(super) fn new(initial: usize) -> Self {
        Self {
            version: 1,
            initial,
            history: vec![],
        }
    }
    pub(super) fn limit(&self, week: u64) -> usize {
        self.history
            .iter()
            .rev()
            .find(|e| e.change.week < week)
            .map_or(self.initial, |e| e.change.weekly_limit)
    }
    fn current(&self, now: u64) -> Result<()> {
        if self.version != 1
            || !(1..=1000).contains(&self.initial)
            || self.history.last().is_some_and(|e| e.change.week > now)
        {
            return Err("invalid owner policy or clock rollback".into());
        }
        Ok(())
    }
    pub(super) fn pin(&self) -> Result<Digest> {
        Ok(Digest::of_bytes(&serde_json_canonicalizer::to_vec(self)?))
    }
    fn validate(&self, now: u64) -> Result<()> {
        self.current(now)?;
        let mut previous =
            Digest::of_bytes(&serde_json_canonicalizer::to_vec(&Self::new(self.initial))?);
        let mut last = 0;
        for entry in &self.history {
            let c = &entry.change;
            if entry.previous != previous
                || hash(&entry.body)? != entry.confirmation
                || entry.body["operation"] != "update_settings"
                || entry.body["owner"] != entry.owner
                || entry.body["previous"] != c.tip.to_string()
                || entry.body["next_weekly_limit"] != c.weekly_limit
                || entry.body["effective_week"] != c.week.checked_add(1).ok_or("week overflow")?
                || entry.body["fast_seconds"] != c.fast_seconds
                || entry.body["nightly"] != c.nightly
                || c.week < last
                || entry.owner.trim().is_empty()
                || !(1..=1000).contains(&c.weekly_limit)
                || !(1..=86400).contains(&c.fast_seconds)
            {
                return Err("invalid owner policy history".into());
            }
            previous = Digest::of_bytes(&serde_json_canonicalizer::to_vec(entry)?);
            last = c.week;
        }
        Ok(())
    }
    fn change(&mut self, change: Change, actor: &str, body: Value) -> Result<()> {
        let previous = match self.history.last() {
            Some(e) => Digest::of_bytes(&serde_json_canonicalizer::to_vec(e)?),
            None => self.pin()?,
        };
        self.history.push(Entry {
            owner: actor.into(),
            change,
            previous,
            confirmation: hash(&body)?,
            body,
        });
        self.validate(week()?)
    }
}

// The first successful state write is distinguishable from a missing file.
// Keep the full confirmed value until both it and its creation marker are durable.
fn transaction(path: &Path, name: &str) -> PathBuf {
    path.join(format!("{name}.initializing"))
}

pub(in crate::review) fn require_ready(path: &Path, name: &str) -> Result<()> {
    if transaction(path, name).symlink_metadata().is_ok() {
        return Err("interrupted owner-state initialization, run reconcile-feedback".into());
    }
    Ok(())
}

pub(in crate::review) fn save_initialized<T: Serialize>(
    path: &Path,
    name: &str,
    marker: &str,
    data: &T,
) -> Result<()> {
    require_ready(path, name)?;
    if path.join(marker).try_exists()? {
        return save(&path.join(name), data);
    }
    save(&transaction(path, name), data)?;
    finish_first(path, name, marker)
}

pub(in crate::review) fn finish_first(path: &Path, name: &str, marker: &str) -> Result<()> {
    let pending = transaction(path, name);
    let Some(value) = read_private::<Value>(&pending)? else {
        return Ok(());
    };
    let file = path.join(name);
    match read_private::<Value>(&file)? {
        Some(current) if current != value => {
            return Err("initialization conflicts with existing owner data".into());
        }
        None => save(&file, &value)?,
        _ => {}
    }
    save(&path.join(marker), &true)?;
    fs::remove_file(pending)?;
    File::open(path)?.sync_all()?;
    Ok(())
}

pub(super) fn reconcile_marker(path: &Path) -> Result<()> {
    finish_first(path, NAME, REQUIRED)?;
    if !path.join(REQUIRED).try_exists()?
        && let Some(policy) = read_private::<Policy>(&path.join(NAME))?
    {
        policy.validate(week()?)?;
        save(&path.join(REQUIRED), &true)?;
    }
    Ok(())
}

pub(super) fn read(path: &Path) -> Result<Option<Policy>> {
    require_ready(path, NAME)?;
    let marker = read_private::<bool>(&path.join(REQUIRED))?;
    let Some(policy) = read_private::<Policy>(&path.join(NAME))? else {
        if marker.is_some() {
            return Err("missing owner policy, recover the original before continuing".into());
        }
        return Ok(None);
    };
    if marker.is_none() && !policy.history.is_empty() {
        return Err("interrupted settings write, run reconcile-feedback".into());
    }
    if marker.is_some_and(|present| !present) {
        return Err("invalid owner policy marker".into());
    }
    policy.validate(week()?)?;
    Ok(Some(policy))
}

pub(in crate::review) fn read_private<T: serde::de::DeserializeOwned + Serialize>(
    path: &Path,
) -> Result<Option<T>> {
    let m = match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    if !m.is_file() || m.permissions().mode() & 0o077 != 0 || m.len() > MAX {
        return Err("invalid private owner file".into());
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(MAX + 1).read_to_end(&mut bytes)?;
    let data: T = serde_json::from_slice(&bytes)?;
    if m.len() != bytes.len() as u64 || bytes != serde_json_canonicalizer::to_vec(&data)? {
        return Err("owner file changed or noncanonical".into());
    }
    Ok(Some(data))
}

pub(in crate::review) fn save<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let dir = path.parent().ok_or("missing owner directory")?;
    let bytes = serde_json_canonicalizer::to_vec(value)?;
    if bytes.len() as u64 > MAX {
        return Err("owner file too large".into());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    File::open(dir)?.sync_all()?;
    Ok(())
}

fn snapshot(scope: &Scope, path: Option<&Path>, now: u64) -> Result<(Policy, Value)> {
    let ledger = path.map(load).transpose()?;
    snapshot_locked(scope, path.zip(ledger.as_ref()), now)
}

pub(super) fn view_locked(scope: &Scope, state: Option<(&Path, &Ledger)>) -> Result<Value> {
    Ok(snapshot_locked(scope, state, week()?)?.1)
}

fn snapshot_locked(
    scope: &Scope,
    state: Option<(&Path, &Ledger)>,
    now: u64,
) -> Result<(Policy, Value)> {
    let policy = match state {
        Some((path, ledger)) => {
            read(path)?.unwrap_or_else(|| Policy::new(ledger.limit.unwrap_or(3)))
        }
        None => Policy::new(3),
    };
    let (inventory, projects) = registry::overview(state.map(|(path, _)| path))?;
    let ledger = state.map(|(_, ledger)| ledger);
    let last = policy.history.last().map(|e| &e.change);
    let used = ledger
        .as_ref()
        .and_then(|l| l.issued.get(&now))
        .copied()
        .unwrap_or(0);
    let tip = hash(&json!([
        policy.pin()?,
        inventory,
        ledger.map_or(Digest::of_bytes(b""), |l| l.tip),
        now,
        scope.target,
        scope.revision,
        scope.network
    ]))?;
    let transfers =
        |provider| crate::transfer_policy::summary(&scope.state, &scope.target, provider);
    let view = json!({"tip":tip,"week":now,"weekly_limit":policy.limit(now),
        "next_weekly_limit":policy.limit(now+1),"fast_seconds":last.map_or(120,|c|c.fast_seconds),
        "nightly":last.is_some_and(|c|c.nightly),"used":used,"registered_projects":projects,
        "transfers":{"anthropic":transfers("anthropic"),"openai":transfers("openai")}});
    Ok((policy, view))
}

pub(in crate::review) fn timing(state: &Path) -> Result<(u32, bool)> {
    let path = registry::owner_path(state)?;
    if !path.try_exists()? {
        return Ok((120, false));
    }
    let lock = File::open(&path)?;
    lock.try_lock_shared()?;
    let policy = read(&path)?;
    Ok(policy
        .as_ref()
        .and_then(|p| p.history.last())
        .map_or((120, false), |e| (e.change.fast_seconds, e.change.nightly)))
}

#[cfg(test)]
fn view(scope: &Scope) -> Result<Value> {
    let path = dir(scope, false)?;
    let _guard = if let Some(ref path) = path {
        let guard = File::open(path)?;
        guard.try_lock_shared()?;
        Some(guard)
    } else {
        None
    };
    Ok(snapshot(scope, path.as_deref(), week()?)?.1)
}

pub(in crate::review) fn update(
    scope: &Scope,
    review: &Review,
    req: &Request,
    actor: &str,
) -> Result<Value> {
    update_with(scope, review, req, actor, |body| {
        confirmation::attest(body)?;
        scope.revalidate()
    })
}

fn update_with(
    scope: &Scope,
    review: &Review,
    req: &Request,
    actor: &str,
    confirm: impl FnOnce(&Value) -> Result<()>,
) -> Result<Value> {
    let c = req.settings.as_ref().ok_or("missing settings")?;
    if req.claim.is_some()
        || req.reason.is_some()
        || !(1..=1000).contains(&c.weekly_limit)
        || !(1..=86400).contains(&c.fast_seconds)
        || c.week != week()?
    {
        return Err("invalid settings or stale week".into());
    }
    let expected = Digest::from_hex(req.expected_log.as_deref().ok_or("missing decision pin")?)?;
    let path = dir(scope, true)?.ok_or("no owner directory")?;
    let lock = File::open(&path)?;
    lock.try_lock()?;
    let (mut policy, current) = snapshot(scope, Some(&path), c.week)?;
    if field(&current, "tip")? != c.tip || journal::read(scope, &review.history)?.digest != expected
    {
        return Err("stale owner settings".into());
    }
    let body = json!({"operation":"update_settings","claim":"Review settings","owner":actor,"target":scope.target,
        "revision":scope.revision,"network":scope.network,"expected_log":expected,
        "current_weekly_limit":policy.limit(c.week),"next_weekly_limit":c.weekly_limit,
        "effective_week":c.week+1,"fast_seconds":c.fast_seconds,"nightly":c.nightly,
        "previous":c.tip,"scope":"Owner settings for all registered projects. No model calls, new transfers or enforcement."});
    confirm(&body)?;
    let _guard = journal::guard_decision(scope, &review.history, expected)?;
    if week()? != c.week || field(&snapshot(scope, Some(&path), c.week)?.1, "tip")? != c.tip {
        return Err("settings changed during confirmation".into());
    }
    policy.change(c.clone(), actor, body)?;
    feedback::protect_legacy_writers(&path)?;
    save_initialized(&path, NAME, REQUIRED, &policy)?;
    Ok(json!({"recorded":"update_settings","settings":snapshot(scope,Some(&path),c.week)?.1}))
}

fn digest<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Digest, D::Error> {
    Digest::from_hex(&String::deserialize(d)?).map_err(serde::de::Error::custom)
}

#[cfg(test)]
mod tests;

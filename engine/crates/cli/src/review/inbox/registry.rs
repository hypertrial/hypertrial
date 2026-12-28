//! The owner registers a pinned local project and imports signed cases. No
//! request from the browser or a reviewing agent may select a filesystem path.
//! Presentation always reads the entire registered inventory under one lock.
use super::*;
use crate::review::reviewer_keys;
use serde::Serialize;

const REGISTRY: &str = "projects-v1.json";
const COMMITTED: &str = "registered-projects-created-v1.json";
const LINK: &str = "owner-v1.json";
const FEEDBACK: &str = "owner-feedback-v1";
// Older versions require feedback.jsonl to be a regular file. A directory at
// this name stops them from opening an independent local journal after linking.
const BARRIER: &str = "feedback.jsonl";
const MAX_CASES: usize = 256;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PinnedCase {
    dir: PathBuf,
    case: String,
    receipt: String,
}

impl PinnedCase {
    pub(super) fn as_case(&self) -> Result<Case<'_>> {
        if self.dir.canonicalize()? != self.dir {
            return Err("case location changed".into());
        }
        Ok(Case {
            dir: &self.dir,
            case: Digest::from_hex(&self.case)?,
            receipt: Digest::from_hex(&self.receipt)?,
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Project {
    state: PathBuf,
    source: PathBuf,
    repo: bool,
    revision: String,
    network: String,
    pub(super) cases: BTreeMap<String, PinnedCase>,
    confirmed_ms: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    automatic: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    suspended: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    retired: Vec<Retired>,
}

fn is_false(value: &bool) -> bool {
    !value
}

pub(in crate::review) fn retired_pins(
    scope: &Scope,
    owner_path: &Path,
) -> Result<BTreeMap<PathBuf, (Digest, Digest)>> {
    let registry = Registry::load(owner_path)?;
    let Some(project) = registry.projects.get(&scope.target) else {
        return Ok(BTreeMap::new());
    };
    if project.state != scope.state.canonicalize()?
        || project.source != scope.source.canonicalize()?
        || project.repo != scope.repo
        || project.revision != scope.revision.as_str()
        || project.network != scope.network.to_string()
    {
        return Ok(BTreeMap::new());
    }
    let mut pins = BTreeMap::new();
    for old in project
        .retired
        .iter()
        .filter(|r| r.revision == scope.revision.as_str())
        .flat_map(|r| r.stale_cases.values())
    {
        let pair = (
            Digest::from_hex(&old.case)?,
            Digest::from_hex(&old.receipt)?,
        );
        if pins
            .insert(old.dir.clone(), pair)
            .is_some_and(|prior| prior != pair)
        {
            return Err("conflicting retired case pins".into());
        }
    }
    Ok(pins)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Retired {
    revision: String,
    network: String,
    replaced_by: String,
    stale_cases: BTreeMap<String, PinnedCase>,
}

impl Project {
    pub(super) fn scope(&self, target: &str) -> Result<Scope> {
        if self.state.canonicalize()? != self.state || self.source.canonicalize()? != self.source {
            return Err("registered project location changed".into());
        }
        crate::commands::valid_target(target).map_err(|e| e.message)?;
        Ok(Scope {
            state: self.state.clone(),
            source: self.source.clone(),
            target: target.into(),
            repo: self.repo,
            revision: hypertrial_contracts::Revision::new(&self.revision)?,
            network: Digest::from_hex(&self.network)?,
            claim_count: 0,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Registry {
    version: u8,
    pub(super) projects: BTreeMap<String, Project>,
}
impl Registry {
    pub(super) fn load(path: &Path) -> Result<Self> {
        policy::require_ready(path, REGISTRY)?;
        let current = policy::read_private::<Self>(&path.join(REGISTRY))?;
        let marker = policy::read_private::<bool>(&path.join(COMMITTED))?;
        if marker.is_none() && current.as_ref().is_some_and(|r| !r.projects.is_empty()) {
            return Err("interrupted project registration, run reconcile-feedback".into());
        }
        if let Some(marker) = marker
            && (!marker || current.as_ref().is_none_or(|r| r.projects.is_empty()))
        {
            return Err(
                "registered project inventory missing or empty, recover before continuing".into(),
            );
        }
        let data = current.unwrap_or_else(|| Self {
            version: 1,
            projects: BTreeMap::new(),
        });
        if data.version != 1
            || data.projects.len() > 64
            || data.projects.values().map(|p| p.cases.len()).sum::<usize>() > MAX_CASES
        {
            return Err("invalid or oversized project inventory".into());
        }
        Ok(data)
    }
    pub(super) fn digest(&self) -> Result<Digest> {
        Ok(Digest::of_bytes(&serde_json_canonicalizer::to_vec(self)?))
    }
}

pub(super) fn reconcile_marker(path: &Path) -> Result<()> {
    policy::finish_first(path, REGISTRY, COMMITTED)?;
    if !path.join(COMMITTED).try_exists()?
        && let Some(registry) = policy::read_private::<Registry>(&path.join(REGISTRY))?
        && registry.version == 1
        && !registry.projects.is_empty()
    {
        policy::save(&path.join(COMMITTED), &true)?;
    }
    Registry::load(path)?;
    Ok(())
}

pub(super) fn overview(path: Option<&Path>) -> Result<(Digest, usize)> {
    let registry = match path {
        Some(dir) => Registry::load(dir)?,
        None => Registry {
            version: 1,
            projects: BTreeMap::new(),
        },
    };
    Ok((
        registry.digest()?,
        registry
            .projects
            .values()
            .filter(|project| !project.suspended)
            .count(),
    ))
}

#[cfg(test)]
pub(super) fn count(path: &Path) -> Result<usize> {
    Ok(overview(Some(path))?.1)
}

fn private(path: &Path) -> Result<()> {
    let meta = path.symlink_metadata()?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err("private owner directory required".into());
    }
    Ok(())
}

pub(in crate::review) fn owner_path(state: &Path) -> Result<PathBuf> {
    let local = state.canonicalize()?.join(FEEDBACK);
    match local.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(local),
        _ => private(&local)?,
    }
    let marker = local.join(BARRIER);
    let marker_is_dir = match marker.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {
            private(&marker)?;
            true
        }
        Ok(meta) if meta.is_file() => false,
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        _ => return Err("invalid feedback journal or rollback barrier".into()),
    };
    let Some(root) = policy::read_private::<PathBuf>(&local.join(LINK))? else {
        if marker_is_dir {
            return Err("interrupted owner binding, register again".into());
        }
        return Ok(local);
    };
    if root.file_name() != Some(std::ffi::OsStr::new(FEEDBACK))
        || root.canonicalize()? != root
        || root == local
        || root.join(LINK).symlink_metadata().is_ok()
        || !marker_is_dir
        || fs::read_dir(&marker)?.next().is_some()
        || fs::read_dir(&local)?.count() != 2
    {
        return Err("conflicting owner journals".into());
    }
    private(&root)?;
    Ok(root)
}

// Called only with the local directory exclusively locked. An older writer
// takes this same lock before presentation. Never replace an existing journal.
// The directory is published before its link, so interruption remains held.
fn validate_binding(local: &Path, root: &Path) -> Result<()> {
    for entry in fs::read_dir(local)? {
        let entry = entry?;
        if entry.file_name() == LINK {
            if policy::read_private::<PathBuf>(&entry.path())?.as_deref() != Some(root) {
                return Err("project has a different owner".into());
            }
        } else if entry.file_name() == BARRIER {
            private(&entry.path())?;
            if fs::read_dir(entry.path())?.next().is_some() {
                return Err("invalid rollback barrier".into());
            }
        } else {
            return Err("project has existing feedback, reconcile before registering".into());
        }
    }
    Ok(())
}

fn bind_owner(local: &Path, root: &Path) -> Result<()> {
    validate_binding(local, root)?;
    let barrier = local.join(BARRIER);
    match fs::DirBuilder::new().mode(0o700).create(&barrier) {
        Ok(()) => File::open(local)?.sync_all()?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    validate_binding(local, root)?;
    if policy::read_private::<PathBuf>(&local.join(LINK))?.is_none() {
        policy::save(&local.join(LINK), &root)?;
    }
    Ok(())
}

pub(super) fn owner_dir(root: &Path, create: bool) -> Result<PathBuf> {
    let root = root.canonicalize()?;
    let path = root.join(FEEDBACK);
    if owner_path(&root)? != path {
        return Err("expected the registered owner state".into());
    }
    if create
        && let Err(e) = fs::DirBuilder::new().mode(0o700).create(&path)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    private(&path)?;
    Ok(path)
}

// Inventory retirement follows immutable manifests, including same-revision
// replacements. This walk never carries a decision or grants authority.
fn descends(
    store: &Store,
    mut revision: String,
    mut digest: Digest,
    ancestor: (&str, Digest),
) -> Result<bool> {
    let mut seen = std::collections::BTreeSet::new();
    loop {
        if seen.len() >= 256 || !seen.insert(digest) {
            return Err("unbounded or cyclic registration history".into());
        }
        let manifest = store.network_manifest(&digest)?;
        if manifest.revision.as_str() != revision {
            return Err("registration manifest revision mismatch".into());
        }
        if (revision.as_str(), digest) == ancestor {
            return Ok(true);
        }
        let Some(previous) = manifest.previous else {
            return Ok(false);
        };
        revision = previous.revision.to_string();
        digest = previous.network;
    }
}

pub(super) fn current(scope: &Scope, store: &Store) -> Result<()> {
    if store.head(&scope.revision)? != Some(scope.network) {
        return Err("current project head cannot be established".into());
    }
    // A replacement may be several steps past the registered network. A
    // superseded immediate successor is not evidence that the branch ended.
    let mut frontier = vec![scope.network];
    let mut seen = std::collections::BTreeSet::new();
    while let Some(node) = frontier.pop() {
        if seen.len() >= 256 || !seen.insert(node) {
            return Err("unbounded or cyclic project successors".into());
        }
        for next in store.successors(&node)? {
            if store.head(&store.network_manifest(&next)?.revision)? == Some(next) {
                return Err(format!("update registered revision for {}", scope.target).into());
            }
            frontier.push(next);
        }
    }
    Ok(())
}

pub(in crate::review) fn register(args: &[OsString]) -> Result<()> {
    let [
        _,
        root,
        state,
        target,
        revision,
        network,
        kind,
        source,
        rest @ ..,
    ] = args
    else {
        return Err("register-review OWNER_STATE STATE TARGET REVISION NETWORK --repo|--snapshot PATH [--case DIR CASE_SHA256 FINAL_SHA256]...".into());
    };
    if !rest.len().is_multiple_of(4) || rest.len() / 4 > MAX_CASES {
        return Err("invalid case list".into());
    }
    let mut scope = Scope::parse(&[
        "register-review".into(),
        state.clone(),
        target.clone(),
        revision.clone(),
        network.clone(),
        kind.clone(),
        source.clone(),
    ])?;
    scope.state = scope.state.canonicalize()?;
    scope.source = scope.source.canonicalize()?;
    let root = Path::new(root).canonicalize()?;
    if root.starts_with(&scope.source) || scope.state.starts_with(&scope.source) {
        return Err("owner state inside target".into());
    }
    let mut cases = vec![];
    for [flag, dir, case, receipt] in rest.as_chunks::<4>().0 {
        if flag != "--case" {
            return Err("invalid case flag".into());
        }
        let dir = Path::new(dir).canonicalize()?;
        if dir.starts_with(&scope.source) {
            return Err("case inside target".into());
        }
        cases.push(PinnedCase {
            dir,
            case: case.to_str().ok_or("case pin")?.to_owned(),
            receipt: receipt.to_str().ok_or("receipt pin")?.to_owned(),
        });
    }
    let result = register_with(&root, &scope, cases, confirmation::attest)?;
    println!("{result}");
    Ok(())
}

pub(in crate::review) fn suspend(args: &[OsString]) -> Result<()> {
    let [_, root, target] = args else {
        return Err("suspend-review OWNER_STATE TARGET".into());
    };
    let target = target.to_str().ok_or("invalid target")?;
    crate::commands::valid_target(target).map_err(|e| e.message)?;
    let result = suspend_with(Path::new(root), target, confirmation::attest)?;
    println!("{result}");
    Ok(())
}

fn suspend_with(
    root: &Path,
    target: &str,
    confirm: impl FnOnce(&Value) -> Result<()>,
) -> Result<Value> {
    let root = root.canonicalize()?;
    let path = owner_dir(&root, false)?;
    let guard = File::open(&path)?;
    guard.try_lock()?;
    let mut registry = Registry::load(&path)?;
    let previous = registry.digest()?;
    let feedback = load(&path)?.tip;
    let project = registry
        .projects
        .get_mut(target)
        .ok_or("project is not registered")?;
    if project.suspended {
        return Err("project is already suspended".into());
    }
    let body = json!({"operation":"suspend_review","claim":"Suspend a registered project",
        "target":target,"owner_state":root,"state":project.state,"source":project.source,
        "revision":project.revision,"network":project.network,"previous":previous,
        "feedback_tip":feedback,
        "scope":"Exclude this project from the shared inbox and stop automatic refresh until a new owner opt-in. Preserve its evidence, decisions and attention usage."});
    project.suspended = true;
    let next = registry.digest()?;
    confirm(&body)?;
    if Registry::load(&path)?.digest()? != previous || load(&path)?.tip != feedback {
        return Err("owner inventory changed".into());
    }
    policy::save_initialized(&path, REGISTRY, COMMITTED, &registry)?;
    Ok(json!({"suspended":target,"inventory":next}))
}

// Match the restricted Git environment used for snapshot reads. Only the
// current checkout is consulted and no target code is executed.
fn git_value(directory: &Path, args: &[&str]) -> Result<String> {
    let mut command = std::process::Command::new("git");
    command.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    let output = command
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "--no-pager",
            "--no-replace-objects",
            "-C",
        ])
        .arg(directory)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()?;
    if !output.status.success() || output.stdout.len() > 4096 {
        return Err("cannot determine current Git checkout".into());
    }
    Ok(std::str::from_utf8(&output.stdout)?
        .strip_suffix('\n')
        .ok_or("invalid Git output")?
        .to_owned())
}

fn checkout_revision(source: &Path) -> Result<hypertrial_contracts::Revision> {
    let revision = git_value(source, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    Ok(hypertrial_contracts::Revision::new(&revision)?)
}

pub(in crate::review) fn discover(args: &[OsString]) -> Result<()> {
    let [_, owner, state, target] = args else {
        return Err("discover-review OWNER_STATE STATE TARGET".into());
    };
    let cwd = std::env::current_dir()?.canonicalize()?;
    let source =
        PathBuf::from(git_value(&cwd, &["rev-parse", "--show-toplevel"])?).canonicalize()?;
    if !cwd.starts_with(&source) {
        return Err("checkout root does not contain current directory".into());
    }
    super::super::Repository::open(&source)?;
    let revision = checkout_revision(&source)?;
    let state = Path::new(state).canonicalize()?;
    let owner = Path::new(owner).canonicalize()?;
    let target = target.to_str().ok_or("invalid target")?;
    crate::commands::valid_target(target).map_err(|e| e.message)?;
    let store = Store::open_read_only(&state, target)?;
    let network = store
        .head(&revision)?
        .ok_or("no reviewed head for current checkout")?;
    let scope = Scope {
        state,
        source,
        target: target.into(),
        revision,
        network,
        repo: true,
        claim_count: 0,
    };
    let result = register_internal(&owner, &scope, vec![], true, confirmation::attest)?;
    println!("{result}");
    Ok(())
}

fn signed_inventory(
    scope: &Scope,
    keys: Option<&reviewer_keys::Registry>,
    project: &Project,
    replacing: bool,
) -> Result<(Vec<PinnedCase>, File)> {
    let (paths, inventory) = super::super::case_dirs(scope)?;
    let inventory = inventory.ok_or("designated case directory is missing")?;
    if paths.len() > MAX_CASES {
        return Err("too many case directories".into());
    }
    let mut cases = Vec::new();
    let historical: Vec<_> = project
        .retired
        .iter()
        .filter(|r| r.revision == scope.revision.as_str())
        .flat_map(|r| r.stale_cases.values())
        .collect();
    for old in &historical {
        if !paths.contains(&old.dir) {
            return Err("retired signed case missing".into());
        }
        let case = old.as_case()?;
        dossier::verify_retired_loaded(
            case.dir,
            case.case,
            case.receipt,
            keys.ok_or("reviewer registry required")?,
        )?;
    }
    for path in paths {
        if historical.iter().any(|old| old.dir == path) {
            continue;
        }
        let exists = |name| -> Result<bool> {
            match fs::symlink_metadata(path.join(name)) {
                Ok(m) if m.is_file() => Ok(true),
                Ok(_) => Err("invalid signed review file".into()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(e.into()),
            }
        };
        match (exists("first.json")?, exists("second.json")?) {
            (false, false) => continue,
            (true, true) => {}
            _ => return Err("incomplete signed case".into()),
        }
        let keys = keys.ok_or("reviewer registry required")?;
        let (case, receipt) = match dossier::discover_signed(&path, keys) {
            Err(err) if replacing && err.is::<reviewer_keys::Revoked>() => {
                let old = project
                    .cases
                    .values()
                    .find(|old| old.dir == path)
                    .ok_or(err)?;
                let case = old.as_case()?;
                dossier::verify_retired_loaded(case.dir, case.case, case.receipt, keys)?;
                continue;
            }
            other => other?.ok_or("incomplete signed case")?,
        };
        cases.push(PinnedCase {
            dir: path,
            case: case.to_string(),
            receipt: receipt.to_string(),
        });
    }
    Ok((cases, inventory))
}

fn verify_automatic_inventory(
    project: &Project,
    scope: &Scope,
    keys: Option<&reviewer_keys::Registry>,
) -> Result<File> {
    if checkout_revision(&scope.source)? != scope.revision {
        return Err("checkout revision changed".into());
    }
    let (discovered, inventory) = signed_inventory(scope, keys, project, false)?;
    let mut registered: Vec<_> = project.cases.values().cloned().collect();
    registered.sort_by(|a, b| a.dir.cmp(&b.dir));
    if registered != discovered {
        return Err("signed case inventory changed, refresh project".into());
    }
    Ok(inventory)
}

fn register_with(
    root: &Path,
    scope: &Scope,
    cases: Vec<PinnedCase>,
    confirm: impl FnOnce(&Value) -> Result<()>,
) -> Result<Value> {
    register_internal(root, scope, cases, false, confirm)
}

fn register_internal(
    root: &Path,
    scope: &Scope,
    mut cases: Vec<PinnedCase>,
    automatic: bool,
    confirm: impl FnOnce(&Value) -> Result<()>,
) -> Result<Value> {
    crate::commands::reject_source_overlap(&root.join(FEEDBACK), &scope.source)?;
    crate::commands::reject_source_overlap(&scope.state.join(FEEDBACK), &scope.source)?;
    let path = owner_dir(root, true)?;
    let local = scope.state.join(FEEDBACK);
    let guard = File::open(&path)?;
    guard.try_lock()?;
    let _link_guard = if local != path {
        if let Err(e) = fs::DirBuilder::new().mode(0o700).create(&local)
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
        private(&local)?;
        let guard = File::open(&local)?;
        guard.try_lock()?;
        validate_binding(&local, &path)?;
        Some(guard)
    } else {
        None
    };
    let feedback = load(&path)?.tip;
    let mut data = Registry::load(&path)?;
    let previous = data.digest()?;
    let store = scope.pinned()?;
    current(scope, &store)?;
    let review = scope.load(&store)?;
    let log = journal::read(scope, &review.history)?.digest;
    let _decisions = journal::guard_decision(scope, &review.history, log)?;
    let mut project = Project {
        state: scope.state.clone(),
        source: scope.source.clone(),
        repo: scope.repo,
        revision: scope.revision.to_string(),
        network: scope.network.to_string(),
        cases: BTreeMap::new(),
        confirmed_ms: BTreeMap::new(),
        automatic: false,
        suspended: false,
        retired: Vec::new(),
    };
    let mut previously_authorized = false;
    if let Some(old) = data.projects.get(&scope.target) {
        if old.state != scope.state {
            return Err("target already registered to another store".into());
        }
        if automatic && (old.source != scope.source || !old.repo || !scope.repo) {
            return Err("automatic registration identity changed".into());
        }
        previously_authorized = automatic && old.automatic && !old.suspended;
        project.automatic =
            !old.suspended && old.automatic && old.source == scope.source && old.repo == scope.repo;
        project.retired = old.retired.clone();
        if old.revision == project.revision && old.network == project.network {
            project.cases = old.cases.clone();
            project.confirmed_ms = old.confirmed_ms.clone();
        } else {
            if !descends(
                &store,
                project.revision.clone(),
                scope.network,
                (&old.revision, Digest::from_hex(&old.network)?),
            )? {
                return Err("registered revision is not a verified ancestor".into());
            }
            // Earlier signatures name an exact revision. Keep those cases as stale
            // history and reconcile every current failure before selecting again.
            if !old.cases.is_empty() {
                project.retired.push(Retired {
                    revision: old.revision.clone(),
                    network: old.network.clone(),
                    replaced_by: project.network.clone(),
                    stale_cases: old.cases.clone(),
                });
            }
        }
    }
    let _keys = File::open(root)?;
    _keys.try_lock_shared()?;
    let key_snapshot = if automatic {
        reviewer_keys::load_optional(root)?
    } else if cases.is_empty() && project.cases.is_empty() {
        None
    } else {
        Some(reviewer_keys::load(root)?)
    };
    let key_pin = key_snapshot
        .as_ref()
        .map(|keys| keys.generation())
        .transpose()?;
    if automatic {
        let (discovered, inventory) =
            signed_inventory(scope, key_snapshot.as_ref(), &project, true)?;
        cases = discovered;
        drop(inventory);
    }
    let context = if cases.is_empty() && project.cases.is_empty() {
        None
    } else {
        Some(PacketContext::new(scope, &store)?)
    };
    let mut submitted = std::collections::BTreeSet::new();
    for case in cases {
        let item = prepare_with_context(
            scope,
            &store,
            &review,
            &case.as_case()?,
            key_snapshot.as_ref(),
            context.as_ref().ok_or("missing packet context")?,
        )?;
        let key = item.finding.to_string();
        if !submitted.insert(item.finding) {
            return Err("duplicate registered occurrence".into());
        }
        if let Some(old) = project.cases.get(&key).filter(|old| **old != case) {
            // A re-review may replace unusable signatures. Never swap a valid
            // candidate for another score, and never create a new occurrence.
            let existing = old.as_case()?;
            match prepare_with_context(
                scope,
                &store,
                &review,
                &existing,
                key_snapshot.as_ref(),
                context.as_ref().ok_or("missing packet context")?,
            ) {
                Err(err) if err.is::<reviewer_keys::Revoked>() => {
                    dossier::verify_retired_loaded(
                        existing.dir,
                        existing.case,
                        existing.receipt,
                        key_snapshot.as_ref().ok_or("reviewer registry required")?,
                    )?;
                }
                Err(err) => return Err(err),
                Ok(_) => return Err("conflicting active case".into()),
            }
            project.retired.push(Retired {
                revision: project.revision.clone(),
                network: project.network.clone(),
                replaced_by: project.network.clone(),
                stale_cases: BTreeMap::from([(key.clone(), old.clone())]),
            });
            project.confirmed_ms.remove(&key);
        }
        project.confirmed_ms.entry(key.clone()).or_insert(now_ms()?);
        project.cases.insert(key, case);
    }
    if automatic {
        if project
            .cases
            .keys()
            .any(|id| Digest::from_hex(id).map_or(true, |digest| !submitted.contains(&digest)))
        {
            return Err("designated case directory omits a registered occurrence".into());
        }
        let mut prepared = Vec::new();
        for case in project.cases.values() {
            prepared.push(prepare_with_context(
                scope,
                &store,
                &review,
                &case.as_case()?,
                key_snapshot.as_ref(),
                context.as_ref().ok_or("missing packet context")?,
            )?);
        }
        // A recheck leaves the previous report unreferenced. Record the
        // verified retirement even when that notice still holds the review.
        // Presentation always reconciles every current project, including
        // those with no candidates, and cannot spend a slot under this hold.
        let retirement_only = previously_authorized
            && prepared.is_empty()
            && review.holds.len() == 1
            && review.holds.contains("store_notices")
            && project.retired.iter().any(|group| {
                group.revision == project.revision
                    && group.network != project.network
                    && group.replaced_by == project.network
            });
        if !retirement_only {
            reconcile_automatic(&review, &prepared)?;
        }
        project.automatic = true;
        verify_automatic_inventory(&project, scope, key_snapshot.as_ref())?;
    }
    data.projects.insert(scope.target.clone(), project);
    if data.projects.len() > 64
        || data.projects.values().map(|p| p.cases.len()).sum::<usize>() > MAX_CASES
    {
        return Err("inventory exceeds bound, no cases omitted".into());
    }
    let next = data.digest()?;
    let body = json!({"operation":"register_review","claim":"Project registration","target":scope.target,
        "expected_log":log,"feedback_tip":feedback,"revision":scope.revision,
        "network":scope.network,"source":scope.source,"state":scope.state,"owner_state":root,
        "retired_groups":data.projects[&scope.target].retired.len(),
        "inventory":next,"previous":previous,"case_count":data.projects[&scope.target].cases.len(),
        "automatic_discovery":automatic,
        "scope":if automatic {"Allow automatic refresh of this exact project and its designated cases for the shared owner allowance. No finding is presented or approved."} else {"Register this pinned review for the shared owner allowance. No finding is presented or approved."}});
    if !previously_authorized {
        confirm(&body)?;
    }
    if automatic && checkout_revision(&scope.source)? != scope.revision {
        return Err("checkout revision changed during registration".into());
    }
    if Registry::load(&path)?.digest()? != previous
        || load(&path)?.tip != feedback
        || key_pin.is_some_and(|pin| reviewer_keys::generation(root).ok() != Some(pin))
    {
        return Err("registration changed".into());
    }
    let _inventory = verify_project(
        &data.projects[&scope.target],
        scope,
        &store,
        log,
        key_snapshot.as_ref(),
    )?;
    // Persist the binding first. A crash can delay enrollment, never create
    // a second budget. The same command can finish an interrupted registration.
    feedback::protect_legacy_writers(&path)?;
    if local != path {
        bind_owner(&local, &path)?;
    }
    policy::save_initialized(&path, REGISTRY, COMMITTED, &data)?;
    Ok(json!({"registered":scope.target,"inventory":next,"projects":data.projects.len()}))
}

// A project may be registered before its reviews finish. A global presentation
// must account for every behavioral failure in its pinned engine report. An
// unresolved, held or missing case cannot silently give a lower item priority.
fn reconcile(review: &Review, items: &[Prepared]) -> Result<()> {
    reconcile_mode(review, items, false)
}

fn reconcile_automatic(review: &Review, items: &[Prepared]) -> Result<()> {
    reconcile_mode(review, items, true)
}

fn reconcile_mode(review: &Review, items: &[Prepared], allow_unsigned: bool) -> Result<()> {
    let mut expected = std::collections::BTreeSet::new();
    for finding in review.report["findings"]
        .as_array()
        .ok_or("missing findings inventory")?
    {
        if finding["kind"] != "behavior_changed" {
            continue;
        }
        let claim = finding["claim"].as_str().ok_or("missing finding claim")?;
        let checks = finding["checks"]
            .as_array()
            .filter(|v| !v.is_empty())
            .ok_or("missing finding checks")?;
        for check in checks {
            expected.insert((claim, check.as_str().ok_or("missing finding check")?));
        }
    }
    let actual: std::collections::BTreeSet<_> = items
        .iter()
        .map(|p| (p.claim.as_str(), p.check.as_str()))
        .collect();
    if (!allow_unsigned && actual != expected)
        || (allow_unsigned && !actual.is_subset(&expected))
        || actual.len() != items.len()
        || !review.holds.is_empty()
    {
        return Err("registered project requires complete review of all current failures".into());
    }
    Ok(())
}

// The trusted state locks do not prevent edits to external snapshots or case
// directories. Reopen and revalidate them after the biometric dialog returns.
fn verify_project(
    project: &Project,
    scope: &Scope,
    store: &Store,
    decision: Digest,
    keys: Option<&reviewer_keys::Registry>,
) -> Result<Option<File>> {
    current(scope, store)?;
    let inventory = if project.automatic {
        Some(verify_automatic_inventory(project, scope, keys)?)
    } else {
        None
    };
    let review = scope.load(store)?;
    if journal::read(scope, &review.history)?.digest != decision {
        return Err("project decisions changed".into());
    }
    let context = if project.cases.is_empty() {
        None
    } else {
        Some(PacketContext::new(scope, store)?)
    };
    for (id, case) in &project.cases {
        let item = prepare_with_context(
            scope,
            store,
            &review,
            &case.as_case()?,
            keys,
            context.as_ref().ok_or("missing packet context")?,
        )?;
        if item.finding.to_string() != *id {
            return Err("registered evidence changed".into());
        }
    }
    Ok(inventory)
}

pub(in crate::review) fn present(
    root: &Path,
    owner: &str,
    confirm: impl FnOnce(&Value) -> Result<()>,
) -> Result<Value> {
    let root = root.canonicalize()?;
    let path = owner_dir(&root, false)?;
    let guard = File::open(&path)?;
    guard.try_lock()?;
    let keys = File::open(&root)?;
    keys.try_lock_shared()?;
    let registry = Registry::load(&path)?;
    if registry.projects.values().all(|project| project.suspended) {
        return Err("no registered projects".into());
    }
    let inventory = registry.digest()?;
    let key_snapshot = reviewer_keys::load(&root)?;
    let key_pin = key_snapshot.generation()?;
    let ledger = load(&path)?;
    let limit = ledger.limit.unwrap_or(3);
    let policy = policy::read(&path)?.map(|p| p.pin()).transpose()?;
    let mut kept = Vec::new();
    let mut candidates = Vec::new();
    let mut decision_pins = Vec::new();
    for (target, project) in registry
        .projects
        .iter()
        .filter(|(_, project)| !project.suspended)
    {
        let scope = project.scope(target)?;
        if owner_path(&scope.state)? != path {
            return Err("project owner binding changed".into());
        }
        let store = scope.pinned()?;
        current(&scope, &store)?;
        let review = scope.load(&store)?;
        let log = journal::read(&scope, &review.history)?;
        let lock = journal::guard_decision(&scope, &review.history, log.digest)?;
        decision_pins.push(log.digest);
        let start = candidates.len();
        let context = if project.cases.is_empty() {
            None
        } else {
            Some(PacketContext::new(&scope, &store)?)
        };
        for (id, case) in &project.cases {
            let mut item = prepare_with_context(
                &scope,
                &store,
                &review,
                &case.as_case()?,
                Some(&key_snapshot),
                context.as_ref().ok_or("missing packet context")?,
            )?;
            item.confirmed_ms = Some(
                *project
                    .confirmed_ms
                    .get(id)
                    .ok_or("missing signed review time")?,
            );
            if item.finding.to_string() != *id {
                return Err("registered occurrence changed".into());
            }
            candidates.push(item);
        }
        if project.automatic {
            verify_automatic_inventory(project, &scope, Some(&key_snapshot))?;
            reconcile_automatic(&review, &candidates[start..])
                .map_err(|err| format!("{target}: {err}"))?;
        } else {
            reconcile(&review, &candidates[start..]).map_err(|err| format!("{target}: {err}"))?;
        }
        // Only this fully reconciled signed project may explain a sibling
        // result in the claim's unqualified records.
        if reconcile(&review, &candidates[start..]).is_ok() {
            prior::qualify_siblings(&review, &mut candidates[start..]);
        }
        kept.push((store, lock));
    }
    if candidates.is_empty() {
        return Err("no registered candidates".into());
    }
    let binding = hash(&json!([
        inventory,
        key_pin,
        policy,
        decision_pins,
        ledger.tip,
        limit
    ]))?;
    let mut inventories = Vec::new();
    let result = present_prepared(&path, &candidates, limit, owner, Some(binding), |body| {
        confirm(body)?;
        if Registry::load(&path)?.digest()? != inventory
            || reviewer_keys::generation(&root)? != key_pin
            || load(&path)?.tip != ledger.tip
            || policy::read(&path)?.map(|p| p.pin()).transpose()? != policy
        {
            return Err("owner inventory changed".into());
        }
        for (((target, project), (store, _)), decision) in registry
            .projects
            .iter()
            .filter(|(_, project)| !project.suspended)
            .zip(&kept)
            .zip(&decision_pins)
        {
            let scope = project.scope(target)?;
            if owner_path(&scope.state)? != path {
                return Err("project owner changed".into());
            }
            if let Some(inventory) =
                verify_project(project, &scope, store, *decision, Some(&key_snapshot))?
            {
                inventories.push(inventory);
            }
        }
        Ok(())
    });
    drop(inventories);
    result
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod suspension_tests;

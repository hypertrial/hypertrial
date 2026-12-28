//! Explicit owner-authorized preparation to a private local report ledger.
use super::*;
use crate::review::reviewer_keys;
use hypertrial_publication::{OwnerVerifier, RateLimit};

// The owner sees this rate in the consent dialog. A separate export or live
// publication is never performed by this command.
const RATE: RateLimit = RateLimit {
    count: 3,
    window_seconds: 7 * 86400,
};
const ANCHOR: &str = "report-ledger-anchor-v1.json";
const PENDING: &str = "report-ledger-pending-v1.json";
const SINK_PIN: &str = "report-sink-v1.json";
const MAX_PACKET: u64 = 512 * 1024;

pub(super) struct Inputs<'a> {
    pub(super) root: &'a Path,
    pub(super) finding: Digest,
    pub(super) sink: &'a Path,
    pub(super) title: &'a str,
    pub(super) description: &'a str,
}

fn private_directory(path: &Path) -> Result<PathBuf> {
    let meta = path.symlink_metadata()?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err("a private local directory is required".into());
    }
    let canonical = path.canonicalize()?;
    if canonical.symlink_metadata()?.permissions().mode() & 0o077 != 0 {
        return Err("unsafe local directory".into());
    }
    Ok(canonical)
}

fn ledger_bytes(sink: &Path) -> Result<Vec<u8>> {
    let file = sink.join("reports.json");
    let meta = match file.symlink_metadata() {
        Ok(meta) if meta.is_file() && meta.len() <= 32 * 1024 * 1024 => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(b"[]".to_vec()),
        _ => return Err("invalid report ledger".into()),
    };
    let bytes = fs::read(file)?;
    let value: Vec<Value> = serde_json::from_slice(&bytes)?;
    if bytes.len() as u64 != meta.len() || serde_json_canonicalizer::to_vec(&value)? != bytes {
        return Err("invalid report ledger bytes".into());
    }
    Ok(bytes)
}

// A durable pending item binds the previous ledger and exact approved report.
// A crash can leave either side of the append, both of which can be reconciled.
fn reconcile(path: &Path, sink: &Path) -> Result<Digest> {
    let anchor = policy::read_private::<Value>(&path.join(ANCHOR))?;
    let pin = policy::read_private::<PathBuf>(&path.join(SINK_PIN))?;
    let Some(anchor) = anchor else {
        if pin.is_some() || path.join(PENDING).try_exists()? {
            return Err("missing report ledger anchor".into());
        }
        if ledger_bytes(sink)? != b"[]" {
            return Err("unanchored report ledger".into());
        }
        return Ok(Digest::of_bytes(b"[]"));
    };
    if anchor["sink"] != json!(sink) || pin.as_ref().is_some_and(|p| p != sink) {
        return Err("report sink binding changed".into());
    }
    let old = field(&anchor, "digest")?;
    let bytes = ledger_bytes(sink)?;
    let actual = Digest::of_bytes(&bytes);
    if let Some(pending) = policy::read_private::<Value>(&path.join(PENDING))? {
        let previous = field(&pending, "previous")?;
        let report = field(&pending, "report")?;
        if actual == previous && old == previous {
            // No append completed.
        } else {
            let mut rows: Vec<Value> = serde_json::from_slice(&bytes)?;
            let last = rows.pop().ok_or("missing report transaction")?;
            if field(&last, "digest")? != report
                || hash(&last["report"])? != report
                || Digest::of_bytes(&serde_json_canonicalizer::to_vec(&rows)?) != previous
                || (old != previous && old != actual)
            {
                return Err("report transaction does not extend the anchored ledger".into());
            }
            if old != actual {
                policy::save(&path.join(ANCHOR), &json!({"sink":sink,"digest":actual}))?;
            }
        }
        fs::remove_file(path.join(PENDING))?;
        File::open(path)?.sync_all()?;
    } else if actual != old {
        return Err("report ledger missing or changed; recover the original ledger".into());
    }
    if pin.is_none() {
        policy::save(&path.join(SINK_PIN), &sink)?;
    }
    Ok(actual)
}

fn packet(dir: &Path, expected: Digest) -> Result<String> {
    let path = dir.join("packet.json");
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 || meta.len() > MAX_PACKET {
        return Err("invalid report packet".into());
    }
    let bytes = fs::read(path)?;
    if bytes.len() as u64 != meta.len() || Digest::of_bytes(&bytes) != expected {
        return Err("report packet changed".into());
    }
    Ok(String::from_utf8(bytes)?)
}

struct Confirm<'a> {
    ask: &'a dyn Fn(&Value) -> Result<()>,
    recheck: &'a dyn Fn() -> Result<()>,
    pin_sink: &'a dyn Fn(Digest) -> Result<()>,
    target: &'a str,
    claim: &'a str,
    owner: &'a str,
    pub(super) sink: &'a Path,
    packet: &'a str,
}
impl OwnerVerifier for Confirm<'_> {
    fn verify(
        &self,
        report: &hypertrial_publication::Prepared,
    ) -> std::result::Result<(), hypertrial_publication::Error> {
        let verify = || -> Result<()> {
            let exact = report.canonical_bytes();
            let report_value: Value = serde_json::from_slice(&exact)?;
            if Digest::of_bytes(&exact) != report.digest()
                || Digest::of_bytes(self.packet.as_bytes()) != report.packet_digest()
            {
                return Err("report bytes changed".into());
            }
            (self.ask)(
                &json!({"operation":"verify_reproducer","target":self.target,"claim":self.claim,
                "owner":self.owner,"packet_sha256":report.packet_digest(),"packet":self.packet,
                "scope":"I personally checked this exact reproduction and independently verified the reviewers."}),
            )?;
            (self.recheck)()?;
            (self.ask)(
                &json!({"operation":"prepare_local_report","target":self.target,"claim":self.claim,
                "owner":self.owner,"report_sha256":report.digest(),"report":report_value,"sink":self.sink,
                "rate":{"maximum":RATE.count,"window_seconds":RATE.window_seconds},
                "scope":"I consent to recording these exact report bytes locally. This does not send or publish them."}),
            )?;
            (self.recheck)()?;
            (self.pin_sink)(report.digest())?;
            Ok(())
        };
        verify().map_err(|_| hypertrial_publication::Error::Consent)
    }
}

pub(super) fn prepare_with(
    input: &Inputs<'_>,
    owner: &str,
    ask: impl Fn(&Value) -> Result<()>,
) -> Result<Value> {
    let root = private_directory(input.root)?;
    let sink = private_directory(input.sink)?;
    let path = registry::owner_dir(&root, false)?;
    let owner_guard = File::open(&path)?;
    owner_guard.try_lock()?;
    let previous_sink = policy::read_private::<PathBuf>(&path.join(SINK_PIN))?;
    if previous_sink
        .as_ref()
        .is_some_and(|existing| existing != &sink)
    {
        return Err("a different owner report sink is already registered".into());
    }
    let prior_ledger = reconcile(&path, &sink)?;
    let previous_sink = policy::read_private::<PathBuf>(&path.join(SINK_PIN))?;
    let keys_guard = File::open(&root)?;
    keys_guard.try_lock_shared()?;
    let registry = registry::Registry::load(&path)?;
    let inventory = registry.digest()?;
    let key_snapshot = reviewer_keys::load(&root)?;
    let keys = key_snapshot.generation()?;
    let ledger = load(&path)?;
    let shown = ledger
        .items
        .get(&input.finding)
        .ok_or("finding has not been presented to the owner")?;
    let target = shown["target"].as_str().ok_or("missing presented target")?;
    let project = registry
        .projects
        .get(target)
        .ok_or("project is no longer registered")?;
    let case = project
        .cases
        .get(&input.finding.to_string())
        .ok_or("case is no longer current")?
        .as_case()?;
    if field(shown, "case")? != case.case || field(shown, "receipt")? != case.receipt {
        return Err("presented case changed".into());
    }
    let scope = project.scope(target)?;
    if sink.starts_with(&scope.source)
        || scope.state.starts_with(&scope.source)
        || root.starts_with(&scope.source)
    {
        return Err("local report sink and state must be outside target source".into());
    }
    let store = scope.pinned()?;
    registry::current(&scope, &store)?;
    let review = scope.load(&store)?;
    let log = journal::read(&scope, &review.history)?.digest;
    let _decisions = journal::guard_decision(&scope, &review.history, log)?;
    let prepared = prepare(&scope, &store, &review, &case, Some(&key_snapshot))?;
    if prepared.finding != input.finding
        || shown["target"] != scope.target
        || shown["revision"] != scope.revision.as_str()
        || shown["network"] != scope.network.to_string()
        || field(shown, "disposition")? != prepared.pin
    {
        return Err("finding is stale or no longer independently confirmed".into());
    }
    let packet_text = packet(case.dir, prepared.evidence)?;
    let report = hypertrial_publication::prepare(
        &candidate(&prepared)?,
        &packet_text,
        input.title,
        input.description,
    )?;
    let recheck = || -> Result<()> {
        if policy::read_private::<PathBuf>(&path.join(SINK_PIN))? != previous_sink
            || private_directory(&sink)? != sink
            || registry::Registry::load(&path)?.digest()? != inventory
            || reviewer_keys::generation(&root)? != keys
            || load(&path)?.tip != ledger.tip
        {
            return Err("owner state changed during confirmation".into());
        }
        registry::current(&scope, &store)?;
        let current = scope.load(&store)?;
        if journal::read(&scope, &current.history)?.digest != log {
            return Err("decision changed during confirmation".into());
        }
        let again = prepare(&scope, &store, &current, &case, Some(&key_snapshot))?;
        if again.finding != prepared.finding
            || again.pin != prepared.pin
            || packet(case.dir, again.evidence)? != packet_text
        {
            return Err("reviewed evidence changed during confirmation".into());
        }
        Ok(())
    };
    let pin_sink = |digest| -> Result<()> {
        if ledger_bytes(&sink).map(|bytes| Digest::of_bytes(&bytes))? != prior_ledger {
            return Err("report ledger changed during confirmation".into());
        }
        if previous_sink.is_none() {
            policy::save(
                &path.join(ANCHOR),
                &json!({"sink":sink,"digest":prior_ledger}),
            )?;
            policy::save(&path.join(SINK_PIN), &sink)?;
        }
        policy::save(
            &path.join(PENDING),
            &json!({"previous":prior_ledger,"report":digest}),
        )?;
        Ok(())
    };
    let verifier = Confirm {
        ask: &ask,
        recheck: &recheck,
        pin_sink: &pin_sink,
        target,
        claim: &prepared.claim,
        owner,
        sink: &sink,
        packet: &packet_text,
    };
    let receipt = hypertrial_publication::record(&sink, &report, RATE, &verifier)?;
    reconcile(&path, &sink)?;
    Ok(
        json!({"format":"hypertrial-local-report-receipt/1","finding":input.finding,
        "report_sha256":receipt.digest,"recorded_at":receipt.recorded_at,"sink":sink,
        "permitted_to_publish":false}),
    )
}

pub(in crate::review) fn run(args: &[OsString]) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err("report preparation requires an interactive owner terminal".into());
    }
    let [
        _,
        root,
        finding,
        sink_flag,
        sink,
        title_flag,
        title,
        desc_flag,
        description,
    ] = args
    else {
        return Err("prepare-report OWNER_STATE FINDING --sink PRIVATE_DIRECTORY --title TITLE --description TEXT".into());
    };
    if sink_flag != "--sink" || title_flag != "--title" || desc_flag != "--description" {
        return Err("invalid report arguments".into());
    }
    let finding = Digest::from_hex(finding.to_str().ok_or("invalid finding")?)?;
    let input = Inputs {
        root: Path::new(root),
        finding,
        sink: Path::new(sink),
        title: title.to_str().ok_or("invalid title")?,
        description: description.to_str().ok_or("invalid description")?,
    };
    eprintln!(
        "Enter your name for attribution. You will separately confirm the reproduction and exact local report."
    );
    let mut name = String::new();
    io::stdin().read_line(&mut name)?;
    let name = name.trim();
    if name.is_empty() || name.len() > 80 || name.chars().any(char::is_control) {
        return Err("invalid owner".into());
    }
    println!(
        "{}",
        prepare_with(&input, &format!("owner/{name}"), confirmation::attest)?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchored_ledger_recovers_interrupted_commit_and_detects_loss() -> Result<()> {
        let owner = tempfile::tempdir()?;
        let sink = tempfile::tempdir()?;
        let root = owner.path();
        let destination = sink.path().canonicalize()?;
        let empty = Digest::of_bytes(b"[]");
        policy::save(
            &root.join(ANCHOR),
            &json!({"sink":destination,"digest":empty}),
        )?;
        let report = json!({"format":"example"});
        let digest = hash(&report)?;
        policy::save(
            &root.join(PENDING),
            &json!({"previous":empty,"report":digest}),
        )?;
        assert_eq!(reconcile(root, &destination)?, empty);
        assert!(!root.join(PENDING).exists());
        policy::save(
            &root.join(PENDING),
            &json!({"previous":empty,"report":digest}),
        )?;
        let bytes = serde_json_canonicalizer::to_vec(&json!([{"report":report,"digest":digest}]))?;
        fs::write(destination.join("reports.json"), &bytes)?;
        let committed = Digest::of_bytes(&bytes);
        assert_eq!(reconcile(root, &destination)?, committed);
        policy::save(
            &root.join(PENDING),
            &json!({"previous":empty,"report":digest}),
        )?;
        assert_eq!(reconcile(root, &destination)?, committed);
        fs::remove_file(destination.join("reports.json"))?;
        assert!(reconcile(root, &destination).is_err());
        Ok(())
    }

    #[test]
    fn sink_must_be_private_and_packet_must_match_exact_bytes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
        assert_eq!(private_directory(dir.path())?, dir.path().canonicalize()?);
        let path = dir.path().join("packet.json");
        fs::write(&path, b"{\"format\":\"packet\"}")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        let pin = Digest::of_bytes(b"{\"format\":\"packet\"}");
        assert_eq!(packet(dir.path(), pin)?, "{\"format\":\"packet\"}");
        assert!(packet(dir.path(), Digest::of_bytes(b"wrong")).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        assert!(packet(dir.path(), pin).is_err());
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755))?;
        assert!(private_directory(dir.path()).is_err());
        Ok(())
    }
}

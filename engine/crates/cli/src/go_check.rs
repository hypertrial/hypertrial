//! Advisory execution of a reviewed Go trace in the configured isolated runner.
use hypertrial_adapters::{
    checker::Checker,
    go_execution::GoCheckRequest,
    go_trace::{
        GoAllowlist, GoCall, GoExpectation, GoStep, GoTrace, generate_go_trace, validate_go_package,
    },
    snapshot_digest,
};
use hypertrial_contracts::{Digest, Revision, Symbol};
use hypertrial_repository::{
    BindingRole, Go, Repository, Resolution, Snapshot, SymbolIndex, SymbolKind, Unresolved,
};
use hypertrial_runner::{DockerRunner, ImageRef, Runner};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, Read},
    path::Path,
    process::ExitCode,
};

const FORMAT: &str = "hypertrial-go-observation/1";
const LIMIT: u64 = 256 * 1024;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Input<'a> {
    repo: &'a Path,
    revision: &'a str,
    snapshot: Digest,
    image: &'a str,
    input: Digest,
}
fn parse(args: &[OsString]) -> Result<Input<'_>> {
    let [
        _,
        repo_flag,
        repo,
        rev_flag,
        revision,
        tree_flag,
        tree,
        image_flag,
        image,
        hash_flag,
        hash,
    ] = args
    else {
        return Err("expected observe-go --repo PATH --revision COMMIT --snapshot-sha256 DIGEST --image IMAGE_ID --input-sha256 DIGEST".into());
    };
    if repo_flag != "--repo"
        || rev_flag != "--revision"
        || tree_flag != "--snapshot-sha256"
        || image_flag != "--image"
        || hash_flag != "--input-sha256"
    {
        return Err("invalid observe-go flags".into());
    }
    let revision = revision.to_str().ok_or("invalid revision")?;
    Revision::new(revision)?;
    let image = image.to_str().ok_or("invalid image")?;
    if !matches!(ImageRef::parse(image)?, ImageRef::Id(_)) {
        return Err("local image ID required".into());
    }
    Ok(Input {
        repo: Path::new(repo),
        revision,
        snapshot: Digest::from_hex(tree.to_str().ok_or("invalid snapshot digest")?)?,
        image,
        input: Digest::from_hex(hash.to_str().ok_or("invalid input digest")?)?,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TraceInput {
    subject: String,
    toolchain: String,
    body: GoTrace,
    witness: GoTrace,
    control: GoTrace,
    control_step: usize,
    control_mismatch: String,
}
fn read_input(mut source: impl Read, expected: Digest) -> Result<TraceInput> {
    let mut bytes = Vec::new();
    source.by_ref().take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT || Digest::of_bytes(&bytes) != expected {
        return Err("reviewed input digest mismatch or input too large".into());
    }
    let mut deserializer = serde_json::Deserializer::from_slice(&bytes);
    serde::de::DeserializeSeed::deserialize(UniqueJson, &mut deserializer)?;
    deserializer.end()?;
    Ok(serde_json::from_slice(&bytes)?)
}

// Check all objects before typed deserialization, including maps nested in values.
struct UniqueJson;
impl<'de> serde::de::DeserializeSeed<'de> for UniqueJson {
    type Value = ();
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
        d.deserialize_any(self)
    }
}
impl<'de> serde::de::Visitor<'de> for UniqueJson {
    type Value = ();
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("JSON without duplicate keys")
    }
    fn visit_bool<E: serde::de::Error>(self, _: bool) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_u64<E: serde::de::Error>(self, _: u64) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_str<E: serde::de::Error>(self, _: &str) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_unit<E: serde::de::Error>(self) -> std::result::Result<(), E> {
        Ok(())
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(
        self,
        mut seq: A,
    ) -> std::result::Result<(), A::Error> {
        while seq.next_element_seed(UniqueJson)?.is_some() {}
        Ok(())
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(
        self,
        mut map: A,
    ) -> std::result::Result<(), A::Error> {
        let mut keys = std::collections::BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !keys.insert(key) {
                return Err(serde::de::Error::custom("duplicate JSON key"));
            }
            map.next_value_seed(UniqueJson)?;
        }
        Ok(())
    }
}

fn allowed(snapshot: &Snapshot, input: &TraceInput) -> Result<GoAllowlist> {
    let index = SymbolIndex::build(snapshot, &[&Go])?;
    if index
        .faults()
        .iter()
        .any(|fault| !fault.path.as_str().contains('/'))
    {
        return Err("root package index is incomplete".into());
    }
    let mut allowed = GoAllowlist::default();
    for trace in [&input.body, &input.witness, &input.control] {
        for step in &trace.steps {
            if let GoStep::Call { call, returns, .. } = step {
                let (name, kind) = match call {
                    GoCall::Function { name } => (name.clone(), SymbolKind::Function),
                    GoCall::Method {
                        receiver_type,
                        method,
                        ..
                    } => (format!("{receiver_type}.{method}"), SymbolKind::Method),
                };
                let symbol = Symbol::new(&format!("go.{name}"))?;
                let Resolution::Defined(def) = index.resolve(&symbol) else {
                    return Err("unresolved or ambiguous operation".into());
                };
                if def.symbol != symbol
                    || def.kind != kind
                    || def.path.as_str().contains('/')
                    || index.bindings_of(&symbol).len() != 1
                {
                    return Err("operation does not uniquely name a root package definition of the requested kind".into());
                }
                allowed.operations.insert(name);
                for result in returns {
                    if let GoExpectation::ErrorIs { sentinel } = &result.expect {
                        let symbol = Symbol::new(&format!("go.{sentinel}"))?;
                        let bindings = index.bindings_of(&symbol);
                        if bindings.len() != 1
                            || bindings[0].path.as_str().contains('/')
                            || !matches!(bindings[0].role, BindingRole::Assignment)
                            || !matches!(
                                index.resolve(&symbol),
                                Resolution::Unresolved(Unresolved::NotADefinition { .. })
                            )
                        {
                            return Err("unresolved or ambiguous root package sentinel".into());
                        }
                        allowed.sentinels.insert(sentinel.clone());
                    }
                }
            }
        }
    }
    Ok(allowed)
}

fn execute(args: &[OsString], source: impl Read, runner: &dyn Runner) -> Result<Value> {
    let input = parse(args)?;
    let trace = read_input(source, input.input)?;
    let repo = Repository::open(input.repo)?;
    let revision = repo.pin(input.revision)?;
    let temp = tempfile::tempdir()?;
    let snapshot = repo.export(&revision, &temp.path().join("tree"))?;
    if snapshot.digest() != input.snapshot {
        return Err("snapshot pin mismatch".into());
    }
    let allowed = allowed(&snapshot, &trace)?;
    let package = validate_go_package(
        snapshot.root(),
        Path::new(""),
        snapshot_digest(snapshot.root())?,
    )?;
    for role in [&trace.body, &trace.witness, &trace.control] {
        generate_go_trace(role, &allowed, &package)?;
    }
    let request = GoCheckRequest {
        snapshot: snapshot.root(),
        snapshot_digest: snapshot_digest(snapshot.root())?,
        allowlist: &allowed,
        subject: &trace.subject,
        body: &trace.body,
        witness: &trace.witness,
        control: &trace.control,
        control_step: trace.control_step,
        control_mismatch: &trace.control_mismatch,
        image_id: input.image,
        toolchain: &trace.toolchain,
        runner_digest: runner.configuration_digest().ok_or("unidentified runner")?,
    };
    let observation = (&request).execute(runner)?;
    Ok(
        json!({"format":FORMAT,"revision":revision,"snapshot":snapshot.digest(),"reviewed_input_sha256":input.input,
        "receipt":observation.receipt(),"evidence":observation.evidence(),"status":"observed",
        "corroborates_claim":false,"permitted_to_block":false,"permitted_to_publish":false}),
    )
}
fn inspect(args: &[OsString]) -> Result<Value> {
    let [_, repo_flag, path, rev_flag, revision] = args else {
        return Err("expected inspect-go --repo PATH --revision COMMIT".into());
    };
    if repo_flag != "--repo" || rev_flag != "--revision" {
        return Err("invalid inspect-go flags".into());
    }
    let revision = revision.to_str().ok_or("invalid revision")?;
    Revision::new(revision)?;
    let repo = Repository::open(Path::new(path))?;
    let revision = repo.pin(revision)?;
    let temp = tempfile::tempdir()?;
    let snapshot = repo.export(&revision, &temp.path().join("tree"))?;
    if !snapshot.root().join("go.mod").is_file() {
        return Err("root Go module required".into());
    }
    let package = validate_go_package(
        snapshot.root(),
        Path::new(""),
        snapshot_digest(snapshot.root())?,
    )?;
    let index = SymbolIndex::build(&snapshot, &[&Go])?;
    if index
        .faults()
        .iter()
        .any(|fault| !fault.path.as_str().contains('/'))
    {
        return Err("root package index is incomplete".into());
    }
    let mut operations = std::collections::BTreeSet::new();
    for def in index.definitions() {
        if !def.path.as_str().contains('/')
            && matches!(def.kind, SymbolKind::Function | SymbolKind::Method)
            && index.bindings_of(&def.symbol).len() == 1
            && matches!(index.resolve(&def.symbol), Resolution::Defined(ref found) if found == def)
        {
            let Some(name) = def.symbol.as_str().strip_prefix("go.") else {
                continue;
            };
            operations.insert(name.to_owned());
        }
        if operations.len() > 4096 {
            return Err("too many indexed operations".into());
        }
    }
    let mut sentinels = std::collections::BTreeSet::new();
    for binding in index.bindings() {
        if !binding.path.as_str().contains('/')
            && matches!(binding.role, BindingRole::Assignment)
            && index.bindings_of(&binding.symbol).len() == 1
            && matches!(
                index.resolve(&binding.symbol),
                Resolution::Unresolved(Unresolved::NotADefinition { .. })
            )
        {
            let Some(name) = binding.symbol.as_str().strip_prefix("go.") else {
                continue;
            };
            sentinels.insert(name.to_owned());
        }
        if sentinels.len() > 4096 {
            return Err("too many indexed assignments".into());
        }
    }
    Ok(
        json!({"format":"hypertrial-go-inspection/1","revision":revision,"snapshot":snapshot.digest(),
        "package":package.name(),"operations":operations,"candidate_assignments":sentinels,
        "runner_executed":false,"permitted_to_block":false}),
    )
}
pub(super) fn run(args: &[OsString]) -> ExitCode {
    let result = if args.first().is_some_and(|arg| arg == "inspect-go") {
        inspect(args)
    } else {
        execute(args, io::stdin().lock(), &DockerRunner::new())
    };
    match result {
        Ok(value) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!(
                "{}",
                json!({"format":FORMAT,"status":"incomplete","error":error.to_string(),"corroborates_claim":false,"permitted_to_block":false,"permitted_to_publish":false})
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hypertrial_runner::{Outcome, RunError, RunRequest, RunResult, Unavailable, log_digest};
    use std::{fs, process::Command, time::Duration};

    const IMAGE: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const SOURCE: &str = "package queue\nimport \"errors\"\nvar errFull = errors.New(\"full\")\ntype queue struct { limit int }\nfunc (q *queue) put(n int) error { return nil }\n";
    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("queue.go"), SOURCE).unwrap();
        fs::write(dir.path().join("go.mod"), "module queue\ngo 1.23\n").unwrap();
        dir
    }
    fn trace() -> Value {
        let body = json!({"package":"queue","steps":[
            {"kind":"bind","name":"q","value":{"kind":"struct","ty":"queue","fields":{"limit":{"kind":"int","ty":"int","value":"1"}}}},
            {"kind":"call","call":{"kind":"method","receiver":"q","receiver_type":"queue","pointer":false,"method":"put"},"args":[{"kind":"int","ty":"int","value":"7"}],"returns":[{"save":null,"expect":{"kind":"error_nil"}}]},
            {"kind":"call","call":{"kind":"method","receiver":"q","receiver_type":"queue","pointer":false,"method":"put"},"args":[{"kind":"int","ty":"int","value":"9"}],"returns":[{"save":null,"expect":{"kind":"error_is","sentinel":"errFull"}}]}
        ]});
        let mut control = body.clone();
        control["steps"][2]["returns"][0]["expect"] = json!({"kind":"error_nil"});
        json!({"subject":"queue.put","toolchain":"go1.27.4","body":body,"witness":control,"control":control,"control_step":2,"control_mismatch":"expected nil error"})
    }
    fn snap(dir: &Path) -> (tempfile::TempDir, Snapshot) {
        let temp = tempfile::tempdir().unwrap();
        let s = Snapshot::copy_directory(dir, &temp.path().join("tree")).unwrap();
        (temp, s)
    }
    fn git(repo: &Path, args: &[&str]) -> String {
        let result = Command::new("git")
            .args([
                "-C",
                repo.to_str().unwrap(),
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    }
    struct Scripted {
        results: std::sync::Mutex<std::collections::VecDeque<RunResult>>,
        count: std::sync::atomic::AtomicUsize,
    }
    impl Scripted {
        fn new() -> Self {
            Self {
                results: std::sync::Mutex::new(
                    [report("body"), report("witness"), report("control")].into(),
                ),
                count: std::sync::atomic::AtomicUsize::new(0),
            }
        }
    }
    impl Runner for Scripted {
        fn configuration_digest(&self) -> Option<Digest> {
            Some(Digest::of_bytes(b"fake"))
        }
        fn availability(&self) -> std::result::Result<(), Unavailable> {
            Ok(())
        }
        fn image_present(&self, image: &ImageRef) -> std::result::Result<bool, RunError> {
            Ok(image.to_string() == IMAGE)
        }
        fn run(&self, _req: &RunRequest) -> std::result::Result<RunResult, RunError> {
            self.count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.results
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| RunError::Undetermined {
                    detail: "empty fake runner".into(),
                })
        }
    }
    fn report(role: &str) -> RunResult {
        let (status, outcome, mismatch) = if role == "control" {
            (
                1,
                "FAIL",
                "    trace_test.go:20: step 2: expected nil error\n",
            )
        } else {
            (0, "PASS", "")
        };
        let stdout=format!("tool=go1.27.4\nbinary={}\nstatus={status}\ntrace_begin\n=== RUN   TestHypertrialGenerated\n{mismatch}--- {outcome}: TestHypertrialGenerated (0.00s)\n{outcome}\ntrace_end\ncoverage_begin\nqueue/queue.go:4: put 100.0%\ntotal: (statements) 100.0%\ncoverage_end\n","1".repeat(64)).into_bytes();
        RunResult {
            outcome: Outcome::Exited { code: 0 },
            image_id: IMAGE.into(),
            log_digest: log_digest(&stdout, false, &[], false),
            stdout,
            stdout_truncated: false,
            stderr: vec![],
            stderr_truncated: false,
            duration: Duration::from_millis(3),
        }
    }
    #[test]
    fn input_pin_and_size_are_enforced_before_parsing() {
        let bytes = serde_json::to_vec(&trace()).unwrap();
        assert!(read_input(&bytes[..], Digest::of_bytes(&bytes)).is_ok());
        assert!(read_input(&bytes[..], Digest::of_bytes(b"other")).is_err());
        let oversized = vec![b' '; LIMIT as usize + 1];
        assert!(read_input(&oversized[..], Digest::of_bytes(&oversized)).is_err());
    }
    #[test]
    fn index_checks_operation_kind_package_faults_and_sentinel() {
        let dir = fixture();
        let (_tmp, s) = snap(dir.path());
        let mut v = trace();
        let parsed: TraceInput = serde_json::from_value(v.clone()).unwrap();
        let list = allowed(&s, &parsed).unwrap();
        assert!(list.operations.contains("queue.put"));
        assert!(list.sentinels.contains("errFull"));
        v["body"]["steps"][1]["call"]["method"] = json!("missing");
        assert!(allowed(&s, &serde_json::from_value(v).unwrap()).is_err());
        let mut v = trace();
        v["body"]["steps"][1]["call"] = json!({"kind":"function","name":"queue"});
        assert!(allowed(&s, &serde_json::from_value(v).unwrap()).is_err());
        let mut v = trace();
        v["body"]["steps"][1]["call"] = json!({"kind":"function","name":"subpkg.put"});
        assert!(allowed(&s, &serde_json::from_value(v).unwrap()).is_err());
        let mut v = trace();
        v["body"]["steps"][2]["returns"][0]["expect"]["sentinel"] = json!("missing");
        assert!(allowed(&s, &serde_json::from_value(v).unwrap()).is_err());
        fs::write(dir.path().join("bad.go"), "package queue\nfunc (\n").unwrap();
        let (_tmp, s) = snap(dir.path());
        assert!(allowed(&s, &parsed).is_err());
        fs::remove_file(dir.path().join("bad.go")).unwrap();
        fs::write(
            dir.path().join("duplicate.go"),
            "package queue\nfunc (q *queue) put(n int) error { return nil }\n",
        )
        .unwrap();
        let (_tmp, s) = snap(dir.path());
        assert!(allowed(&s, &parsed).is_err());
        fs::remove_file(dir.path().join("duplicate.go")).unwrap();
        fs::write(
            dir.path().join("duplicate.go"),
            "package queue\nvar errFull = 1\n",
        )
        .unwrap();
        let (_tmp, s) = snap(dir.path());
        assert!(allowed(&s, &parsed).is_err());
    }
    #[test]
    fn full_command_binds_revision_input_and_receipt_without_authority() {
        let _serial = crate::JOURNAL_PROCESS_TEST.lock().unwrap();
        let dir = fixture();
        git(dir.path(), &["init", "--quiet"]);
        git(dir.path(), &["add", "go.mod", "queue.go"]);
        git(dir.path(), &["commit", "--quiet", "-m", "fixture"]);
        let revision = git(dir.path(), &["rev-parse", "HEAD"]);
        let inspect_args = [
            "inspect-go",
            "--repo",
            dir.path().to_str().unwrap(),
            "--revision",
            &revision,
        ]
        .into_iter()
        .map(OsString::from)
        .collect::<Vec<_>>();
        let view = inspect(&inspect_args).unwrap();
        assert_eq!(view["package"], "queue");
        assert!(
            view["operations"]
                .as_array()
                .unwrap()
                .contains(&json!("queue.put"))
        );
        assert!(
            view["candidate_assignments"]
                .as_array()
                .unwrap()
                .contains(&json!("errFull"))
        );
        let bytes = serde_json::to_vec(&trace()).unwrap();
        let sha = Digest::of_bytes(&bytes).to_string();
        let tree = view["snapshot"].as_str().unwrap();
        let mut args = [
            "observe-go",
            "--repo",
            dir.path().to_str().unwrap(),
            "--revision",
            &revision,
            "--snapshot-sha256",
            tree,
            "--image",
            IMAGE,
            "--input-sha256",
            &sha,
        ]
        .into_iter()
        .map(OsString::from)
        .collect::<Vec<_>>();
        let runner = Scripted::new();
        let duplicate = String::from_utf8(bytes.clone()).unwrap().replace(
            "\"limit\":{",
            "\"limit\":{\"kind\":\"int\",\"ty\":\"int\",\"value\":\"1\"},\"limit\":{",
        );
        assert_ne!(duplicate.as_bytes(), bytes);
        assert!(serde_json::from_slice::<TraceInput>(duplicate.as_bytes()).is_ok());
        let mut duplicate_args = args.clone();
        duplicate_args[10] = Digest::of_bytes(duplicate.as_bytes()).to_string().into();
        assert!(execute(&duplicate_args, duplicate.as_bytes(), &runner).is_err());
        assert_eq!(runner.count.load(std::sync::atomic::Ordering::SeqCst), 0);
        for role in ["witness", "control"] {
            let mut bad = trace();
            bad[role]["package"] = json!("wrong");
            let bad = serde_json::to_vec(&bad).unwrap();
            let mut bad_args = args.clone();
            bad_args[10] = Digest::of_bytes(&bad).to_string().into();
            assert!(execute(&bad_args, &bad[..], &runner).is_err());
            assert_eq!(runner.count.load(std::sync::atomic::Ordering::SeqCst), 0);
        }
        let output = execute(&args, &bytes[..], &runner).unwrap();
        assert_eq!(output["revision"], revision);
        assert_eq!(output["snapshot"], tree);
        assert_eq!(output["reviewed_input_sha256"], sha);
        assert_eq!(output["receipt"]["backend"], "go/1");
        assert_eq!(output["permitted_to_block"], false);
        assert_eq!(runner.count.load(std::sync::atomic::Ordering::SeqCst), 3);
        let incomplete = Scripted::new();
        incomplete.results.lock().unwrap().clear();
        assert!(execute(&args, &bytes[..], &incomplete).is_err());
        assert_eq!(
            incomplete.count.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        args[6] = "a".repeat(64).into();
        assert!(execute(&args, &bytes[..], &runner).is_err());
        assert_eq!(runner.count.load(std::sync::atomic::Ordering::SeqCst), 3);
    }
}

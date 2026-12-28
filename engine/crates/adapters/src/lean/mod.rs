//! Isolated, model-only trial. The caller cannot supply declarations, commands,
//! imports, paths, policy, statement, or executable target code.
use hypertrial_contracts::Digest;
use hypertrial_runner::{ImageRef, Limits, Outcome, RunRequest, Runner, log_digest};
use serde_json::{Value, json};
use std::{fs, time::Duration};

const MODEL: &str = include_str!("Queue.lean");
const STATEMENT: &str = "theorem capacityBound (capacity size : Nat) (h : size ≤ capacity) : enqueueSize capacity size ≤ capacity := by";
const FULL_STATEMENT: &str = "theorem fullQueueUnchanged (capacity size : Nat) (h : capacity ≤ size) : enqueueSize capacity size = size := by";
const FULL_POLICY: &[u8] = br#"{"theorem":"fullQueueUnchanged","theorems":["fullQueueUnchanged"],"allowed_imports":["Std"],"permitted_axioms":["propext","Classical.choice","Quot.sound"]}"#;
const FULL_COMPARATOR: &[u8] = br#"{"challenge_module":"Challenge","solution_module":"Solution","theorem_names":["fullQueueUnchanged"],"definition_names":[],"permitted_axioms":["propext","Classical.choice","Quot.sound"]}"#;
const PARSER: &[u8] = include_bytes!("Parser.lean");
const EXPORTER: &[u8] = include_bytes!("Exporter.lean");
const AUDIT: &[u8] = include_bytes!("Audit.lean");
const POLICY: &[u8] = br#"{"theorem":"capacityBound","theorems":["capacityBound"],"allowed_imports":["Std"],"permitted_axioms":["propext","Classical.choice","Quot.sound"]}"#;
const PROJECT: &[u8] = b"name = \"hypertrial_proof\"\nversion = \"0.0.0\"\n";
const MANIFEST: &[u8] = br#"{"version":"1.1.0","packagesDir":".lake/packages","packages":[],"name":"hypertrial_proof","lakeDir":".lake"}"#;
const COMPARATOR: &[u8] = br#"{"challenge_module":"Challenge","solution_module":"Solution","theorem_names":["capacityBound"],"definition_names":[],"permitted_axioms":["propext","Classical.choice","Quot.sound"]}"#;
const MIB: u64 = 1024 * 1024;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy)]
enum Obligation {
    Capacity,
    FullQueue,
}
impl Obligation {
    fn statement(self) -> &'static str {
        match self {
            Self::Capacity => STATEMENT,
            Self::FullQueue => FULL_STATEMENT,
        }
    }
    fn policy(self) -> &'static [u8] {
        match self {
            Self::Capacity => POLICY,
            Self::FullQueue => FULL_POLICY,
        }
    }
    fn comparator(self) -> &'static [u8] {
        match self {
            Self::Capacity => COMPARATOR,
            Self::FullQueue => FULL_COMPARATOR,
        }
    }
    fn challenge(self) -> String {
        format!("{MODEL}\n{} sorry\n", self.statement())
    }
}

/// Canonical approved-source fixture. No hole is permitted in a solution.
pub fn challenge() -> String {
    Obligation::Capacity.challenge()
}

/// Approved full-queue statement and its shared transition.
pub fn full_queue_challenge() -> String {
    Obligation::FullQueue.challenge()
}

/// One acceptable proof of the full-queue obligation.
pub const FULL_QUEUE_PROOF: &str = "unfold enqueueSize\nsplit <;> omega";

/// One acceptable proof script. Only complete, allowlisted tactic lines are accepted.
pub const CAPACITY_PROOF: &str = "unfold enqueueSize\nsplit <;> omega";

fn solution(obligation: Obligation, script: &str) -> Result<String> {
    if script.is_empty()
        || script.len() > 1024
        || !script.lines().all(|s| {
            matches!(
                s,
                "unfold enqueueSize" | "split <;> omega" | "omega" | "rfl" | "decide"
            )
        })
    {
        return Err("unsupported proof script".into());
    }
    Ok(format!(
        "{MODEL}\n{}\n  {}\n",
        obligation.statement(),
        script.lines().collect::<Vec<_>>().join("\n  ")
    ))
}

struct Steps<'a> {
    image: &'a str,
    runner: &'a dyn Runner,
    log: Vec<Value>,
}

impl Steps<'_> {
    // The only variable shell text below selects one of two fixed module names.
    // Source, binary objects and NDJSON travel as data, never as shell arguments.
    fn run(
        &mut self,
        stage: &str,
        command: &str,
        files: &[(&str, &[u8])],
        cap: u64,
        expected: i32,
    ) -> Result<Vec<u8>> {
        let root = tempfile::tempdir()?;
        let mut inputs = std::collections::BTreeMap::new();
        for (name, bytes) in files {
            fs::write(root.path().join(name), bytes)?;
            inputs.insert(*name, Digest::of_bytes(bytes));
        }
        let request = RunRequest::new(
            self.image,
            vec![
                "/bin/sh".into(),
                "-ec".into(),
                format!("cp /snapshot/* .\n{command}"),
            ],
            root.path(),
        )?
        .with_limits(Limits::new(
            Duration::from_secs(120),
            3072,
            2,
            128,
            384,
            cap,
        )?);
        let result = self.runner.run(&request)?;
        if result.image_id != self.image
            || result.stderr_truncated
            || result.stdout_truncated
            || result.stdout.len() as u64 > cap
            || result.stderr.len() as u64 > cap
            || result.log_digest != log_digest(&result.stdout, false, &result.stderr, false)
            || result.outcome != (Outcome::Exited { code: expected })
        {
            return Err(format!(
                "{stage} incomplete ({:?}, {} bytes out, {} bytes err)",
                result.outcome,
                result.stdout.len(),
                result.stderr.len()
            )
            .into());
        }
        self.log.push(json!({"stage":stage,"command":Digest::of_bytes(command.as_bytes()),"inputs":inputs,
            "output":Digest::of_bytes(&result.stdout),"log":result.log_digest,"exit":expected,"ms":result.duration.as_millis()}));
        Ok(result.stdout)
    }

    fn parse(&mut self, src: &[u8], mode: &str, policy: &[u8]) -> Result<()> {
        let output = self.run(
            "parser",
            &format!("lean --run Parser.lean Input.lean policy.json {mode}"),
            &[
                ("Parser.lean", PARSER),
                ("policy.json", policy),
                ("Input.lean", src),
            ],
            MIB,
            0,
        )?;
        accepted(&output)
    }

    fn replay(&mut self, module: &str, source: &[u8]) -> Result<Vec<u8>> {
        let obj = self.run(
            "elaborate",
            &format!("lean -o {module}.olean {module}.lean >&2\ncat {module}.olean"),
            &[(&format!("{module}.lean"), source)],
            128 * MIB,
            0,
        )?;
        if obj.is_empty() {
            return Err("empty Lean object".into());
        }
        let export = self.run(
            "export",
            &format!("env LEAN_PATH=/scratch lean --run Exporter.lean {module}"),
            &[
                ("Exporter.lean", EXPORTER),
                (&format!("{module}.olean"), &obj),
            ],
            128 * MIB,
            0,
        )?;
        if export.is_empty() {
            return Err("empty export".into());
        }
        self.run(
            "kernel",
            "leanchecker --silent --from-export Module.ndjson",
            &[("Module.ndjson", &export)],
            MIB,
            0,
        )?;
        Ok(export)
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Diagnostic {
    file_name: String,
    severity: String,
    pos: Position,
    data: String,
}
#[derive(serde::Deserialize)]
struct Position {
    line: u32,
    column: u32,
}

fn rejected(bytes: &[u8], file: &str, line: u32, column: u32, proposition: &str) -> Result<()> {
    let msg: Diagnostic = serde_json::from_slice(bytes)?;
    if msg.file_name != file
        || msg.pos.line != line
        || msg.pos.column != column
        || msg.severity != "error"
        || msg.data
            != format!("Tactic `decide` proved that the proposition\n  {proposition}\nis false")
    {
        return Err("unexpected control failure".into());
    }
    Ok(())
}

#[cfg(test)]
fn rejected_rfl(bytes: &[u8]) -> Result<()> {
    let msg: Diagnostic = serde_json::from_slice(bytes)?;
    if msg.file_name != "Solution.lean"
        || msg.severity != "error"
        || msg.pos.line != 7
        || !msg.data.starts_with("Tactic `rfl` failed")
        || !msg.data.contains("enqueueSize")
    {
        return Err("unexpected invalid proof diagnostic".into());
    }
    Ok(())
}

fn accepted(bytes: &[u8]) -> Result<()> {
    if serde_json::from_slice::<Value>(bytes)?["status"] != "accepted" {
        return Err("policy rejected".into());
    }
    Ok(())
}

/// Check a proof and a concrete trace of enqueue sizes, starting empty. The
/// statement and model pin must come from outside a proposed proof. This is
/// development evidence only. No implementation or owner approval is implied.
pub fn check_queue(
    runner: &dyn Runner,
    image: &str,
    approved: Digest,
    script: &str,
    capacity: u32,
    sizes: &[u32],
) -> Result<Value> {
    check_obligation(
        Obligation::Capacity,
        runner,
        image,
        approved,
        script,
        capacity,
        sizes,
    )
}

/// Check the fixed full-queue obligation against the shared queue model.
/// Evidence applies to the model only and does not approve an implementation.
pub fn check_full_queue(
    runner: &dyn Runner,
    image: &str,
    approved: Digest,
    script: &str,
    capacity: u32,
    sizes: &[u32],
) -> Result<Value> {
    check_obligation(
        Obligation::FullQueue,
        runner,
        image,
        approved,
        script,
        capacity,
        sizes,
    )
}

fn check_obligation(
    obligation: Obligation,
    runner: &dyn Runner,
    image: &str,
    approved: Digest,
    script: &str,
    capacity: u32,
    sizes: &[u32],
) -> Result<Value> {
    let original = obligation.challenge();
    let policy = obligation.policy();
    let comparator = obligation.comparator();
    if approved != Digest::of_bytes(original.as_bytes()) || sizes.is_empty() || sizes.len() > 128 {
        return Err("invalid challenge digest or trace length".into());
    }
    let solved = solution(obligation, script)?;
    let pin = ImageRef::parse(image)?;
    if !matches!(pin, ImageRef::Id(_)) || !runner.image_present(&pin)? {
        return Err("local image ID required".into());
    }
    let mut steps = Steps {
        runner,
        image,
        log: Vec::new(),
    };
    steps.parse(original.as_bytes(), "approved", policy)?;
    steps.parse(solved.as_bytes(), "submission", policy)?;
    // Both the concrete observations and theorem refer to the exact same MODEL.
    let mut trace =
        format!("{MODEL}\nexample : 1 ≤ (1 : Nat) ∧ enqueueSize 1 1 = 1 := by decide\n");
    let mut before = 0;
    for after in sizes {
        trace.push_str(&format!(
            "example : enqueueSize {capacity} {before} = {after} := by decide\n"
        ));
        before = *after;
    }
    steps.run(
        "witness and trace",
        "lean Trace.lean",
        &[("Trace.lean", trace.as_bytes())],
        MIB,
        0,
    )?;
    // Validate separate counterexamples to the altered rule and to an impossible
    // observed trace. Only a single diagnostic for the expected proposition counts.
    let control = b"def badStep (size : Nat) := size + 1\nexample : badStep 1 <= 1 := by decide\n";
    let diagnostic = steps.run(
        "false control",
        "lean --json Control.lean 2>&1",
        &[("Control.lean", control)],
        MIB,
        1,
    )?;
    rejected(&diagnostic, "Control.lean", 2, 31, "badStep 1 ≤ 1")?;
    let impossible = format!(
        "{MODEL}\nexample : enqueueSize 2 0 = 1 := by decide\nexample : enqueueSize 2 1 = 2 := by decide\nexample : enqueueSize 2 2 = 3 := by decide\n"
    );
    let diagnostic = steps.run(
        "impossible trace",
        "lean --json Impossible.lean 2>&1",
        &[("Impossible.lean", impossible.as_bytes())],
        MIB,
        1,
    )?;
    rejected(&diagnostic, "Impossible.lean", 8, 36, "enqueueSize 2 2 = 3")?;
    let a = steps.replay("Challenge", original.as_bytes())?;
    let b = steps.replay("Solution", solved.as_bytes())?;
    let audit = steps.run(
        "audit",
        "lean --run Audit.lean Challenge.ndjson Solution.ndjson policy.json",
        &[
            ("Audit.lean", AUDIT),
            ("policy.json", policy),
            ("Challenge.ndjson", &a),
            ("Solution.ndjson", &b),
        ],
        MIB,
        0,
    )?;
    accepted(&audit)?;
    steps.run("comparator",
        "lake comparator --inadvisably-no-sandbox --challenge-from-export Challenge.ndjson --solution-from-export Solution.ndjson",
        &[("Challenge.ndjson",&a),("Solution.ndjson",&b),("lakefile.toml",PROJECT),("lake-manifest.json",MANIFEST),("comparator.json",comparator)],MIB,0)?;
    Ok(
        json!({"format":"hypertrial-queue-trial/1","artifact":"model","method":"proof","implementation_verified":false,
        "image":image,"challenge":approved,"policy":Digest::of_bytes(policy),"checker":Digest::of_bytes(include_bytes!("mod.rs")),
        "model":Digest::of_bytes(MODEL.as_bytes()),"solution":Digest::of_bytes(solved.as_bytes()),
        "axioms_permitted":["propext","Classical.choice","Quot.sound"],"steps":steps.log}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use hypertrial_runner::{FakeRunner, RunResult};
    fn image() -> String {
        format!("sha256:{}", "1".repeat(64))
    }
    fn approved() -> Digest {
        Digest::of_bytes(challenge().as_bytes())
    }
    #[test]
    fn no_execution_for_bad_pin_or_unsafe_script() {
        let runner = FakeRunner::new();
        for script in [
            "",
            "sorry",
            "exact sorry",
            "run_tac bad",
            "omega\naxiom cheat : False",
            "omega\n#eval 1",
            "native_decide",
            "by_elab",
        ] {
            assert!(check_queue(&runner, &image(), approved(), script, 1, &[1]).is_err());
            assert!(solution(Obligation::Capacity, script).is_err());
            assert!(solution(Obligation::FullQueue, script).is_err());
        }
        assert!(
            check_queue(
                &runner,
                &image(),
                Digest::of_bytes(b"modified"),
                CAPACITY_PROOF,
                1,
                &[1]
            )
            .is_err()
        );
        assert!(runner.requests().is_empty());
    }
    fn diagnostic(file: &str, line: u32, column: u32, prop: &str) -> Vec<u8> {
        json!({"fileName":file,"pos":{"line":line,"column":column},"severity":"error","data":format!("Tactic `decide` proved that the proposition\n  {prop}\nis false")}).to_string().into_bytes()
    }
    #[test]
    fn other_diagnostics_never_validate_a_control() {
        let valid = diagnostic("Control.lean", 2, 31, "badStep 1 ≤ 1");
        for bytes in [
            diagnostic("Control.lean", 2, 31, "some other statement"),
            diagnostic("Control.lean", 1, 31, "badStep 1 ≤ 1"),
            diagnostic("Impossible.lean", 2, 31, "badStep 1 ≤ 1"),
            [valid.clone(), valid].concat(),
            b"Control.lean:2: decide false".to_vec(),
        ] {
            assert!(rejected(&bytes, "Control.lean", 2, 31, "badStep 1 ≤ 1").is_err());
        }
    }
    #[test]
    fn full_queue_is_separately_pinned_and_requires_all_steps() {
        let full = Digest::of_bytes(full_queue_challenge().as_bytes());
        let runner = FakeRunner::new().with_image(ImageRef::parse(&image()).unwrap());
        assert_ne!(full, approved());
        assert!(
            check_full_queue(&runner, &image(), approved(), FULL_QUEUE_PROOF, 1, &[1]).is_err()
        );
        assert!(check_queue(&runner, &image(), full, CAPACITY_PROOF, 1, &[1]).is_err());
        assert!(check_full_queue(&runner, &image(), full, "sorry", 1, &[1]).is_err());
        assert!(check_full_queue(&runner, &image(), full, FULL_QUEUE_PROOF, 1, &[]).is_err());
        assert!(
            check_full_queue(&runner, "example:latest", full, FULL_QUEUE_PROOF, 1, &[1]).is_err()
        );
        assert!(runner.requests().is_empty());
        for fault in 0..=13 {
            let runner = FakeRunner::new().with_image(ImageRef::parse(&image()).unwrap());
            for i in 0..13 {
                let (code, stdout) = match i {
                    0 | 1 | 11 => (0, br#"{"status":"accepted"}"#.to_vec()),
                    3 => (1, diagnostic("Control.lean", 2, 31, "badStep 1 ≤ 1")),
                    4 => (
                        1,
                        diagnostic("Impossible.lean", 8, 36, "enqueueSize 2 2 = 3"),
                    ),
                    _ => (0, b"fixture".to_vec()),
                };
                runner.push_result(Ok(RunResult {
                    image_id: image(),
                    outcome: Outcome::Exited { code },
                    log_digest: log_digest(&stdout, false, &[], false),
                    stdout,
                    stderr: vec![],
                    stdout_truncated: i == fault,
                    stderr_truncated: false,
                    duration: Duration::ZERO,
                }));
            }
            let result = check_full_queue(&runner, &image(), full, FULL_QUEUE_PROOF, 1, &[1, 1]);
            assert_eq!(result.is_ok(), fault == 13);
            assert_eq!(runner.requests().len(), (fault + 1).min(13));
            if let Ok(receipt) = result {
                assert_eq!(receipt["artifact"], "model");
                assert_eq!(receipt["implementation_verified"], false);
                assert_eq!(receipt["challenge"], full.to_string());
                assert_eq!(receipt["policy"], Digest::of_bytes(FULL_POLICY).to_string());
                assert_ne!(receipt["policy"], Digest::of_bytes(POLICY).to_string());
                assert_eq!(receipt["steps"].as_array().unwrap().len(), 13);
            }
        }
    }

    #[test]
    fn false_proof_diagnostic_must_identify_the_expected_stage_and_failure() {
        let output = |file: &str, line: u32, severity: &str, data: &str| {
            json!({"fileName":file,"pos":{"line":line,"column":2},"severity":severity,"data":data})
                .to_string()
                .into_bytes()
        };
        let good = output(
            "Solution.lean",
            7,
            "error",
            "Tactic `rfl` failed: enqueueSize does not reduce",
        );
        assert!(rejected_rfl(&good).is_ok());
        for bytes in [
            output(
                "Parser.lean",
                7,
                "error",
                "Tactic `rfl` failed: enqueueSize",
            ),
            output(
                "Solution.lean",
                6,
                "error",
                "Tactic `rfl` failed: enqueueSize",
            ),
            output(
                "Solution.lean",
                7,
                "warning",
                "Tactic `rfl` failed: enqueueSize",
            ),
            output("Solution.lean", 7, "error", "runner unavailable"),
            [good.clone(), good].concat(),
        ] {
            assert!(rejected_rfl(&bytes).is_err());
        }
    }

    type RecordedCall = (Vec<String>, std::result::Result<RunResult, String>);

    struct RecordingRunner<'a> {
        inner: &'a dyn Runner,
        calls: std::cell::RefCell<Vec<RecordedCall>>,
    }
    impl Runner for RecordingRunner<'_> {
        fn availability(&self) -> std::result::Result<(), hypertrial_runner::Unavailable> {
            self.inner.availability()
        }
        fn image_present(
            &self,
            image: &ImageRef,
        ) -> std::result::Result<bool, hypertrial_runner::RunError> {
            self.inner.image_present(image)
        }
        fn run(
            &self,
            request: &RunRequest,
        ) -> std::result::Result<RunResult, hypertrial_runner::RunError> {
            let result = self.inner.run(request);
            self.calls.borrow_mut().push((
                request.argv().to_vec(),
                result.as_ref().cloned().map_err(ToString::to_string),
            ));
            result
        }
    }
    fn expected_failure(
        runner: &RecordingRunner<'_>,
        result: Result<Value>,
        stage: &str,
        command: &str,
        needles: &[&str],
    ) {
        assert!(result.unwrap_err().to_string().starts_with(stage));
        let calls = runner.calls.borrow();
        let (args, result) = calls.last().unwrap();
        assert!(args.iter().any(|a| a.contains(command)));
        let output = result.as_ref().expect("runner must complete");
        assert_eq!(output.outcome, Outcome::Exited { code: 1 });
        assert!(!output.stdout_truncated && !output.stderr_truncated);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        for needle in needles {
            assert!(text.contains(needle), "missing diagnostic {needle}: {text}");
        }
    }

    #[test]
    #[ignore = "requires the isolated Hypertrial runner and a pinned Lean image"]
    fn isolated_both_queue_theorems_and_false_trace() {
        let image = std::env::var("HYPERTRIAL_LEAN_IMAGE").expect("pinned image");
        let runner = hypertrial_runner::DockerRunner::new();
        for (challenge, proof, full) in [
            (challenge(), CAPACITY_PROOF, false),
            (full_queue_challenge(), FULL_QUEUE_PROOF, true),
        ] {
            let digest = Digest::of_bytes(challenge.as_bytes());
            let run = |trace: &[u32]| {
                if full {
                    check_full_queue(&runner, &image, digest, proof, 2, trace)
                } else {
                    check_queue(&runner, &image, digest, proof, 2, trace)
                }
            };
            let receipt = run(&[1, 2, 2]).expect("isolated proof");
            assert_eq!(receipt["challenge"], digest.to_string());
            assert_eq!(receipt["implementation_verified"], false);
            assert_eq!(receipt["steps"].as_array().unwrap().len(), 13);
            let recording = RecordingRunner {
                inner: &runner,
                calls: Default::default(),
            };
            let bad_trace = if full {
                check_full_queue(&recording, &image, digest, proof, 2, &[1, 2, 3])
            } else {
                check_queue(&recording, &image, digest, proof, 2, &[1, 2, 3])
            };
            expected_failure(
                &recording,
                bad_trace,
                "witness and trace incomplete",
                "lean Trace.lean",
                &["enqueueSize 2 2 = 3"],
            );
            let recording = RecordingRunner {
                inner: &runner,
                calls: Default::default(),
            };
            let bad_proof = if full {
                check_full_queue(&recording, &image, digest, "rfl", 2, &[1, 2, 2])
            } else {
                check_queue(&recording, &image, digest, "rfl", 2, &[1, 2, 2])
            };
            expected_failure(
                &recording,
                bad_proof,
                "elaborate incomplete",
                "lean -o Solution.olean",
                &["rfl", "enqueueSize"],
            );
            let obligation = if full {
                Obligation::FullQueue
            } else {
                Obligation::Capacity
            };
            let mut steps = Steps {
                runner: &runner,
                image: &image,
                log: Vec::new(),
            };
            let false_trace = format!(
                "{MODEL}\nexample : enqueueSize 2 0 = 1 := by decide\nexample : enqueueSize 2 1 = 2 := by decide\nexample : enqueueSize 2 2 = 3 := by decide\n"
            );
            let diagnostic = steps
                .run(
                    "invalid trace",
                    "lean --json Impossible.lean 2>&1",
                    &[("Impossible.lean", false_trace.as_bytes())],
                    MIB,
                    1,
                )
                .expect("trace diagnostic stage");
            rejected(&diagnostic, "Impossible.lean", 8, 36, "enqueueSize 2 2 = 3")
                .expect("exact trace diagnostic");
            let invalid = solution(obligation, "rfl").unwrap();
            steps
                .parse(invalid.as_bytes(), "submission", obligation.policy())
                .expect("proof syntax policy");
            let diagnostic = steps
                .run(
                    "invalid proof",
                    "lean --json Solution.lean 2>&1",
                    &[("Solution.lean", invalid.as_bytes())],
                    MIB,
                    1,
                )
                .expect("proof diagnostic stage");
            rejected_rfl(&diagnostic).expect("expected rfl diagnostic");
        }
    }

    #[test]
    fn every_step_is_required() {
        for fault in 0..=13 {
            let runner = FakeRunner::new().with_image(ImageRef::parse(&image()).unwrap());
            for i in 0..13 {
                let (code, stdout) = match i {
                    0 | 1 | 11 => (0, br#"{"status":"accepted"}"#.to_vec()),
                    3 => (1, diagnostic("Control.lean", 2, 31, "badStep 1 ≤ 1")),
                    4 => (
                        1,
                        diagnostic("Impossible.lean", 8, 36, "enqueueSize 2 2 = 3"),
                    ),
                    _ => (0, b"fixture".to_vec()),
                };
                runner.push_result(Ok(RunResult {
                    image_id: image(),
                    outcome: Outcome::Exited { code },
                    log_digest: log_digest(&stdout, false, &[], false),
                    stdout,
                    stderr: vec![],
                    stdout_truncated: i == fault,
                    stderr_truncated: false,
                    duration: Duration::ZERO,
                }));
            }
            use crate::checker::{Checker, QueueProof};
            let result = QueueProof {
                image: &image(),
                challenge: approved(),
                script: CAPACITY_PROOF,
                capacity: 1,
                sizes: &[1, 1],
            }
            .execute(&runner);
            if let Ok(observation) = &result {
                let value = serde_json::to_value(observation.receipt()).unwrap();
                assert_eq!(value["artifact"], "model");
                assert_eq!(value["method"], "proof");
                assert_eq!(value["correspondence"], "unknown");
                assert_eq!(observation.evidence()["implementation_verified"], false);
                let mut pins: crate::checker::Pins =
                    serde_json::from_value(value["pins"].clone()).unwrap();
                for k in [
                    "lean/Parser.lean",
                    "lean/Audit.lean",
                    "lean/Exporter.lean",
                    "lean/Queue.lean",
                    "runner_configuration",
                    "challenge",
                    "model",
                    "policy",
                    "checker",
                    "image",
                    "trace",
                    "solution",
                ] {
                    let earlier = pins.insert(k.into(), "changed".into()).unwrap();
                    assert_eq!(observation.receipt().changed_inputs(&pins), [k]);
                    pins.insert(k.into(), earlier);
                }
            }
            assert_eq!(result.is_ok(), fault == 13);
            assert_eq!(runner.requests().len(), (fault + 1).min(13));
        }
    }
}

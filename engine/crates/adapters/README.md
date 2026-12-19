# hypertrial-adapters

Runs one structured **trace check** against a target package in a runner container and maps the outcome to a
`CheckResult` from `hypertrial-contracts`, together with the log that backs it.

A check has three traces, each run in its own container with the same pinned harness:

| Run       | Trace             | Expected                                         |
|-----------|-------------------|--------------------------------------------------|
| `body`    | `check.body`      | the claim: its outcome becomes `outcome`         |
| `control` | `failing_control` | must fail: its outcome becomes `control_outcome` |
| `witness` | `witness`         | reaches the claimed behaviour: `witness_reached` |

The crate does not decide whether a claim is good. It records what the three runs did, and the decision layer reads
the `CheckResult`.

## Public API

```rust
pub fn run_check(
    runner: &dyn Runner,
    harness: &dyn Harness,
    image: &str,
    snapshot: &Path,
    work: &Path,
    check: &Check,
    inputs: &RunInputs<'_>,
) -> Result<CheckRun, AdapterError>;

pub struct RunInputs<'a> {
    pub result_id: &'a RecordId,
    pub revision: &'a Revision,
    pub package: &'a str,
    pub nonce: &'a str,              // 32 to 128 lowercase hex digits; the caller generates it
    pub subjects: &'a [Symbol],
}

pub struct CheckRun {
    pub result: CheckResult,
    pub log: Vec<u8>,                // the bytes whose digest is result.log_digest
}

pub trait Harness {
    fn name(&self) -> &'static str;
    fn file_name(&self) -> &'static str;
    fn source(&self) -> &'static [u8];
    fn pinned_sha256(&self) -> &'static str;
    fn argv(&self, source_path: &str, trace_path: &str) -> Vec<String>;
}

pub struct PythonHarness;            // the embedded harness below
pub const PYTHON_SHA256: &str = "e3b86300c863b8223c58255e184f2cf7316c8fcf66c1e273fcef55bade33a83c";
pub const PYTHON_SOURCE: &[u8];      // include_bytes! of harness/python/harness.py
```

`work` must be an existing directory the caller owns. The crate creates `body/`, `control/` and `witness/` inside it and
writes nothing else. `snapshot` is mounted read-only at `/snapshot`. The nonce goes to the container on standard input,
never in argv or the environment. A runner error on any run returns `AdapterError::Runner { role, error }` and no
record.

`run_check` refuses before any run when the check's method is not `trace`, when the nonce is malformed, or when the
harness bytes do not hash to the pinned digest.

## Trace semantics

A trace is a list of steps (`contracts::Trace`). The crate writes it as a document:

```json
{"format": "hypertrial-trace/1", "package": "waiting_queue", "steps": [ ... ]}
```

Each step is the contracts `Step` as it serializes: a `call` with `operation` and `args`, an `expect` of either
`{"returns": X}` or `{"raises": "exception-name"}`, and `observations` as a list of `{"name", "value"}`.

Steps run in order, in one process, against one import of the package.

- **Calls.** `operation` is a dotted name. A leading `package.` is optional. `Class.__init__` constructs an instance and
  binds it under the class name for the rest of the trace. `Class.method` calls a public method on that bound instance.
  A module-level function is called directly. Dunder names other than `__init__` are refused. Names starting with `_`
  are not reachable.
- **One instance per class.** A second `Class.__init__` replaces the binding. The trace has no object references.
- **Arguments and results** are JSON scalars: null, booleans, strings and integers in the I-JSON safe range (|n| less
  than 2^53). Floats and containers are not supported as arguments. A returned list, tuple or object does not match any
  scalar, so it is an error, not a pass.
- **Equality** is canonical JSON equality. Booleans and integers differ (`true` is not `1`).
- **Exceptions** match by qualified name: `module.qualname` for package code, bare name for builtins. For example
  `waiting_queue.queue.QueueFull`.
- **Observations** read an attribute, `Class.attr` on the bound instance, and compare it to `value` like a return.
- **Coverage** is the set of package function bodies the body run entered, named as the repository crate names them
  (for example `waiting_queue.queue.WaitingQueue.enqueue`). Module and class bodies are not counted.

### Verdicts

Each run's report has one outcome:

- `passed`: every expectation and observation matched.
- `failed`: at least one return, raise or observation mismatched.
- `error`: the run could not give a verdict. This covers an import failure, a step that timed out, an abort, a refused
  trace (for example a call that reaches outside the package), incomplete facts, and a step that was not attempted.

A run that exits non-zero, times out, runs out of memory or exceeds its output limit is `error` with no report.

## Report framing

The harness prints exactly one JSON report on standard output, with an optional trailing newline. The crate accepts a
report only when all of these hold: the nonce matches the one sent, `harness_sha256` matches the pinned digest, and
`isolation` is `"non-dumpable"`. Anything else is `error`.

The target's standard output and standard error are forwarded to the harness's standard error. They are never part of
the report, so target output cannot be read as the verdict.

## Three runs and the record

- `outcome` = the body's verdict.
- `control_outcome` = the failing control's verdict. A control that passes means the trace does not discriminate, so
  the claim is not evidence.
- `witness_reached` = the witness run passed.
- `artifact` = `source`. `method` = `trace`. `provenance` = `engine`.
- `coverage` = degree `sampled`; `reached` = the symbols the body run entered; `gaps` = each subject the body did not
  enter.
- `correspondence`: `unknown` when there are no subjects; `tested` when every subject was reached; `assumed` when some
  subject was not.

## The log: what is stored and how its digest is computed

`CheckRun.log` is the stored log. It is **RFC 8785 canonical JSON** (`serde_json_canonicalizer::to_vec`) of this
object, with no trailing newline:

```text
{
  "format": "hypertrial-adapter-log/1",
  "result": <result record id>,
  "revision": <revision>,
  "package": <package>,
  "harness": {"name": "python", "sha256": <pinned digest>},
  "runs": [                                   // body, control, witness, in that order
    {
      "role": "body" | "control" | "witness",
      "trace_sha256": <SHA-256 of the staged trace document bytes>,
      "image_id": <runner image id>,
      "runner": {
        "outcome": "exited:<code>" | "timed_out" | "out_of_memory" | "output_limit_exceeded" | "unknown",
        "stdout_sha256": <SHA-256 of the captured standard output bytes>,
        "stdout_truncated": <bool>,
        "stderr_sha256": <SHA-256 of the captured standard error bytes>,
        "stderr_truncated": <bool>,
        "log_digest": <runner's log_digest for this run>
      },
      "outcome": "passed" | "failed" | "error",
      "reason": <string or null>,
      "report": <the harness report, parsed as JSON, or null>
    }
  ]
}
```

- The raw stdout and stderr bytes of each run are **not** stored. Only their SHA-256 digests are. The report is stored
  as parsed JSON, so its raw bytes are not kept either. Durations are left out, so the same runs give the same log.
- The trace document is not stored. Only `trace_sha256` identifies the exact bytes that were staged.
- `CheckResult.log_digest` is `Digest::of_bytes(&log)`: the SHA-256 of the exact bytes in `CheckRun.log`. A store
  verifies a log by hashing its stored bytes and comparing with `log_digest`, using
  `hypertrial_contracts::Digest::of_bytes`. No separate function is needed.
- The per-run `runner.log_digest` is a different value. It is `hypertrial_runner::log_digest(stdout, stdout_truncated,
  stderr, stderr_truncated)`: the SHA-256 of stdout framed as an 8-byte big-endian length, the bytes, then one byte
  (`1` if truncated, `0` if not), followed by the same framing for stderr. It covers the captured bytes the runner
  saw. The log stores only that digest, so it cannot be checked from the log alone.

## Limits

| Limit                                  | Value                          | Enforced by |
|----------------------------------------|--------------------------------|-------------|
| Time per step                          | 10 s                           | harness     |
| Time for all steps                     | 60 s                           | harness     |
| Steps per trace                        | 1 to 200                       | harness     |
| Report text (messages, reprs)          | truncated to 256 characters    | harness     |
| Trace file size                        | 4 MiB                          | harness     |
| Wall clock per run                     | 120 s                          | runner      |
| Memory                                 | 1024 MiB                       | runner      |
| CPUs / processes                       | 1 / 256                        | runner      |
| Scratch space                          | 256 MiB                        | runner      |
| Standard output and error, each        | 1 MiB                          | runner      |

Containers run with no network, a read-only root, a non-root user and an environment allowlist (`LANG`, `LC_ALL`,
`PATH`, `TZ`). The harness runs the target with an empty environment.

## Harness isolation

The parent process, which runs `harness.py` with `python3 -I -B`, never imports the target. It reads the nonce from
standard input, sets itself non-dumpable (`prctl(PR_SET_DUMPABLE, 0)` through ctypes), and starts the executor in a new
session with an empty environment. The executor imports the target and makes the calls. Its facts go to a file the
parent reads without following links. The parent alone prints the report. `json.dumps` is captured before the target is
imported, so the facts are written correctly even if the target replaces it.

## Threat model

The check is written against code that may be wrong or hostile. The crate's aim is that the report cannot be forged
and that the target cannot read the parent.

What the isolation guarantees, tested live on the runner VM:

- A target that writes to the parent's standard output (`/proc/<parent>/fd/1`) is denied. The parent's report is the
  only thing that can be read as a verdict.
- A target that reads the parent's standard input (`/proc/<parent>/fd/0`) is denied, so it cannot read the nonce.
- A target that reads the parent's memory (`/proc/<parent>/mem`) is denied. Without the non-dumpable step, the same
  probe can still write to the parent's standard output and read its standard input; memory stayed denied on this VM
  by the kernel's ptrace policy. So the non-dumpable step is what closes standard output and standard input.

What it does not guarantee:

- **A hostile target can fabricate a pass.** The executor runs the target in the same process, so target code can
  change the functions the executor uses to write its facts. The parent cannot verify facts it did not observe. Three
  runs catch accidental mistakes in a trace (a wrong expectation, a control that is not discriminating), not a
  deliberately lying target. A `passed` outcome means "the executor reported that the trace matched on this code", not
  "the target is correct".
- The guarantees rely on the kernel's `/proc` and `ptrace` policy and on the container's no-network, read-only root.

## What the waiting-queue target can and cannot express

The live check (`tests/fixtures/full_queue_check.json`) uses only `WaitingQueue(capacity=…)`, `enqueue`, `dequeue`, and
the `capacity` property. Known limits:

- `len(queue)` is a dunder and is not reachable.
- The trace has one instance per class, so two queues in one trace are not possible.
- Objects cannot be passed as arguments. `_items` is private and not reachable.
- Concurrency is not modelled.

## Verification

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked -p hypertrial-adapters
cargo test --locked --no-fail-fast
```

The default suite needs no Docker. It runs the mapping against `FakeRunner` and the harness on host `python3` against
fixture packages in `tests/fixtures`. It never runs the real target on the host. It fails, not skips, when `python3` is
missing.

The live suite is `#[ignore]`. It needs a running runner and the target repository, and runs one container at a time:

```sh
HYPERTRIAL_ADAPTERS_DOCKER=<docker cli> \
HYPERTRIAL_ADAPTERS_TEST_IMAGE=<image id> \
HYPERTRIAL_ADAPTERS_TARGET=<target repository> \
cargo test --locked -p hypertrial-adapters --test live -- --ignored --test-threads=1
```

`HYPERTRIAL_RUNNER_COLIMA` names the Colima profile when one is used. Without the variables the live tests fail.
They do not skip.

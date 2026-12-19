# hypertrial-adapters

Runs one structured **trace check** against a target package in a runner container and maps the outcome to a
`CheckResult` from `hypertrial-contracts`, together with the log that backs it.

A check has three traces, each run in its own container with the same pinned harness:

| Run       | Trace             | What it must show                                                  |
|-----------|-------------------|--------------------------------------------------------------------|
| `body`    | `check.body`      | the claim: its verdict becomes `outcome`                           |
| `control` | `failing_control` | that the trace can fail: its verdict becomes `control_outcome`     |
| `witness` | `witness`         | that the trace reaches the claimed case: `witness_reached`         |

The crate does not decide whether a claim is good. It records what the three runs did; the decision layer reads the
`CheckResult`.

## Public API

```rust
pub fn run_check(
    runner: &dyn Runner,
    harness: &dyn Harness,      // sealed: only PythonHarness implements it
    image: &str,
    snapshot: &Path,
    work: &Path,
    check: &Check,
    inputs: &RunInputs<'_>,
) -> Result<CheckRun, AdapterError>;

pub struct RunInputs<'a> {
    pub result_id: &'a RecordId,
    pub revision: &'a Revision,
    pub package: &'a str,        // the package the trace imports from the snapshot, such as `waiting_queue`
    pub nonce: &'a str,          // 32 to 128 lowercase hex digits; the caller generates it
    pub subjects: &'a [Symbol],  // what the claim is about; see "Coverage and correspondence"
}

pub struct CheckRun {
    pub result: CheckResult,
    pub log: Vec<u8>,            // the stored bytes; result.log_digest is their SHA-256
    pub snapshot_digest: Digest, // the snapshot tree digest the log records
}

pub trait Harness: sealed::Sealed { /* name, file_name, source, pinned_sha256, argv */ }
pub struct PythonHarness;
pub const PYTHON_SHA256: &str;   // the pinned digest of the embedded harness
pub const PYTHON_SOURCE: &[u8];  // harness/python/harness.py, embedded with include_bytes!
pub fn snapshot_digest(root: &Path) -> Result<Digest, AdapterError>;
```

`work` must be an existing directory the caller owns. The crate creates `body/`, `control/` and `witness/` inside it and
nowhere else. `snapshot` is mounted read-only at `/snapshot`. The nonce reaches the container on standard input, never in
argv or the environment.

A check makes a record only when all three runs finish with a verdict:

- A run the runner cannot finish (`RunError`) fails the check with `AdapterError::Runner`.
- A run whose harness reports `error`, or whose container times out, runs out of memory, exceeds its output limit or
  exits without a report, fails the check with `AdapterError::Incomplete`.
- The runs stop at the first such failure, so a body that did not run is not followed by a control and a witness.

A check that ends in an error has not run, so no `CheckResult` is made. A check whose body and control both finish is
recorded even when the control passes; the record then says the trace does not discriminate, so it is not evidence.

## Trace semantics

A trace is a list of steps (`contracts::Trace`). The crate writes it as a document, serialized with sorted keys:

```json
{"format": "hypertrial-trace/1", "package": "waiting_queue", "steps": [ ... ]}
```

Each step is a `call` (an `operation` and `args`), an `expect` of either `{"returns": X}` or `{"raises": "name"}`, and
`observations` as a list of `{"name", "value"}`. Steps run in order, in one process, against one import of the package.

**Names and calls.**

- `operation` is a dotted name. A leading `package.` is optional.
- `Class.__init__` constructs the class and binds the instance to that class object for the rest of the trace.
- `Class.method` calls a method on that bound instance. A module-level function is called directly.
- Only public names are allowed, except `__init__` as the last part of a constructor. Dunder names such as `__len__` are
  refused and the whole run is an error.
- A name that does not exist in the package is **not attempted**, not a raise. A method or attribute that the instance
  lacks is also not attempted. The harness never turns a missing member into an `AttributeError` for the target.
- A method called on an instance of a different class with the same name is not attempted. Instances are keyed by the
  class object, not its name.

**Ownership.** Only callables the target package owns can run. Each function called, and each constructor, must be
defined in a module of the package. An inherited stdlib method, a stdlib callable held in an attribute, and a constructor
inherited from the standard library all refuse the run: the trace is an error, and the reason names the member. A name
that reaches a module, class or function outside the package also refuses the run.

**Import.** The package must import from the snapshot. The harness checks the imported module's file, after resolving
symbolic links, is under the snapshot. A package named like a standard-library module, such as `json`, that resolves to
the standard library is an error.

**Arguments and results.** Arguments and expected values are JSON scalars: null, booleans, strings and integers with
absolute value below 2^53. Floats and containers are not scalars. A returned list, tuple or object cannot match an
expected scalar, so the step is not attempted, and so the run is an error.

**Equality.** A return matches when its canonical JSON equals the expected value's. Booleans and integers differ:
`true` is not `1`. Nothing is coerced.

**Raises.** `{"raises": name}` matches a raised exception when the exception is an instance of the class the name stands
for. That is the class itself or a subclass. A bare name stands for a builtin (`ValueError`). A dotted name is resolved
inside the target package, so a re-export such as `waiting_queue.QueueFull` stands for the class it re-exports. A name
that stands for no exception class is not attempted, so the run is an error. A raise of a different class is a mismatch.
`MemoryError` and `RecursionError` end the run as errors, and are never a raise.

**Observations.** `Class.attribute` reads an attribute of the bound instance and compares it with `value` exactly as a
return. An attribute that is missing, or that is a callable, is not attempted. An attribute whose read raises is a
mismatch.

## Verdicts

Each run's report has one outcome. Every step and observation is judged, then:

- `error` when any step or observation was **not attempted** or could not be judged, when the target did not import, when
  a step timed out, when the run was refused, or when the facts are malformed. A mismatch does not hide this: a control
  whose setup is broken is an error, not a failing control.
- `failed` when every step and observation was attempted and at least one expectation mismatched.
- `passed` when every step and observation was attempted and matched.

## Report and nonce

The harness prints one JSON report on standard output, with an optional trailing newline. The crate accepts a report
only when its `nonce` is the nonce sent, its `harness_sha256` is the pinned digest and its `isolation` is
`"non-dumpable"`. Anything else is an error. The verified `nonce` field is then dropped before the report is stored, so
the log does not contain the nonce.

The target's standard output and standard error are forwarded to the harness's standard error. They are not part of the
report.

## Coverage and correspondence

- `coverage.reached` is the set of package function bodies the body run entered, named as the repository crate names
  them (for example `waiting_queue.queue.WaitingQueue.enqueue`). Module and class bodies are not counted.
- `coverage.degree` is `none` when the body reached no symbol, and `sampled` otherwise.
- `coverage.gaps` lists each subject the body did not enter.
- `correspondence`: `unknown` when there are no subjects; `tested` when every subject was reached; `assumed` when some
  subject was not.
- `witness_reached` is true only when the witness run passed **and** the witness entered one of the subjects. A witness
  that only constructs the class does not satisfy a subject that is a method. With no subjects it is false.
- `outcome` is the body's verdict; `control_outcome` is the control's. `artifact` is `source`, `method` is `trace`,
  `provenance` is `engine`.

## The log

`CheckRun.log` is the stored log. It is **RFC 8785 canonical JSON** (`serde_json_canonicalizer::to_vec`) of this object,
with no trailing newline:

```text
{
  "format": "hypertrial-adapter-log/1",
  "result": <result record id>,
  "revision": <revision>,
  "package": <package>,
  "harness": {"name": "python", "sha256": <pinned digest>},
  "snapshot": {"tree_sha256": <snapshot_digest of the snapshot>},
  "runs": [                                          // body, control, witness, in that order
    {
      "role": "body" | "control" | "witness",
      "trace_sha256": <SHA-256 of the staged trace document>,
      "image_id": <runner image id>,
      "runner": {
        "outcome": "exited:<code>" | "timed_out" | "out_of_memory" | "output_limit_exceeded" | "unknown",
        "stdout_sha256": <SHA-256 of the redacted captured stdout>,
        "stdout_truncated": <bool>,
        "stderr_sha256": <SHA-256 of the redacted captured stderr>,
        "stderr_truncated": <bool>,
        "log_digest": <hypertrial_runner::log_digest of the redacted stdout and stderr>
      },
      "outcome": "passed" | "failed" | "error",
      "reason": <string or null>,
      "report": <the harness report as JSON, without its nonce, or null>
    }
  ]
}
```

What is and is not stored:

- The raw stdout and stderr bytes are not stored. Only digests are. The report is stored as parsed JSON.
- The trace document is not stored, only `trace_sha256` identifies the exact bytes staged.
- Durations, and the nonce, are not stored.
- **Redaction.** The captured stdout is the report line, which carries the nonce. The digests and `log_digest` are taken
  over the captured bytes with each occurrence of the nonce replaced by `<nonce>`. The runner's own `RunResult.log_digest`
  covers the raw bytes, so it is not what the log records. The log records `hypertrial_runner::log_digest` applied to the
  redacted bytes. That function frames stdout, then stderr: each stream as an 8-byte big-endian length, its bytes, then
  one byte (`1` if truncated, `0` if not), and hashes the result with SHA-256.
- `CheckResult.log_digest` is `Digest::of_bytes(&log)`: the SHA-256 of exactly the stored bytes. A store verifies a log by
  hashing the stored bytes and comparing with `log_digest`. No other function is needed.

**Same bytes.** The same check on the same snapshot, harness and image gives the same log bytes and digest, whatever
nonce each run used. This is tested with two fake runs and live with two runs of the real check. It assumes the target
prints nothing that varies between runs. A target whose exception message or returned-object marker includes a memory
address would change the log, and the message text is recorded.

**Snapshot digest.** `snapshot_digest` is computed on the host from the directory the runs read, before any run. For each
regular file under the root, sorted by path bytes, it records the path length as a big-endian `u64`, the path's UTF-8
bytes with `/` separators, one byte (`1` if any execute bit is set), and the file's content digest as 64 hexadecimal
digits. The digest is the SHA-256 of those records. Empty directories do not count. Symbolic links, special files and
names that are not UTF-8 are refused, and each file is read whole. The repository crate's snapshot digest is not reused
because it is not in the workspace dependency table, and adding it here would need an edit outside this crate.

## Limits

| Limit                               | Value                       | Enforced by |
|-------------------------------------|-----------------------------|-------------|
| Time per step                       | 10 s                        | harness     |
| Time for all steps                  | 60 s                        | harness     |
| Steps per trace                     | 1 to 200                    | harness     |
| Report text (messages, reprs)       | truncated to 256 characters | harness     |
| Trace file size                     | 4 MiB                       | harness     |
| Wall clock per run                  | 120 s                       | runner      |
| Memory                              | 1024 MiB                    | runner      |
| CPUs / processes                    | 1 / 256                     | runner      |
| Scratch space                       | 256 MiB                     | runner      |
| Standard output and error, each     | 1 MiB                       | runner      |

Containers run with no network, a read-only root, a non-root user and an environment allowlist (`LANG`, `LC_ALL`, `PATH`,
`TZ`). The harness runs the target with an empty environment.

## Harness isolation and the forgery gap

The parent process runs `harness.py` with `python3 -I -B`. It never imports the target. It reads the nonce from standard
input, makes itself non-dumpable (`prctl(PR_SET_DUMPABLE, 0)` through ctypes), and starts the executor in a new session
with an empty environment. The executor imports the target and makes the calls, and writes its facts to a file descriptor
the parent passes to it. The parent reads those facts and alone prints the report. `json.dumps` is captured before the
target is imported.

The facts channel is an unlinked temporary file, not a path. Earlier, the facts were a file in a directory the target
could name; a target could create a passing facts file there before the executor wrote, and the verdict followed it. That
path is gone, and a host test checks a planted file no longer changes the verdict.

**What remains: a target can forge a pass.** The executor runs the target in the same process that reports the facts. A
target can read its own argument vector, find `--executor-fd N`, write a passing facts document to descriptor `N`, and
close it. The executor's final write then fails, and the parent reads the forged document. This was reproduced live and is
tested by `known_gap_a_target_can_forge_a_pass_through_the_facts_descriptor`, which passes today and must be inverted when
the gap closes. No change to this harness closes it while the target and the reporter share a process. The reporter learns
a return value only from the same process that computes it. Closing the gap needs the target to run where it cannot reach
the channel, a container-level design rather than a harness change.

What the isolation does guarantee, tested live on the runner VM:

- A target that writes to the parent's standard output (`/proc/<parent>/fd/1`) is denied.
- A target that reads the parent's standard input (`/proc/<parent>/fd/0`) is denied, so it cannot read the nonce.
- A target that reads the parent's memory (`/proc/<parent>/mem`) is denied.
- Without the non-dumpable step, the first and third probes are allowed. The memory probe stayed denied on this VM by the
  kernel's ptrace policy. So the non-dumpable step is what closes standard output and standard input.

A `passed` outcome therefore means "the executor's facts say the trace matched on this code". It is not proof that the
target is correct, and it is not proof against a target that deliberately forges its facts. Three runs catch accidental
mistakes in a trace (a wrong expectation, a control that does not discriminate).

## What the waiting-queue target can and cannot express

The live check (`tests/fixtures/full_queue_check.json`) uses `WaitingQueue(capacity=…)`, `enqueue`, `dequeue`, and the
`capacity` property. Known limits:

- `len(queue)` is a dunder and is not reachable.
- The trace has one instance per class, so two queues in one trace are not possible.
- Objects cannot be passed as arguments, and `_items` is private and not reachable.
- Concurrency is not modelled.

## Verification

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked -p hypertrial-adapters
cargo test --locked --no-fail-fast
```

The default suite needs no Docker. It runs the mapping against `FakeRunner`, the harness on host `python3` against
fixture packages in `tests/fixtures`, and the snapshot digest against temporary trees. It never runs the real target on the
host. It fails, not skips, when `python3` is missing.

The live suite is `#[ignore]`. It needs a running runner and the target repository, and runs one container at a time:

```sh
HYPERTRIAL_ADAPTERS_DOCKER=<docker cli> \
HYPERTRIAL_ADAPTERS_TEST_IMAGE=<image id> \
HYPERTRIAL_ADAPTERS_TARGET=<target repository> \
cargo test --locked -p hypertrial-adapters --test live -- --ignored --test-threads=1
```

`HYPERTRIAL_RUNNER_COLIMA` names the Colima profile when one is used. Without the variables the live tests fail. They do
not skip.

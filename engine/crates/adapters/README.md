# hypertrial-adapters

Runs one structured **trace check** against a target package in a runner container and maps the outcome to a
`CheckResult` from `hypertrial-contracts`, together with the log that backs it.

A check has three traces, each run in its own container with the same pinned harness:

| Run       | Trace             | What it must show                                                      |
|-----------|-------------------|------------------------------------------------------------------------|
| `body`    | `check.body`      | the claim: its verdict becomes `outcome`                               |
| `control` | `failing_control` | that the trace can fail at the claim: its verdict becomes `control_outcome` |
| `witness` | `witness`         | that the trace reaches the claimed case: `witness_reached`             |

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

// Stubbed checks (see "Stubbed checks"). Runs only the body of `check`; the caller pairs the result with the normal result.
pub fn run_check_stubbed(
    runner: &dyn Runner,
    harness: &dyn Harness,
    image: &str,
    snapshot: &Path,
    work: &Path,
    check: &Check,               // only check.body is run
    inputs: &StubInputs<'_>,
) -> Result<StubRun, AdapterError>;

pub struct StubInputs<'a> {
    pub revision: &'a Revision,
    pub package: &'a str,
    pub nonce: &'a str,          // 32 to 128 lowercase hex digits, as for run_check
    pub stub: &'a Stub,
}
pub struct Stub { pub subject: Symbol, pub kind: StubKind }
pub enum StubKind { Empty, Constant, Identity, AlwaysReject, AlwaysAbort }   // name(), from_name(), ALL
pub struct StubRun {
    pub stub: Stub,
    pub verdict: StubVerdict,
    pub body: RunOutcome,        // passed or failed; error only for a harness refusal to apply the stub
    pub log: Vec<u8>,            // format STUB_LOG_FORMAT; not a CheckResult
    pub snapshot_digest: Digest,
}
pub enum StubVerdict {
    Survives { stub_calls: u64 },
    Killed { stub_calls: u64 },
    NotApplicable { reason: String },
    NotReached,
}                                 // name()
pub const STUB_LOG_FORMAT: &str;  // "hypertrial-adapter-stub-log/1"

pub trait Harness: sealed::Sealed { /* name, file_name, source, pinned_sha256, argv */ }
pub struct PythonHarness;
pub const PYTHON_SHA256: &str;   // the pinned digest of the embedded harness
pub const PYTHON_SOURCE: &[u8];  // harness/python/harness.py, embedded with include_bytes!
pub fn snapshot_digest(root: &Path) -> Result<Digest, AdapterError>;
```

`work` must be an existing directory the caller owns. The crate creates `body/`, `control/` and `witness/` inside it and
nowhere else. `snapshot` is mounted read-only at `/snapshot`. The nonce reaches the container on standard input, never in
argv or the environment.

A check makes a record only when all three runs finish with a verdict and the record's claims hold up:

- A run the runner cannot finish (`RunError`) fails the check with `AdapterError::Runner`.
- A run that ends in `error` (see Verdicts), times out, runs out of memory, exceeds its output limit, or whose executor
  exits non-zero, fails the check with `AdapterError::Incomplete`. The runs stop at the first such failure.
- A control that fails at no step that entered a subject, or a body that fails with no mismatch at or after the first step
  that entered a subject, fails the check with `AdapterError::Incomplete` (role `control` or `body`). See "The control rule"
  and "The body rule".
- The snapshot is digested before the first run and again after the last. A change between the two fails the check with
  `AdapterError::Snapshot`.

A check that ends in an error has not run, so no `CheckResult` is made. A control that passes is recorded, and the record
says the trace does not discriminate, so it is not evidence.

## Trace semantics

A trace is a list of steps (`contracts::Trace`). The crate writes it as a document, serialized with sorted keys:

```json
{"format": "hypertrial-trace/2", "package": "waiting_queue", "purpose": "base", "steps": [ ... ]}
```

`purpose` is `base` or `changed`, the revision the run judges.

The forms are those `contracts` checks (O90). A step is a `call` (an `operation` and `args`) with an optional `save`, an
`assign` of a public attribute of a bound instance, or a `repeat` of calls and assignments. Its `expect` is `{"returns": V}`,
`{"raises": "name"}` or, for a call with a `save`, `{"completes": true}`. Its `observations` read `{"name", "value"}` (an
attribute of the bound instance), `{"saved", "value"}` (a kept result, or one public field of it) or `{"length", "value"}`
(the `len()` of the bound instance). The harness checks the document's shape and its limits (1 to 200 written steps, at
most 10,000 steps run). Steps run in order, in one process, against one import of the package.

**Names and calls.**

- `operation` is a dotted name. A leading `package.` is optional.
- `Class.__init__` constructs the class and binds the instance to that class object for the rest of the trace.
- `Class.method` calls a method on that bound instance. A module-level function is called directly.
- Only public names are allowed, except `__init__` as the last part of a constructor. Dunder names such as `__len__` are
  refused and the whole run is an error.
- A name that does not exist in the package, or a method that the instance lacks, is **not attempted** at either purpose, so
  the run is an error. An attribute that the instance lacks, read as an observation or a saved field, is a mismatch at
  `changed` and **not attempted** at `base`. The harness never turns a missing member into an `AttributeError` for the target.
- A method called on an instance of a different class with the same name is not attempted. Instances are keyed by the
  class object, not its name.

**Ownership.** Only callables the target package owns can run. Each function called, and each constructor, must be
defined in a module of the package. An inherited stdlib method, a stdlib callable held in an attribute, and a constructor
inherited from the standard library all refuse the run: the trace is an error, and the reason names the member. A name
that reaches a module, class or function outside the package also refuses the run.

**Import.** The package must import from the snapshot. The harness checks that the imported module's file, after
resolving symbolic links, is under the snapshot. A package named like a standard-library module, such as `json`, that
resolves to the standard library is an error.

Submodules are imported when a trace names them. **Any** failure to import one is an error: a syntax error, an exception
raised at import time, or a missing dependency. It is never a raise by the target, so `raises: Exception` does not match
it, and it is never `failed`. Only an exception raised by a target callable while a step runs is a raise.

**Unset attributes.** An attribute declared with `__slots__` but never assigned, when a trace reads it by name or through a
saved field, is a mismatch at `changed` and **not attempted** at `base`, so the run is an error at `base`. It is not a raise. A target method that itself reads the unset attribute raises `AttributeError` from target
code, and that is a raise by the target like any other.

**Values.** An argument, an assigned value and an expected value are null, booleans, strings, integers with absolute
value below 2^53, lists, maps with text keys that do not start with `$`, bytes (`{"$bytes": text}`, each character one
byte from U+0000 to U+00FF), a kept result or one public field of it (`{"$saved": "name"}` or `"name.field"`), or a
number that depends on the round (`{"$round": {"plus", "times"}}`, inside a repeat). Floats and other objects have no
form. A value nests at most 16 levels deep.

Each call gets fresh copies of the lists and maps written in the trace, so a target that changes its argument does not
change a later round. A kept result is the object itself, read when it is used.

**Results with no form.** A returned value that is not built from the forms above (a named tuple, a subclass of a
container, a map with a key that is not text, a cyclic value, a float or another object) has no form. A returned value
with no form is a mismatch at `changed` and **not attempted** at `base`, so the run is an error at `base`.

**Saves.** A call's `save` keeps its result when the call ended the expected way: it returned, for `returns` or
`completes`, or it raised the expected exception. It keeps the result even when the value mismatched. For `Class.__init__`
the result is the instance. The save name is cleared before the call is made, after its arguments are resolved, so a
step can pass the value it replaces. A name that a later step needs and that no step kept is not attempted.

**Refused values.** A kept result, or a field read from one, that is a function, a method, a builtin, a module or a
class refuses the run. A callable instance, such as a connection, is kept and passed back; the harness never calls it.

**Skipped steps.** A step that needs an instance or a kept result left absent by an earlier step that mismatched or was
skipped is `skipped`. A skipped step is neither a mismatch nor not attempted, so a run whose only failure is a skip is
`failed`, not `error`.

**Equality.** A return matches when its canonical JSON equals the expected value's. Booleans and integers differ:
`true` is not `1`. Nothing is coerced. The order of a map is not compared.

**Raises.** `{"raises": name}` matches a raised exception when the exception is an instance of the class the name stands
for. That is the class itself or a subclass. A bare name stands for a builtin (`ValueError`). A dotted name is resolved
inside the target package, so a re-export such as `waiting_queue.QueueFull` stands for the class it re-exports. A name
that stands for no exception class is not attempted, so the run is an error. A raise of a different class is a mismatch.
`MemoryError` and `RecursionError` end the run as errors, and are never a raise.

**Observations.** `Class.attribute` reads an attribute of the bound instance and compares it with `value` exactly as a
return. At `changed`, an attribute that is missing, unset, or that became a method is a mismatch; at `base` it is not
attempted. An attribute that a class serves through `__getattr__`, or through a `__getattribute__` defined in Python, is
not attempted at either purpose, because the trace cannot write what it serves. An attribute whose read raises an exception
from target code is a mismatch. A property that raises when read for an argument, an assigned value or an expected value is
a mismatch at `changed` and not attempted at `base`. `saved` reads a kept result, or one public field of it, and may name the step's own
`save`. `length` runs the class's `__len__`, which must be the package's.

**Assignments.** `Class.attribute` set to a value on the bound instance of a class the package owns. The attribute must
exist at `base`: an assignment to one that does not is refused there and is a mismatch at `changed`. An attribute that a
class serves dynamically is unattempted at both purposes. It enters `module.Class.attribute`, where `Class` is the class that
defines the attribute.

**What a step entered.** Each step records the package functions entered while it ran, in each of its rounds: the call,
its observations, and the getters read for its arguments and expected values. Import-time work does not count, whether it runs when the package is first imported or when a submodule is
imported lazily during a step. A step that only imports a module enters nothing.

## Verdicts

Each run's report has one outcome. Every step and observation is judged, then:

- `error` when any step or observation was **not attempted** or could not be judged, when the target or a module did not
  import, when a step timed out, when the run was refused, or when the facts are malformed. A mismatch does not hide this.
- `failed` when every step and observation was attempted and at least one expectation mismatched.
- `passed` when every step and observation was attempted and matched.

Each step is also reported with its own status over its rounds: the first that any round had of `unattempted`,
`mismatched`, `skipped` and `matched`. Its report entry gives the call and observation facts of the first round that
mismatched, or of the last round, the symbols it entered, and the position of its last mismatch. The top-level
`entered` gives the position, in the order the steps ran, at which each reached symbol was first entered.

## Purpose

Every normal run states its purpose, `base` or `changed` (`Purpose`). It is recorded in the trace document (`purpose`) and
in the log (`purpose`, format `hypertrial-adapter-log/2`). A build, and a check of a revision with no base, are `base`. A
revise at the changed revision, and a check of a revision that has a base, are `changed`. The callers pass `base` until
the wiring of `changed` lands; no caller passes `changed` yet. A stubbed run is always `base`.

At `base` the rules below are as stated. At `changed` (O92):

- The control and the witness still run and their outcomes are recorded. A control that errors is recorded with
  `control_outcome` `error`; neither the control nor the witness ever withholds the result. A witness that errors is
  recorded as not reached, and its error stays in the log. A runner that cannot run still stops the check.
- The control rule and the body rule do not apply. A failing body counts wherever its mismatch is, and need not enter a
  subject. A failing control is recorded as it is.
- A returned or read value with no form is a mismatch, and so is an attribute or a field that is missing from an object
  that exists. At `base` both are not attempted, so the run is an error. A method that is missing is still not attempted.
- An assignment to an attribute the instance lacks is refused at `base`, and is a mismatch at `changed`.

The harness judges these, since it holds the values; the purpose reaches it in the trace document.

**Subject or member.** A subject is entered when it, or a member of it, is entered: a symbol equal to the subject, or one
that the subject followed by a dot begins (`Symbol::is_within` in `contracts`). The reached set, `witness_reached`, the
gaps, the control and body rules, and `validate_against` in orchestration all use this one rule. A stubbed run's entry
test (see "Stubbed checks") is exact, as before.

## The control rule

A failing control counts only when a step whose call or observation mismatched entered a subject of the check (the
`mismatch_entered_subject` predicate, per step, subject or member). The control must fail at the claim's own step: a mismatch in setup, or at
a step that enters no subject, says nothing about the claim. Such a control ends in `AdapterError::Incomplete` with role
`control`. The control is judged first. Concretely:

- A control that fails at a step that enters a subject, such as `WaitingQueue.enqueue` against the `enqueue` subject, is a
  failing control.
- A control whose only mismatch is in `WaitingQueue.__init__` is an error when the subject is `enqueue`.
- When the subject is the constructor itself, a constructor mismatch counts.
- With **no subjects** nothing can count, so a failing control or body makes no record. A check that names no subject
  cannot be evidence.

## The body rule

A failing body counts only when a mismatch is at or after the first position at which a subject, or a member of one, was
entered (the `body_mismatch_counts` predicate, causal, over the report's positions). This applies at `base` only; see
"Purpose". Steps run in order in one process, so a subject's bad state set at an
earlier step can surface as a mismatch at a later step that enters no subject. Such a mismatch is kept, which is why the
body rule is not per step. A mismatch before the first subject step (setup, or an expectation wrong before the subject
runs) says nothing about the subject, and a body with no subject step has no such mismatch to keep. Either case ends in
`AdapterError::Incomplete` with role `body`, the same non-evidence treatment as a control that fails outside every
subject. Concretely:

- A body whose `enqueue` step enters the subject and whose later `dequeue` step mismatches counts: the crate reports the
  body as failed. For a stated claim, orchestration decides that it is a Sources Disagree input; an inferred claim is
  refused (S5).
- A body whose only mismatch is at `WaitingQueue.__init__`, before the first `enqueue` step, is an error.
- Limit: the harness report cannot tell a later mismatch caused by a bug in other code, after the subject ran, from one
  the subject caused. That case is attributed to the subject. A model-written body whose wrong expectation sits at a later
  step that enters no subject, after the subject ran, is therefore counted as disagreement.

## Observations and the two rules

An observation mismatch is judged by the step that produced it, as a call mismatch is: the harness marks the step
`mismatched`, and each rule reads the symbols that step entered, its call's and its observation reads' together. The
harness does not record which part of a step entered what, so both rules are per step in what they read. The control rule
applies it at the claim's own step; the body rule applies it from the first subject step on.

The control and the body keep separate predicates on purpose. The control must fail at the claim's own step, so it is
per step. The body may fail at a later step that a subject's bad state reached, so it is causal.

A stubbed run (`run_check_stubbed`) uses neither predicate. Its `Killed` verdict needs no entered-subject test; see that
function's documentation.

## The witness rule

`witness_reached` is true only when the witness run **passed** and some step of it entered a subject, or a member of one,
during the step itself. Import-time work does not count. Bare construction satisfies it only when the constructor is a
subject. With no subjects it is false.

## Stubbed checks

`run_check_stubbed` runs the body of a check with one fixed stub in place of one subject. It is the harness half of the
search for useless implementations (V2-007). It makes exactly one run, of the body. It does not run, judge or report the
control or the witness. The caller pairs the stubbed result with the normal result of the same check at the same revision.
The stub's five bodies are part of the pinned harness, so no model-written or caller-supplied code runs as a stub.

**What a stubbed run is and is not.** It answers two questions: whether the body's expectations still hold with the stub
in place, and whether the stub was called. It does not say whether the check is strong enough. That judgement needs the
normal result, and this crate does not check that the unstubbed body passes. A stubbed run's log has its own format, and
a `StubRun` is never a `CheckResult`.

**Mechanism.** A stubbed trace is the normal trace document with one more key, `"replace": {"symbol": <subject>, "with":
<kind>}`. The executor imports the package under the real code, then sets only the owner's attribute named by the subject
to the stub. A lookup of that name in the target's process then sees the stub: a caller that looks the name up, and for a
method, every instance of its class. A copy of the function held under another name, such as a re-export in the
package's `__init__`, keeps the real code. The stub lives in the executor's process, so the next run imports the target
afresh and sees the real code.

**The five kinds.** Each body is fixed in `harness.py`. Every call counts, whatever its arguments. A method's instance is
its receiver, and is not an argument.

| Kind | Behaviour |
|------|-----------|
| `empty` | Returns `None`. |
| `constant` | Returns `0`. |
| `identity` | Returns its first positional argument, after the instance for a method, or `None` when there is none. Keyword arguments are ignored, so a call with only keyword arguments returns `None`. |
| `always_reject` | Raises `RuntimeError`. |
| `always_abort` | Raises `StubAbort`, a `BaseException` that is not an `Exception`. A trace matches it only by naming `BaseException`. |

A trace passes positional arguments only, so a keyword argument reaches a stub only from code inside the package. The
host tests' fixture function `caller` makes such a call.

**Supported subjects.** The subject is a dotted name in the target package. The harness replaces the owner's attribute
named by the subject when that attribute's current value is a plain synchronous function that its names place in that owner. For a module-level function, its `__module__` must be
the owner module and its `__qualname__` the bare name. For a method, its `__qualname__` must be `Class.method`; the
harness does not compare a method's `__module__`. The two kinds are:

- a module-level function, `pkg.module.function`; or
- a public method defined as a plain function in its class body, `pkg.module.Class.method`.

A value that carries `__wrapped__`, as `functools.wraps` sets, is refused as not applicable. A decorator that leaves no
such marker has one of two results. If the function it returns fails the
placement rule above, as a plain wrapper defined inside the decorator does because it keeps its own `__qualname__`, the
subject is not applicable. If the decorator copies the names the rule compares (`__module__` and `__qualname__` for a
module-level function, `__qualname__` for a method), the harness cannot tell the result from an undecorated function, so
the decorated callable is what is replaced; the host test `a_decorator_that_leaves_no_marker_is_stubbed_as_a_whole` shows
this. A coroutine function, a generator and an async generator are also not applicable. Every other subject is **not
applicable**: a class; a static method, class method or property; a method the class inherits from a base class; a name
beginning with an underscore, including `__init__` and every other dunder; a function that another module defines and this
module re-exports; and a name that does not exist. A name that reaches a module, class or function outside the package
makes the run an error.

**Verdicts.** The body runs under the stub. The stub counts its own calls, and the harness records the real subject as
entered whenever real code of it runs during a step. The verdict:

- `Survives { stub_calls }`: the body passed, the stub was called at least once, and the real subject was never entered
  during the run.
- `Killed { stub_calls }`: the body failed, the stub was called at least once, and the real subject was never entered. A
  failed expectation, and an exception raised where a value was expected, both make the body fail.
- `NotReached`: the body passed or failed, the stub was never called, and the real subject was never entered. The stub did
  not affect the body, so the run says nothing about the subject. A body that fails without calling the stub is
  `NotReached`, not `Killed`.
- `NotApplicable { reason }`: either the harness could not replace the subject, and no step ran; or the real subject was
  entered during the run. Entering it means the body reached the subject through a copy the stub does not replace, through
  a rebinding of the name, or through a body that also calls the stub. Whether or not the stub was called, no verdict is
  given that mixes the real code with the stub. The reason says which.
- An `AdapterError` means no `StubRun` was made. It covers a body that ends in `error`, unless the harness reports the stub
  as not applicable; a run the runner could not finish; a refused trace, which gives the harness's own reason; a report that
  is not one well-formed report with this run's nonce, digest and stub echo; and a snapshot that changed during the run,
  which the offline test `a_snapshot_that_changes_during_the_run_makes_no_stubbed_run` shows.

**Log.** A stubbed run's log has the format `hypertrial-adapter-stub-log/1`. It holds `revision`, `package`, `stub` (its
`kind` and `subject`), `harness` (its name and pinned digest), `snapshot.tree_sha256`, `verdict` (its `name`, `stub_calls`
and `reason`, where `reason` is set only for `NotApplicable`), `body` (the body's outcome: `passed`, `failed` or `error`),
and `runs`, the one body run as a normal log records a run. It holds no nonce.

**Echo.** A stubbed report carries `stub: {kind, subject, status, calls}`. `status` is `applied`, `not_applicable` or
`not_run`, and `calls` is the stub's call count. A stub that was not applied has no calls, so `calls` is zero unless the
status is `applied`. The crate refuses a stubbed report whose echo is missing, names another kind or subject, has another
field, has an unknown status, or whose `calls` is not a count. It also refuses a `not_applicable` or `not_run` status with
an outcome other than `error`. A normal run's report that carries a `stub` field is refused. When the harness refuses the
trace, the report has no echo, and the crate returns the harness's own reason. The offline tests in
`tests/fake_stubs.rs` cover the crate's rules, and `tests/host_harness.rs` covers the harness's logic, including each
kind's behaviour.

**Refused before any container starts.** A check whose method is not `trace`; a nonce that breaks its rule; a subject that
is not a dotted name of at least two parts beginning with the package; and a stub kind other than the five, through
`StubKind::from_name`.

**Limits of stubbed runs.**

- The stub lives in the target's process, so every limit under "Threat model" applies. A target can keep a reference to the
  real function, taken before the stub is installed, for example at import time, and rebind the name back to it. The real
  code then runs with no call to the stub, and the verdict is `NotApplicable`, as the host test
  `a_body_that_rebinds_the_original_name_enters_the_real_subject_with_no_call` shows. A target that forges the report, or
  that disables the harness's tracer, could avoid that detection, and then a false `Survives` or `Killed` is possible. That
  is not reproduced by a test. The stub's call count is kept in the same process, so it is only as honest as the reporter.
- A `Survives` or `Killed` verdict from a target that is not hostile is a fact about the body under the stub. Whether it
  says anything about the check depends on the normal result, which this crate does not check.
- Verdicts from a hostile target mean nothing. A search that uses them can hide a survivor or invent one.
- A stub replaces the name for every caller in the process that looks it up. Other functions in the package that call the
  subject also reach the stub, and the verdict counts every call during the body run, not only the calls the body's
  steps make directly.
- `Killed` has no entered-subject test on its failing body. A failure in other code that runs after the stub was called is
  therefore not separated from the stub's effect. The search pairs `Killed` with a normal result that is a counting pass
  (O39), which makes the stub the likely cause, but this crate does not check that pairing.
- A constructor (`__init__`) is a dunder, so it is not applicable. A method called on an instance that no step has
  constructed is not attempted, and the run is an error, as for a normal run.

## Report and nonce

The harness prints one JSON report (`report` `hypertrial-trace-report`, `version` 2) on standard output, with an optional trailing newline. The crate accepts a report
only when its `nonce` is the nonce sent, its `harness_sha256` is the pinned digest and its `isolation` is
`"non-dumpable"`. Anything else is an error. The verified `nonce` field is then dropped before the report is stored, so
the log does not contain the nonce. A stubbed run's report must also carry its stub's echo (see "Stubbed checks"), and a
normal run's report must carry none.

The target's standard output and standard error are forwarded to the harness's standard error. They are not part of the
report.

## Coverage and correspondence

- `coverage.reached` is the set of package function bodies entered by the body run's steps, named as the repository
  crate names them (for example `waiting_queue.queue.WaitingQueue.enqueue`). Module and class bodies, and import-time work,
  are not counted.
- `coverage.degree` is `none` when the body reached no symbol, and `sampled` otherwise.
- `coverage.gaps` lists each subject the body did not enter.
- `correspondence`: `unknown` when there are no subjects; `tested` when every subject was reached; `assumed` when some
  subject was not.
- `outcome` is the body's verdict; `control_outcome` is the control's. `artifact` is `source`, `method` is `trace`,
  `provenance` is `engine`.

## The log

`CheckRun.log` is the stored log. It is **RFC 8785 canonical JSON** (`serde_json_canonicalizer::to_vec`) of this object,
with no trailing newline:

```text
{
  "format": "hypertrial-adapter-log/2",
  "result": <result record id>,
  "revision": <revision>,
  "package": <package>,
  "purpose": "base" | "changed",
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

- The per-step facts are in `report.steps`: each step's status, its call and observations, and the symbols it entered.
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
nonce each run used. This is tested with fake runs and live with two runs of the real check. It assumes the target prints
nothing that varies between runs. A target whose exception message or returned-object marker includes a memory address
would change the log, and the message text is recorded.

**Snapshot digest.** `snapshot_digest` is computed on the host from the directory the runs read: once before the first run
and once after the last. The runs read the snapshot through a read-only mount, so the container cannot change it. A
difference between the two digests means the host changed the snapshot during the check, and no record is made. The
digest recorded in the log is the one taken before the first run, and it equals the digest after the last. For each
regular file under the root, sorted by path bytes, it records the path length as a big-endian `u64`, the path's UTF-8
bytes with `/` separators, one byte (`1` if any execute bit is set), and the file's content digest as 64 hexadecimal
digits. The digest is the SHA-256 of those records. Empty directories do not count. Symbolic links, special files and
names that are not UTF-8 are refused, and each file is read whole. A change made and reverted between the two digests is
not seen. The repository crate's snapshot digest is not reused because it is not in the workspace dependency table, and
adding it here would need an edit outside this crate.

## Limits

| Limit                               | Value                       | Enforced by |
|-------------------------------------|-----------------------------|-------------|
| Time per step                       | 10 s                        | harness     |
| Time for all steps                  | 60 s                        | harness     |
| Written steps per trace             | 1 to 200 (repeats count once) | contracts, harness |
| Steps run per trace                 | at most 10,000              | contracts, harness |
| Nesting of a value                  | at most 16 levels           | contracts, harness |
| Value in a report                   | above 1 KiB replaced by its length and digest, only when the digest is shorter; every such value when the report would pass 1 MiB | harness |
| Facts from the executor             | 32 MiB                      | harness     |
| Report text (messages, reprs)       | truncated to 256 characters | harness     |
| Trace file size                     | 4 MiB                       | harness     |
| Wall clock per run                  | 120 s                       | runner      |
| Memory                              | 1024 MiB                    | runner      |
| CPUs / processes                    | 1 / 256                     | runner      |
| Scratch space                       | 256 MiB                     | runner      |
| Standard output and error, each     | 1 MiB                       | runner      |

Containers run with no network, a read-only root, a non-root user and an environment allowlist (`LANG`, `LC_ALL`, `PATH`,
`TZ`). The harness starts the target with an empty environment; CPython then adds `LC_CTYPE` itself.

## Harness structure

The parent process runs `harness.py` with `python3 -I -B`. It never imports the target. It reads the nonce from standard
input, makes itself non-dumpable (`prctl(PR_SET_DUMPABLE, 0)` through ctypes), and starts the executor in a new session
with an empty environment. The executor imports the target and makes the calls, and writes its facts to a file descriptor
the parent passes to it. The facts descriptor is an unlinked temporary file, so it has no path. The parent reads the
facts only after the executor exits with status 0, and alone prints the report. `json.dumps` is captured before the
target is imported.

**The pinned digest.** `PYTHON_SHA256` in `src/harness.rs` holds the harness's SHA-256. The harness hashes its own file at run time, so the digest changes with any change to `harness.py`, and
`src/harness.rs` must be updated with it. A build stopped under an earlier digest cannot finish its remaining checks on a
later commit: a resume replays the checks already stored, then refuses the first check or stub run still to run with
`ResumeEnvironment`, because its recorded harness digest is not this runner's (the orchestration crate's
`build/mod.rs`, `environment_ready` and the `mismatch` computed at resume). A build with no check left to run finishes.
To run the remaining checks, resume under a checkout that embeds the recorded harness, or start a new run.

## Threat model

**The verdict is only as honest as the process that computes it.** The executor runs the target in the same process that
writes the facts. So a `passed` outcome means: the target returned the expected values, as observed by a reporter running
inside the target's process. It does not mean the target is correct, and it does not hold against a target that
deliberately lies. Three runs catch accidental mistakes in a trace (a wrong expectation, a control that does not
discriminate); they do not catch a target that forges its results.

**Known forgery mechanisms.** A deliberately hostile target can forge any verdict. Those reproduced or identified:

- **Writing the facts descriptor.** The target can read its argument vector, find `--executor-fd N`, and write a passing
  facts document to `N`. The executor's later write would overwrite it, so the forger must stop that write. Closing the
  descriptor to stop it makes the executor exit non-zero, and the parent now refuses such a run. Stopping the write by
  replacing the reporter, below, is not blocked.
- **Replacing the reporter.** The target can replace `write_facts` in the executor's `__main__` module through
  `sys.modules["__main__"]`. The executor then writes nothing and exits 0, and the parent reads the forged document.
  This is reproduced live by `known_gap_a_target_can_forge_a_pass_by_replacing_the_reporter`, which passes today and must
  be inverted when the gap closes.
- **Exiting before the reporter writes.** Identified, not covered by a test in this crate: a target that writes a facts
  document to the descriptor and then calls `os._exit(0)` skips the executor's final write. The exit status is then 0,
  and the parent reads the document the target wrote. The crate has no check that prevents this.
- **Mutating frames and functions.** Identified, not reproduced: the target can alter the reporter's functions or frames
  in its own process.

**Stubs.** A stub is installed in the same process as the target, so every mechanism above also lets a hostile target
defeat it. A target that rebinds the original name is caught as `NotApplicable`, as the offline suite shows. A target that
forges the reporter can produce any verdict, and verdicts from a hostile target are not evidence (see "Stubbed checks").

**Why no in-process defence is sound.** Any check that runs in the target's process can be replaced by the target. Exit
status, descriptor closure, and the location of the facts were each a defence against one mechanism only. Each mechanism
above is one the target can run.

**The real fix is a separate design, and it is an open decision for the owner.** A judge process that never imports
target code and receives only the returned values over a pipe would keep the judging out of the target's reach. It still
trusts the values it receives, because the target produces them. That design is not implemented here.

**What the target can read.** The target runs in the executor's process, and the trace file is under `/inputs`, not in its work directory, so
the target can read the expectations and the purpose of the run. The expectations come from the parent's own copy of the trace.

**What the isolation guarantees.** The non-dumpable step is the only defence that keeps the parent's standard output and
standard input out of the target's reach. It is covered by the live suite only:

- `a_hostile_target_cannot_write_the_report_or_read_the_parent` (ignored): a target that writes to the parent's standard
  output (`/proc/<parent>/fd/1`) and reads its standard input (`/proc/<parent>/fd/0`) is denied, and so is a read of its
  memory (`/proc/<parent>/mem`).
- `without_the_isolation_step_the_parent_stdout_and_stdin_are_reachable` (ignored): the same probes without the step
  reach standard output and standard input. The memory probe stayed denied on this VM by the kernel's ptrace policy.

No host test can cover these, since the host run uses `--no-isolation`. The host tests cover the harness's logic only.

Live-only tests (all `#[ignore]`): the isolation probes above; `a_full_queue_rejects_a_new_item_on_the_real_code`;
`a_queue_that_silently_accepts_a_full_item_fails_the_same_check`;
`a_control_whose_mismatch_is_at_setup_is_an_error_not_a_failing_control`;
`a_submodule_that_does_not_import_is_an_error_in_the_container`;
`the_same_check_twice_stores_the_same_log_and_digest`; and the known gap above.

The stubbed-check live tests, also `#[ignore]`, use the fixture package `stubpkg`, or `stubalias` for the re-export:
`a_strong_check_kills_every_stub_kind_on_the_fixture`; `a_weak_check_is_survived_by_the_stubs_that_return_what_it_expects`
(the survivors are `constant` and `identity`); `a_method_subject_is_stubbed_on_its_class_and_identity_returns_its_argument_without_the_instance`;
`an_alias_that_bypasses_the_stub_is_not_applicable`; `a_body_that_calls_the_stub_and_also_enters_the_real_subject_is_not_applicable`;
`a_subject_the_check_never_calls_is_not_reached_under_any_kind`;
`a_subject_the_harness_cannot_replace_is_not_applicable`; `a_stub_replaces_only_its_subject_and_does_not_outlive_its_run`;
`the_harness_refuses_an_unknown_kind_a_foreign_subject_and_an_extra_key_on_its_own`; and
`a_raising_stub_is_matched_only_by_the_class_it_raises`.

`a_normal_run_log_matches_the_checked_in_golden_except_the_harness_digest` compares a normal run's log with
`tests/fixtures/normal_run_log.json`. It replaces the harness digest in the log and in each report, and the two digests of
the captured stdout that the log keeps, `stdout_sha256` and `log_digest`, since the report line contains the harness
digest. Any other difference fails the test. To regenerate the golden,
edit the test for one run so that it writes its normalized log to a file in the same layout (two-space indent, sorted keys,
final newline), undo the edit, and run the test again.

A `passed` outcome therefore means "the executor's facts say the trace matched on this code, observed by a reporter in the
target's own process". It is not proof that the target is correct.

## What the trace can and cannot express

The live check (`tests/fixtures/full_queue_check.json`) uses `WaitingQueue(capacity=…)`, `enqueue`, `dequeue`, and the
`capacity` property. The trace language (O90) can also make repeats, keep a result under a name (`save`), pass a kept value
or one of its fields as `$saved`, read an attribute, a saved field or `len()` of a class's own `__len__` as an observation,
and assign to a public attribute of a bound instance. Known limits:

- `len(queue)` is reached only through a `length` observation, and only when the class's `__len__` is the package's own.
- A trace has one instance per class, so two queues in one trace are not possible.
- A kept result is passed back as it is: a function, a method, a builtin, a module or a class cannot be kept, and a value
  with no form (see Results with no form above) is a mismatch at `changed` and not attempted at `base`.
- An attribute served by `__getattr__` or an overridden `__getattribute__` is not read: it is unattempted at both purposes.
- An operation's parts are public identifiers. `__init__` is the one dunder allowed, as the last part of a constructor.
- Target code that catches the step timeout and raises something else turns a timeout into a raise.
- Concurrency is not modelled.

## Verification

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked -p hypertrial-adapters
cargo test --locked --no-fail-fast
```

The default suite needs no Docker. It runs the mapping against `FakeRunner`, the harness on host `python3` against
fixture packages that the tests write into temporary directories, and the snapshot digest against temporary trees. It never runs the real target on the
host. It fails, not skips, when `python3` is missing.

The live suite is `#[ignore]`. It needs a running runner and the target repository, and runs one container at a time:

```sh
HYPERTRIAL_ADAPTERS_DOCKER=<docker cli> \
HYPERTRIAL_ADAPTERS_TEST_IMAGE=<image id> \
HYPERTRIAL_ADAPTERS_TARGET=<path of a waiting-queue git checkout, read only through git archive> \
cargo test --locked -p hypertrial-adapters --test live -- --ignored --test-threads=1
```

`HYPERTRIAL_RUNNER_COLIMA` is the absolute path of the `colima` binary, `/opt/homebrew/bin/colima` when it is unset. `colima` calls
`limactl`, so the folder that holds it must be on `PATH`. Without the first two variables the live tests fail; they do not
skip. Only the tests on the real target need the third.

## Lean development trial

Run `cargo run --offline --locked -p hypertrial-adapters --example queue_proof -- sha256:…` from `engine/` with the local image ID from the pinned Lean 4.35.0 image build. The caller is responsible for selecting the trusted image. No key, model, registry, host Lean process or target checkout is involved. Run this trial alone on the Hypertrial Colima runner.

The example uses a synthetic model. The same `enqueueSize` definition checks the observed sizes after three insertions and appears in a theorem for all starting sizes at or below capacity. A full queue supplies a witness. An unconditional increment provides a false-capacity control. The example also attempts an invalid size trace and requires its rejection. No target implementation is proved.

The parser, export helper and axiom audit in `src/lean/` come from the project's v1 `proof_lean.py` at b4586260. Inputs are further restricted to a fixed model, theorem and a closed list of proof lines. The runner gets a new snapshot for each stage, with no code from earlier steps except the required object or export. Step receipts include input, output and log digests. Compare the image, checker, model, policy and challenge pins before reusing any evidence. An error at any step leaves the proof unavailable.

The trial format is provisional. It does not certify owner acceptance, image provenance, model-to-implementation correspondence or deployment. The test double exercises failure paths and cannot establish proof correctness.

## Synthetic Go toolchain trial

Build `go/Dockerfile` as the only file in the Docker build context, targeting Linux ARM64 in the existing Hypertrial VM. Select its immutable local image ID. From `engine/` run `cargo run --locked --offline -p hypertrial-adapters --example go_trial -- sha256:…`. The runner mounts only the fixed synthetic package and overlay. No host Go compiler, target-supplied scripts or network are needed during execution.

The overlay exercises a private method on a bounded queue, its error return and a final state check. The witness must reach capacity. The negative control must fail at the assertion about the extra item. Function coverage is aggregate over the trace. The cold and warm compilations share one container's temporary build cache. Each independent run starts cold. The receipt reports cgroup peak memory for the container and scratch usage at the end. The harness reports no result for arbitrary targets and never approves a claim. This experiment does not establish performance on scheduler or Iceberg-Go.

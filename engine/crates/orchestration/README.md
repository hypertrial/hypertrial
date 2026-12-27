# hypertrial-orchestration

> **Recovery update.** A new revision step that stops leaves the changed revision uncommitted. Resume using the reported run and the same model, inputs, obligation cap and spending cap. An unsettled charge holds further requests until reconciliation. Older completed stopped reports remain historical. Recovery of runs created before the current cap pins is unsupported.

The build, check and revision loops of the v2 engine, and the on-disk store they write to. The design is in
[`docs/v2-orchestration.md`](../../../docs/v2-orchestration.md). This README says what exists in the crate now.

## What exists

- **Build** (`src/build/`). Stages S0 to S9 of the build loop, offline against the ports. A build runs as a run
  (`runs/<run>/`): its journal records each model call's intent and transfer, and its index records each reply, each answer
  cut off at the output limit (a `truncated` line, O87), each completed stage, and each check as it completes. A stopped build resumes from its run, named by `BuildInput::resume`
  (the CLI exposes it as `--resume RUN`). A completed run is not run again. A resume reads its
  journal and its index with a torn last line left out, and its next append to either file removes that line; the
  build's report carries the removal as a notice (`BuildReport::notices`). A resume refuses an index line it cannot read
  as a store fault (`BuildError::Store`, exit 5 from the CLI), and a run whose index has no complete line over an empty journal with
  `BuildError::Unstarted` (exit 1); over a journal with entries it is a store fault (exit 5). The checks stage (S4) asks one
  call per group of at most five obligations of one subject in a code file (O73), and a resume asks only the groups it has
  no reply for. Each check is refused by the engine's rules, which include the static part of the harness contract (O74), so
  a contract violation is repaired in the stage rather than errored in the runner. Obligations are not dropped from
  the report. Five cases of a subject that no check can search (O75), checked in this order: the `__init__` of a class
  whose constructor is the package's is asked and marked `cannot_be_searched`; a class or method that no class of the
  package can construct is skipped under the strict subject rule, where only a settled direct call
  counts (owner-confirmed 2026-12-20); any other subject whose last name is not public is skipped, because the stub
  search cannot stub it; a class is skipped as a class, though a method of it is asked (owner decision 12, 2026-12-20);
  and a function re-exported from another module is skipped when the index certainly resolves the name to it (owner
  decision 12). The last three skips are decisions under O75: no verdict is lost, but the claim gets no checks, so it is
  held back from corroboration and never searched. Every other obligation is asked, whatever its subject, including a
  property. A check the static rules refuse (for example, a constructor from a builtin exception base) is repaired once in
  its group, and a refusal the repair does not fix is recorded in the rejected list while the stage goes on. Its tests are in
  `tests/build.rs`, with a fixture package in `tests/fixtures/build/`.
- **Validation and prompts** (`src/validate/`, `src/prompt/`). Subjects, citations and traces, and one prompt per stage
  with its version, schema and instruction. `validate::traces::check_rules` compares a check's subject and operations by
  the definitions they resolve to, so a call through a re-export or an inherited method counts (O74). A check of a subject
  the stub search cannot stub (a last name that is not public, a class, or a re-exported function, O75) is refused by
  name. It also applies the
  static part of the harness contract to each trace, in `validate::contract`: the rules that `harness.py` applies before a
  run, each citing its lines, with names resolved through the package's classes and their bases. A bare `raises` name that
  the package index resolves to a class of the package that is certainly an exception is refused with its dotted name,
  since a bare name is a builtin to the harness; a builtin exception's name is accepted (O77). A plain property subject (O79) is reached by an observation
  that reads it, and a settled call of it is refused by name, since the harness reads a property and never calls it.
  The rules that need a run are left to the harness.
  The stage schemas hold no bound (no `minItems`, `maxItems`, `minimum` or `maximum`), since the gateway refuses a whole
  reply for one bound (O86). The stage's validator refuses the one item that breaks it: an empty or over-long trace, a number
  outside the list, or a fidelity judgement that is wrong in its content.
- **Ports** (`src/ports.rs`). The traits the loops depend on, and the plain data they exchange. The crate owns them.
  Adapters and model implement them in their own crates, so orchestration never depends on those crates and never
  mints a verdict.
- **Store** (`src/store/`). Records, logs, network manifests, heads, id counters, engine reports and a journal for one
  target, under a state directory. A writer opens it exclusively. A read-only open takes a shared lock and writes nothing.
  A completed run's manifest is a log that its `complete` entry names (O19).
- **Store-side report** (`src/report.rs`, `src/build/stored.rs`). `report::stored_report(&store, &revision)` returns a
  revision's engine report as canonical JSON, from the store alone and read-only. A build's report is read back from its
  run's manifest and stage logs. A check's or revise's report is the stored report its head names, returned only when it
  verifies (O35, O64). A no-op's own report is not stored, so after a no-op the stored report is the one that moved the
  head. The build's report fields outside the engine report are neither returned nor reconstructed (O60).
- **Pass-bar quantities** (`src/bars.rs`). Pure functions that count, from engine reports, what each pass bar needs. They
  decide no bar, and the external driver (external, not verified here) compares the counts with its answer key (section 4 of the spec; O57, O58).
- **Check and revision loops** (`src/revise/`). `check` runs a network's checks against its own snapshot and commits the
  network. `revise` applies a change to a revision's snapshot, runs every check at the changed revision, carries the
  claims over, and commits the network. Both take the store, a `CheckRunner`, a `NonceSource` and the languages as ports.
  Verdicts and findings come from `hypertrial-decision` and `hypertrial-evidence`. Orchestration also holds a claim if a
  cited source is unavailable or its file bytes changed, and holds claims depending on it. This conservative file-level
  check may hold a claim after an unrelated edit. The original source digest is retained and a passing check cannot remove
  the hold. Results remain available as evidence of behavior. Commit changes require the previous commit to be the first
  parent and record each commit, including unchanged trees. A change applied to
  a revision that already has its head from the same base runs nothing and is reported as `already_applied`. `check`
  refuses a head that a stored network names as its previous.
  With `Extend` (O96), `revise` also runs the new-checks step (`src/revise/extend/`, O95 to O97): it selects the claims that
  the change touches, fills the symbols with no claim, asks the model for checks of their obligations in groups, and keeps
  the checks that pass at the base and count at the changed revision. The step's calls use the target's budget, which
  counts the spend the transfer log already holds. A budget stop or failed call leaves the revision uncommitted and reports
  its run ID. `--resume` restores completed calls and stages under the original caps. A fresh retry of the same incomplete
  revision is refused. An unsettled charge holds further calls. A committed head with no `complete` entry may still be
  finished by resuming its run.
  A changed check that breaks before its claim's subject is reached does not test the claim (O108). `revise` reads the two harness
  logs of each changed check (`src/revise/blocked.rs`, through `Ledger::log`) and places the first mismatch; decision decides
  from that trail whether the check is direct or blocked. A blocked break is a `step_changed` finding, and each claim it blocks
  is listed in the report's `unchecked`. A log that is missing or does not parse leaves its check direct. The engine report
  carries `unchecked` when it is not empty, and keeps its bytes when it is empty (`report.rs`).
  Each check and revise report carries the environment of its runner (`report::Environment`: the harness digest and the
  image, O88). A no-op or an already applied revise carries the environment its head records, not its runner's. A build's
  report carries the environment its run recorded, not its runner's, so a replay-only resume under another runner still
  reports the environment that made the results (O35); it is `null` only for a run that recorded none. `revise` refuses, with `ReviseError::Environment`, a base whose head records another environment or none,
  after the no-op and already-applied returns and before any check runs, so nothing is written. `Ledger::environment`
  reads the environment a head records: from its stored report, or from a build's run manifest.
- **Fakes** (`src/fake.rs`, feature `fake`). One fake per port, for tests here and in other crates.
- **`verify`** and **`report`** through the `hypertrial` binary (`engine/crates/cli`), which open the store read-only.
  `verify` checks every index line with `IndexRules`. `report` checks only what it reads: the `complete` entry that names the head's network and its manifest, and the
  manifests and stage logs a report needs. For a head a build made, it also checks each run index's line shape (a line
  that is not a JSON object, a stage named twice, a stage line that names no stage or no log) and that run's stage logs. It also reads each stage's output (see Guarantees).

## What does not exist yet

- Matching an orphan to a new claim after a change.
- The controls and records bars as numbers. The engine report carries no check counts, so `bars` does not count them.
- Any use of `hypertrial-runner` in the crate itself. It is a test-only dependency, used to show that the runner's digest
  is not a result's log digest.

## Ports

| Port | Method | Notes |
| --- | --- | --- |
| `Clock` | `now() -> Timestamp` | `Timestamp` is `YYYY-MM-DDTHH:MM:SSZ`, validated here, because contracts has no timestamp type. |
| `NonceSource` | `next_nonce() -> String` | Never derived from the target. |
| `IdSource` | `allocate(IdKind) -> Result<RecordId, Error>` | `Store` implements it. `IdKind` covers every record kind, `res` and `run`. |
| `CheckRunner` | `environment() -> RunEnvironment`, `run_check(&Snapshot, &Check, &CheckInputs) -> Result<CheckOutcome, CheckRunError>`, `run_stub(&Snapshot, &Check, &Stub) -> Result<StubOutcome, CheckRunError>` (refuses by default) | An error means the check did not run. With `unavailable` set, the runner is down: the build and the search stop, no result or outcome is recorded for the check, and only its begun entry stays, so `--resume` runs it again under the same identifiers. `revise` and `check` return `ReviseError::Unavailable` before they write a network or a head. An outage at a later check of `revise` leaves the logs of the checks that finished, which no result names: `verify` reports each as `unreferenced log: no referenced result names it`, a notice, and a rerun commits (O42). |
| `ModelCalls` | `identity() -> ModelIdentity` (the provider, model and effort the calls go to; a run line records them, and a resume must name them again), `worst_case(&ModelRequest) -> Result<Cost, ModelCallError>`, `call(&ModelRequest) -> Result<ModelReply, ModelCallError>` | `worst_case` sends nothing: the adapter returns the worst case the model crate reserves. `ModelCallError` is `BudgetStop { spent }`, `Refused { call, charged }`, `Failed { call, charged }`, `Truncated { call, charged }` (an answer that reached the output limit, charged in full) or `NotSent { call, reason }`. Orchestration does not estimate cost. |

The data types are `RunEnvironment`, `CheckInputs`, `CheckOutcome`, `CheckRunError`, `Part` (with `Included`, which
carries the digest of the bytes it sends), `ModelRequest`, `ModelReply` and `IdKind`.

A model call is identified by `ModelRequest::call`, which orchestration mints as `call-<run>-<n>`. The adapter passes it
to the model gateway as the gateway's call id, so the gateway's transfer log and the run journal share ids. A
`ModelReply` and each error that reports a charge echo it. `FakeModel` echoes the request's call whatever the script
held, and it can be scripted per call id (`script_call`) as well as per stage (`script`).

Two checks must be made by the caller:

- `CheckOutcome::validate_against(&CheckInputs)` refuses an outcome whose result is another identifier or revision, or
  whose log does not hash to `result.log_digest`.
- A result's `log_digest` is `Digest::of_bytes` of the stored log bytes. The runner's `log_digest` is a digest of a framed
  encoding of the streams, written inside the log, and never a result's digest.

## On-disk layout

Below `<state>/targets/<target>/`:

```
objects/<aa>/<sha256>.json   one record, RFC 8785 bytes; the name is SHA-256 of those bytes
logs/<aa>/<sha256>.log       one log, verbatim; the name is SHA-256 of those bytes
networks/<sha256>.json       one network manifest (hypertrial-network/1); the name is SHA-256 of its bytes
revisions/<revision>/HEAD    the network digest heading the revision, 64 hex, then for a check or a revise a space and the report digest
ids.json                     id counters (hypertrial-ids/1), one per kind
reports/<aa>/<sha256>.json    engine report of a check or a revise, named by the digest of its bytes
.lock                        advisory lock: exclusive for an open writer, shared for a read-only verify
```

`runs/<run>/` holds the journal (`journal.jsonl`) and the index (`index.jsonl`) of one run, and nothing else the store
checks. `Store::create` makes the directories and writes zero counters. `Store::open` takes the exclusive lock, refuses a
target that holds records but no `ids.json`, refuses a counter below an identifier issued in a network manifest or a run
directory name, and sweeps the temp files of interrupted writes. `Store::open_read_only` takes the shared lock and changes
nothing; `verify` reports the same problems as faults.

## Run directories

Loops reach a run's files only through `Store::run_dir(&RecordId) -> Result<RunDir, Error>`. The identifier must be
`run-NNNN` (at least four digits), and nothing is created until the first write.

- `RunDir::append_journal(&JournalEntry) -> Result<(), Error>` and `RunDir::journal_entries() -> Result<Vec<JournalEntry>, Error>`.
- `RunDir::append_index(&str) -> Result<(), Error>`, `RunDir::index_lines() -> Result<Vec<String>, Error>`
  and `RunDir::index_lines_tolerant() -> Result<(Vec<String>, bool), Error>`, which leaves a torn last line out and says so.
- `RunDir::journal_entries_tolerant() -> Result<Vec<JournalEntry>, Error>`, which leaves a torn last line out, as a resume reads its calls.
- The build's `Ledger::read` is the charging path: an intent with no transfer is charged its worst case. For a torn Refused or Failed transfer whose charge was above that worst case, the run ledger is a lower bound. The gateway transfer log (`state/transfer-logs/<target>.jsonl`) is authoritative for spend and the cap (O72).
- `Store::take_repairs() -> Vec<Notice>`: the torn lines that writes removed since the last call. The build reports them, and the CLI prints them even when the build fails.

Writes need the store's exclusive lock. An index line is non-empty, has no line break or carriage return, and is at most
1 MiB. The append checks that a line is non-empty, has no line break or carriage return, and is within the size limit, but not that it is a JSON object; `verify` and `build --resume` apply the same rules to each line
(`IndexRules`), and `verify` faults a line the resume would refuse. A torn last line of the journal or of a run's index
is removed by the next append, which records a notice naming the file relative to the target (`take_repairs`). A build's resume reads its
journal with `journal_entries_tolerant` and its index with `index_lines_tolerant`, so a torn last line does not stop it,
and its next append removes the line. `index_lines` still refuses a torn last line. A transfer with
`TransferOutcome::NotSent` (a call the port reports as not sent, or one stopped before any send) must have zero charge, and
the journal refuses one that does.
A `truncated` index line holds a cut-off answer's `key`, `call` and `charged`; it is written before the call's transfer, and
the checks, obligations, claims and Sources Disagree stages write one. `void` removes a key from both the replies and the cut-off answers (O87).
A pair of Sources Disagree whose answer is cut off is asked once more, with one sentence added to its request, and a pair cut off
again, or whose repair is cut off, is lost: it is listed in the stage log's `sources_cut_off`, and the stage stops once the lost
pairs reach `cut_off_limit` (O106). A stopped build voids the requests of its lost pairs, so a resume asks them again.

## Guarantees

- A record is accepted only if its bytes hash to its name, parse strictly and are canonical.
- A network loads only if its manifest is canonical and strictly parsed, its records and logs exist and match their
  names, the records form a valid network at the manifest's revision, and `previous`, when present, is a stored network
  at `previous.revision`. The manifest has no reuse field.
- A write never overwrites an object with different bytes. It fails with a conflict.
- A write needs the exclusive lock. A read-only store fails with `ReadOnly`.
- A check's or revise's commit is the network manifest, the report, then HEAD, which names both. A build's commit is the
  network manifest, then HEAD, which names the network only; the run's manifest and `complete` entry follow. A crash before
  HEAD leaves the previous head in force, and the report it wrote is a notice.
- A stored report is returned only when its bytes hash to its name and it names the head's network and revision. A HEAD that
  names no report is a fault when its network has a `previous` (a check or a revise made it). Editing a report and its HEAD
  together is not detected: the store has no signatures.
- Ids are never reused for a target. An id is persisted before it is returned. A counter below an id already issued is a
  fault.
- A file over its size limit is refused before it is read. The limits are listed in the design. An append that would take
  a journal or an index over its limit is refused before anything is written.
- A network's `previous` must be stored at `previous.revision`. `heads()` lists each revision's head, sorted, and
  `successors(&network)` lists the stored networks that name it as `previous`.
- `verify` reads a run directory's journal strictly (a torn tail is a notice, a malformed line a fault), checks the
  index's size and line shape, refuses symbolic links, and notices any other file. A run directory name that is not a run
  identifier is a fault, and so is a `journal.jsonl` or `index.jsonl` that is not a regular file. Each index line must be
  a JSON object that `IndexRules` admits. A stage may be named once, and each stage line names a stage and a log digest.
  A second `complete` entry is a fault, and the first one decides. An index with entries and no run line is a fault, and
  so is a journal with entries over an index with no run line, and a run line that names another run than its directory.
- A completed run's manifest is stored before the run's `complete` entry, which names it. `verify` faults a completed run
  whose manifest is missing, invalid, names another run or network, names another revision than its network's stored
  revision, or has a spend that is not its journal's, and a `complete` entry that names a network that is not stored. An incomplete run has no manifest, and `verify` does not report it: a build's HEAD does
  not name its run (O68).
- `report` reads more than `verify`, and refuses what `verify` passes: for a head a build made, it parses each stage's log and the outputs in it,
  requires the search object that the run manifest names to be stored, and requires the manifest's status keys (`search`,
  `missing_claims`, `sources_disagree`) and the search cap. `verify` fully parses the run manifest and checks its run, network, revision and spend, and checks each log's digest,
  not those contents. The index lines are checked by the same rules for both `verify` and the resume (`IndexRules`).
  `verify` passing means every complete index line is one the resume admits; a resume can still refuse a run whose index
  has no complete line over an empty journal (`BuildError::Unstarted`, which `verify` reports as a notice for a torn first line) or whose `run` line records no environment
  (`LegacyRun`).
- The run's `run` line records the harness digest and the image. A resume under another is refused with
  `BuildError::ResumeEnvironment` at the first check or stub run it would make, before that run begins; a resume that only
  replays and finishes is not refused. To finish a refused run, resume it under the recorded environment. A run whose `run` line records no environment cannot be
  resumed at all: a resume is refused at its start with `BuildError::LegacyRun`. A run whose index has no complete line and whose journal is empty
  has no call and is refused with `BuildError::Unstarted`: start a new build over the revision. An index with complete
  lines and no run line, or a journal with entries over an index with no run line, is a store fault (exit 5).
- A check's records are stored when the check completes, and its `check` line names them, with its outcome log. The
  network's records are stored at commit. A log, record or report that a run's index names is referenced: `verify` fetches
  each one, faults it when it is missing or fails its digest, and does not notice it. So a clean build, an outage after one
  check in a build, and a build with a refused check leave no notices, and an orphaned log or object still gives one. A
  committed revise with an errored check leaves no notice either, since an errored check's log is not stored. A revise that
  stops before its commit leaves the logs of its finished checks as notices.
- A journal's entries pair by call: a transfer needs an intent before it, and a call has one intent and one transfer. An
  intent with no transfer is valid, so an interrupted call is not an error.
- A second `Store::open` of a held target fails with `Locked`, and so does a read-only open while a writer holds it.
- Symbolic links are refused at and below the target directory.
- `verify` returns every fault, and never writes. Temp files, objects that no network names, logs that no referenced result
  names (`unreferenced log: no referenced result names it`), a report that no HEAD names, a revision with no HEAD, and a missing
  lock file are notices, not faults.
- The strict journal read (`journal_entries`) refuses a torn last line; a resume's read (`journal_entries_tolerant`) leaves
  it out. An append removes it and records a notice. A `\r` in a line is refused.
- A torn Refused or Failed transfer: the run ledger charges its intent the worst case, which is a lower bound when the real
  charge was above it. The gateway transfer log is authoritative for spend and the cap (O72).
- A run's identifier is counter-issued, and `verify` faults a run directory whose counter is behind it.

## Operator recovery

- `Store::open` (for a writer) refuses a target that needs a person to look at it. The cases are a corrupt or unreadable
  network manifest, an entry in `runs/` that is not a run directory, and a counter below an issued identifier (the
  refusal is `Error::CounterBehind`, which names the kind, the counter and the issued id). Nothing repairs these
  automatically, and the store does not lower or raise a counter.
- `verify` still runs read-only on such a target, and it reports each problem as a fault with the path that caused it.
  Run it first to see what is wrong.
- Recovery is manual. Inspect the named file, correct or remove it under your own judgment, and then open again. A
  counter is never lowered to make a refusal go away, because lowering it lets an id be issued twice.
- A run's index with a torn last line is repaired by the next index append. A resume's first append makes it, and the
  build reports the removal as a notice (in its report, in the stdout `notices`, and on stderr). A torn complete entry is therefore not a block:
  until the resume finishes the run, `report` exits 1 (the run has not completed). A resume that appends nothing leaves
  the tear in place, and `verify` notices it.
- An index line that is not a JSON object, or that `build --resume` cannot read, is a store fault. `build --resume` exits 5
  and leaves the store unchanged, apart from temp files its open sweeps. The store does not repair it, so it needs a repair
  by hand. A run whose index has no complete line and whose journal is empty is `BuildError::Unstarted` (exit 1); with journal
  entries it is exit 5.

## Limits

- The store does not check claims against the code. That is the repository crate.
- A target with a symbolic link or a submodule anywhere in its tree is refused: the build fails with
  `BuildError::UnsupportedEntry`, which names the path. The snapshot rule is the repository crate's.
- Every report states the engine's three limits (`report::LIMITS`), and a build report carries the same text. They say what
  a citation, a file's role, and a check's pass prove, and what the model writes.
- Resume trust boundary. The run directory is not authenticated: a writer with access to the state directory can change a
  completed stage's output, and can make a check read as an errored refusal. Stub outcomes are trusted as indexed. What a
  resume re-derives, and what it does not, is in `docs/v2-orchestration.md` (section 2). The defence is the state directory's
  file permissions.
- A reply's duplicate keys cannot be seen here: the port hands over a parsed `serde_json::Value`, so the text is gone
  before the build reads it (open decision O31).
- The journal is written only through a run directory. The build drives calls through `ModelCalls`, but only with a fake
  port in the tests; the CLI's LiveModels is the live adapter; untested offline.
- `Store::open` reads every network manifest to check the counters, which costs one read per network. It does not read
  objects, so a counter behind an object that no manifest names is found only by `verify`.
- Durability of directory creation is by syncing the parent. No test can observe a missing sync without injecting a
  filesystem fault, so this is covered by review only.

## Verification

From `engine/`:

```
cargo test --locked -p hypertrial-orchestration
cargo test --locked -p hypertrial-cli
```

The tests are offline. They use no network, no model and no container.

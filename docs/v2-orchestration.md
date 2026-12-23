# Orchestration and CLI: specification (Phase 1)

Status: the store, ports and `verify` are built, and the review fixes D1 to D7 are applied in the follow-up slice. The
build loop (stages S0 to S9, section 2) and the check and revision loops (section 3) are built and tested offline. The run
manifest (O19), the engine report read from the store (O35), the pass-bar quantities (`orchestration::bars`, section 4) and
the end-to-end test (O45) are built too. The CLI builds `version`, `build`, `revise`, `check`, `verify` and `report`; `report` reads a
revision's stored engine report (O69). This document is
the specification the later slices are written against. It was produced by a planning pass and then corrected against the
crates on `main`, as noted in [Corrections](#corrections-to-the-planning-pass). Where a point is an assumption, it is
marked and listed in [Open decisions](#open-decisions).

The crate is `engine/crates/orchestration` (`hypertrial-orchestration`). The binary is `engine/crates/cli`
(`hypertrial`). They implement [the prototype brief](v2-prototype.md) and [the plan](v2-plan.md).

## Decisions fixed by the orchestrator

These nine decisions bound the design. The build made each one. Each is listed as F1 to F9 in
[Open decisions](#open-decisions), for the owner to accept or change. They are separate from the review decisions D1 to D7
below.

1. The store lives in `orchestration::store`.
2. A directory change has no commit, so its revision is its snapshot digest.
3. Identifiers are per-target counters for every record kind and for runs: `clm-0001`, `asm-0001`, `src-0001`,
   `obl-0001`, `chk-0001`, `res-0001` and `run-0001`. Edge and call identifiers follow the rules in section 6.
4. The basis of a claim (`stated` or `inferred`) is decided by the stage that produced it and the role of the files it
   cites, never by the model.
5. The search for useless implementations (V2-007) uses fixed, engine-written stubs. The pinned harness applies them,
   selected by data. No model proposes an implementation. This needs a harness change in the adapters crate, which is a
   later change and is recorded here.
6. Any non-empty change re-runs every check. An identical snapshot re-runs none (D1 and D2).
7. The recheck cost of a change is the total model cost of its `revise` run, read from the transfer log.
8. The CLI emits its own neutral report. The mapping to the evaluation harness's result shape lives in the evaluation
   repository, not here.
9. Orchestration depends on the adapters and model crates only through two ports that it owns, `CheckRunner` and
   `ModelCalls`. So orchestration never mints a verdict, and its tests run with fakes.

## Review decisions D1 to D7

These seven decisions correct the first slice after review. Each one changes text elsewhere in this document, and the
section named is the one that now holds the rule.

- **D1, no-op.** An identical snapshot digest is the same revision, so it is the same network. `revise` on it writes
  nothing, makes no model calls, runs no checks, and reports 100% of the claims carried over. `carry_over` is never
  called with equal revisions. The first slice's statement that a snapshot-digest revision avoids the refusal of equal
  revisions was false, and it is removed. Section 3.
- **D2, no reuse.** `reused_results` is removed from the network manifest, from its checks and from the format. There is
  no reuse key and no lookup. Any non-empty change re-runs every check. `RunEnvironment` (the harness digest and image)
  is recorded in the run manifest only. Sections 1 and 3.
- **D3, identifiers.** Every record kind takes a counter-based identifier from the same per-target allocator, results
  included: `res-0001`. Runs take `run-0001` from the same allocator. The model call identifier is `call-<run>-<n>`,
  where `n` counts the calls of one run from 1. `ids.json` holds seven counters, one per kind. An edge's identifier is
  derived from the nodes it joins: `succeeds-{claim}` as the decision crate emits it, and `<kind>-<from>-<to>` for every
  other edge kind. Section 6.
- **D4, log digest.** A result's `log_digest` is `Digest::of_bytes` of the stored log bytes. Those bytes are the
  adapters' canonical log, which is RFC 8785 JSON. The adapters crate on `main` already does this
  (`engine/crates/adapters/src/run.rs:157`). The runner's own digest, `hypertrial_runner::log_digest`, is a digest of a
  framed encoding of the two streams. It is written inside the log, and it is never a result's `log_digest`. Sections 1
  and 4.
- **D5, cost and journal.** Orchestration does not estimate cost. The model crate owns the budget and its reservation,
  and it reports the worst case and the outcome. A request for an orchestration-side estimate was considered and
  rejected, because a second estimate would disagree with the reservation the model crate enforces. The journal's entry
  types are concrete: `Intent { call, stage, worst_case }`, written before a call, and
  `Transfer { call, stage, model, outcome, charged }`, written after it. Each has one JSON form, and a line that does not
  match it is refused. Every check outcome is checked against its inputs with `CheckOutcome::validate_against`, which
  orchestration must call before it uses an outcome. Section 5.
- **D6, verification bars.** Section 4 restates the bars of [the prototype brief](v2-prototype.md#verification) verbatim.
  The S5 rule that a failing body on an inferred claim is not written is an open decision (O14).
- **D7, CLI.** On exit 1 and 2, and on exit 5 from `build`, `check`, `revise` and `report`, stdout is empty and stderr starts
  with one line, `error: <message>`; a build that repaired its run before it failed also prints that repair's notice lines
  after it (O71). On exit 0, and on exit 5 from `verify` once the store opens, stderr has one line per fault and per notice,
  `<level> <stage> <message>`, and the JSON on stdout carries the same findings in its `faults` and `notices` arrays. If the store cannot open, `verify` prints one error line, as the other commands do.
  Section 7.

## 1. Store

Owned by `orchestration::store`. The store is the only writer of the target's state. `cli` stays thin, and the
application reads the state only through the engine.

Layout, below `<state>/targets/<target>/`:

```
objects/<aa>/<sha256>.json   one record; the bytes are RFC 8785 canonical JSON; the name is SHA-256 of those bytes
logs/<aa>/<sha256>.log       one log; the bytes are stored verbatim; the name is SHA-256 of those bytes
networks/<sha256>.json       one network manifest, `hypertrial-network/1` (below); the name is SHA-256 of its bytes
revisions/<revision>/HEAD    the network digest that heads the revision, then, when a check or a revise moved it, a space and the
                             digest of that network's engine report: 64 hex digits, optionally a space and 64 hex digits, no newline
runs/<run>/journal.jsonl     one run's model calls: JSON lines of intents and transfers (section 5)
runs/<run>/index.jsonl       one run's index: opaque JSON lines written by the build loop
ids.json                     the id counters, `hypertrial-ids/1`, canonical JSON, one counter per kind
reports/<aa>/<sha256>.json    the canonical engine report of a check or a revise, named by the digest of its bytes
.lock                        an advisory lock held by an open store (exclusive) or by a read-only verify (shared)
```

`<aa>` is the first two hex digits of the digest. The additions `search/` and `rejected/` are written by the build (section 2).
`runs/<run>/` holds the journal and the index, and only those two files are checked. A completed run's manifest is a log under
`logs/`, and its `complete` entry in the index names it (Run manifest, below). `reports/` holds the engine report of each
check or revise that moved a head, and the head names it (Engine reports, below; O59, O64).

### Network manifest, `hypertrial-network/1`

Canonical JSON with exactly these fields:

| Field | Type | Meaning |
| --- | --- | --- |
| `format` | `"hypertrial-network/1"` | The format string. |
| `revision` | 40 or 64 lowercase hex | The revision the network is at. |
| `origin` | `"commit"` or `"directory"` | Where the snapshot came from. |
| `snapshot_digest` | 64 hex | The digest of the snapshot tree. |
| `previous` | `null` or `{revision, network}` | The network this one was built from (see the head rule below). |
| `records` | `[{id, digest}]` | Sorted by id, with no id repeated. |

The field `reused_results` of the first slice is removed (D2). A manifest that carries it is refused.

### Rules

- **Materialise.** Read the head, then the manifest. Check that the file name is the SHA-256 of the bytes, that the bytes
  are canonical, and that the fields are exactly those above. Read each record object: its bytes must hash to its name,
  parse strictly with `Record::from_json`, and re-serialise to the same bytes. Each record's id must equal the id the
  manifest gives it. The records must form a valid network at the manifest's revision (`Network::new`). Every result's
  `log_digest` must name a log in `logs/`. `previous`, when present, must be a stored network that hashes to its name and
  is at `previous.revision`.
- **Every fault is reported.** A network with a corrupt object and a missing log reports both. Each walk of `verify`
  finds the problems in its own entries, and identical faults found by two walks are listed once.
- **Commit order.** For a check or a revise: objects, then logs, then the network manifest (`networks/`), then the engine
  report (`reports/`), then `HEAD`, which names the network and the report. For a build: objects, then logs, then the network
  manifest, then `HEAD`, which names the network only; the run manifest and the run's `complete` entry come after `HEAD`
  moves. The network and `HEAD` are the commit points. A crash before `HEAD` moves leaves the previous head in force, and the
  report it wrote is then a notice (`unreferenced report`).
- **Head rule.** `HEAD` is not chained to the current head of its own revision. A network's `previous` names the network
  it was built from: a network of an earlier revision, or the earlier network at the same revision when that revision is
  checked again. So a revision can have more than one network, and `set_head` moves `HEAD` to the one it is given. Only
  `previous` is checked here. Its earlier network's records are audited by that network's own verification.
- **Status changes.** A changed status is a new record with the same id and a new digest. The manifest names the new
  digest and lists the head only.
- **Atomic writes.** A temp sibling in the same directory is written, synced, renamed over the name, and the directory is
  synced. Temp files have the form `.<name>.tmp-<pid>-<n>`. A writer that opens the store sweeps the temp files left by a
  crash and records each as a notice, which only a `verify` on that same store instance reports; the CLI does not print it. A temp file found by a read-only verify is a notice, and it is left in place.
- **Idempotent objects.** Writing the same bytes under a name that exists writes nothing. Different bytes under an
  existing name are a conflict. The existing file is kept, and the write fails.
- **Access.** A writer opens with `Store::open`, which takes the exclusive advisory lock on `.lock` (`File::try_lock`,
  stable since Rust 1.89). Opening a target that is locked fails at once. The lock is released when the store is dropped.
  A read-only verify opens with `Store::open_read_only`, which takes the shared lock. It runs beside other readers and
  never beside a writer. It writes nothing, sweeps nothing, and creates no file. A target with no `.lock` file is checked
  without a lock, and the check says so in a notice. Every write method checks that the store holds the exclusive lock
  and fails with `ReadOnly` if it does not.
- **Counters.** `Store::create` writes `ids.json` with zero counters when it is absent. `Store::open` refuses a target that
  holds objects, networks or revisions but has no `ids.json`. It also refuses a counter that is lower than an identifier
  already issued in a network manifest or a run directory name. The refusal is `Error::CounterBehind { kind, counter,
  issued }`, which names the kind, the counter's value and the highest issued identifier of that kind. The store reads
  each manifest to find those identifiers and reads no object, so its cost is one read per network. Objects are checked
  by `verify`. An unreadable manifest is also a refusal, because its identifiers are then unknown. So is an entry in
  `runs/` that is not a directory named for a run the allocator could issue (see Run directories). That refusal is
  `Corrupt` on the entry, and it is not blamed on `ids.json`. `Store::open_read_only` does not refuse; `verify` faults
  the same counter (a counter-style `<prefix>-<digits>` with at least four digits, in an object, a network manifest
  or a run directory name).
- **Symbolic links.** A symbolic link at any component below the target directory is refused. The state directory itself
  may be a link, because the operating system may place it behind one (macOS `/var`).
- **Names.** A target name is one path component: a letter or digit, then letters, digits, `_`, `.` or `-`, at most 63
  bytes. A revision is validated by `Revision::new` before it becomes a path component. Together these keep `..` and
  separators out of every path.
- **Size limits.** A file over its limit is never read. A file over the limit is a fault in `verify`, and a write over the
  limit fails before any directory is created. The limits are the constants of `orchestration::store`:

  | Object | Limit |
  | --- | --- |
  | record object | 4 MiB |
  | log | 64 MiB |
  | network manifest | 16 MiB |
  | `ids.json` | 64 KiB |
  | `HEAD` | 256 bytes |
  | journal file | 256 MiB |
  | journal line, without its newline | 1 MiB |
  | index file (`runs/<run>/index.jsonl`) | 256 MiB |
  | index line, without its newline | 1 MiB |

  A write checks the size of the file after a torn last line is removed: the file would be its complete lines plus the
  new line. So a torn tail does not count against the limit.

- **Ignored names.** `.DS_Store` files are skipped everywhere, without a notice or a fault.
- **Engine reports (O59, O64).** `Store::put_report(bytes)` stores the canonical bytes of a check's or a revise's engine
  report under `reports/<aa>/<digest>.json`, named by the digest of its bytes. `Store::set_head_reported(revision, network,
  report)` moves HEAD and names that digest in the same write, after the report is checked against the network and the
  revision. `Store::get_report(&digest)` checks the bytes against the digest, and `Store::read_report_for` also checks the
  binding. A report is valid only when it is canonical, has the report format, names a stored network and a revision, and
  names no run. A build's report is not stored: it is read back from its run (section 2, O35).
- **Stored report trust boundary (O64).** `verify` faults a HEAD that names a report that is not stored, a report that is
  edited (its name is the digest of its bytes), a report that names another network or revision than the HEAD's, and a HEAD
  with no report whose network has a `previous` (a check or a revise made it). A report that no HEAD names is a notice: it
  was replaced, or a crash left it before its HEAD moved. A writer of the state directory can rewrite a HEAD and its report
  together so that they agree. `verify` does not detect that, because the store has no signatures; the test
  `an_edit_of_a_report_and_its_head_together_is_not_detected` records it.
- **Identifiers.** `allocate_id` reads `ids.json`, increments the kind's counter, writes the file atomically, and only
  then returns the identifier. A crash after the write leaves a gap, never a reused identifier. Ids are never reused for
  the same target. Results and runs draw from the same counter file as the other kinds (D3).
- **Log digests.** A log is stored verbatim, and its name is `Digest::of_bytes` of its bytes. A result's `log_digest` is
  the digest of the stored log bytes. The adapters crate stores each check's log as RFC 8785 canonical JSON and sets
  `result.log_digest = Digest::of_bytes(&log)`. The runner's framed digest is written inside that log and is never a
  result's `log_digest` (D4).
- **Journal.** The journal is an append-only JSON-lines file of two entry kinds, described in section 5, at
  `runs/<run>/journal.jsonl`. Each line is canonical JSON, and a line that does not match its entry kind is refused.
  Lines split on `\n` only, and a `\r` is refused. A torn last line (no `\n`) is refused by the strict read, and a resume's read leaves it out;
  `verify` reports it as a notice. The next append removes it first, and the removal is recorded as a notice (`Store::take_repairs`). A notice names its file relative to the
  target. A transfer with outcome `not_sent` has zero charge, and the journal refuses a charged one on write and on read.
  The entries must pair (section 5). A `journal.jsonl` or `index.jsonl` that is not a regular file is a fault in
  `verify`, and a read or an append of it is refused: with `Error::Symlink` when it is a symbolic link, and with `Corrupt`
  when it is another non-regular file. The store leaves it in place.
- **Run manifest (O19).** A completed build writes its run manifest, `hypertrial-run/1`, as canonical JSON in a log under
  `logs/`, and then appends its `complete` entry, which names the network and the manifest's digest. So a completed run
  always has its manifest, and a crash between the two leaves an unreferenced log. The `run` line of the index records the
  harness digest and the image the checks ran under. A resume under another is refused with `BuildError::ResumeEnvironment`
  before its first check or stub run begins, and nothing is begun for that check. Model stages still pending before that check
  run first: their calls are charged and journaled before the refusal, so such a resume can spend before it stops. The run
  stays resumable under the recorded environment. A resume that only replays and finishes is not refused. A run whose `run`
  line records no environment is refused at the start of the resume, before any call, check or write, with
  `BuildError::LegacyRun` (O66). The manifest holds the run, revision,
  package, build key, snapshot digest, network, harness digest, image identifier, models (sorted), total spend, call counts
  (`attempted`, `billed`, `failed`), the search setting (`off` or `on:<cap>`) and the statuses of the search-dependent stages.
  It holds no budget cap and no engine commit, because the build receives neither (O56). `Store::put_run_manifest` writes
  it, and `Store::run_manifest_of(&network)` reads the one that a completed run made. An incomplete run has no manifest, and
  `verify` does not report it (O68).
- **Run directories.** `Store::run_dir(&RecordId) -> Result<RunDir, Error>` is the only way the loops reach a run's files.
  The identifier must be `run-NNNN`, and nothing is created until the first write. `RunDir` has seven methods: `id`; for the journal, `append_journal`, `journal_entries` (strict: a torn last line is an
  error) and `journal_entries_tolerant` (which a resume reads); and for the index, `append_index`, `index_lines` (strict)
  and `index_lines_tolerant` (which a resume reads).
  Writes need the exclusive lock. A run identifier is one the allocator could have issued: `run-` and a number of at
  least one, written with four digits or more with no extra leading zero (`run-0000`, `run-00001` and `run-1` are not).
  An entry in `runs/` that is not such a directory is a fault in `verify` and a refusal on open for writing. An index line is non-empty, has no line break or carriage return, and is at most 1 MiB. Each line
  is a JSON object for `verify`, which faults one that is not, and that the rules `build --resume` reads do not admit (O71). An index or journal torn by
  a crash is removed by the next append to it, and the removal is a notice (O71). A resume that appends nothing leaves the
  tear in place. A resume reads both files as if the torn last line were absent. The journal is not reachable except through a run
  directory, so a write without the store's lock is not possible (O21).
- **Heads and successors.** `Store::heads()` returns each revision's head, sorted by revision, and skips a revision with no
  HEAD. `Store::successors(&network)` returns the stored networks whose `previous` names `network`, sorted by digest.
- **Included parts.** `Part::Included` carries the digest of the bytes it sends, computed when it is built. Callers
  read the bytes through `Snapshot::read_source`, and `Included::from_source` takes the text it returns.
- **Directory changes.** A directory change has no commit, so its revision is its snapshot digest. The 64 hex digits
  are a valid revision (`Revision::new` accepts 40 or 64). Decision 2.

### Verification

`Store::verify` walks the whole target and returns a `StoreReport` with two lists.

- **Faults** make the store invalid. They include symbolic links, unexpected entries and names, corrupt or oversized objects,
  logs and manifests, networks that do not load (every problem of each one, not only the first), a previous network that is
  not stored (reported as the missing file), a head that names a network at another revision, a `HEAD` that is not a network
  digest with an optional report digest, and a counter below an issued identifier. In `runs/`, an entry whose name is not an issuable run identifier,
  or that is not a directory, is a fault, and so is a journal line that is not a valid entry, a journal whose entries do
  not pair (section 5), an index that is over its limit or has a bad line, an index line that is not a JSON object or that `build --resume`
  refuses (O71), an index with entries and no run line, a journal with entries over an index with no run line, a run line that names another run than its directory, a second `complete` entry, a run manifest whose revision is not
  its network's (O71), a `journal.jsonl` or `index.jsonl` that is not a regular file, and a symbolic link in a run directory. A log, record or manifest that a run's index names must be stored
  and hold up (its name is the digest of its bytes), and a `complete` entry must name a stored network. A HEAD must name a
  stored report when it names one, and must name a report when its network has a `previous` (Engine reports, above). Only a real directory with an issuable run identifier raises
  the run counter, so a file or a link named like a run is its own fault and no counter fault is blamed on `ids.json`.
- **Notices** do not make the store invalid. They include temp files; an object, log or report that nothing names (a crash
  between writing it and writing the entry or HEAD that names it leaves these, and so does a report that a later head
  replaced); a revision directory with no `HEAD`; a target with no lock file in a read-only check; a torn last line in a
  run's journal or index; and any file or directory in a run directory other than the journal and the index, except a symbolic link, which is a fault. The notice names the file
  relative to the target. A log, record or report that a run's index names is referenced, not unreferenced: the logs of
  replies, stages, checks and check outcomes, the records a check names, and the run manifest. A check's records are stored
  when the check completes, and its check line names them (O62); the network's records are stored at commit. So an outage
  after one completed check gives no notice in a build, a completed build with a refused check gives none (the refusal's
  outcome log is named), and a genuinely orphaned log or object still gives one. A revise that stops before its commit
  leaves the logs of the checks that finished, and `verify` reports each as an unreferenced log; a committed revise gives no
  notice, because an errored check's log is not stored (O42).
- **Legacy stores.** A store written before the HEAD format of this change, whose check or revise head names no report, faults
  in `verify` (`HEAD names no report, but its network was made by a check or a revise`). It is not migrated: no released
  version wrote one. The same holds for a run whose `run` line records no environment, which a resume refuses at its start
  (`BuildError::LegacyRun`, before any call, check or write): such a run is not supported, and a fresh build of a revision that already has a head is refused (`HeadMoved`).
- A completed stage is restored from its log without being re-derived. The log's digest is checked when it is read, but an index
  line names a log, and the line can name a different one. So a writer can replace a stage's output (its claims, edges,
  obligations or Sources Disagree judgements) with records that agree with each other. The spend of a completed stage is taken
  from the journal as written and is not re-derived on resume, so a writer can also change that spend.
- A completed check with a result is re-derived. Its result identifier, nonce, revision and subject are checked against its begun
  entry and the claim it discharges, and its outcome is judged again with the engine's rules. A line that the re-derivation does
  not reproduce is refused (`BuildError::Index`, naming the line).
- An errored check is accepted from its begun entry and a stored refusal whose result is `null`. This is the one reuse that is not
  re-derived. A writer can therefore make a check read as an errored refusal, and the resumed build does not run it again.
- A completed check keeps the rule it was judged under (O76). On resume, the adapters' `run_check`, and so the body rule, is not
  re-applied to a completed check. Orchestration's `judge` re-decides the stored outcome, so a check completed before the body
  rule keeps the counting facts it was run with. Only a check that began and did not complete is run under the current rules.
- A stub outcome has no stored record, so its index line is trusted as recorded. A forged stub line changes the verdicts, and the
  search object written from them is consistent with it.
- `verify` checks each object and log against its digest. It does not check who wrote them, so a self-consistent forgery passes it
  (O41).

## 2. Build loop

**Subject rule (S1).** A subject is a class, function or method of the package, that resolves to exactly one definition.
A module is refused. The model names subjects; the engine checks them against the symbol index.

**Quote rule (S1).** A citation names a file of the target, a range of at most 40 lines, and a quote. The quote has at
least 12 characters outside spaces. It matches as whole words, after whitespace is normalised, wholly inside the cited
range. The stored source records only the lines the quote spans. A quote that is in the file but outside the range is
refused. The model is not sent line numbers, so it counts lines from 1 for the first line of each file; a wrong count
is refused and repaired.

**Basis rule (S1).** A claim is `stated` when it comes from the stated stage and every citation is a document or a test,
and `inferred` when it comes from the inferred stage and every citation is code. A mix is refused. The model never
chooses the basis, the identifier, the sentence or the status. A model reply that supplies any of them, or any other
field, is refused, and every such field is named in the refusal.

**Status rule (S1, S6).** `observed` and `corroborated` are the statuses of V2-003, and `proposed` is written only by S8, for a missing claim proposed for a survivor of the search (S7). So S1 writes each claim `observed`, and S6 calls `decision::corroborate_built`, with the claim
subjects that resolve in the snapshot, which moves the claims it corroborates. A claim with a failing result, or with no kept obligation, or with an obligation no check
tests, is not corroborated.

**File roles (S0).** Role comes from the path and the extension, and nothing else. A `.md` or `.rst` file, anywhere in the
target, is a document. A `.py` file under a `tests/` directory is a test. A `.py` file under the package directory (or
under `src/` followed by the package directory) is code. Every other file has no role and is not sent. A test-like name
outside `tests/` is code. Code under `tests/` is a test.

**Symbol lists (S1).** The stated stage lists the package's classes, functions and methods, by name, for the subjects it
may name. The inferred stage lists the symbols of its file only. Modules are not listed. Only the package is listed, so
no symbol outside the package is sent as instruction text.

**Obligations and fidelity (S3, S3f).** The obligation stage derives obligations per code file, and each is held
with its derivation. The fidelity stage asks one question per claim, over that claim's own obligations, so a reply
cannot classify another claim's obligations. The verdicts are `part_of_claim`, `stronger` and `unrelated`. Only
`part_of_claim` is written. The re-derivation is one call per uncovered claim, and the obligations of its reply are
numbered and written as the first round's were. Dropped obligations are counted (`obligations.dropped`), including those
of a first round that a re-derivation replaces. A malformed fidelity reply is counted (`fidelity.malformed`) and the claim
is uncovered.

**Checks and the package rule (S4, O74).** A check has a body, a failing control and a witness, each a trace in the
contracts wire shape. The engine applies one principle to every rule below: it refuses a trace, or leaves an obligation
unasked, only when it is certain that the harness would refuse the trace or could not run it. When it is uncertain, it
accepts or asks, and the harness decides. Four skips are not of this kind (shapes (1), (2), (4) and (5) of section 2, O75),
and neither is the refusal of a check of a shape (2), (4) or (5) subject in the rule list below. Each is a decision under
O75. For shapes (2), (4) and (5), no verdict is possible for such a subject, which is certain, but the skip and the refusal
also withhold the checks that could corroborate its claim, and the owner decided that cost. The engine's rules, applied to
every check, in this order:
- The body differs from the failing control.
- Every operation of every trace resolves to a definition of the package. An operation is read as the harness reads a
  name: one leading package part is dropped, so `pkg.WaitingQueue.enqueue` and `WaitingQueue.enqueue` are the same
  (harness.py 329-330). A name that resolves to no definition is refused. A name the engine cannot settle (below) is
  accepted.
- The subject can be stubbed. A check of a subject the search cannot stub is refused, whatever its traces do: a last name
  that is not public (shape (2) of section 2, O75), a class (shape (4)), or a function re-exported from another module
  (shape (5)). An earlier rule may give its own reason first. The skip is in `build/checks.rs`: the stage asks no check for that subject, and
  `validate::traces::check_rules` refuses a check of it as not checkable, so the rules below are not applied to it.
- Each of the three traces calls the subject or a member of it, by definitions, or, when the subject is a plain property (O79), reads it in an observation; for a cached property a read is unsettled (O79). A step that calls a plain property subject is refused (O79, a named exception to the principle). A call stands for the definition it
  reaches and for its class as written, so a call through the defining module (`queue.WaitingQueue.enqueue`), through a
  re-export (`WaitingQueue.enqueue`), or through an inherited method (`Derived.enqueue` for the subject `Base.enqueue`)
  calls the subject. A class's constructor stands for `Class.__init__`. An operation the engine cannot settle may stand
  for the subject, so it counts for this rule, and the harness decides. The one exception is the strict form for a shape
  (1) subject the engine skips as unsearchable (O75): there only a settled step counts.
- Each trace meets the static part of the harness contract, step by step (`validate::contract::harness_contract`). Each
  rule mirrors `engine/crates/adapters/harness/python/harness.py`, and the code cites the lines:
  1. A call's operation has public names only: each part starts with a letter, and `__init__` is allowed only as the last
     part of a constructor (lines 118-128, 165-174). So no dunder or underscore name is called.
  2. A class named alone is refused. A class is constructed by `Class.__init__` (lines 385-394, 411).
  3. A method call needs its class constructed by an earlier step of the same trace. An observation needs the same, and
     a step's own constructor counts for that step's observations (lines 395-397, 428-429). After a step whose name is
     unsettled, which may construct any class, this rule is not applied, except to a class whose `__init__` or `__new__`
     comes from a builtin exception class: the harness refuses that class whatever the trace does (harness.py 363-372,
     385-389), so the rule still applies to it (`maybe_built`, `validate/contract.rs` lines 240-246, and its uses at 308
     and 377).
  4. An observation is `Class.attribute`: a public attribute of a class of the package, with nothing after it (lines
     190-198, 418-426). An observation of a method is refused, because the harness returns a bound method and not a value
     (lines 439-440), unless the instance may carry an attribute of that name (see below). A property is an attribute, so
     an observation of it is accepted.
  5. A trace has at most 200 steps (lines 47, 160-161).
  6. A bare `raises` name stands for a builtin only (lines 444-453, `resolve_exception`). A bare name is refused when the
     package index resolves it to a class of the package that is certainly an exception: the class is defined in the
     package, has no unknown decorator, and its order names a builtin exception with no base the engine cannot see into.
     A base named by one of the 71 builtin exception names pinned in `validate/contract.rs` (CPython 3.14 `builtins`) is a
     builtin exception, so a class on any of them, not only the first fourteen names the engine knew before O77, is an
     exception whose constructor the static rule refuses, as `constructor_owned` refuses it (harness.py 363-372). The
     refusal names every such step of the trace, in step order, with the defining-module dotted form the harness resolves.
     A bare name of a builtin exception is accepted, even where a package class has the same name, since the harness reads
     it as the builtin. The consequence of that acceptance: when the code raises the package class and the model writes the
     bare name, the harness compares the expectation with the builtin, so a mismatch at a subject step counts as
     disagreement input under O76, with no refusal and no repair. Anything else is accepted, and the harness decides (O77).

  A module-level function is called by its name (lines 412-414). A call that goes past a method is refused (lines 411,
  415). A call of a property is not refused: the harness calls its value when the value is callable, and leaves the step
  unattempted otherwise (lines 402-405, 418-441). The rules that need the run stay with the harness: whether a constructor
  raises, whether an attribute exists on the instance, and whether a value is callable (lines 399-401, 405, 431-440). The
  harness reports those as errors, and the engine does not repair an error. A refusal reason shows a model's text cut to
  at most 256 bytes, the `...` that marks the cut included.

  **The exceptions to the principle.** There are three, all stated. The first is the subject rule, which is strict for the
  shape (1) subjects the engine skips (below); that skip is an owner decision under O75, stated in section 2. The shape (2),
  (4) and (5) skips are not exceptions of this kind: each is also a decision under O75, stated in section 2.
  - The subject rule. A check must call its subject directly, so the stub search targets it. A trace that reaches the
    subject only through a package function (a body that calls `queue.fill`, which calls `WaitingQueue.enqueue` inside) is
    refused for that reason. For a shape (1) subject the engine skips as unsearchable (O75), the rule is strict: only a
    settled step counts, and it counts when its symbols name the subject or a member of it (`names_subject`, so a call of
    `Stale.refresh` counts for the class `Stale`). An operation the engine cannot settle does not count there, so a check
    through a class-body alias, an instance attribute, an unknown decorator or another unsettled name is refused. For every other subject, an
    operation the engine cannot settle still counts as a possible call, so the rule refuses only when every operation of
    the trace is certainly not a call of it. Owner-confirmed 2026-12-20: for the methods the engine skips under shape (1),
    only a direct call counts as reaching them. The owner's confirmation names the methods; the same strict rule applies to a
    shape (1) class, which the engine also skips, so a check reaches the class only by a settled step that names it or a
    member of it (`names_subject`). Shape (2), (4) and (5) subjects are not asked (section 2), and a check of one is
    refused by `check_rules` before this rule runs, so this rule does not decide them.
  - S1 (the subject rule of section 2). A claim whose subject is `DynamicModule` or `TooManyHops` does not resolve to
    exactly one definition. In `build` it is refused when the claim is parsed (`build/claims.rs` line 144, through
    `validate/subjects.rs`), with the message `"<subject>" does not resolve to one definition: <reason>`, where the reason is
    `<path> may bind it through a star import or __getattr__` for `DynamicModule`, and `its re-exports are too long or cyclic
    to follow` for `TooManyHops`. In `revise` no claim is parsed. A carried claim whose subject is not defined at the new
    revision is an orphan. Its reason is `subject_ambiguous` (decision 10, O74) when the index reports `DynamicModule` or
    `TooManyHops` for the subject at the new revision: the reason names the cause, the file of the module that may bind the
    name, or the re-export chain that is too long or cyclic. Its reason is `subject_unresolved` for any other miss, such as a
    removed or renamed symbol. The two reasons are additive to each other: `subject_unresolved` keeps its meaning and its
    serialized form. The claim is held with `Hold::SubjectAmbiguous` for an ambiguous subject, and with
    `Hold::SubjectUnresolved` otherwise (`decision/src/status.rs`). The reasons are in `decision/src/carry.rs`
    (`OrphanReason::SubjectAmbiguous`) and are reported in `revise/report.rs`. A store written before this reason reads
    unchanged. A replayed revise report recomputes its reasons, though, so a subject that a star import binds prints
    `subject_ambiguous` when that report is replayed, where the stored report printed `subject_unresolved`.
    The scope is exactly `DynamicModule` and `TooManyHops`. Other index ambiguities (a name bound in branches, a rebound
    name, a module named by two files) and a module that does not parse stay `subject_unresolved`: this is a known limit
    of decision 10, and widening the scope is a later owner decision.
  - The refusal of a call of a plain property subject (O79). A settled step that calls such a subject is refused at the
    checks stage, since the harness reads a property rather than calling it, and the check should read it in an
    observation instead. It is stricter than the harness for a property whose value is callable, which the harness
    calls and the engine does not check. This is an orchestrator decision of review round 3; no owner confirmation is
    recorded.

  The shape (1) skip of an unsearchable obligation (O75) is an owner decision, confirmed on 2026-12-20, and it is part of
  the first exception, the strict subject rule. It is not an application of the principle. The shape (2), (4) and (5)
  skips and the refusal of a check of such a subject are decisions under O75, which the principle does not cover (see the
  principle above). The engine does not seek a check that
  the harness would run through a public alias (an instance attribute, a class-body alias or a module-level alias) for a
  skipped subject. That is the cost of the skips: for a shape (1), (2), (4) or (5) subject, the claim is not corroborated and not searched.

  **Bases and members.** A class's bases are classified by what the engine can see. A base is *object-constructed* when
  it is `object`, or `ABC` imported from `abc` (`from abc import ABC`, or `abc.ABC` through `import abc`): such a class
  has the base object's constructor, which the harness owns. A base is *certainly outside-constructed* when it is a
  builtin exception class from the short explicit list `BUILTIN_EXCEPTIONS` in `contract.rs` (`BaseException`,
  `Exception`, `ValueError`, and the others in the list). Its `__init__` and `__new__` are `BaseException`'s, which
  `constructor_owned` refuses (lines 363-372), so no check can construct such a class. A base that names a class of the
  package is that class, found from the enclosing scopes outward as Python finds it, and a subscripted base
  (`Base[int]`) is the base it subscripts. Any other base is *unsettled*: an import from outside the package, an
  expression that is not a name (such as `make()`), and an unrecorded base. An unsettled base is never a reason to
  refuse or to drop.

  A member is found in the method resolution order, computed with C3 as Python computes it. The
  first class of the order that defines the name answers. If C3 has no answer, or an unsettled base comes before the
  answer, the name is unsettled. A builtin exception class before the answer settles only the constructor: `__init__`
  and `__new__` come from `BaseException`, so a constructor from it is refused. Any other name reached at such a class
  is unsettled. The order past an exception class is approximate, since the builtin MRO is not modeled. A base name
  bound more than once, such as by two imports, is unsettled, not read as either import. A base's name is looked up as
  Python looks it up: the nearest scope that binds its head decides it, so a nested class shadows an import of the same
  name further out. The order of each class is computed once per check, so a diamond ladder costs one pass per class.

  A def with a decorator the engine does not know is unsettled, not a method, since the decorator may change what the name
  is. The known decorators are `staticmethod`, `classmethod`, `overload`, `property`, `cached_property`, and a setter,
  getter or deleter part of a chain. A class with an unknown decorator has an unsettled order, so its name is accepted,
  bare or with a member: the decorator may return something else.

  **Instance attributes.** The names a class's methods assign on their first parameter (`self`, or whatever it is named),
  in its methods and their nested blocks, are the instance attributes the engine sees. An instance attribute of a method's
  name may shadow the method, so an observation of such a method is refused only when no class of the order assigns that
  name and no class of the order is dynamic. A method that calls `setattr`, or uses `__dict__`, makes its class dynamic,
  and then its observations are unsettled. `setattr` and `__dict__` used outside the class's methods, and attributes that a
  caller sets on an instance, are not seen. That is a known limit. A call of a name that is not a method, but that an
  instance attribute may carry, is unsettled and accepted, since the harness calls a callable attribute.

  **Deliberate divergences from the harness.** Rule 3 refuses an observation before its class is constructed, which the
  harness reports as an error. Rule 4 refuses an observation of a method that no instance attribute can shadow. Each is a
  choice the owner may overrule. A property is not a divergence: a call of it and an observation of it are accepted, and the
  harness decides.

  **Known limits.** A name bound more than once in a way the index cannot settle, such as in the branches of an `if`, is
  unsettled. A name bound by a plain assignment, such as an alias `Alias = Queue` or `push = WaitingQueue.enqueue`, is
  not a definition, so it is unsettled and accepted: the harness calls it, and the engine does not refuse it. Multiple
  inheritance follows C3, but a base the engine cannot see is placed only by its position. A package module with a star
  import, or a module-level `__getattr__`, may bind names the index does not read. A name under it that nothing else
  binds is unsettled (`Unresolved::DynamicModule`). A name is also unsettled when a star import of its module comes after
  the name's last binding, since the star import may rebind it; a star import before the last binding does not. Several
  star imports of one module are read together, and a container that is unsettled this way leaves its members unsettled
  too. A re-export chain longer than the engine follows, or a cycle, is `Unresolved::TooManyHops`, unsettled in the same
  way. An order deeper than 256 classes is unsettled, and it is not kept for a later lookup. The rules are the engine's
  and read the source, not a run: they do not make a check true.

**Obligations no check can search (O75).** Every obligation stays in the report: none is dropped from it. Four of the five shapes are not asked: each such obligation is listed in the checks stage's rejected list as "not checkable: " followed by its reason, and stays unchecked. Shape (3) is asked and marked. The shapes are decided by `Hierarchy::unsearchable` in `validate/contract.rs`, and tested in this order:
- Shape (3), asked: the `__init__` of a class whose constructor is the package's. A check can call it, but the stub search cannot stub it (`stub_owner`, harness.py 572), so the obligation is asked and its claim is reported `cannot_be_searched`.
- Shape (1), the strict subject rule (owner-confirmed 2026-12-20): a class, or a method of a class, whose constructor comes from a builtin exception base, and which `constructs_nothing` settles. The method resolution order is settled and contains a builtin exception class, the class's `__init__` is the builtin's, no class of the order defines or binds `__init__` or `__new__`, and no package class of the order has an unknown decorator. Every package class whose order contains the owner or an unknown base must also satisfy `constructs_nothing` (`certainly_unconstructed`). An unsettled order of any such class blocks the skip. `QueueFull` in the fixture is skipped. For these subjects only a settled step counts as reaching the subject (`traces::calls`, `counts_as_call`). An unsettled step does not count, so a check through an instance attribute, a class-body alias or an unknown decorator is refused. That is the owner's policy, and its cost is that a verdict a check could reach through an alias is not sought. The claim that no check is accepted for these subjects rests on the code and not on an enumeration: a settled method call needs an instance of its owner, no settled step can construct the owner, and an unsettled step does not excuse the construction (`maybe_built` excuses only a class the harness can construct). The fixture tests in `validate::traces::strict_subject_tests` cover the cases they name. No enumeration over bodies is run.
- Shape (2), a decision under O75, owner-decided 2026-12-20: any other subject whose last name is not a public name (`[A-Za-z][A-Za-z0-9_]*`, harness.py 65, mirrored by `is_public_name`), including any `__init__` that is not the package's constructor. The search installs its stub at the subject as written: `replace.symbol` is the claim's subject (`build/search.rs`, `adapters/src/trace_file.rs`), not the definition it resolves to. `stub_owner` raises `Inapplicable` for such a name (harness.py 572) before it looks at the package. A stub would therefore never give a survives or fails verdict. No stub run happens for these subjects, since a skipped subject has no accepted check, so its claim is never corroborated and never searched. The skip loses no verdict. Its cost, decided by the owner under O75: the claim gets no checks, so it is held back from corroboration (`decision/src/status.rs` lines 50-56, 68-70 and 364: an obligation with no accepted check holds its claim back), even where the harness would run a check through a public alias. The reason says "the search cannot stub a non-public name". The name decides, not the definition: `pkg._helper`, a private re-export of the public `pkg.mod.helper`, is skipped, since the search stubs `pkg._helper`; `pkg.mod.helper` is asked.
- Shape (4), a decision under O75, owner decision 12, owner-decided 2026-12-20: a class, of any nesting, that the index resolves to a class definition with no unknown decorator, and that shapes (1) and (2) do not already skip. `stub_owner` raises `Inapplicable` for a class found in its module (harness.py 586), and for a class found in a class body, since that value is not a plain function (harness.py 604). The certainty condition is `Hierarchy::unsearchable`'s reading of `Resolution::Defined` with `SymbolKind::Class` and `unknown_decorator` false: a decorator may replace the class with another object, which the engine cannot see, so such a class is asked. A method of a class is a method, not a class, and is not skipped by this shape: `pkg.mod.Quiet.run` is asked. Its reason says "the search cannot stub a class". The cost, decided by the owner under O75: the claim gets no checks, so it is held back from corroboration and is never searched.
- Shape (5), a decision under O75, owner decision 12, owner-decided 2026-12-20: a function re-exported from another module. The subject resolves to a definition of kind `SymbolKind::Function` with no unknown decorator, which is a module-level function of module D, while the subject is written under module W, and W differs from D. The certainty condition, all of which must hold: the index holds exactly one module named W and exactly one module named D, both by their own dotted names (so an alias such as `pkg.alias.helper`, where `alias` is an import of a module under another name, is not a written module name and is asked); the module D's file is the function's file; and the subject resolves to the function by `Resolution::Defined`. `stub_owner` raises `Inapplicable` for a function whose defining module is not the module it is reached through (harness.py 588-592). Its reason says "the search cannot stub a function re-exported from another module". A same-module function (W equals D) is asked. The cost is the same as for shape (4).

Still asked, although `stub_owner` would refuse them, because the engine is not certain of the refusal: a class or a function with an unknown decorator; an inherited method (harness.py 598-602), and a property or other value that is not a plain method of its class body (harness.py 604), which this rule does not skip; a name the index cannot settle, such as one a star import may bind (`Resolution::Unresolved`); and a name the index reads as an assignment, which is not a definition (`stub_owner` refuses a function that is not defined in its own module, harness.py 592). A stub the search cannot install is reported `not_applicable`, and its claim is inconclusive with the reason `not_applicable` (`build/search.rs`, `Ended::NotApplicable`). These obligations are asked, and their checks may be accepted, so the search's own refusal, not the skip, decides their claims.

The skips of shape (2) are decided by the subject's last name. The skip of shape (1) is decided by the constructibility analysis of the owner's method resolution order (`certainly_unconstructed` and `constructs_nothing`, `validate/contract.rs`). No analysis of the routes into the subject decides any skip.

Anything else is asked. A subject the engine cannot place in one of the shapes is asked, such as a method of a class with an
unsettled order, or with an unknown base that may extend an exception class. Its checks use the ordinary rule, under which an
unsettled operation counts as a possible call. A class is not in this group. `unsearchable` decides a class in this order: first shape (1), when its constructor comes from a builtin exception base and the strict rule settles it; then shape (2), by its own name, when the name is not public, whatever public name reaches it (`a_private_class_is_skipped_whatever_public_name_reaches_it`); then shape (4). Shape (4) applies only to a class with a public name, no unknown decorator, and no shape (1) skip. Such a class is skipped whatever its bases or constructor, since the harness refuses every class (harness.py 586 and 604). A public-named class with an unknown decorator is asked. The `__init__` of a class whose constructor is the package's is asked and marked as shape (3),
since the stub search cannot stub it, and its claim is reported `cannot_be_searched`. A property is asked.

The model writes all three traces, so these rules refuse a check, and they do not make it true.

**Checks batching (S4, O73).** The checks stage asks one call per group of obligations, not one call per code file. The
obligations of a code file (those whose subject the file defines) are ordered by subject, then by obligation identifier.
Each subject's obligations are split into consecutive groups of at most `CHECKS_PER_CALL` = 5, and each group is one
`checks` call. The request carries the file and the group's records, and the reply numbers the group's obligations from 1.
The reason is the output size of one call. The waiting-queue smoke target's 35 obligations over six subjects in one file
were estimated at about 12K to 17K output tokens; that is an estimate, not a measurement. The one live call was cut off at
8,192, the limit that `MAX_OUTPUT_TOKENS` sets. `MAX_OUTPUT_TOKENS` is an engine choice, not a limit of the model. It stays at
8,192 (O87), and an answer that reaches it is recovered as section 2 (stops and resume) sets out. The one non-streaming call failed (the answer reached the output limit) after 59 s, so no check of the file was kept, and an earlier
identical call failed at about 61 s, possibly an idle cut. Smaller replies should stay within the limit and finish sooner;
that link between reply size and time is a hypothesis, not measured. The invariants:
- Every obligation of a file is in exactly one call, and no call holds more than five obligations. An obligation whose
  subject the inventory does not place in any code file is never asked, and the report lists it as unchecked.
- A group's repair is a second call of that group only, with its refusals. Refusals, the per-item rules and the rule of
  one check per obligation are unchanged, and they apply per group.
- The repair request labels each item `check N`, by the number its `obligation` field gives, and `checks[i]`, by position,
  when it is not an integer. The first reply's refusals are written only after the repair answers them. A first-reply refusal is
  written as its own record, unless the repair accepts its label (the check is fixed) or refuses it again (the repair's
  refusal is then the one record). A first reply refused as a whole (`reply`) is answered by a well-formed repair; a repair that is
  itself malformed stops the stage (`build/call.rs`, lines 252-259) and writes nothing; a deferred `reply` is never written.
  A repair's refusal of a `check N` label that an earlier reply accepted is not written, since the accepted check stands and
  the drop is silent. A label the first reply also refused is not covered by that drop: its record is the
  repair's refusal, written once. Residual: a first-reply refusal of a `checks[i]` label is matched to the repair by its label
  only, and such a label names no obligation. So a repair that answers that obligation as `check N` does not clear the
  refusal recorded under the `checks[i]` label, which is written. A count was considered and not added, since it would change the report format, and
  the owner can ask for one later. Record identifiers in a rejected item are `obligation <id>`, so they never collide with a
  group label.
- A group's request key includes its records, so the index holds one reply per group. A stopped stage runs again: a
  group with an indexed reply is replayed at no charge, and only the missing groups are asked.
- The instruction and the schema do not depend on the count, so the instruction digest is unchanged. `PROMPT_VERSION`
  was `checks/5`, because the content of each request changed. `MAX_OUTPUT_TOKENS`, the schema, the transport and the
  non-streaming call are unchanged. O74 later changed the rules and the set of obligations asked. `PROMPT_VERSION` was `checks/7`: the repair request's group
  labels changed, so the version was bumped, while the instruction and schema were unchanged, so the digest pin was too.
  `PROMPT_VERSION` was `checks/8` (O77), when the instruction gained the dotted `raises` names. It is `checks/9` now (O78,
  O79), whose instruction changed again, so the digest pin changed with it.
- The stage's report counts (checks accepted, refused and errored, and the obligations written) are the same, given the
  same replies, for the same obligations. The call counts and the cost are not: each group is one more call.
- Each group resends its file, so input tokens grow with the number of groups. This is not measured. A long-prompt
  pricing tier, where the model has one, applies per request, so each group is priced on its own prompt length. Not
  measured.
- A run stopped mid-checks under `checks/4` is asked again group by group under `checks/5`, because a group's request key
  includes its prompt version, and the `checks/4` spend stays in the run's ledger. A run whose checks stage completed under
  `checks/4` keeps that output, because stage restore does not compare `prompt_version` (an existing follow-up).

**S5 execute.** A check is written (check, discharge, result, evidence edge, log) only when all of the following hold.
The outcome passes `validate_against` for the inputs it was run with. The method is the check's method, and the provenance
is the engine's. The failing control failed and the witness reached the case (`counts_as_evidence`). A failing control counts only when a
step that mismatched entered a subject of the check (the control rule, per step). A failing body counts only when a mismatch
is at or after the first step that entered a subject (the body rule, causal). Both rules are O76. A check whose run errors,
or whose failing control or body does not meet its rule, or whose outcome does not validate, is listed under `checks.errored`
and writes nothing. A failing body on an inferred claim that meets the body rule is refused and listed (V2-004, open decision
O14). A failing body on a stated claim that meets the body rule is written, and it is listed in `sources_disagree_inputs`. The claim of that listed
body cannot be corroborated in the build that found the failure, because the decision rule holds back a claim whose result
did not pass. A failing body that does not meet the body rule is not a Sources Disagree input.

**Stops and resume.** A call that the model refuses, or that fails, or that the budget stops before it is sent, stops
the stage. A reply refused as a whole after the repair (its shape is wrong) is a failed call too, and it stops the stage the
same way. Its replies are voided in the index, so a resumed build asks that group again under new call identifiers. Items
refused inside a well-formed reply are listed, and the rest of the reply proceeds. An answer cut off at the output limit is
the exception for the checks, obligations and claims stages: it is charged in full and indexed as cut off, and the stage
splits the group, refuses a single item, or asks the claims again once, as O87 sets out. A resume does not ask again for a cut-off answer in those stages, except after a second cut-off in a claims stage, which stops the stage. The other stages stop on it, as on any failed call. A reply that names another call is an
adapter fault: it fails the build with an invariant error rather than stopping it (open decision O32). Nothing of a stopped
stage is journaled as complete, and no HEAD moves. The report names the stage and the reason. A build is resumed by naming
its run (`BuildInput::resume`, which the CLI exposes as `--resume RUN`). Completed stages, completed calls and completed
checks are not asked again (see Checks below and section 5). A run that completed is not run again. An unavailable check
runner is a stop, not a refused check (see Ports above).

**Inherent limits.** The body, the failing control, the witness, the obligations and the claims are all written by the
model. So a passing check proves only the scenario the model chose, and a citation proves that the quote exists in the cited
lines, not that it supports the guarantee. Every report states these limits in its `limits` list, together with the rule that
a file's role comes from its path and extension. A reviewer must read the claim, the check and the citation together. Under the
causal body rule, a body whose wrong expectation sits at a later step that enters no subject, after the subject ran, is counted
as disagreement with the claim.

**Target limit (Phase 1).** A target with a symbolic link or a submodule anywhere in its tree is refused. The snapshot rule
belongs to the repository crate, and the build reports `BuildError::UnsupportedEntry` with the path of the entry. A
target of that kind is not supported in Phase 1.

**Reply text (open).** A reply's duplicate keys and its nesting depth are not checked, because the port hands over a parsed
value, which has already dropped duplicate keys (open decision O31).

**Journal and replay (as built).** A build starts a run. It allocates `run-NNNN` from the store's `Run` counter before it
opens the run directory with `Store::run_dir`, and the run's index names the run and the build key. The build key is
`sha256` of the canonical JSON of `{format: "hypertrial-build/1", revision, package}`. A build resumed with a run whose index
names another key is refused. The run directory `runs/<run>/` holds two files, and the build reaches them only through
`RunDir`:

- `journal.jsonl`, the store's typed journal. Each call writes an `Intent { call, stage, worst_case }` before it is made,
  and a `Transfer { call, stage, model, outcome, charged }` after it. `worst_case` is `ModelCalls::worst_case` for the
  request, so the caller supplies no reservation. A call the port cannot price, or stops before the send, has an intent with
  a zero worst case and a `not_sent` transfer with no charge.
- `index.jsonl`, the build's own canonical JSON lines: the run and its build key, each completed call's reply, and each
  completed stage. A reply and a stage are stored as logs, and the index names their digests. Duplicate entries are an
  error.

A call identifier is `call-<run>-<n>`, where `n` is the number of intents the journal holds, plus one. The build sets it on
`ModelRequest::call`, and the reply and any error that reports a charge echo it. A reply that names another call fails the
build, and its charge is still journaled. A call whose intent has no transfer when the build resumes is an interrupted
call: its worst case is charged, it is not replayed, and the stage is asked again under new identifiers. A reply already in
the index is replayed at no charge.

A budget stop writes a `not_sent` transfer with a zero charge. A refused or failed call writes its transfer with the charge
it reports.

**Checks (S5) as built.** Each held check is recorded in the index when it completes. Its records, its refusal and any
Sources Disagree input are stored as a log, and the index names the log. A check that began and did not complete is recorded
as begun, with its result identifier and nonce, and a resumed build runs it again under those identifiers. A check whose
entry is in the index is restored from its log and not run again. So a build killed during its checks resumes the remaining
checks, and writes the network an uninterrupted build writes. One window remains: a kill between the allocation of a result
identifier and the append of its begun entry leaves that identifier unused (open decision O33). When a run completes, the
index records the network digest and the digest of the run manifest (Run manifest, above). A resume of a completed run runs no model call and no check, writes nothing to the store,
and checks that its rebuilt network has the digest it recorded.

**Report.** `BuildReport` gives the revision and the run, the network digest or `None`, claim counts by status and basis,
obligation counts, the uncovered claims and the unchecked obligations, check counts, the rejected items with their stage, the
Sources Disagree inputs, the held claims with each reason they are held (an obligation with no accepted chain, a failed
check, or an unresolved subject), `model_cost`, the call counts (`attempted`, `billed`, `failed`, `replayed`), and `stopped`
with its stage and reason. The cost counts every call once, and an interrupted call at its worst case. A call that was not
sent is attempted, but it is neither billed nor failed. The report also carries the search (`SearchReport`, with its formula, cap,
verdicts, survivors, and the digest of the search object), the gaps, the suspected items, and the rejected items with the digest
of their record under `rejected/` (O40). `orchestration::report::EngineReport` is made from the loop's report and serializes to
canonical JSON (section 7). Each stage that depends on the search reports its own status: `search` (ran, off or skipped),
`missing_claims` (the same as the search), and `sources_disagree` (ran under `--no-search` too). An inconclusive search entry
names its reasons. `claims.refused` counts the missing-claim refusals as well (O52).

**Scale.** The calls for a target are one `claims-stated`; per code file, one `claims-inferred` and one `obligations`; per
group of at most five obligations of one subject in a code file, one `checks` (O73); one `edges`; one `fidelity` per claim;
and one repair per refused reply, plus one re-derivation per uncovered claim. For seven code files and fourteen claims,
with one checks group per file, that is 1 + 7 + 7 + 7 + 1 + 14 = 37 calls before repairs. Each further checks group in a
file adds one call. The waiting-queue test fixture's 35 obligations over six subjects make ten checks groups; the live count
depends on the subject split. Two stages add calls after these, and the 37 leaves them out: one `missing-claim` call per
survivor of the search (S8, one `missing-claim/2` call each; only when search is on), and one `sources-disagree` call per
candidate pair (S9, one `sources-disagree/2` call each; it runs even with `--no-search`). So 37 is a lower bound, before S8
and S9. This is an estimate, not a measurement.

**S7 to S9 as built.** The design below is what was built, except where the stage table above and the open decisions (O1, O2, O36,
O37, O39) say otherwise.

S8 missing claims (`missing-claim/2`, one call per survivor of S7) passes the S1 validation, then writes a claim with
status `proposed`, which is the only use of that status. S9 Sources Disagree (`sources-disagree/2`, one call per candidate)
requires each quote to exist in its source.

**S7 search (V2-007).** No model proposes an implementation, and no model-written code runs. The five degenerate
implementations are fixed stubs, engine-written and selected by data in the trace document, for example
`replace: {symbol, with: empty | constant | identity | always_reject | always_abort}`. The pinned harness applies them.
Each implementation is named `<kind>@<subject>`, and its results cover only that subject's checks. This needs a harness
change and a re-pin in the adapters crate. Decision 5. The alternative, a source rewrite on `Snapshot::copy_directory`,
needs the body span of a definition. `Definition` gives the lines spanning the whole definition, decorators included, not
the body alone (`crates/repository/src/language.rs:23-35`). So the alternative is harder than it was stated.

Scale, for seven files and 49 definitions: the model-call and token estimate that stood here (25 to 35 calls) is superseded
by the Scale paragraph in section 2, which lists the calls per stage with the checks batched (O73). That count is a lower
bound: it leaves out S8 and S9. The stub runs are about 49 by 5 by the checks by 3 container runs. With
`MAX_CONCURRENT_RUNS = 1` (`crates/runner/src/gate.rs:9`) that is an estimate of likely hours, not a measurement.

## 3. Check and revision loop

Built in `engine/crates/orchestration/src/revise/`, with no model calls. `check` runs the checks of one network against its
own snapshot and judges its claims at that revision. `revise` applies a change to the base snapshot, carries the claims
over, and judges them at the changed revision. Neither allocates a run identifier or writes a run directory: the loops make
no model call, so they have no run to record. The run directory belongs to the build loop.

1. `apply_change(base, Directory | Commit, out, &[&Python])` exports the changed tree and compares it with the base. A
   change whose snapshot digest equals the base's is the no-op case below, and the loop stops there. The report carries
   `base_faults` and `changed_faults`, the places the repository could not read.
2. **Symbols.** The repository lists the definitions and imports that were added, removed or whose body changed, and the
   symbols it could not tell apart. Decision's contracts name the revisions each state set goes between:
   - `carry_over(previous, current, symbols, facts)` takes the states from the base revision to the new one. A listed
     symbol is `Changed`, or `Unknown` as listed. An unlisted symbol that still resolves is `Unknown`, because the list
     names only definitions and imports, so a module constant, a class attribute or a line of a non-Python file can change
     without its symbol appearing in it. A symbol that no longer resolves is `Changed`. Carry-over reads resolution and
     runs, not these states.
   - `corroborate_all(previous, recorded, current, symbols, facts)` takes the states from the revision of `recorded` to
     that of `current`. The judged network is the new one, so the loop passes the states from the new revision to itself
     (`same_at`): a symbol that resolves there is `Same`, and one that does not is `Changed`.

   `Unknown` is safe because step 4 re-runs every check after any non-empty change, so no result that a state could make
   stale is carried. The only states that reach a verdict are the revision-to-itself ones, where the results were made.
3. The non-result records of revision 1 are re-stamped at revision 2, since a network holds one revision. A claim keeps its
   status: decision judges it, and writes the status it returns. Each `Source.content_digest` is recomputed from its file,
   and its lines are kept. A source whose file is gone, or whose cited lines are not in the new file, keeps its old digest
   and is listed (step 5).
4. **Runs (decision 6, D2).** Any non-empty change re-runs every check. Each check is a `run_check` call. Each result is
   a new record at revision 2, with an id from the store's allocator, `res-NNNN` (`IdKind::Result`), allocated before the
   run. Its `evidences` edge is `evidences-<result>-<check>`, the `<kind>-<from>-<to>` form of section 6. An outcome that
   does not validate against its inputs (`CheckOutcome::validate_against`), or whose method is not the check's, fails the
   loop. A run that returns an error, or an outcome whose result is `error`, writes no result. It is listed in
   `check_errors` with its reason. There is no reuse key and no lookup of an earlier result. Narrowing by which symbols
   were reached is unsound, because module-level state can change a result.
5. `carry_over` keeps the orphans in the revision-2 network and lists them with their reasons (`SubjectUnresolved`,
   `SubjectAmbiguous`, `NotRun`, `Errored`; `SubjectAmbiguous` names the cause, decision 10). The revise loop never produces `Errored`: an errored run writes no result, so its check reads as `NotRun`. A body that fails before any step that entered a subject is refused as an incomplete run (O76), so it reads as `NotRun` too: its claim is an orphan with reason `NotRun`, observed, as a control that fails outside every subject is on main, and it is not Inconclusive. A non-counting body flag that keeps such a claim Inconclusive is a follow-up (O76). It refuses equal
revisions (`crates/decision/src/carry.rs:221`), so the loop never calls it with
   equal revisions (D1). The succeeds edges and `check_succeeds` follow.
6. **Status.** `corroborate_all`, with the same facts as `carry_over`, returns one outcome per claim, and the loop writes
   it: `Moved` (corroborated), `Stays` (not corroborated, left as it was), `Lapsed` (a corroborated claim that no longer
   qualifies, written `observed`), and `Orphaned` (an orphan, written `observed`, or with its status unchanged when it is
   `proposed`; never corroborated). The holds are decision's: a failed check, an unresolved subject, an obligation without
   an accepted chain, and no obligation. The report lists the lapsed claims as `downgraded`, and the orphans in
   `identity.orphans`, with their reasons. Decision has no hold for a missing cited source: its claims are judged on their
   checks like any other, and `missing_sources` lists them (open decision O24). Each `behavior_changed` finding gives, for
   each changed check, the obligation it stands for: decision names it, as the claim's obligation with the lowest identifier
   that the check discharges (O89), and the loop copies the sentences.
7. Model calls happen only for orphans (`orphan-match/1`, then `judge_proposals`). Orphan matching is not built, so the
   loop makes none. Claims for added symbols are behind `--grow`, which is off by default.

**Commit.** A `check` or `revise` stores its engine report under `reports/`, writes its network, and moves HEAD to the network
with the digest of the report (`set_head_reported`). HEAD is the commit point: a crash before it leaves the report as a notice
and the previous head in force. A `check` names the network it re-checked as its `previous`, so the base of its revision is
the first `previous` at another revision (`revise::base_of`). That keeps a repeated revise of a checked revision
`already_applied` (O65).
`revise` never replaces a head. A revision whose head already exists from the same base runs nothing and writes
nothing. Its report is recomputed from the stored per-run records and marked `already_applied`. If the recomputation is not
the stored network, the loop refuses, because the stored network was changed after it was made. `check` replaces the head
of its own revision, and it refuses, before running anything, when a stored network names that head as its `previous`
(`Store::successors`). A head that appears between the check and the commit is refused before anything is written.

**Verification.** After a revise, after a repeated revise, and after a revise that failed mid-way, a read-only open of the
store reports no faults (`hypertrial verify` runs the same check). The tests are the `verify_reports_no_faults_...` tests in
`tests/revise.rs`.

**No-op (D1).** An identical snapshot digest is the same revision, so it is the same network. The loop writes nothing,
makes zero model calls and runs zero checks. Every claim of revision 1 carries over, so the report says 100%. Its returned
report is not stored. After a no-op, `stored_report` returns the report of the operation that moved the head (the check, in
the end-to-end test), which is not the no-op's own report (O35).

**Environment (O88).** Behavior Changed compares a result at the base with one at the new revision, so a revise is refused
when the base's checks ran under another harness or image, or when that environment is not recorded. The environment is
the runner's, and each check and revise report carries it (`environment`). A build's report carries the environment its run
recorded, not its runner's, so a replay-only resume under another runner still names the one that made the results (O35);
it is `null` only for a run that recorded none. `revise` reads the environment that the base's
head records, from its stored report or, for a build's head, from the run manifest. It refuses with
`ReviseError::Environment` after the no-op and already-applied returns and before any check runs, so nothing is written.
The message names both environments and says to run `check` on the base first. When the base has a successor, `check`
cannot move its head, so the message says to build the base in a new state directory. A check is not refused. A no-op or an
already applied change is not refused either, and it returns the environment its head records.

**Recheck cost (decision 7).** The total of `total_cost` over the transfer entries of that `revise` run, failed attempts
included. Container runs and wall time are reported, not gated. Expected to be zero for most changes.

## 3a. Wider traces and new checks for a change (Phase 2A)

Specified on 2026-12-23, before the code, and revised the same day after an independent review. The owner approved the substance on 2026-12-23
(`docs/v2-phase-2.md`, Phase 2A). The forms, limits and orders below are the orchestrator's. Rows O90 to O97 say where they go beyond the approved words.

### Trace content (O90)

A trace stays data: a list of steps. A record that is valid today keeps its meaning, its bytes and its digest.

**Values.** An argument, an assigned value and an expected value are each one of:

| Value | JSON form |
| --- | --- |
| Scalar | null, boolean, integer or string, as today |
| List | a JSON array of values |
| Map with text keys | a JSON object of values. No key starts with `$` |
| Bytes | `{"$bytes": "..."}`: each character is one byte, U+0000 to U+00FF |
| A kept result, or one public field of it | `{"$saved": "name"}` or `{"$saved": "name.field"}` |
| A number that depends on the round | `{"$round": {"plus": p, "times": t}}`, both required: the integer t x round + p, with rounds counted from 0 |

A scalar has depth 0, and a list or map is one deeper than its deepest value, to at most 16. A `$round` stands only inside a repeat, and it is a safe
integer in every round. A `$saved` names something an earlier written step keeps, or, in an observation, its own step. Floats and other objects have no form.

**Steps.** An item of `steps` is one of:

- **A call**: `{"call", "expect", "observations"}` as today, with an optional `"save": "name"`. A name is `[a-z][a-z0-9_]*`. It keeps what the call
  returned; for `Class.__init__`, the instance; for an expected raise, the exception. A name may be saved again.
- **An assignment**: `{"assign": {"name": "Class.attribute", "value": V}, "expect", "observations"}`. It expects `{"returns": null}` or a raise.
- **A repeat**: `{"repeat": {"times": n, "steps": [...]}}`, with n at least 1. Its items are calls and assignments, never a repeat.

A trace has 1 to 200 written steps, where the steps inside a repeat count and the repeat itself does not. It makes at most 10,000 steps when it runs.

**Expectations.** `{"returns": V}`, `{"raises": "name"}`, and `{"completes": true}`: the call returns, whatever the value. `completes` requires `save`.

**Observations.** `{"name": "Class.attribute", "value": V}` as today, `{"saved": "name", "value": V}` or `{"saved": "name.field", "value": V}`, and
`{"length": "Class", "value": V}`, the `len()` of the instance.

The `contracts` crate enforces all of this. Whether a name exists in the target is not its concern.

### Harness and report (O91)

**Values at run time.**

- Equality is the equality of canonical JSON, as today. A tuple is read as a list, so a trace cannot tell the two apart. The order of a map is not compared.
- A result has a form only when it is built from null, booleans, integers in the safe range, text, and the exact types `list`, `tuple`, `dict` and `bytes`. A named tuple, another
  subclass of a container, a map with a key that is not text or that starts with `$`, a value deeper than 16 and a cyclic value have none.
- Each call gets fresh copies of the lists and maps written in the trace, so a target that changes its argument does not change a later round. A kept result is the object
  itself, not a copy, and is read when it is used.
- A step's arguments are resolved first, then the kept value of its `save` name is cleared, then the call is made, so a step can pass the value it replaces. The result is kept when the call ended the expected way (returned, or raised the expected exception), even when the value mismatched.

**What target code may be reached** does not widen. A kept result is only passed back, or read by one public field. A kept result or a field that is a function, a method, a builtin, a module or a class refuses the run. A callable instance, such as a database connection, is allowed: the harness never calls a kept object. An assignment is made
only on an instance of a class the package owns, to a public attribute that exists; a missing one refuses the run at `base` and is a mismatch at `changed` (O92). `length` runs the class's `__len__`, which must be the package's.

**Skipped steps.** When a step mismatches and so leaves no instance or no kept result, a later step that needs it is `skipped`. That is neither a mismatch nor
unattempted, so the run is `failed`. Today the later step makes the run an error, which hides the failure. This changes some base runs from error to failed; the control and body rules then judge them as they judge any failure.

**Entering a subject.** A subject is entered when it, or a member of it, is entered. One rule, used by the adapters (`reached`, `witness_reached`, the gaps, the control and body rules) and by
`validate_against`. So a class can be the subject of a check. An assignment enters `module.Class.attribute`, where `Class` is the class that defines the attribute, or the instance's class when only the instance holds it.

**Report.** The parent process still judges, from the executor's facts. The facts hold every step that ran, and for an expected `$saved` the value it stood for; their limit rises to 32 MiB. The report has one entry for each written step: the number of rounds that ran; the
status, which is the first that any round had of unattempted, mismatched, skipped and matched; the outcomes of the first round that mismatched, or of the last round; the symbols entered, and those entered in the rounds that mismatched; and the position, in the order the steps ran, of its last
mismatch. The report also has the position at which each symbol was first entered. The adapter applies the control and body rules from these, since the harness is not told the subjects. A reported value above 1 KiB is replaced by its length and digest, and so is every value when the report would pass the output limit, so size never loses a result. The trace format becomes `hypertrial-trace/2` and the report version 2.

### Judging a changed revision (O92, O93)

**Adapters (O92).** A run states its purpose, `base` or `changed`, and its log records it. A build, and a `check` of a revision with no base, use `base`. A `revise` at the new revision, and a later `check` of a revision that has a base, use `changed`, where:

- The control and the witness still run and their outcomes are recorded, but they never withhold the result. A control that errors is recorded as `error`. A witness that errors is recorded as not reached, and the log keeps
  its error. A runner that is unavailable still stops the revise.
- A body that fails counts wherever its mismatch is, and a body need not enter a subject. `validate_against` follows this.
- A returned or read value that has no form is a mismatch, and so is an attribute or field that is missing from an object that exists. The base had both, or its run would not have passed.
- A timeout, a `RecursionError`, a failed import and a name that is gone from the package still give no result, and are listed in `check_errors` as today.

**Decision (O93).** Behavior Changed is raised when the check's counting results at the base all passed and its run at the changed revision failed. Whether the changed run's control failed, or its witness was
reached, is not asked. This holds for stored checks and new ones. A claim is corroborated only by results that count (V2-010), as today. At a revision that has a base, a failed run holds its claim back whether or not it counts, in `revise` and in a later `check`, so no claim is corroborated and changed at once. A build, and a `check` of a revision with no base, keep the rule that only a counting failure holds (O76). `judge_proposals` still needs runs that count. A repeat of a revise judges the stored results by the current rules. A store made by an engine with other rules may be refused or judged differently, and is revised again into a new store. Gaps still count only results that count, and an orphan with a changed check keeps its finding, as today.

### The checks reply (O94)

Each trace in the reply is one string that holds the trace's JSON in the form above. It is parsed strictly, with a repeated key refused, and read by `contracts`. This replaces the `kind` and `value` nodes: the
schema subset has no unions or recursion, and the text is shorter. A trace that does not parse refuses its item.

The reply is `{"checks": [{"obligation", "body", "failing_control", "witness"}], "inexpressible": [{"obligation", "reason"}]}`. Each obligation asked is in exactly one of the two. An obligation in both, or a reason that is empty, is refused. A
reason is the answer: there is no repair, the obligation stays a gap, it is listed with the reason, and it is counted (`checks.inexpressible`). The instruction says to give a reason, not a substitute that tests something else. This
holds in the build too. The prompt also says that only relative file names in the working directory can be written, and that arguments are positional.

**Validators.** An assignment, a `length` and a step inside a repeat reach a subject as a call does. A `save` binds in written order. A name the harness would refuse is refused, and what the engine cannot settle is left to the harness, as today (O74).

### New checks in `revise` (O95 to O97)

The step runs only when `revise` is given the model flags the build takes (`--credentials`, `--max-dollars` and the rest) and not `--no-new-checks`. Otherwise `revise` does what it does today, apart from O91 to O93, and its report has no `new_checks`
key. It runs after the stored checks, in `revise/extend.rs`, and uses the build's stages, journal, repair and cut-off recovery through a run of its own, whose key names the base network and the changed snapshot.

1. **Select (O95).** Take the symbols that were changed, or whose change is unknown. Leave out imports. A claim whose own subject no longer resolves is left out: it is already an orphan.
   Tier 1 is the claims whose subject is one of them, or a class with one of them, or an added symbol, as a member. A removed symbol selects the claims of its class and the claims that reached it. Tier 2 is the claims with a check that reached one of them, and, when the code of a file changed outside every definition (by tokens, so a comment does
   not count), the claims whose subject is in that file. Proposed claims are left out. Order by tier, then stated before inferred, then identifier. Take their obligations in that order, up to `--max-new-obligations` (default 40), whether or not they have
   a passing check. The rest are counted as not asked.
2. **Fill.** A changed function, method or class that has no claim, on itself or on its class, gets inferred claims from the **base** snapshot, before the cap is applied. The stages are `claims-inferred`, `obligations` and
   `fidelity`, once each. The request names the symbols, and a claim about another symbol is dropped. Private, added and removed names get none. The step is skipped when the stored tier 1 obligations already reach the cap, and the symbols it would have filled are counted.
3. **Write (O96).** The obligations are put into groups of at most five on one subject, and the groups are ordered by their best-ranked obligation. Each group goes through steps 3 to 6 before the next begins. Stage `checks-change` gets the base file, the unified
   diff of the changed code files, and the obligations. It is asked for traces that the base passes, within the obligation, on inputs where the two versions could differ: other sizes, longer histories, other orders, equal and repeated values,
   other types, and the constants and conditions the change introduces. The reply, the repair and the cut-off recovery are those of `checks`. The validators are too, except that the refusal of subjects the stub search cannot use (O75) is off.
4. **Run on the base.** The checks of the group that do not count there, or whose body fails, are asked for once more together, each with the harness's reason but not the value the code returned. A check that then does not count and pass is dropped and listed. It is never a finding.
5. **Compare with the obligations.** Stage `check-review`, one call for the group's checks that count. For each, the model says whether the body sets up the obligation's condition and observes its guarantee, and whether every expectation in it is required by the obligation or by the
   setup it needs. It sees the obligations, the code file at the base and the traces, and neither the change nor any result at the changed revision. A check that fails either question is dropped and listed with the reason.
6. **Run on the changed revision** (`changed`). When a body fails, the check is run once more on both revisions. The first result at the changed revision is kept, and the finding raised, only if the base passes and the change fails again. Otherwise the check is dropped and listed as unstable. A new
   check with no result at the changed revision is dropped and listed too, so it never makes an orphan of its claim. No fault of one new check stops the revise.
7. **Sources Disagree (O97).** When a document or a test changed, each pair of stated claims on one subject that cites a changed file is judged again at the changed revision, by the build's stage. A pair whose cited file is gone, or
   no longer holds the cited lines, is skipped. A pair that disagrees is listed under `suspected`, as in a build, and is not a finding. No new claim is taken from the changed text.
8. **Keep.** New claims, obligations and checks, and the results at the changed revision, go into the changed revision's network. The stored base network and its head do not change, so two changes to one base stay independent.

**What decision is given.** `previous` is a network held in memory: the base's records, with the new claims, obligations and checks stamped at the base, and their results there. So a new check is judged by the rule of O93 like any other, and its finding is an ordinary Behavior
Changed. A new claim is written at the changed revision with a `succeeds` edge to the base revision, so the gate of V2-004 sees that it was inferred from the base. New claims are not counted in `identity`. `missing_sources` is computed over the new records too. The new records at the base and
their results are stored as objects and named by the run's index, so `verify` finds them referenced.

**The run.** Its manifest names the changed revision, and a crash between the move of the head and the `complete` entry is handled as in a build (O49). Its index keys a check by check, revision and attempt, and names a stage entry for each group and attempt. `checks-change` recovers from a cut-off answer as `checks` does (O87). A cut-off `check-review` drops its group's checks.

**Stop, resume and repeat.** A budget stop, or a call that fails, ends the step early. What is finished is kept, the revise is committed, and `new_checks.stopped` says why. It is not resumed. `--resume RUN` is for a run that ended before the commit, by a crash or an unavailable runner, and for one whose head moved but which has no `complete` entry: it writes that entry. It
pays for no completed call twice. A repeat of a committed revise with the step returns the stored report, marked `already_applied`, with no check run, whether or not model flags are given. The base is the one the network manifest's `previous` names, and it must be the one asked for. Whether a head was made with the step is read from the report the head names, which then has `new_checks`. When that report is a `check`'s, it is read from the completed run that names a network reached by the same-revision `previous` links. Two repeats are refused with a typed error that says why:
one with model flags whose head was made without the step, and one whose head was moved by a `check` after the step.

**Report.** `new_checks` holds: the run; the claims selected, with their tier; the count of obligations not asked; the claims added; each check kept, with its result at the base and whether its claim was added by step 2; what was dropped and why; what cannot be expressed; `suspected`; the claims downgraded, so that a repeat can print them; the
cost; and `stopped`. `model_cost` is the step's cost.

**Limits.** A change that shows only in what traces cannot express is a gap. Traces cannot call a method of a kept object, pass an argument by keyword, or read two fields deep. An added claim describes the base's behaviour, so an intended change to it is reported; the report marks such findings, so that the gate can count them apart.

## 4. Pass bars

The bars are fixed by [the prototype brief](v2-prototype.md#verification), and this table restates them verbatim (D6). A
later change to a bar is recorded in that brief, with its date and reason, and then restated here. The Gaps bar is
conditional, as the brief notes.

| Measure | Pass bar |
| --- | --- |
| Records | Every record validates. Every sentence regenerates exactly. Checked in the crate's tests on a fixture network |
| Controls | No check is accepted without a failing control that fails and a witness. Checked by a test that submits a check with a passing control |
| Identity | Applying a no-op change to revision 1's network: 100% of its claims carry over. Across the healthy and sound changes other than the unchanged one, pooled: at least 90% of revision 1's claims carry over, and every orphan is listed |
| Detection | Every seeded defect that the target's own tests miss is reported in at least 2 of 3 runs, the 1.1.0 rule |
| Recheck cost | Median model spend to check one change against an existing network is no more than the one-shot read's on the same change. The cost of building revision 1's network is reported separately and not gated |
| False findings | No finding on the healthy and sound changes in at least 8 of 9 runs, the 1.1.0 result |
| Gaps | On the 1.1.0 empty-requirement case, a survivor is reported as a proposed missing claim in at least 2 of 3 runs. Each of the five degenerate implementations is reported per claim as fails or survives |
| Sources Disagree | On the contradictory-requirement case, where two documents disagree, a Sources Disagree finding naming both documents is reported in at least 2 of 3 runs, the 1.1.0 result. The page defines Sources Disagree as code against docs and tests, so this extends it to document against document. Added after review and accepted by the owner on 2026-12-18 |

The brief's two limits on these bars also apply: the variants were written to seed defects, not to rename or move symbols, and
the empty-requirement case is a vacuous sentence about the default capacity.

The quantities that a bar needs are computed from engine reports by `orchestration::bars`, which decides no bar: the driver
compares them with its answer key (external, not verified here). The table below maps each bar to the code that computes it. It is not part of the bar.

| Bar | Computed by | Emitted |
| --- | --- | --- |
| Records | contracts tests; `Store::load_network` | `records{count, invalid}` |
| Controls | S5 acceptance; `CheckResult::counts_as_evidence` | `checks{accepted, refused_control, refused_witness}` |
| Identity | `check_succeeds().verified` divided by revision-1 claims; `orphans()` | `identity{previous, carried, orphans[], removed[]}` |
| Detection | `carry_findings` | `bugs[]`, adjudicated for `matches_defect` (produced by the external evaluation driver, not this engine; external, not verified here) |
| Recheck cost | orchestration, from the transfer log | `spentDollars` (produced by the external evaluation driver, not this engine; external, not verified here); the harness takes the median against `costUsd` |
| False findings | count of findings | `bugs[]` on healthy and sound changes, as `false_finding` (produced by the external evaluation driver, not this engine; external, not verified here) |
| Gaps | `judge_search`, `survivor_findings` | `search[{claim, implementation, verdict}]`, `suspected[]` |
| Sources Disagree | `source_candidates`, then S9 | `suspected[]` naming both sources |

**Stage outputs as built.** The Gaps bar is the search's survivors, after the V2-004 gate, each with the claims proposed for it. The
Sources Disagree bar is `suspected[]`, naming both sources, and it is never a finding: decision has no finding kind for it (O3, O36).
A stub verdict counts only together with the normal counting result of its check (O1). An inconclusive verdict is not a gap: the
Gaps bar reads a skipped search, and an inconclusive verdict for any reason (including `held_by_gate`), as not evaluated, never as
no gap.

The evaluation README requires these fields: `auditId`; `status` (`completed`, `held` or `error`); `statusReached`;
`holdReason`; `holdAction`; `resumes`; `spendStarted`; `spentDollars`; `error`; `bugs`; `staleBugs`; `rejected`;
`suspected`; `suspectedListed`; `exportedTo`. Each bug is `{obligation, obligationText, findings, disputed}`. Each finding
is `{id, obligation, verdict, state, statement, reproduction}`. Each suspected entry has `question`, `claims`, `sources`
and `reasons`. The v1 `verdict` and `state` values are an assumption (see below).

The CLI emits its own neutral report, and the Python driver in the evaluation repository maps it (decision 8; external, not verified here). The
recommended mapping: one bug per obligation with a changed check; `reproduction` is the trace plus the log path;
`staleBugs: []`; `rejected: null`; `suspectedListed: true`; and `held` with `holdReason: "budget"` on a cap stop.

## 5. Budget and what may be sent

- One budget per target, decided for the owner (O46): `--max-dollars`, less all spend recorded in
  the target's transfer log. `--max-dollars` caps the cumulative spend of every invocation on the target, not the spend of one.
  The CLI enforces no phase cap: the operator or driver must pass a `--max-dollars` within it.
  The CLI never calls `Gateway::override_cap`: the cap is the current invocation's `--max-dollars`, so a resume with a
  larger value raises the cumulative cap, unless the log holds a `BoundExceeded` reply. After one, the budget stays exhausted in every later
  invocation, and only a cap override clears it, which the CLI never makes. A resumed or repeated command cannot spend past it, except through a
  `BoundExceeded` reply: that reply is charged its actual cost, which can take spend past the cap, and the budget then
  refuses later calls (the model README).
- The model crate owns the budget and the reservation. Orchestration does not estimate cost (D5). The request for an
  orchestration-side estimate was rejected, because a second estimate would disagree with the reservation.
- The allowed set is the target's configured globs, plus a predicate that allows only this store's records. Nothing else
  leaves the machine.
- The transfer sink is the journal of section 1: an append-only JSON-lines file in the run directory, synced on each
  write. Its entries are `Intent { call, stage, worst_case }` before a call and `Transfer { call, stage, model, outcome,
  charged }` after it, where `outcome` is `replied`, `refused`, `failed` or `not_sent`. `not_sent` is a budget stop, a
  refusal before any send, or a call whose only attempt could not read its `ant` sign-in, and its charge is zero. After an
  earlier attempt that was sent, a call whose sign-in could not be read is `failed`, charged for that attempt. The JSON form has one `kind` field per entry kind.
- **Pairing.** A journal's entries pair by call. A call has at most one intent, and each intent comes before its
  transfer. A transfer with no intent before it, a second intent for a call, and a second transfer for a call are each a
  fault, and the journal refuses to write them. An intent with no transfer is valid: it is a call that was interrupted,
  and the build's `Ledger::read` charges those intents their worst case on resume; a resume reads the journal with
  `journal_entries_tolerant`. A torn last line is not an entry, so a torn transfer leaves its intent unsettled. The
  gateway's transfer log (`state/transfer-logs/<target>.jsonl`) is the authority for spend and the cap. The run ledger is
  a lower bound for a torn Refused or Failed transfer whose charge was above its worst case (O72).
- The model port is `ModelCalls`. It has two methods: `worst_case(&ModelRequest) -> Result<Cost, ModelCallError>` and
  `call(&ModelRequest) -> Result<ModelReply, ModelCallError>`. A later model adapter implements both, and so does a cache.
  The response is written before it is parsed.
- **Worst case (D5).** `worst_case` sends nothing. The adapter returns the worst case that the model crate reserves for the
  request, so the journal's intent and the budget agree. Orchestration does not estimate cost. Today the gateway computes
  that figure inside `Gateway::call` (the price's worst case for the request bytes plus the template margin, and the output
  limit), and it has no public method for it. So the adapter needs a public `Gateway` method, which is a model-crate change
  and is not in this slice (O18).
- **Call identifier.** `ModelRequest::call` is minted by orchestration as `call-<run>-<n>`. The adapter passes it to the
  gateway as the gateway's call id, so the transfer log and the run journal share ids. The reply echoes it, and so do the
  errors that report a charge.
- `ModelCallError` has four variants. `BudgetStop { spent }` means the call was not made, and it carries no call, since
  the request holds the call. `NotSent { call, reason }` means the call was not sent and is charged nothing.
  `Refused { call, charged }` and `Failed { call, charged }` carry what the attempt cost, so the
  port carries the charge of a refused or failed attempt. Until the transfer line of a torn Refused or Failed transfer is complete, the ledger holds its intent's worst case, which
  can be below the real charge (O72).
- A replay mode treats a cache miss as an error. No key is loaded.
- **Resume.** Before each call, an intent with the port's worst case is journaled, and after it a transfer. An intent with no
  transfer is an interrupted call: on resume it is charged its worst case, it is not replayed, and, with no indexed reply, its stage is asked again
  under new call identifiers. A reply in the index is replayed at no charge, and a completed stage is restored from the index
  without being run again. A completed check is restored from its log, and a check that began is run again under the
  identifiers it began with (section 2). A refused or failed call stops its stage (section 2). A budget stop, or a call the
  port refuses before the send, or a call whose only attempt could not read its `ant` sign-in, is `not_sent` with no charge.
  After an earlier attempt that was sent, a call whose sign-in could not be read is `failed`, charged for that attempt.

## 6. Determinism

- Given the response cache, every record except a result is byte-identical. Results may differ if the nonce reaches the
  log (an assumption, below).
- Identifiers: per-target counters, allocated in sorted order after validation, never reused (D3). The prefixes are `clm`,
  `asm`, `src`, `obl`, `chk`, `res` and `run`, and each has a counter in `ids.json`. A result is `res-NNNN` and a run is
  `run-NNNN`. Edges are `succeeds-{claim}` as the decision crate emits them, and `<kind>-<from>-<to>` for every other edge
  kind. A model call is `call-<run>-<n>`, where `<n>` counts the calls of the run from 1. Orchestration mints it from the
  run's identifier and the number of intents, and the model's reply must name it, because the port does not carry it.
- `Clock` and `NonceSource` are supplied by the caller. `Clock` feeds `recorded_at`-style fields and manifests only.
  Timestamps are a type of this crate (`ports::Timestamp`), because contracts has none.

## 7. CLI

```
hypertrial version
hypertrial build  --repo P --revision SHA --package N --state S --target N --image ID --model M --max-dollars N
                  [--model-mode live|replay] [--credentials keychain|ant] [--ant-profile NAME]
                  [--resume RUN] [--no-search | --max-stub-runs N]
hypertrial revise --repo P --package N --image ID --state S --target N --base REV (--change-dir D | --change-commit SHA)
hypertrial check  --repo P --package N --image ID --state S --target N --revision REV
hypertrial report --state S --target N --revision REV
hypertrial verify --state S --target N
```

`orchestration::report::stored_report(&store, &revision)` returns a revision's engine report as canonical JSON, read from the
store alone and read-only, for the `report` command (O35, O60, O69).

**Credentials of a live build.** `--model-mode live` needs `--credentials keychain|ant`, and the other modes refuse it (exit 2).
`keychain` reads the API key from the Keychain item once, at preflight, before the store is created, and the model port is built from that key without a second read. `ant` finds the `ant` program on `PATH` once, at preflight, after the runner gate, and runs
`ant auth print-credentials --access-token` before each attempt, with `--profile NAME` when `--ant-profile` is given. That flag is
valid only with `ant`, and an empty value is exit 2. A missing `ant`, or a profile name that is not valid, is exit 1 before anything is written. A call whose
sign-in cannot be read is not sent on its first attempt: the build stops with exit 3, prints the stop line, a `cause:` line with the credential error's own message (which holds no secret), and, for `ant`, a `hint:` line to run `ant auth login`, then resume with the same credential flags. The unread attempt is charged nothing, and the port reports the call as not sent. A provider that rejects the credential with 401 or 403 is a call that was sent: the stop stays exit 3, and its `cause:` line says the API rejected the sign-in (or the key), with a `hint:` line for `ant` that says so. Earlier attempts of that call may have been sent and charged. A run does not
store the model mode or the credential, and a resume does not check them: `--resume` must give `--model-mode live --credentials ...`
again, with `--ant-profile` if one was named.

Built now: `--version --json`, `version`, `build`, `revise`, `check`, `verify` and `report`. `--no-search` skips S7 and S8 and nothing else: Sources
Disagree (S9) runs. The run's first line records the search setting, so a resume with another setting is refused (O48, O52). `verify` reports the run directories' faults and
notices (section 1) in the same arrays and on stderr, so a torn journal tail exits 0 with a notice, and a malformed journal
line, or an index line that is not a JSON object or that `build --resume` refuses, exits 5.

- **Stdout.** One JSON object on exit 0, on exit 3 (the build's object, with `report.error` set), and on exit 5 from `verify` once the store opens. The build's object has a top-level `notices` array of `{path, reason}`, one for each repair its appends made (empty when none);
  nothing on exit 1, 2 and 4. For `verify`:
  `{"format":"hypertrial-cli/1","command":"verify","ok":bool,"faults":[{"path","reason"}],"notices":[{"path","reason"}]}`.
  `ok` is true when `faults` is empty. Notices do not change `ok`. The engine report (`orchestration::report::EngineReport`, format `hypertrial-engine-report/1`) carries `run`, `revision`,
  `network`, `spent_usd`, `findings`, `suspected`, `missing_claims`, `sources_disagree`, `identity`, `search`, `gaps`, `error` and `limits`, in canonical JSON. `limits` is the
  list of inherent limits (section 2). build, revise, check and report print the engine report as `report`, so it carries
  `report.limits`. `check` prints `report` and, beside it, `check_runs`, `check_errors`, `corroborated`, `downgraded`,
  `missing_sources` and `faults` (O70). `report` prints `{"format":"hypertrial-cli/1","command":"report","report":<the stored
  engine report>}` on exit 0 (O69).
- **Stderr.** On exit 1 and 2, `error: <message>`; a build that failed after repairing its run also prints the notice lines of those repairs. On exit 3, one stop line, `stopped <stage>: <reason>; resume with --resume <run>`, followed for a live build by `--model-mode live --credentials keychain|ant`, and `--ant-profile NAME` when one was named. When the failed call's credential could not be read on its last attempt, or the provider rejected it with 401 or 403, a `cause:` line follows the stop line; for `ant`, a `hint:` line follows it. Neither is an `error:` line. The build's notice lines, if any, follow both: the stop line, then the cause and hint lines, then the notices. On exit 4 after a live build has started, `error: runner unavailable: <reason>; resume with --resume <run>` with the same live flags, followed by the build's notice lines. On exit 0, `revise` and `check` print fault lines, `verify` prints notice lines, and `build` prints a `notice build <path>: <reason>` line for each notice its run's index or journal produced, such as a torn last line that the resume removed (O71). Exit 5 from `verify`: fault and notice lines;
  other commands: one error line, then a build's repair notice lines (O71). The lines are `<level> <stage> <message>`. The level is `fault` or `notice`, the stage is the command's name (`verify`, `revise` or `check`), and the message is `<path>: <reason>`,
  or the reason alone when the problem concerns the target as a whole. Faults come first. The same findings appear in the
  JSON arrays.
- **Exit codes (decided, O67).** 0: success, and `verify` on a valid store. 1: cannot run: no store for the target, a store
  held open elsewhere, an I/O, key, `ant` sign-in (an `ant` not found, or a profile not valid, at preflight), log, repository or encoding error, a `--resume` run that does not exist, or a build over a
  head it may not replace, including a build over an existing head, or a resume under another harness or image
  (`ResumeEnvironment`, which is not a usage error), a resume of a run whose index has no complete line and whose journal is empty (`Unstarted`: no call was made, and a new build should be started), a resume of a run that records no environment (`LegacyRun`), or a `report`
  of a revision with no report yet (`NoReport`: no head, or a head whose build has not completed, O69), or a non-empty `--revision` that is not 40 or 64 lowercase hexadecimal digits (as `build` and `check` give it). 2: usage, a refused target name, a credential flag outside its
  combination (live mode without `--credentials`, `--credentials` in another mode, `--ant-profile` without `ant`, or an empty `--ant-profile`), an empty `--revision` (a missing value, for every command), a `--change-dir` that
  overlaps the state, `--grow`, or a `--resume` of another revision, package or search setting. 3: a
  resumable stop at a model call: a budget stop, a call that was refused, failed or not sent (a call whose `ant` sign-in cannot be read on its first attempt is not sent and charged nothing; after an earlier attempt was sent it is a failed call charged for that attempt; a 401 or 403 is a failed call, with its cause printed; for `ant`, a hint follows). 4: the check runner is unavailable, a resumable stop. 5: the store
  is invalid, for every command. For `build --resume`, an index line that is not a JSON object, or that the build cannot read, an index with entries and no run line, a journal with entries over an empty or missing index, or a run line that names another run, is exit 5 and leaves the store unchanged, apart from temp files its open sweeps (O71). A run whose index has no complete line and whose journal is empty is exit 1; with journal entries it is exit 5. `report` exits 1 for no report yet and for an I/O or encode error, which cannot run. It exits 5 for a corrupt, missing or mismatched file on the path it reads: a head that names a network that is missing or of another revision, a head whose stored report is missing, a head with no report that a check or a revise made, a record or log a build's report needs that is missing, a run manifest that names another revision, network or run, the complete entry that names the head's network with no manifest digest, and a stage log or run manifest that does not parse or does not hold what the report needs. For a head that a build made (one with no stored report), `report` reads each run's index in run order, in full, up to and including the run whose complete entry names the head's network (all runs if none does); a fault in any run it reads is exit 5, such as a line that is not a JSON object, even in an unrelated earlier run. In that run, a stage named twice and a stage line that names no stage or no log are exit 5 too. A head that a check or a revise made reads no run's files: only its HEAD, its network (with the records and logs it names) and its report file, so none of the index checks apply to it. A torn last line is skipped, as `verify` skips it. So a store that `verify` passes can still be refused by `report`. It does not read the journals or the unreferenced files, so `verify`'s other faults do not reach it. The first design listed 1 as a general error; this decision replaces that list. The CLI's exit
  table (`engine/crates/cli/README.md`) gives the same codes and what each stream carries.
- **Read-only.** `verify` opens the store with `Store::open_read_only`, so it never writes, sweeps or creates a file.
- The driver copies a built state for each run, calls `revise --change-dir`, and maps stdout (external, not verified here).

## 8. Layout and build order

`orchestration/src/`:

- `lib.rs`: module docs, `Error`.
- `ports.rs`: `Clock`, `NonceSource`, `IdSource`, `CheckRunner`, `ModelCalls` (with `worst_case`) and their data types,
  including `Included`, `OutcomeMismatch` and the call identifier of `ModelRequest`.
- `fake.rs` (feature `fake`): one fake per port.
- `store/`: `mod.rs` (create, open, open read-only, verify, size limits), `objects.rs`, `logs.rs`, `network.rs` (networks,
  heads and the audit), `manifest.rs`, `ids.rs`, `lock.rs`, `journal.rs` (the journal and its entries), `run.rs` (the run
  manifest and `RunDir`), `report.rs` (`StoreReport`, `Fault`, `Notice`).
- Built: `prompt/*.rs` (one module per stage prompt), `validate/{citations,subjects,traces}.rs`, `build/*.rs` (stages S0 to S9,
  the journal and the report), `revise/*.rs` (the loops, the ledger and the report), `report.rs` (`EngineReport`), and the search
  and rejected records under `search/` and `rejected/` in `store/blobs.rs`. Also built: `report::stored_report` and
  `build/stored.rs` (the build's report read back from the store), `bars.rs` (the pass-bar quantities), the engine reports
  of `check` and `revise` in `store/blobs.rs`, and `tests/end_to_end.rs`.
- Built since: the store-side engine report (O35), the run manifest (O19), the end-to-end test (O45) and `bars` (section 4).
- Built: the CLI commands `version`, `build`, `revise`, `check`, `verify` and `report` (`engine/crates/cli`). Not built: the driver mapping in the evaluation repository.

Build order:

1. **Store, ports, `verify`.** Built, with the review fixes D1 to D7. Tests cover the round trip of the contracts fixture,
   the refusals, every fault of a network, crash simulation, temp files and their sweep, read-only access and locking,
   id allocation and counters, the head rule, size limits, the journal's torn tail, symbolic links, target names, and a
   property test over hand-built networks.
2. **Check and revise loops, no model.** Hand-written network and `FakeChecks`. Tests: no-op (0 calls, 0 runs, 100%),
   Behavior Changed, orphan, and an errored check.
3. **Build S0 to S6** (built; S7 to S9 are item 4). Scripted `FakeModel`. Tests: wrong quote, unresolved subject, passing control refused, budget stop,
   and resume without double spend.
4. **S7 to S9, report, driver mapping.** Built: S7 to S9, the engine report, the store-side report, the pass-bar quantities
   and the end-to-end test (build, check, no-op, unrelated, defect and removed subject) on the build fixture (O45, O61). Not
   built: the driver mapping, which is in the evaluation repository.
5. **Live, `#[ignore]`.** The real harness on the VM, one capped live model call, and the Gaps precondition.

### Dependencies declared in the workspace

`engine/Cargo.toml` declares `hypertrial-repository`, `hypertrial-runner`, `hypertrial-decision` and
`hypertrial-orchestration` under `[workspace.dependencies]`. The workspace allows the `unused_workspace_dependencies` cargo
lint, because `hypertrial-decision` has no member that uses it yet. Its comment says the allow is removed when every
declared dependency has a user (O15). The adapters and model crates' own pull requests add their lines, and no placeholder
is declared here.

## Assumptions to confirm

These came from the planning pass, marked `[G]` there. They are guesses about crate APIs, not facts. They are not
verified against code that exists.

| # | Assumption | Where |
| --- | --- | --- |
| A1 | The fixture uses package-relative symbol names, so a check's operations resolve. | Section 2, S4 |
| A2 | A `Completion` can be rebuilt from a stored file, so a cache can stand in for the model port. | Section 5 |
| A3 | The result of a run differs between runs only when the nonce reaches the log. | Section 6 |
| A4 | `carry_over` accepts orphans absent from the new network. | Section 3, step 5 |
| A5 | The v1 `verdict` and `state` values are as the evaluation README gives them. | Section 4 |

## Corrections to the planning pass

Found when the spec was checked against `main`, and again in the review fixes:

- **Log digest (C2, D4).** The planning pass said the store must hash logs in a framed encoding. Nothing on `main`
  provides that as a log's name. `hypertrial_runner::log_digest` (`crates/runner/src/result.rs:55-75`) hashes a framed
  encoding of stdout and stderr, and it is never a stored log's digest. The store uses `Digest::of_bytes` of the stored
  bytes. The adapters crate on `main` does the same (`crates/adapters/src/run.rs:157`).
- **Timestamp (C1).** Contracts has no timestamp type, and no field named `recorded_at`. `ports::Timestamp` is defined in
  this crate.
- **Definition span (C5).** `Definition` exposes the lines of the whole definition, not its body
  (`crates/repository/src/language.rs:23-35`).
- **Refusal cost (C7).** `ModelCallError::Refused` carries `charged`, so a refused attempt's spend is recorded.
- **Store opening (C8).** `Store::create` creates the target directories. `Store::open` and `Store::open_read_only` do not
  create them, and a write creates the directory it needs. Each returns `Result`, since opening can fail.
- **Lock (C9).** The planning pass named `flock`. The store uses `File::try_lock` and `File::try_lock_shared`, which are
  stable on the pinned 1.100.1 toolchain, and the crate builds with them.
- **No-op (D1).** The first slice said a snapshot-digest revision avoids the refusal of equal revisions. That was wrong:
  an identical snapshot gives the same revision, so the refusal applies, and the loop handles that case before it is
  reached.

## Open decisions

The owner chose on 2026-12-19: design decisions are made by the build and listed here for the owner; changes to contracts
go through one serialized lane; any non-empty change re-runs every check. Each item below is decided by the build, for the
owner to accept or change.

| # | Decision or question | Build's choice | Cheapest check |
| --- | --- | --- | --- |
| D1 | No-op: an identical snapshot is the same revision, and nothing runs. | Adopted (section 3). | Lifecycle test on an unchanged network. |
| D2 | No result reuse. `reused_results` removed; every non-empty change re-runs every check. | Adopted (sections 1 and 3). | Refusal test for the removed field. |
| D3 | Counter identifiers for every kind, including `res` and `run`. Call ids `call-<run>-<n>`. Edge ids. | Adopted (section 6). | `ids.json` holds seven counters; tests in `access.rs` and `lifecycle.rs`. |
| D4 | A result's `log_digest` is the digest of the stored log, never the runner's digest. | Adopted (sections 1 and 4). | `a_result_names_the_hash_of_its_stored_log_not_the_runner_digest`. |
| D5 | Cost is the model crate's, with no orchestration estimate. Concrete journal entries. `validate_against` is required. | Adopted (section 5). The estimate request was rejected. | Journal tests and `an_outcome_is_refused...`. |
| D6 | Bars restated verbatim. | Adopted (section 4). | Compare with the brief's table. |
| D7 | CLI stdout, stderr and exit codes. | Adopted (section 7). | `tests/verify.rs`. |
| D8 | Live credential flags: `--credentials keychain\|ant`, required with `--model-mode live` and refused otherwise, and `--ant-profile` only with `ant`. The name follows `--model-mode`, a choice flag, and the model crate's `Credential`. The `ant` program is found at preflight, before any write. A call that cannot read its sign-in stops the build with the credential's cause and a hint. Nothing further is sent, and the failed attempt is charged nothing; earlier attempts of the call keep their charge. The key is read once, at preflight. | Adopted (section 7). Owner to confirm the flag name. | `a_live_build_whose_ant_cannot_sign_in_stops_at_its_first_call_with_the_hint_and_sends_nothing`, `a_sign_in_that_fails_on_a_retry_gives_the_hint_and_only_the_first_attempt_is_sent`, `the_key_is_read_once_at_preflight_and_the_port_takes_that_credential`, `the_credential_flags_are_usage_errors_outside_their_combinations`. |
| F1 | The store lives in `orchestration::store`. | Yes (decision 1). | None. |
| F2 | A directory change's revision is its snapshot digest. | Yes (decision 2). | None. |
| F3 | Per-target counter identifiers. | Yes (decision 3, as extended by D3). | Covered by D3. |
| F4 | Basis is decided by stage and cited file roles. | Yes (decision 4). | Unit test on two contradictory stated claims. |
| F5 | Fixed engine stubs for V2-007, applied by the pinned harness. | Yes (decision 5). Needs an adapters change. | Stub `enqueue` in the adapters fixture. |
| F6 | Any non-empty change re-runs every check. | Yes (decision 6, as made concrete by D1 and D2). | None. |
| F7 | Recheck cost is the `revise` run's total model cost. | Yes (decision 7). | None. |
| F8 | The CLI emits a neutral report; the evaluation repository maps it. | Yes (decision 8). | None. |
| F9 | Orchestration depends on adapters and model only through its two ports. | Yes (decision 9). | Compile without the adapters crate. |
| O1 | Survival needs a counting run, but a witness may not be reached under a stub. Do control and witness facts come from the revision-1 run? | Settled (orchestrator, 2026-12-19): a stub run executes only the check's body under the stub and reports a `StubOutcome`. The control and witness facts come from the check's normal result at revision 1. S7 searches only checks whose normal result counts as a pass, and a survival is a gap only together with that result. Verdicts are made in orchestration (O37). | `the_search_judges_each_kind_against_its_subject_and_raises_the_stated_survivor`; `a_stub_the_body_never_reaches_leaves_its_claims_inconclusive_and_raises_nothing`. |
| O2 | The Gaps bar: the V2-004 gate holds back survivors of inferred claims. | Built: a survivor's missing claim is written `proposed` (S8). A stated claim that derives no obligation is a suspected item, not a finding. The Gaps bar counts survivors only, after the gate. | `a_stated_claim_that_derives_no_obligation_is_listed_as_suspected`; `a_survivor_yields_one_gap_and_one_proposed_claim`. |
| O3 | Decision has no `Finding::SourcesDisagree`, and a stated claim's failing check at revision 1 has no finding kind. | Add both to decision. Orchestration must not mint verdicts. | Unit test on two contradictory stated claims. |
| O4 | "2 of 3 runs": `revise` is deterministic on one network. | Three independent builds. | None. |
| O5 | Re-issued results on an identical snapshot. | Obsolete under D1 and D2: an identical snapshot re-issues nothing. | None. |
| O6 | Correspondence. | Keep the adapters rule: `tested` when the subject was entered. | None. |
| O7 | Re-stamping and line drift in sources. | Keep lines, and recompute the digest. | None. |
| O8 | Identity is tested weakly (limit 1). | Add a rename case to the PR 2 tests, outside the bar. | None. |
| O9 | Worst-case reservation is body bytes plus 8,192 tokens. | Owned by the model crate (D5). Size the cap for it. | Dry-run sum. |
| O24 | Claims are written `observed` at creation. `proposed` is written by S8 for the missing claims of survivors (V2-003, V2-007). | Adopted (section 2, status rule). | A claim with no result stays `observed`, and the unit test for S1 status. |
| O25 | Fidelity is asked once per claim, not once per file, so one reply cannot classify another claim's obligations. | Adopted (section 2, S3f). The estimate is updated. | Fidelity test with two claims. |
| O26 | The stated stage lists the package's symbols, not the symbols of the files it sends, because a claim must name a subject the stage has not read. Modules are never listed. | Build's choice, for the owner to accept. | Symbol list test on the fixture. |
| O27 | Line numbers are not sent. The model counts lines from 1, and a wrong count is refused and repaired. | Build's choice. A port change or a numbered part would change it. | Citation tests with wrong lines. |
| O28 | Refused and failed calls are asked again on resume under new identifiers. | Adopted (section 2, stops and resume). Amended for an answer cut off at the output limit by O87. A crash inside an in-flight model call is asked again under a new identifier, so the resumed network can differ. The same holds for a budget stop at a model call: the call that was not sent has used an identifier, so later identifiers shift. A paid reply whose reply line was torn is discarded and bought again: the orchestration ledger bills the worst case, and the gateway log has the actual cost. The journal keeps the interrupted call's worst case as spent, so a resumed run's spend can exceed an uninterrupted run's. Spend across an interruption is tested against the worst case the ledger charges: `a_torn_reply_line_is_charged_worst_case_and_its_stage_is_asked_again_under_new_ids` and `a_torn_failed_transfer_is_charged_its_worst_case_which_is_a_lower_bound_for_a_charge_above_it` (`tests/build.rs`). For a torn Refused or Failed transfer whose charge is above its worst case, the run ledger is a lower bound; the gateway log is authoritative for spend and the cap (O72). The end-to-end test interrupts no call (O45). | `a_refused_missing_claim_call_stops_the_stage_and_a_resume_asks_again_to_the_same_network`, and the crash matrix of `tests/build.rs`. |
| O29 | Resume names the run. The store lists no runs, so an earlier run cannot be found from its build key. | Build's choice: `BuildInput::resume` (exposed by the CLI as `--resume RUN`) names the run, and its index must name the same build key. A fresh build allocates a new run. | `a_budget_stop_is_a_clean_report_and_the_build_resumes_without_repeating_a_call`. Refusing another build's run is not tested. |
| O30 | A call the port cannot price is journaled with a zero worst case and a `not_sent` transfer, and the stage stops. | Build's choice (section 2). | `a_call_the_port_cannot_price_is_not_sent_and_stops_the_stage`. |
| O31 | A reply's duplicate keys and nesting depth are not checked: the port hands over a parsed `serde_json::Value`, which has already dropped duplicate keys. | Open, and a port change. `ModelReply` must carry the reply text as received, and orchestration parses that text with a strict pass in `validate/` that refuses duplicate keys and nesting over 128. Contracts' strict parser is private to `Record::from_json`, so it cannot be reused for an arbitrary reply. Not made here. | None until the port carries the text. |
| O32 | A reply that names another call fails the build with an invariant error, rather than stopping the stage as a refused call does. | Build's choice: the echo is the adapter contract, and a mismatch means the adapter is broken. The rule for a refused whole reply was stated for the repaired reply; this case was not, so the owner should confirm. | `a_reply_that_names_another_call_fails_the_build`. |
| O33 | A kill between the allocation of a check's result identifier and the append of its begun entry leaves that identifier unused, so the resumed network's identifier numbering can differ. | Accepted window. Closing it needs the allocation and the begun entry to be one write. | None. |
| O10 | Traces cannot express every obligation. | List as `ObligationWithoutCheck`. | None. |
| O11 | `Timestamp` is defined in this crate because contracts has no timestamp type. | Keep it here. Move it to contracts only through the serialized contracts lane. | None. |
| O12 | The planned exit codes and the use of 1 for "cannot run". | Decided, not open: section 7 (O67). | None: the CLI uses these codes. |
| O13 | Assumptions A1 to A5 above. | Unverified. | Each is marked where it is used. |
| O14 | S5: a failing body on an inferred claim is not written (V2-004). Should it instead be reported as a finding? | Not written, as section 2 says. Open. | Hand-written inferred claim with a failing body. |
| O15 | The workspace allows `unused_workspace_dependencies` while `hypertrial-decision` has no user. | Allowed, with a comment. Remove the allow when every declared dependency has a user. | `cargo build` without the allow, after the decision crate is wired. |
| O16 | `Store::open` checks the counters from the network manifests and the run directory names. Objects are not read. | Built: one read per network manifest, no object read. A counter behind an object that no manifest names is found by `verify` only. | `a_writer_refuses_a_counter_below_an_id_issued_in_a_manifest`. |
| O17 | `ModelCallError::BudgetStop` carries no call. | Built. The journal's `not_sent` transfer takes its call from the request, and the spec's rule is that only errors that report a charge echo the call. | None. |
| O18 | The gateway has no public worst-case method. The adapter must delegate to the model crate's reservation (D5). | Not built. `Gateway::call` computes the figure privately. A model-crate change adds a public method, and it is out of this slice. | Once the method exists: `worst_case` equals the amount `Budget::reserve` takes for the same request. |
| O19 | Where a run manifest lives. | Built: `logs/`, named by the run's `complete` entry (section 1, Run manifest). The manifest holds the facts the build receives, and no budget cap or engine commit (O56). | `a_completed_build_writes_a_run_manifest_that_verifies`, `a_completed_run_whose_manifest_is_removed_is_a_fault`, `a_completed_entry_with_no_manifest_is_a_fault`, `a_manifest_whose_spend_is_not_the_journal_sum_is_a_fault`, `a_crash_before_the_complete_entry_resumes_to_a_complete_run_with_its_manifest`, `a_stopped_build_writes_no_manifest`. |
| O20 | The counter refusal is a typed error. | Built: `Error::CounterBehind { kind, counter, issued }` in `lib.rs`, the one enum change this slice makes. A `runs/` entry that cannot be a run is `Corrupt` on that entry. | `a_writer_refuses_a_counter_below_an_id_issued_in_a_manifest`, `a_file_or_symbolic_link_named_like_a_run_is_its_own_fault_not_a_counter_fault`. |
| O21 | `Store::run_dir` returns `Result<RunDir, Error>`, and `RunDir` borrows the store. The brief's `journal()` is replaced by `append_journal` and `journal_entries`. `Journal` is not public. | Built. A bare `Journal` could be written without the store's lock, so every write goes through `RunDir`, which requires the exclusive lock. | `writes_need_the_exclusive_lock`. |
| O22 | What the store checks in `index.jsonl`. | Built: the size limit, UTF-8, non-empty lines with no line break or carriage return, the line limit, and a torn last line as a notice. Each line is a JSON object that the rules a resume reads admit (`IndexRules`, shared by `verify` and `build --resume`, O71). Replies and stage records are opaque, except that the store reads the `kind`, `log` and `manifest` fields of the lines it recognises, best effort (O63). | `index_lines_round_trip_in_order`, `a_torn_index_line_is_a_notice_...`. |
| O23 | A run directory name counts as an issued identifier. | Built. A loop allocates `run-NNNN` from the counter before it calls `run_dir`, so a run directory with no allocation is a counter fault. | `a_writer_refuses_a_counter_below_a_run_directory_name`, and the CLI test `verify_faults_a_run_counter_below_its_run_directory`. |
| O24 | A cited source is gone, or its cited lines are not in the new file. Decision has no hold for a missing source, so its claims are judged on their checks and can corroborate. | Built as decision returns it: the claims are judged like any other, and `missing_sources` lists them with the claims that cite them. The loop does not invent a hold. | The tests `deleted_cited_document_is_listed_and_decision_decides_its_claim` and `cited_lines_missing_from_the_new_file_are_listed`. Owner: whether decision should hold a claim whose cited source is missing; that needs a hold kind in decision.
| O26 | Correspondence. `counts_as_evidence` does not read correspondence, and decision's chain rule accepts a result whose correspondence is unknown. Contracts has no "inconclusive" run outcome. | Follows decision's rule. | Owner: whether correspondence must be tested or proved for a result to count. The decision crate decides. |
| O34 | Search cap. A plan over the stub-run cap: does the search run part of it? | Adopted: the search is skipped whole and reported with its planned count and its cap. No partial search. | `a_search_over_its_cap_is_skipped_and_says_how_many_runs_it_would_make`. |
| O35 | A store-side engine report, made from a revision. | Built: `report::stored_report`. A build's report is read back from its run's manifest and stage logs. A check's or a revise's report is the stored report its head names (O59, O64), which is checked against the head's network and revision before it is returned. A no-op returns its own report, which is not stored: `stored_report` then returns the head's stored report (the check's), and the end-to-end test asserts that. Fields outside the engine report are not reconstructed (O60). | `the_stored_report_of_a_completed_build_is_the_engine_report_the_build_returned`, `the_stored_report_of_a_check_and_of_a_revise_is_the_report_each_returned`, `a_deleted_report_is_a_fault_and_has_no_stored_report`, `an_edited_report_is_a_fault_and_stored_report_refuses_it`, `end_to_end_the_sequence_matches_its_golden_reports_and_is_byte_identical_from_scratch`. |
| O36 | Sources Disagree: the product text names "a Sources Disagree finding naming both documents" (`docs/v2-prototype.md`, line 115), and section 4 names `suspected[]`. | Built as `suspected[]`, naming both sources, because decision has no finding kind (O3), and orchestration does not mint verdicts. Owner decides: either decision gains a finding kind, or the product text is amended. | `two_stated_claims_citing_different_documents_are_judged_as_sources_disagree`. |
| O37 | `decision::judge_search` takes a `CheckResult`, but a stubbed run reports a `StubOutcome`. | Not called by the build. Orchestration makes the verdicts from the stub outcome and the normal result (O1). Wanted from decision, not done here: a stub-typed input to `judge_search`, so the verdict rule lives in one place. | `the_search_judges_each_kind_against_its_subject_and_raises_the_stated_survivor`. |
| O38 | Adapters must implement `CheckRunner::run_stub`. | Built with a default that refuses every stub with an ordinary error, so that stub is inconclusive and the search does not fail. An adapter opts in. The adapters crate is not edited here. | None in this crate. |
| O39 | A check whose normal result is not a counting pass is not searched. | Built (O1). Every claim of every subject has a verdict per implementation. A claim whose check is not searched is inconclusive, and its entry says why (`normal_not_counting`, `not_searched` or `no_check`). An inconclusive verdict is not a gap; the Gaps bar reads it as not evaluated (section 4). | `a_failing_check_is_inconclusive_for_every_implementation_and_raises_no_gap`. |
| O40 | Scope of the rejected log. | Built for refusals the call layer makes: each refused item of a reply, and each reply refused as a whole. Engine refusals (an edge that closes a cycle, an inventory skip, a check that repeats an obligation) have no record: `record: None`. A reply refused as a whole after the repair stops the stage and is not written, because nothing journals it. The run manifest is not written (O19). | `a_refused_item_is_recorded_under_rejected_and_a_changed_record_is_a_fault`. |
| O41 | Resume trust boundary: what write access to the state directory can and cannot do. | Written in section 2. Completed stage logs are restored without re-derivation, errored checks are accepted from their begun entry, and stub lines are trusted. The defence is the state directory's file permissions. | `a_forged_index_line_naming_a_result_of_another_identifier_is_refused_with_its_line`; `a_forged_errored_line_without_its_begun_entry_is_refused_with_its_line`; `a_stub_line_with_an_unknown_outcome_is_refused_with_its_line`; `a_changed_search_object_is_a_fault_in_verify`. |
| O42 | An outage during revise, and the counter file. The store persists each identifier as it is allocated, so `ids.json` changes though no record, network or head is written. | Built as stated. An outage at the first check leaves every file but `ids.json` unchanged. An outage at a later check also leaves the logs of the checks that finished: they are content-addressed, and no result names them. `verify` reports each as `unreferenced log: no referenced result names it`, a notice and not a fault. A rerun commits, and it is not `already_applied`. An errored check's log is not stored (its reason says so), so a committed revise with an errored check gives no notice. Making the counter file identical would need its writes deferred to the commit, which is a store change. | `an_unavailable_runner_during_revise_commits_nothing_and_a_rerun_applies_the_change`; `an_unavailable_runner_at_a_later_check_during_revise_leaves_only_unreferenced_logs_and_a_rerun_applies_the_change`; `an_unavailable_runner_at_the_first_check_of_a_check_commits_nothing`; `an_unavailable_runner_at_a_later_check_leaves_only_unreferenced_logs_and_a_rerun_commits`. |
| O43 | `CheckInputs.subjects`, and whether `validate_against` should compare them. | Built: the build takes the subject of the claim a check discharges, and revise takes the subjects of its claims. `validate_against` does not compare them. | `each_check_is_run_with_the_subject_of_the_claim_it_discharges`; `each_check_of_a_revise_is_run_with_the_subject_it_is_about`. |
| O44 | An unavailable runner during the build: which records stay. | Built: the begun entry stays, so a resumed build runs the check again under the same identifiers. Nothing else is indexed for it, the run is not complete, and no head moves. | `an_unavailable_runner_at_the_first_or_last_check_stops_the_build_and_a_resume_reaches_the_same_network`. The build's middle check is not tested: the build fixture has two checks, so the first and last are the only ones. A middle stub run during the search is tested, by `an_unavailable_runner_during_the_search_stops_it_and_a_resume_reaches_the_same_search` (stub run 3 of 10). |
| O45 | Scope of the end-to-end test. | Built: `tests/end_to_end.rs` runs build, check, a no-op revise, an unrelated change, a defect and a removed subject, with golden reports under `tests/fixtures/end_to_end/golden/`. It reuses the build fixture target rather than a new `tiny_queue` (O61). The defect step's finding comes from the scripted runner (`Plan::FailBody`), which fails the enqueue body; the edit only removes the capacity guard. So the step shows that a failing check on a changed revision is one Behavior Changed finding and downgrades its claim. It does not measure whether a real check detects a real defect; the live run does. The test interrupts no call and no stage: it has no crash cases, so no crash is claimed for it. Goldens are written with `HYPERTRIAL_WRITE_GOLDEN=1`, and the test then fails until the variable is unset. | `end_to_end_the_sequence_matches_its_golden_reports_and_is_byte_identical_from_scratch`. |
| O46 | `--max-dollars` caps the cumulative spend recorded in the target's transfer log, not one invocation. | Decided in section 5, for the owner. Not enforced in this crate: the model crate's gateway owns the budget. | None in this crate. |
| O47 | Exit code 3 means any resumable stop, not only a budget stop. | Superseded by O67. Exit 3 is a model-side resumable stop, and exit 4 is an unavailable runner. | None. |
| O48 | `--no-search` skips S7 and S8 and nothing else. | Adopted (owner's decision). S8's listing of stated claims that derive no obligation is part of S8, so it is skipped too, and S9 runs. The build reports each stage's status (section 4). | `no_search_skips_the_search_and_the_missing_claims_and_still_runs_sources_disagree`. |
| O49 | A build of a revision that already has a head. | Refused with `BuildError::HeadMoved` before a run is allocated, so the whole store is byte-identical: `ids.json` and the run directories included. Two resumes are allowed. A resume of the run marked complete at the head writes nothing. A resume of a run that is not marked complete but whose Sources Disagree stage is logged replays without a call, and `commit` checks that the network it makes is the head: if it is, the complete entry is written, which finishes the run at the head (a crash between the head's move and the complete entry is recovered this way); if not, `HeadMoved` is returned. In that second case the replay can store records that a crash had not yet stored, so a refused resume can write those records; the head does not move. A fresh build numbers its identifiers after the earlier run's, so its network differs from the head's even when the content is the same. A head that appears while the build runs is refused at commit, and the build's own records then remain. The owner decides whether a rebuild should replace the head. | `a_fresh_build_over_a_head_is_refused_and_the_head_stays`; `a_resumed_run_that_makes_another_network_than_the_head_is_refused_and_moves_nothing`; `a_completed_run_resumed_runs_and_writes_nothing`; `a_run_stopped_after_its_head_moved_finishes_at_the_head_on_resume`; `a_run_stopped_after_its_head_moved_is_refused_when_the_head_names_another_network`. |
| O50 | A refused stub and a runner error share one reason. | `CheckRunError` carries no kind beyond `unavailable`, so both read `runner_error`. Splitting them needs a kind on the port. | None. |
| O51 | Subjects are enforced by the engine, not trusted to the runner. | A passing or failing result counts only if its coverage reached one of the check's subjects. An outcome that reached none is refused: the build refuses the check, and revise stops with `ReviseError::Outcome`. An empty subject list refuses every verdict. | `a_runner_that_reaches_none_of_the_subjects_corroborates_nothing`; `a_verdict_that_reached_none_of_its_subjects_is_refused_and_nothing_is_committed`; `a_passing_outcome_that_reached_none_of_the_subjects_is_refused`. |
| O52 | The search setting is fixed by the run. | The run's first line records `off` or `on:<cap>`. A resume with another setting is refused with `BuildError::Input` before anything is written, so a run cannot report a skipped search beside gaps from an earlier invocation. `claims.refused` counts the missing-claim refusals too. | `a_resume_with_another_search_setting_is_refused_and_writes_nothing`; `a_missing_claim_about_another_subject_is_refused_and_the_repair_is_accepted`. |
| O53 | A reply indexed before its transfer is written. | A kill between the two leaves an intent with no transfer. A resume settles the replayed reply once, at the cost its log records, and not at the worst case. | `a_reply_whose_transfer_was_not_written_is_charged_once_at_its_recorded_cost_on_resume`. |
| O54 | A claim that cites one source twice. | Its citations are one edge per source. A stage whose records repeat an identifier is refused before it is indexed (`State::check_written`), so such a stage cannot wedge a resume. | `a_claim_that_cites_one_source_twice_is_built_and_resumes_to_the_same_network`. |
| O55 | Two claims citing two line ranges of one file. | Not a Sources Disagree pair: the pair is skipped with no call, so no item names one file twice. | `two_stated_claims_citing_one_file_are_not_sent_to_sources_disagree`. |
| O56 | The run manifest holds no budget cap and no engine commit. | Built as stated. The build receives neither: the cap is the model crate's reservation and the CLI's `--max-dollars`, and the build has no commit identifier. Adding either needs a `BuildInput` field, which the CLI is written against. For the owner: whether the manifest carries them, and how the CLI supplies them. The manifest's own status and spend are recorded. | `a_completed_build_writes_a_run_manifest_that_verifies`. |
| O57 | The Gaps bar, read strictly. **For the owner.** | Adopted in `bars::gaps`: a verdict that is not `fails` or `survives` is not evaluated, which includes `inconclusive` and `no_obligation`. A search that did not run evaluates nothing. The bar needs every verdict evaluated, so one that is not evaluated fails it. The alternative reads the bar as counting only the verdicts it names. | `a_search_that_ran_counts_fails_and_survives_and_leaves_the_rest_not_evaluated`, `a_search_that_did_not_run_evaluates_nothing`. |
| O58 | The Sources Disagree bar, read strictly. **For the owner.** | Adopted in `bars::names_both_sources`: a suspected item must name exactly the two documents, not merely include them, and a request for one document (or for (A, A)) matches nothing. The alternative accepts a third source. The identity quantity is read the same way: a base with no claims is vacuous, and `IdentityCount::carries_all` is false then, so a caller must check `previous` before it passes the no-op bar. | `sources_disagree_names_both_documents_only_when_they_are_exactly_the_sources`, `one_document_does_not_match_a_pair_of_the_same_name`, `an_empty_base_passes_no_identity_bar`. |
| O59 | Engine reports of `check` and `revise` are stored, not reconstructed. **For the owner.** | Built. Their findings, identity and gaps need the changed snapshot, which the store does not hold, so each report is stored under `reports/`, named by its own digest, and the head names that digest (O64). The alternative is to keep each snapshot, which is larger. | `the_stored_report_of_a_check_and_of_a_revise_is_the_report_each_returned`, `a_report_filed_under_another_revision_or_network_is_a_fault`. |
| O60 | The scope of the store-side report. | The engine report only. The build's other fields (claim and check counts, refused items, held claims, sources-disagree inputs, the reason a build stopped, which the stored report does not carry) are outside the engine report, and are neither reconstructed nor returned. The run manifest stores the spend and the call counts, which `stored_report` does not return. A no-op revise writes nothing, so its returned report is not stored: the report of its head is the one already stored, and the end-to-end test asserts that nothing changed. | `the_stored_report_of_a_completed_build_is_the_engine_report_the_build_returned`. |
| O61 | The end-to-end fixture. **For the owner.** | The build fixture target is reused, not a new `tiny_queue`: the scripted replies quote its lines, so a new target would need new scripts. Its scripted replies and check runner are copied into `tests/end_to_end.rs`, not shared with `tests/build.rs`. The alternative is a shared `tests/common` module, which edits `tests/build.rs`. Golden files are regenerated on purpose with `HYPERTRIAL_WRITE_GOLDEN=1 cargo test --test end_to_end`: the run writes every golden and then fails by design, because the test's end asserts the variable is unset. Unset it and run again to compare; review a regeneration as a diff of the golden files. | `end_to_end_the_sequence_matches_its_golden_reports_and_is_byte_identical_from_scratch`. |
| O62 | When records are stored. | Decided. A check's records are stored when the check completes, and its check line names them, so a resume does not run the check again and an outage leaves no unreferenced record. The network's records are stored at commit. A revise stores its records at commit. An earlier wording said every record was stored at commit; that was false. | `a_clean_build_has_no_notices_and_an_orphaned_log_or_object_is_one`, `an_outage_after_one_completed_check_leaves_no_notices`, `a_completed_build_with_a_refused_check_has_no_notices`. |
| O63 | What `verify` reads in a run's index. | The store reads each index line with the rules a resume reads (O22, O71), and the `log`, `outcome`, `records`, `manifest` and `network` fields it references (O22). It recognises as referenced the logs of replies and stages, the logs and outcomes of checks, the records a check names, and the run manifest. It faults a named log, outcome or record that is not stored, a complete entry whose network or manifest is not stored, and a manifest that names another run or network or has a spend other than the journal's, or another revision than its network's (O71), and the index faults of O71. A journal does not name logs, so none is recognised from it. | The tests named under O19. |
| O64 | A stored report is bound to its head by the head's file, and editing both files together is not detected. **For the owner.** | Built. A HEAD is one line: the network digest and, for a check or a revise, the digest of its report. The report and the head move in one atomic write, after the report is checked against the network and revision. `verify` and `stored_report` check the digest, the binding and the absence of a run. Editing a report alone, or a HEAD alone, is a fault or a notice. Editing both consistently is not detected, because the store has no signatures; the owner decides whether that is acceptable. A HEAD with no report is legitimate only for a build, and a build's network has no `previous`. | `a_deleted_report_is_a_fault_and_has_no_stored_report`, `an_edited_report_is_a_fault_and_stored_report_refuses_it`, `a_report_filed_under_another_revision_or_network_is_a_fault`, `a_head_that_a_check_made_with_no_report_is_a_fault`, `a_report_left_by_a_crash_before_its_head_moved_is_a_notice`, `an_edit_of_a_report_and_its_head_together_is_not_detected`. |
| O65 | The `previous` of a check's network. **Decided, follows the spec's head rule.** | A check names the network it re-checked as `previous`, at the same revision. Before, it kept the old network's `previous`, which is null for a build's first network: the check then named nothing. The revise path that finds a revision already applied now follows the same-revision links to the base (`revise::base_of`). A check's network is therefore never a build's network, which is what the missing-report rule needs. | `a_check_names_the_network_it_re_checked_as_its_previous`, `a_repeated_revise_after_a_check_of_the_revised_revision_is_already_applied`. |
| O66 | Environment of a resumed run. **For the owner.** | Built. The `run` line records the harness digest and the image; the manifest copies them. A resume under another environment is refused at the first check or stub run, before that run begins, with `BuildError::ResumeEnvironment`, so one run's results are made under one environment. A resume that only replays and finishes runs no check and is not refused; its manifest keeps the recorded environment. A refused resume stays resumable under the recorded environment; its pending model stages before the refused check are charged and journaled first. A run whose `run` line records no environment is refused at the start of the resume, before any call, check or write, with `BuildError::LegacyRun` (not supported; a fresh build of a revision that already has a head is refused (`HeadMoved`)). | `the_run_records_its_environment_and_a_resume_under_another_is_refused`; `a_run_that_records_no_environment_is_refused_at_the_start_of_resume_and_writes_nothing`. |
| O67 | Exit codes. | Decided (section 7): 0 success, 1 cannot run (including a build over an existing head), 2 usage, 3 a model-side resumable stop, 4 an unavailable runner (resumable), 5 an invalid store for every command. The CLI uses these codes. | None. |
| O68 | A build's network with no completed run. **For the owner.** | Not reported as such. A build moves HEAD before its run's `complete` entry, so a crash between them leaves a HEAD whose run has no complete entry. A resume that has an environment completes it. A run that records no environment is refused at the start of its resume (`BuildError::LegacyRun`), so nothing finishes it and a fresh build over the head is refused as `HeadMoved`; such runs are not supported. `verify` reports nothing for that HEAD or its run. Anything the run wrote that nothing names (a check's records written before its index line, for example) is an `unreferenced object` or `unreferenced log` notice, and the notice does not name the cause. HEAD does not name its run, so `verify` cannot tell this crash from a run deleted after a commit. Linking HEAD to its run would let `verify` tell them apart; the owner decides whether that is worth a HEAD format change. | `a_crash_before_the_complete_entry_resumes_to_a_complete_run_with_its_manifest`; `a_run_that_records_no_environment_is_refused_at_the_start_of_resume_and_writes_nothing`. |
| O69 | `report` exit codes: exit 1 for no report yet and for cannot-run errors (I/O, encode, no store, a store held by a writer, a non-empty `--revision` that is malformed); exit 5 for a store fault on its path. **For the owner.** | Decided. Exit 1 (cannot run) is for a revision with no report yet: it has no head, or its head is a build's whose run has not completed. A build that has not completed can complete on a resume. A torn complete entry is repaired by the resume that finishes its run (O71), and until then `report` gives exit 1 (not completed). Exit 1 also covers I/O and encode errors (`Error::Io`, `Error::Encode`), and the absent and held store, as the store's other states that cannot run. Exit 5 is for a corrupt, missing or mismatched file on the path `report` reads (`Error::Corrupt` or `Error::Missing`, which `store_failure` maps to 5): a head that names a network that is missing or of another revision (the head's network is loaded in full first, whichever loop made the head), a head whose stored report is missing, a head with no report that a check or a revise made, a record or log a build's report needs that is missing, a run manifest that names another revision, network or run, the complete entry that names the head's network with no manifest digest, and a stage log or run manifest that does not parse or does not hold what the report needs. For a head that a build made (one with no stored report), the index is read in run order, in full, up to and including the run whose complete entry names the head's network (all runs if none does); a fault in any run it reads is exit 5, such as a line that is not a JSON object, and in the head's run a stage named twice, or a stage line that names no stage or no log, is exit 5 too. A torn last line is skipped, as `verify` skips it, so a store that `verify` passes can be refused by `report`. The errors for a stage log and for the run's index name their file. The error is typed (`Error::NoReport`) and its message names the revision and the reason. A non-empty `--revision` that is not 40 or 64 lowercase hexadecimal digits is also exit 1, as `check` and `build` give it, because `report` applies the rule `pin` applies (`Revision::new`). An empty `--revision` is a missing value and is exit 2, as for every required flag. The parser checks only that each flag is given once, with a value. `report` opens the store read-only and creates no scratch directory. | `report_on_a_revision_with_no_report_exits_1_and_names_the_reason_until_the_build_is_resumed`; `a_build_head_whose_run_has_no_complete_entry_exits_1`; `a_head_that_names_a_report_which_is_not_stored_exits_5`; `a_complete_entry_with_no_manifest_digest_exits_5`; `a_run_manifest_that_names_another_revision_exits_5`; `a_run_manifest_that_names_another_network_exits_5`; `a_run_manifest_that_names_another_run_exits_5`; `a_stage_line_that_names_no_stage_exits_5_and_names_the_index`; `a_run_index_line_that_is_not_an_object_exits_5_and_names_the_index`; `a_stage_named_twice_in_the_run_index_exits_5`; `a_torn_index_in_an_earlier_run_does_not_hide_the_report`; `a_torn_complete_entry_after_the_head_moved_exits_1_and_changes_nothing`; `a_non_object_line_in_an_earlier_runs_index_exits_5_and_names_it`; `a_head_whose_network_is_missing_exits_5`; `a_head_that_names_the_network_of_another_revision_exits_5`; `a_stage_log_that_does_not_parse_exits_5_and_names_its_file`; `a_stage_line_that_names_no_log_exits_5_and_names_the_index`; `a_tampered_stored_report_exits_5_and_prints_nothing`; `report_on_no_store_or_on_a_store_held_by_a_writer_exits_1_and_writes_nothing`; `report_writes_nothing_and_creates_no_scratch_directory`. |
| O70 | `check` prints the engine report, and its fields move into it. **For the owner.** | Decided. `check`'s stdout carries `report`, the engine report (`hypertrial-engine-report/1`) that the check stores, and keeps beside it `check_runs`, `check_errors`, `corroborated`, `downgraded`, `missing_sources` and `faults`. Its `revision`, `network`, `spent_usd` and `gaps` moved into `report`. This changes the shape of `check` under `hypertrial-cli/1`, a breaking change. The format name is kept: the envelope (`format` and `command`) is the same for every command, the objects of `build`, `revise` and `verify` are unchanged, and no consumer of the format exists yet (the evaluation driver is not written), so there is no reader to version against. A new name would also suggest the other commands changed. The owner may prefer `hypertrial-cli/2` before a consumer is written. | `a_build_stops_at_the_budget_and_resumes_then_check_and_verify_pass` (checks that `check` holds `report.revision`, and that no top-level `revision` remains); `report_prints_the_engine_report_that_a_build_a_check_and_a_revise_each_printed` (the check's `report`, byte for byte). |
| O71 | A torn last line of a run's index or journal, and the index lines `verify` and `build --resume` refuse. **For the owner.** | Decided. Before this decision `build --resume` refused a torn run index with exit 5. Now a resume reads its index and journal as if the torn last line were absent, and the next append to that file removes it (`prepare_append`). The removal is recorded on the store and reported as a notice: the build reports it (`BuildReport::notices`), and the CLI prints it on stderr as `notice build <path>: <reason>`. On exit 0 and 3 it is in the build's stdout object too, as `notices` (`{path, reason}`); on exit 4, 1 and 5 it is on stderr after the error line when the build repaired its run before it failed. A line without its newline is not an entry, even when its JSON is complete. A resume that appends nothing leaves the tear in place, and `verify` notices it. A torn journal tail is safe to resume past. A torn intent is not an entry: the intent is journaled before its call is sent, so nothing was sent under it and nothing is charged for it, and the call's number is reused. A torn transfer leaves its intent unsettled: the ledger charges that intent its worst case until a transfer settles it, and a replayed reply settles it at the cost its reply log records (O53), for a torn Replied transfer that is exact. For a torn Refused or Failed transfer the real charge can be above the worst case, so the run ledger is a lower bound there (O72); the gateway transfer log is authoritative for spend and the cap. A call whose reply line was torn is an interrupted call: it is charged its worst case, its paid reply is discarded and bought again (the orchestration ledger bills the worst case, and the gateway log has the actual cost), and its stage is asked again under new identifiers (O28). A run whose index has no complete line and whose journal is empty recorded no call, so `build --resume` refuses it with `BuildError::Unstarted` (exit 1), and a new build starts over the revision. With journal entries it is exit 5 (`Corrupt`). An index with complete lines and no run line is a store fault (exit 5). `verify` faults what `build --resume` refuses of the index: a line that is not a JSON object, an unknown kind, a field missing or of the wrong type, a repeated run, stage, check, reply or stub, a check begun twice, a second `complete` entry, an index with entries and no run line, and a run line that names another run than its directory. Both read the same rules (`IndexRules`), so `verify` passing means every complete line is one the resume admits. `verify` also faults a run manifest whose revision differs from its network's stored revision; the resume never reads the manifest, so that fault is verify-only. A resume can still refuse a run for a reason that is not a line shape: a run with no environment (`LegacyRun`), or an index with no complete line over an empty journal (`Unstarted`; a torn first line is a notice in `verify`); over a journal with entries it is exit 5 (`Corrupt`). `build --resume` refuses an index line that is not a JSON object, or that its reader cannot read, with exit 5 (`BuildError::Store`, `Error::Corrupt` at the index), and leaves the store unchanged apart from temp files its open sweeps. `report` reads more than `verify`: each stage's log, the stored search object and the run manifest's status keys (listed in the orchestration README). | `a_torn_last_line_of_the_index_is_removed_by_the_resume_and_reported`, `a_torn_complete_entry_is_removed_by_the_resume_that_finishes_its_run`, `a_torn_first_line_of_the_run_is_refused_by_the_resume_and_nothing_is_written`, `a_torn_intent_at_the_journal_tail_is_removed_by_the_resume_and_costs_nothing`, `a_torn_transfer_at_the_journal_tail_is_settled_at_the_recorded_cost_when_the_reply_is_replayed`, `a_torn_reply_line_is_charged_worst_case_and_its_stage_is_asked_again_under_new_ids`, `an_index_line_that_is_complete_but_not_json_is_a_store_fault_on_resume`, `a_torn_failed_transfer_is_charged_its_worst_case_which_is_a_lower_bound_for_a_charge_above_it`, `a_resume_that_appends_nothing_leaves_a_torn_tail_in_place_and_prints_no_notice`, `an_index_with_entries_and_no_run_line_is_a_store_fault_on_resume_not_an_unstarted_run`, `a_run_manifest_that_names_another_revision_than_its_networks_is_a_fault_in_verify` (`tests/build.rs`); `verify_faults_an_index_line_that_is_not_a_json_object`, `verify_faults_a_stage_named_twice_a_stage_with_no_name_and_a_stage_with_no_log`, `verify_faults_a_second_complete_entry`, `verify_faults_an_index_with_entries_and_no_run_line`, `verify_faults_four_index_lines_that_build_resume_would_refuse`, `build_resume_and_verify_refuse_the_same_index_lines`, `verify_faults_a_run_line_that_names_another_run_than_its_directory` (`tests/runs.rs`); the CLI tests `a_resume_removes_a_torn_last_line_of_the_index_and_says_so`, `a_resume_whose_index_has_a_complete_line_that_is_not_json_exits_5_and_writes_nothing`, `a_resume_whose_first_line_is_torn_exits_1_and_says_to_start_a_new_build`, `a_resume_that_loses_the_runner_after_a_repair_exits_4_and_prints_the_notice` and the `verify_faults_*` tests of `tests/e2e.rs`. |
| O72 | The spend of a torn Refused or Failed transfer, and the authority for spend and the cap. **For the owner.** | Open. The run ledger charges the intent of a torn Refused or Failed transfer its worst case when the run resumes. The real charge can be above that worst case (a bound violation, or a retried call answered with an error), so the run ledger is then a lower bound. The gateway transfer log, `state/transfer-logs/<target>.jsonl`, is authoritative for spend and for the cap. The cap holds except through a `BoundExceeded` reply, which is charged its actual
cost and can take spend past it; the budget then refuses later calls (the model README). The CLI never calls `Gateway::override_cap`: the cap is the current invocation's `--max-dollars`, so a resume with a larger value raises the cumulative cap, unless the log holds a `BoundExceeded` reply. After one, the budget stays exhausted in every later invocation, and only a cap override clears it, which the CLI never makes. The CLI enforces no phase cap: the operator or driver must pass a `--max-dollars` within it. Open decision: settle such intents from the gateway's outcome records at resume, so the run ledger matches the gateway. Not decided; the owner chooses. | `a_torn_failed_transfer_is_charged_its_worst_case_which_is_a_lower_bound_for_a_charge_above_it` (`tests/build.rs`). |
| O73 | How many obligations one `checks` call carries. | Owner-confirmed 2026-12-20. Superseded by O74: the `checks/5` version and the pin statements in this row are no longer current. `PROMPT_VERSION` is `checks/7`, re-pinned within the PR before release. The batching is section 2, checks batching. A code file's obligations are grouped by subject, in subject order and then obligation identifier order, and each subject's group is split into consecutive chunks of at most `CHECKS_PER_CALL` = 5, one call per chunk. Reason: one call for the 35 obligations of the waiting-queue smoke target was estimated at 12K to 17K output tokens, above `MAX_OUTPUT_TOKENS` = 8,192. That limit is an engine choice. The one live call was cut off at it and failed (the answer reached the output limit) after 59 s; an identical call had failed at about 61 s, possibly an idle cut. The reply size and the time are estimates, and the link from smaller replies to finishing sooner is a hypothesis. `MAX_OUTPUT_TOKENS`, the schema, the transport and the non-streaming call are unchanged. The instruction and schema do not depend on the count, so the instruction digest pin held (superseded by O74: the pin statement is no longer current; `PROMPT_VERSION` is `checks/7`, re-pinned within this PR before release); `PROMPT_VERSION` was `checks/5`, because each request's content changed (superseded by O74). Repair stays per group, and resume replays each indexed group at no charge. The alternatives were a larger `MAX_OUTPUT_TOKENS`, which the engine could set, and streaming, which is a transport change. The cost is one call more per group, and the file is sent once per group. `QueueFull`'s 8 obligations are not asked (O75, option (a)): its constructor comes from `Exception.__init__`, and no package class can be built on it, so under the strict subject rule no direct call reaches it (section 2, obligations no check can search (O75)). Superseded in its counts by O75 decision 12 (2026-12-20): the class `WaitingQueue`'s 7 obligations are no longer asked, so the fixture asks 20 in six calls (sizes 5, 1, 4, 4, 5, 1), and 15 are listed as not checkable; the text below is the grouping before that decision. The 35 obligations of the fixture leave 27 asked, in these groups, by subject: `WaitingQueue` (7) in 5 and 2, `WaitingQueue.__init__` (6) in 5 and 1, `dequeue` (4), `enqueue` (4), and `WaitingQueue.size` (6) in 5 and 1 (a property, asked). The sizes are 5, 2, 5, 1, 4, 4, 5, 1, in eight calls. No group is refused, so there is no repair call. The eight `QueueFull` obligations are listed as not checkable and stay unchecked. The test counts: 27 asked, 27 accepted, 27 discharged, 8 unchecked, 8 not checkable, and 18 attempted (4 non-check calls, 6 fidelity, 8 checks). A refused item in the `WaitingQueue.__init__` group of five (request 3) adds one repair: nine checks calls and 19 attempted. A stop before the third call and a resume ask `[5, 1, 4, 4, 5, 1]`, with two groups replayed. The malformed-repair halt ("the repaired reply is still malformed") is kept. It is reachable only on a model error: a reply that the schema and the stage's shape check both reject after the repair. A refused check is not a halt. Earlier sequences (35 asked, 12 calls, two repairs) are superseded. The tests read `ASKED_SIZES` (six entries, `[5, 1, 4, 4, 5, 1]`, after decision 12) and the `UNCALLABLE` subject list; the stop, resume and refusal expectations are derived from `ASKED_SIZES`. | `checks_are_asked_in_groups_of_at_most_five_per_subject` (fails on a one-call-per-file base; the fake model does not enforce `max_output_tokens`, so this test checks request content, not the reply limit); `a_stop_partway_through_the_checks_resumes_with_only_the_missing_groups`; `a_refused_item_in_one_group_repairs_that_group_only`; `a_malformed_repair_in_one_group_voids_that_group_and_a_resume_asks_it_again`; `a_budget_stop_on_a_checks_repair_replays_the_first_reply_and_asks_only_the_repair`. |
| O74 | The checks rules: the subject is compared by resolved definition, the static part of the harness contract is a stage refusal, every obligation is asked, and the engine refuses only what it is certain the harness would refuse or could not run (the principle of section 2). | Superseded in part by O77: the prompt states the dotted-name convention, and `PROMPT_VERSION` is `checks/8`. Superseded in part by O78: `PROMPT_VERSION` is `checks/9`. Superseded in part by O79: for a plain property subject, an observation that reads it counts for the subject rule, and a settled call of one is refused (O79, a named exception to the principle); the sentence above that a property call is left to the harness no longer holds for the subject rule. Owner-confirmed 2026-12-20, including the two stated exceptions: the subject rule (a check must call its subject directly; for the shape (1) subjects the engine skips under O75, only a settled direct call counts as reaching them, which the owner confirmed on 2026-12-20), and the S1 refusal of a claim whose subject is `DynamicModule` or `TooManyHops`. The shape (1) skip of O75 is part of the first exception, the strict subject rule, and is not an application of the principle. The shape (2) skip and the refusal of its checks are a decision under O75, which the principle does not cover (O75). The rules are section 2, checks and the package rule: the principle, the contract rules 1 to 4, the subject rule, one of the two stated exceptions to the principle, bases and members, instance attributes, and the not-checkable paragraph. Reason: the waiting-queue smoke build completed with no verdict. Of 65 candidate checks, 34 were refused by the subject rule: `WaitingQueue.enqueue`, a re-export, was compared as text with `queue.WaitingQueue.enqueue`, although the name resolves. Of the 31 accepted, 25 errored in the runner, and 6 passed. The 25 errored for contract violations the prompt did not state: a bare constructor (4), a method before any construction (5), the dunder `__len__` (5), an observation without `Class.` (8), and a property called as a method (3). The runner's errors are not repaired and the stage's refusals are, so the static rules refuse these before the runner sees them, and the repair round can fix them. The property case is not refused: a call of a property is left to the harness, which calls a callable value and leaves a non-callable one unattempted. Choices: the subject is compared by resolved definition, so a re-export and an inherited method count. Names resolve through the class's C3 order. A base is classified as object-constructed, certainly outside-constructed (a builtin exception, which settles only its constructor), a package class, or unsettled. Unsettled is accepted, never refused or dropped: an unknown base, an unknown decorator, a dynamic class, an alias bound by assignment, an ambiguous or repeated binding, a name a star import or `__getattr__` may bind, and a callable instance attribute. The skips of O75 (option (a)) are the only obligations left unasked: section 2, obligations no check can search (O75). A drop for a constructor from a builtin exception base is not certain by itself, since it must also test the package's constructibility and class-body aliases, so every obligation is asked unless O75 applies. A static analysis of the routes to a subject was rejected, since it cannot be certain in Python. The shape (1) skip is the strict subject rule's refusal, and the shape (2) skip is the name rule of O75: the strict rule applies to shape (1) only. A claim whose subject is `DynamicModule` or `TooManyHops` is still refused by the subject rule S1 when `build` parses it (`build/claims.rs` line 144); that refusal is kept, because S1 is a spec rule. In `revise` such a subject is an orphan, as section 2 describes. Decision 10 (O74), owner-decided 2026-12-20, which supersedes the earlier choice of no new variant: a carried claim whose subject is `DynamicModule` or `TooManyHops` at the new revision is an orphan with the additive reason `subject_ambiguous`, which names the cause (the module that may bind the name, or the re-export chain that is too long or cyclic). `subject_unresolved` stays for a real miss, such as a removed or renamed symbol. Build still refuses such a claim when it is parsed (`build/claims.rs` line 144), and that refusal is unchanged. The variant is additive: the existing reasons keep their serialized form, no migration is needed, and an old store reads unchanged. Star imports: a star import makes a name unsettled only when it comes after the name's last binding, a container that is unsettled that way leaves its members unsettled, and a module named by two files is ambiguous (`Ambiguous`, `SeveralFiles`) for every name under it, so the second file's star lines are not merged. This deviates from the brief, which asked for `DynamicModule`: the index already reports `Ambiguous` for those names, so no new rule is added (`tests/symbols.rs`, `a_module_named_by_two_files_leaves_its_names_uncertain`). Deliberate divergences from the harness, which the owner can overrule: rule 3 refuses an observation before its class is constructed; rule 4 refuses an observation of a method that no instance attribute can shadow. Known limits are those section 2 lists. The repository index's `Definition` gained `property`, `bases`, `instance_attributes`, `unknown_decorator` and `dynamic_attributes`, and the index gained `Unresolved::DynamicModule`. Prompt: `PROMPT_VERSION` is `checks/7`. checks/6 was never sent live or released. checks/7 changes the content of the repair request (the group labels), so the version is bumped; the instruction and the schema are unchanged, so the digest pin is unchanged. The digest is re-pinned whenever the instruction or schema changes. The prompt line that a property is never called is advice to the model, not an engine rule, so it is kept and no re-pin is needed. | `validate::contract` unit tests: classification of each base kind, the C3 order and the counterexample `D(B, C)`, a C3 failure, an unknown base before the defining class, a deep diamond ladder, an order cut at the depth limit and not remembered, a name bound by two imports, the echo cut at 256 bytes including a multi-byte text, a nested class that shadows an import of the same head, a re-export cycle (unsettled), and a star import in the package. `validate::traces::check_rule_tests`, one test per rule and per principle application: the ABC base, the subscripted package base, an unknown external base (not refused), an exception base's constructor (refused by the static rules), a method past an exception base (accepted, with its constructor refused), an unknown base of a package base (the inherited member unsettled), the diamond, an unknown decorator, a bare class with an unknown decorator, dynamic attributes, the receiver name, an assignment alias, a single-underscore call, a callable instance attribute, a property read and called (accepted), the subject reached only through a package function (refused, with the subject reason), and the subject rule through an inherited method. `a_constructor_from_a_builtin_exception_base_is_refused_by_the_static_rules` and `validate::traces::check_rule_tests::a_check_on_a_class_is_refused_as_not_checkable_before_the_static_rules`. The `validate::contract` predicate tests, from `a_non_public_last_name_is_unstubbable_and_a_public_method_is_asked` to `an_init_of_a_class_with_a_package_constructor_is_init`, including `a_module_level_init_is_unstubbable_and_a_package_constructor_is_init` and `the_public_name_rule_is_the_harness_pattern` (the rule against harness.py 65); and the build fixture tests `a_subject_no_check_can_search_is_not_asked_and_its_claim_cannot_be_searched` and `a_class_that_an_unknown_base_could_extend_is_skipped_as_a_class_and_its_members_are_asked`. Repository tests (`tests/symbols.rs`): a star import before or after a binding, a redefinition after a star import (settled), several star imports, a container that a star import may rebind, a re-export cycle and a chain longer than the hop limit (`TooManyHops`), and a chain within it (defined). `tests/build.rs`, the O73 grouping tests: 20 obligations asked in six calls, 15 not checkable (the 7 of `WaitingQueue` and the 8 of `QueueFull`), and the repairs of its groups (decision 12, O75). `validate::traces::strict_subject_tests` (a public alias of a shape (1) subject does not count, the same alias is accepted for a normal subject, an unsettled step does not excuse a builtin exception constructor, an unsettled step with symbols that reach a strict subject does not count, a private re-export is skipped by its own name, and the private class with a public subclass is skipped by its own name; `a_public_name_that_reaches_an_unstubbable_subject_is_refused_by_check_rules`; and `every_definition_of_the_fixture_is_skipped_or_asked_by_the_rule_the_stub_search_applies`), `a_repair_refusal_for_an_obligation_the_first_reply_accepted_is_not_recorded` and `a_repair_refusal_for_a_label_only_the_same_repair_accepts_is_recorded` (the repair's label rule). `each_prompt_is_pinned_to_its_version`; at the `checks/7` change, the seven goldens (the build golden and the six end-to-end goldens) changed only in their `network` digest, and no other field of any of them changed. This is historical: decision 12 (O75) changed the build and end-to-end goldens again. The cause is the checks prompt version: `checks/7` enters the digest through the provenance of the check and discharges records (`Provenance::Model`, `prompt_version`). With `checks/6` set temporarily, the network of `end_to_end/golden/build.json` returns to its digest at `8244315` (`95c3ae1d...`), and every other field of that golden matches. The experiment did not run `build/golden/engine_report.json`, whose network at `8244315` was `b7b2c3ab...`; its change is the same field-only change, with the same cause, but that is not separately checked. | Decision 10 (`subject_ambiguous`), tests: `revise::symbols` (`a_star_import_after_a_binding_makes_its_subject_ambiguous_with_the_module`, `a_re_export_cycle_makes_its_subject_ambiguous_as_too_many_hops`, `a_missing_subject_is_not_ambiguous`); `build::status` (`a_hold_names_an_ambiguous_subject_and_its_cause`, `a_miss_is_still_described_as_unresolved`); `tests/revise.rs` (`a_star_import_after_the_class_makes_its_claims_ambiguous_orphans_not_misses`, which checks the serialized `subject_ambiguous` kind and cause); `decision/tests/carry_over.rs` (`a_subject_the_index_cannot_settle_orphans_the_claim_with_its_cause`, `a_subject_whose_re_exports_are_too_long_orphans_the_claim_as_ambiguous`, `a_miss_is_unresolved_even_when_another_subject_is_ambiguous`); `decision/tests/status_orphans.rs` (`a_claim_resubjected_to_an_ambiguous_symbol_is_held_with_its_cause`). The revise-level test covers `DynamicModule` only: `TooManyHops` is covered at the index and decision levels, and its revise mapping and serialized kind by the unit tests `revise::tests::a_subject_too_many_hops_to_settle_is_a_subject_ambiguous_orphan_reason` and `revise::report::tests::too_many_hops_serializes_as_its_kind`, since a re-export cycle cannot be made in the fixture without replacing the class.
| O75 | Obligations that no check can search, so no survives or fails verdict. | Superseded in part by O77: `PROMPT_VERSION` is `checks/8`. Superseded in part by O78: `PROMPT_VERSION` is `checks/9`. Owner-confirmed 2026-12-20 for shape (1): option (a). The options: (a) report such a claim as unreachable without asking; (b) runner support, scoped to properties; (c) keep asking, at a call per group. Shape (2) is a decision under O75, owner-decided 2026-12-20 and outside the principle of section 2: it skips a subject, and the refusal of its checks, whose last name is not a public name (`PUBLIC_NAME`, harness.py 65, mirrored by `is_public_name`), because the search cannot stub it. `stub_owner` raises `Inapplicable` for such a name as the search writes it (`replace.symbol`, harness.py 572), so no survives or fails verdict is possible, and the skip loses none. No stub run happens for such a subject, since it has no accepted check. Its cost, decided by the owner, is that its claim gets no checks and is held back from corroboration (`decision/src/status.rs` lines 50-56, 68-70 and 364), and is never searched, even where the harness would run a check through a public alias. Shape (1) is the owner's strict rule: a class or method whose constructor comes from a builtin exception class, where `constructs_nothing` holds for the class and for every package class whose order contains it or an unknown base. Only a settled step counts as reaching it: a step whose symbols name the subject or one of its members (`names_subject`). A re-export settles and counts. Only a class-body alias, an instance attribute, an unknown decorator or another unsettled name is refused by the strict rule, and that is the cost of the skip. Shape (3), the `__init__` of a class whose constructor is the package's, is asked, since a check can call it, but its stub cannot be installed (`stub_owner`, harness.py 572), so its claim is reported `cannot_be_searched`. A claim whose obligations are all skipped or marked is inconclusive with the reason `cannot_be_searched` (`InconclusiveReason::CannotBeSearched`). It is written in the engine report (`search.outcomes[].reasons`, which `build` prints as JSON) and counted under its name in the bars (`bars.rs`). A claim with any other obligation keeps the existing reasons: a mixed claim shows `no_check` while one of its obligations is unchecked. The reason is additive under `hypertrial-engine-report/1`; the goldens record it. The check, defect, noop, orphan and unrelated end-to-end goldens list the two gaps below. Both build goldens (`end_to_end/golden/build.json` and `build/golden/engine_report.json`) do not list them: neither lists `UnreachedSymbol` or `ObligationWithoutCheck`. The two build goldens change in the same fields, and each change follows from the class group no longer being asked: (1) the `network` digest changes, since the network digest is the digest of a manifest that lists every record's identifier and digest (`build/status.rs` lines 49-69), and no check, result, discharge or evidence record is written for the class obligation; (2) `search.object` changes, since the object holds the stub trail and the search outcomes (`build/search.rs` lines 366-373); (3) the class claim `clm-0002` moves from `fails` (four outcomes, each naming the failing check `chk-0002`) and `held_by_gate` (one outcome) to `inconclusive`, with the reason `cannot_be_searched` and its obligation `obl-0003` unchecked. The old `fails` came from the scripted stub runner in the test, which does not model the harness refusal. The skip is what stops the class's check from being searched: a class the search would refuse, if it were asked, would still be handed to the harness, which reports `not_applicable` with no step run (harness.py 670-674; `host_harness.rs` 1603). The claim `clm-0001` is unchanged; (4) `search.status.runs` falls from 10 to 5. `planned_runs` (`build/search.rs` 295-303) counts each searched check of each corroborated subject once per stub kind, and `StubKind::ALL` has five kinds (`orchestration/src/ports.rs` 289). The class's check, `chk-0002`, is the one searched check that drops out, so 5 runs drop out; (5) `spent_usd` falls from 0.046 to 0.041, because the happy-path script makes one `checks` call fewer. `happy_checks` in `tests/build.rs` now scripts `[enqueue_reply()]` instead of `[capacity_reply(), enqueue_reply()]`, and `tests/end_to_end.rs` scripts one `checks` reply instead of two, each at 5,000 micro-dollars. The five other end-to-end goldens (check, defect, noop, orphan and unrelated) change only in their `network` digest and gain the two gaps. The not-checkable reason is not sent to a model, so `PROMPT_VERSION` does not change for it. A property is asked, since the harness calls a callable value only. Shapes (4) and (5), owner decision 12, owner-decided 2026-12-20: a class (`stub_owner` raises for a class in its module, harness.py 586, and for one in a class body, harness.py 604) and a function re-exported from another module (harness.py 588-592) are skipped when the index is certain (section 2, shapes (4) and (5)). A method of a class, a same-module function, and any subject the index cannot settle are asked, as before. The cost is the same as for shape (2): such a claim gets no checks, is held back from corroboration and is never searched, and no verdict is lost, since the stub search cannot give one. The orchestrator's reading of decision 12 ("certainly refuses"), dated 2026-12-21 and not confirmed by the owner: a class with an unknown decorator stays asked. The engine skips a class only when it is certain the harness refuses it, and an unknown decorator may return something other than the class at run time. A dataclass is the example: the engine has no decorator allowlist, so `@dataclass` is unknown, the class is asked, and its claim reports `not_applicable` after it is asked, since the stub cannot be installed. This under-skips, so it is never a wrong verdict; the only cost is spend. There is no decorator allowlist now. A later refinement may skip the decorators the engine can show return the class unchanged. The gaps below are by design, under O10 (traces cannot express every obligation, so a not-checkable obligation is listed as `ObligationWithoutCheck`): a class is never reported as reached by the harness, so an inventory class is listed as `UnreachedSymbol`, and `ObligationWithoutCheck` lists the class's not-checkable obligations. The gap code is unchanged. The waiting-queue fixture (`tests/fixtures/build`) now asks 20 of its 35 obligations, in six calls of sizes 5, 1, 4, 4, 5 and 1 (`WaitingQueue.__init__` 5 and 1, `dequeue` 4, `enqueue` 4, `WaitingQueue.size` 5 and 1): the 7 obligations of the class `WaitingQueue` are not checkable (shape (4)), and so are the 8 of `QueueFull` (shape (1)), 15 in all. The calls are 16 attempted (4 non-check, 6 fidelity, 6 checks), none a repair. Option (c) is rejected. Option (b), runner support for properties only, is a scoped follow-up, not started; `__init__`, dunders and exception constructors stay out of scope for it. `PROMPT_VERSION` is `checks/7`. Tested: `validate::contract` tests for the two shapes and shape (3) (`a_non_public_last_name_is_unstubbable_and_a_public_method_is_asked`, `the_name_the_search_stubs_decides_not_the_definition_it_resolves_to`, `a_class_body_alias_of_a_private_method_is_unstubbable_as_its_own_name`, `a_module_level_init_is_unstubbable_and_a_package_constructor_is_init`, `the_public_name_rule_is_the_harness_pattern`); `validate::traces::strict_subject_tests` (a public alias of a shape (1) subject does not count, an unsettled step with symbols that reach it does not count under the strict rule, a private re-export and a private class with a public subclass are skipped by their own name, a public name that reaches an unstubbable subject is refused by `check_rules`, and every definition of the fixture is skipped or asked as the rule says); `tests/build.rs`: `a_first_reply_refusal_the_repair_does_not_answer_is_recorded` and `a_first_reply_refusal_the_repair_refuses_again_is_recorded_once`, `checks_are_asked_in_groups_of_at_most_five_per_subject` (the eight `QueueFull` obligations are not asked), `a_subject_no_check_can_search_is_not_asked_and_its_claim_cannot_be_searched`, and `a_class_that_an_unknown_base_could_extend_is_skipped_as_a_class_and_its_members_are_asked`. Decision 12 (shapes (4) and (5)): `validate::contract` tests `a_class_is_skipped_as_a_class_and_its_method_is_not_skipped_by_that_rule`, `a_class_with_a_decorator_the_engine_does_not_know_is_asked`, `a_function_re_exported_from_another_module_is_skipped_when_the_index_is_certain`, `a_re_export_the_index_cannot_settle_is_asked`, `a_function_reached_through_a_module_alias_is_asked`, `a_same_module_function_is_asked`, and `an_unsearchable_reason_round_trips_through_the_journal_encoding` (the journal's `unsearchable` entries); `validate::traces` tests `check_rules_refuses_a_class_as_not_checkable_and_a_method_of_it_is_asked`, `check_rules_refuses_a_certain_cross_module_re_export_as_not_checkable`, `check_rules_does_not_refuse_an_uncertain_re_export_or_the_same_module_function_as_not_checkable`, and `a_check_on_a_class_is_refused_as_not_checkable_before_the_static_rules`; `tests/build.rs`, `an_inferred_claim_about_the_class_is_not_asked_so_its_failing_body_is_never_run`, and the grouping test above (20 asked, 15 not checkable). The verdict of a run is decided by `build::execute::decide` (tests `a_failing_body_on_an_inferred_claim_is_refused`, `a_failing_body_on_a_stated_claim_is_accepted_and_is_a_sources_disagree_input`, `a_passing_body_is_accepted_on_either_basis_and_is_not_a_disagreement_input`, `an_errored_body_is_not_decided`). |
| O76 | A failing body is disagreement evidence only when a mismatch is at or after the first step that entered a subject. The control keeps its own per-step rule. Found by reading `run_check`: the control had the entered-subject test and the body did not, so a body that failed at a step in other code was counted as the subject disagreeing with its claim. Round 1 applied the per-step test to the body too; that was wrong, because steps run in order in one process and a subject's bad state can show as a mismatch at a later step that enters no subject. | Owner-confirmed 2026-12-20 for the causal body rule. Two named predicates in `engine/crates/adapters/src/run.rs`, deliberately different. The control predicate `mismatch_entered_subject` is per step, and it is unchanged from main: a control must fail at the claim's own step, so a mismatch in setup or at another step does not count. The body predicate `body_mismatch_counts` is causal: it counts when some mismatched step is at or after the first step whose entered symbols include a subject. A body with no subject step, or with mismatches only before the first one, does not count. Limit, stated honestly: the harness report cannot tell a later mismatch caused by a bug in other code after the subject ran from one the subject caused, so that case is still attributed to the subject. Under the causal rule, a model-written body whose wrong expectation sits at a later step that enters no subject, after the subject ran, is counted as disagreement. Observation-only mismatches: the harness marks a step `mismatched` for an observation as for a call, so an observation is judged by the same rule on its step, and the body rule applies to it the same way. Consequence for a body that does not count: `run_check` returns `AdapterError::Incomplete` with role `body`, the same non-evidence treatment a control that fails outside every subject gets. Counter move, from main: a body that failed before any subject step had three outcomes, depending on the control and the claim. It was `checks.accepted` and listed in `sources_disagree_inputs` only when the control failed, the witness reached the subject, and the claim was stated (the accept branch of `judge` in `execute.rs`). It was `checks.refused_control` when the control passed. It was `checks.refused_inferred_failing` for an inferred claim. It is now `checks.errored` in every case: nothing is written, and it is listed in the rejected list under `checks-run` with the reason. No new counter or reason is added. A failing body on an inferred claim that meets the body rule is still refused and listed as `checks.refused_inferred_failing` (V2-004, open decision O14). Revise: the check has no result, so `run_of` gives `NotRun`, and the claim is an orphan with reason `NotRun`, observed, with the reason in `check_errors`. That matches the control treatment on main, so the claim is an orphan, not Inconclusive. Option A, a non-counting body flag through the contracts lane that keeps the claim Inconclusive, is a follow-up and is not done: `CheckResult` cannot say that the body does not count without falsifying its control or witness facts, and `RunOutcome` has no inconclusive value. Resume: a completed check keeps the rule it was judged under (the resume section). | `adapters/tests/fake_runs.rs`: `a_body_mismatch_after_a_subject_step_counts_across_steps`, `a_body_mismatch_before_the_first_subject_step_does_not_count`, `a_failed_body_whose_mismatch_entered_the_subject_counts_as_a_failed_result`, `a_failed_body_whose_mismatch_is_before_any_subject_step_is_an_error_with_role_body`, `a_failed_body_before_any_subject_step_is_an_error_even_when_the_control_passes`, `a_mismatched_step_at_a_subject_step_counts_whether_the_mismatch_is_a_call_or_an_observation`, `a_mismatched_step_before_any_subject_step_is_an_error_whether_the_mismatch_is_a_call_or_an_observation`, `a_control_with_a_later_mismatch_outside_the_subject_is_an_error_after_a_subject_step` (the per-step control rule; a causal control predicate fails it, checked by mutation), `a_control_outside_every_subject_is_reported_as_the_control_when_the_body_also_fails`. `adapters/tests/host_harness.rs` (the real harness through `run_check`): `a_body_mismatch_after_the_subject_step_counts_through_run_check`, `an_observation_only_mismatch_at_the_subject_step_counts_through_run_check`, `an_observation_only_mismatch_before_the_first_subject_step_is_an_error_with_role_body`, and `an_observation_only_mismatch_marks_its_step_mismatched_and_names_what_it_entered`. `orchestration/tests/build.rs`: `a_body_that_fails_before_any_subject_step_is_counted_as_errored_and_is_not_disagreement_input`. `orchestration/tests/revise.rs`: `a_counting_failed_body_is_behavior_changed` and `a_body_that_fails_before_any_subject_step_orphans_its_claim_as_a_control_outside_every_subject_does`. The orchestration tests script the check port; the adapter rule is tested in the adapters crate. |
| O77 | A bare `raises` name that the package defines is refused at the checks stage. | Superseded in part by O78: `PROMPT_VERSION` is `checks/9`. Decided 2026-12-21 for the smoke-run fix on this branch (the brief of that change; no owner confirmation is recorded in this file). The harness resolves a bare name as a builtin only (`harness.py` 444-453, `resolve_exception`), so a package exception written bare is unresolved: its step is unattempted and the run is an error (`harness.py` 819-822). The smoke run of 2026-12-21 had 14 checks errored, with bare `QueueFull` and `QueueEmpty` among the names written. The rule is item 6 of the section 2 contract rules, in `validate::contract::harness_contract_in`, which the body, the failing control and the witness each meet. It refuses a trace when a bare `raises` name resolves, through the package index (its defining module or a re-export in `__init__`), to a class of the package that is certainly an exception: defined in the package, with no unknown decorator, and an order that names a builtin exception with no base the engine cannot see into. The builtin bases are the 71 names pinned in `validate/contract.rs` (CPython 3.14 `builtins`, macOS). Round 3 widened the bases from the first fourteen names the engine knew to all 71, so a class on `TimeoutError` or another builtin exception now counts: its bare name is refused, and a construction of it is refused as `constructor_owned` refuses it (harness.py 363-372). Before the widening such a class had an unknown base, so it was accepted and its run errored. The refusal names every such step of the trace, in step order, with the defining-module path, `{package}.module.Name` (such as `waiting_queue.queue.QueueFull`), which the harness reads by dropping the leading package part (`locate`, `harness.py` 325-332). It is a stage refusal, so the repair round can fix it (O74). Accepted, and left to the harness: a bare name of a builtin exception, even where a package class has the same name, because the harness reads it as the builtin. The consequence: when the code raises the package class and the model writes the bare name, the harness compares the expectation with the builtin, so a mismatch at a subject step counts as disagreement input under O76, with no refusal and no repair. The list is pinned from CPython 3.14 `builtins`, and an incomplete list errs toward refusing for that shadowing case (a name it omits is refused when the package defines a class of that name) and toward accepting for the base case (a base it omits is an unknown base). Also accepted: a bare name that the package does not define, or that the engine cannot settle; a class that is not certainly an exception, including a class with an unknown base or an unknown decorator; and a class defined outside the package and re-exported into it. What remains, not refused by the stage: (a) a bare name of a class in a submodule that the package root does not re-export; (b) a name re-exported by a star import, which the index treats as dynamic; (c) a dotted name that resolves to nothing, or to a class that is not an exception; (d) a stored check is not re-validated: `revise`, and a resumed completed checks stage, run the checks as stored, so a check written before this rule keeps its bare name and errors in the runner; (e) a bare name that matches no package class and is not a builtin, which errors in the runner as before. The prompt (`prompt/checks.rs`) states the convention in one sentence, and `PROMPT_VERSION` moves from `checks/7` to `checks/8`; the digest pin in `PINNED_PROMPTS` (`tests/build.rs`) is re-pinned with it. The harness and its contract are unchanged. | Tests: `validate/traces.rs` `check_rule_tests`: a bare package class refused in each of the three traces, with every bare name of a trace listed in step order; dotted names, a bare builtin name and a bare name matching nothing accepted; a class re-exported by `__init__` written bare refused; a class on `TimeoutError` refused by its bare name and by a construction; a non-exception class, a class with an unknown base, a class with an unknown decorator, a bare builtin name shadowed by a package class, and a class re-exported from outside the package accepted. `tests/build.rs` `a_bare_package_exception_in_any_trace_of_a_check_is_repaired_at_the_checks_stage` drives each role through the checks stage and its repair, and asserts the repair instruction's trace name, reason and step number; `each_prompt_is_pinned_to_its_version` pins the prompt. |
| O78 | A failing control's disagreement must be at a step that enters the subject: a step whose call is the subject, or that reaches it through the code it calls, or, for a plain property subject, a step whose observation reads it. The checks prompt says so. | Orchestrator decision 2026-12-21. The prompt sentence restates the O76 control predicate; it is not an owner decision of its own, and no owner confirmation of the wording is recorded in this file. The predicate is `mismatch_entered_subject` (`engine/crates/adapters/src/run.rs`): a mismatched step counts when its `reached` symbols contain the subject exactly. `reached` is every package function frame the harness records during the step, at any depth (`Tracer`, harness.py), including a property's getter when an observation reads it. So "enters" is transitive: a step whose call reaches the subject through package code counts at run time. Why: the live smoke run of 2026-12-21 (store `smoke-2026-12-21c`) errored 7 of its 35 checks with "the control run did not finish with a verdict: its mismatch is at a step that entered no subject of the check". In each, the control's step that calls the subject matched the code, and the only mismatch was at a later step that calls another member, such as `dequeue` after `enqueue`. The checks prompt (`prompt/checks.rs`) said only that the failing control is "a different trace that the code must fail, with an expectation the code does not meet", and named no step. The change: the prompt states where the expectation must be, as the sentence above; a disagreement at any other step does not count, and the run then gives no verdict. The version: `PROMPT_VERSION` is `checks/9`, which names the text merged to main by this change, whose digest `PINNED_PROMPTS` (`tests/build.rs`) pins. An earlier wording of `checks/9` (digest `c5443241…`, in commit 7f33e00) was never merged to main, so it is not a released version. That it was never run live is the orchestrator's record of the smoke stores, not something this repository records. The text changed again under O79 and kept the version, and the pin test's comment states the exception that allows a re-pin before a version is merged. The end-to-end goldens (`tests/fixtures/end_to_end/golden/`) and the build golden (`tests/fixtures/build/golden/engine_report.json`) change only in their `network` digest when the version moves, because the network digest carries the prompt version. For the move to `checks/9`, the end-to-end goldens were regenerated with `HYPERTRIAL_WRITE_GOLDEN=1 cargo test --locked -p hypertrial-orchestration --test end_to_end` and each was diffed against the previous commit: the `network` field was removed from both sides with `sed -E 's/"network":"[0-9a-f]{64}"//'`, and the rest compared equal. The build golden has no write mode: its `network` was set to the digest the end-to-end build golden gained, and its test passes on the exact bytes. Limits. (a) Whether a control's expectation is met, and at which step a run diverges, is known only at run time, so no static refusal is possible. The prompt asks the model for the right step and does not make the engine enforce it, so a control that still diverges only off its subject errors in the runner, as before. (b) Attribution: a mismatch at a step that enters the subject counts even when the cause is the caller's own code, after the subject ran. The harness report cannot tell the two apart; this is the body rule's limit (`engine/crates/adapters/README.md`, "Limit"). (c) A class subject can never give a counting control: a class symbol is never in `reached`, because the Tracer records function frames only. Under O75 a class with an unknown decorator is still asked, so a check of it errors in the runner, and no static refusal is made for it. This is a known limit, and an owner decision on it is pending. Tests: `each_prompt_is_pinned_to_its_version` (`tests/build.rs`), and the golden tests in `tests/end_to_end.rs` and `tests/build.rs`. |
| O79 | For a property subject, an observation that reads it counts for the checks-stage subject rule, and a step that calls a plain property subject is refused. | The reading is owner-confirmed 2026-12-21 ("Reading it counts"). The call refusal and the cached-property reading are orchestrator decisions in review rounds 3 and 4; no owner confirmation of them is recorded in this file. Before this, the subject rule counted only operations (`calls` in `validate/traces.rs`). The harness reads a property as an attribute and never calls it, so a property could not pass the rule. Three obligations on `WaitingQueue.capacity` got no check in the smoke run; the smoke store was not inspected for this row, so the exact cause is the orchestrator's record. The subject paragraph (`prompt/checks.rs`) now says each trace calls the subject or a member of it, or, for a plain property, reads it in an observation, and that a call of a plain property is refused. The subject is one of three kinds, by the index (`observed_subject`, `validate/traces.rs`). (1) A plain property: a method marked as a property (`Definition.property`), not a `cached_property` (`Definition.cached_property`, set by `is_cached_property` in `repository/src/python.rs`), with no unknown decorator. An observation that resolves to it through the class's order (`resolve_observation_in`, `validate/contract.rs`, which includes a property a subclass inherits) is a settled read, and counts as a settled call would. (2) A cached property: a non-data descriptor, so an instance attribute of the same name shadows it, and its getter runs once per instance. An observation that resolves to it, or that the engine cannot settle, is an unsettled read: it counts unless the strict rule (O75) applies. The harness decides at run time, where a shadowed or repeated read errors. This is an accepted read under the principle, not a refusal. (3) Anything else, including a property with an unknown decorator that may replace it: never read. An observation of a method or of an instance attribute counts for no property subject. A step that calls a plain property subject is refused at the checks stage (`calls_property`), with the reason that the harness reads a property, so the step should be written as an observation. That refusal is a named exception to the principle (section 2): the harness calls a callable-valued property's value, which the engine does not check, so the refusal is stricter than the harness there. A call of a cached property is not refused, as before: the harness leaves it unattempted, and the static rule accepts it as before. A call of a plain property that is not the subject is not refused. A property chain does not fold a `cached_property` part into it (`cached_property` is not a chain part in `decorator_flags`), so a `@property` and a `@functools.cached_property` of one name are two definitions, each with its own flags. Limits, documented and not changed here: (a) decorator names are matched without binding: `property`, `setter`, `getter`, `deleter` and `cached_property` count by name, whether or not they are the builtin or `functools` object. An aliased import (`from functools import cached_property as cp`) is an unknown decorator, so it is not read; (b) an observation of a property whose value is callable is left unattempted (harness.py 439-440), and the engine does not check the value; (c) an unknown-decorator class counts any observation of it as unsettled, since a decorator may replace the class; (d) revise and a resumed completed checks stage run stored checks as stored, without re-validating them, so a check stored before this rule keeps its reading (as O77 (d)). Not run: the stub search over a property. It is not `cannot_be_searched`: `unsearchable` does not mark a property with a public name, so it is asked. `stub_owner` raises `Inapplicable` for a property, which is not a plain function (harness.py 604), so each stub verdict is `not_applicable` (`build/search.rs`), and the claim is inconclusive with that reason. This is read from the code. Goldens: they did not change in these rounds, because the version stayed `checks/9`. The build fixture's scripted check of `WaitingQueue.size` used the call form, which the refusal now repairs, so `subject_check` (`tests/build.rs`) reads it in an observation, and a build test checks the refusal, the repair and the acceptance. Tests: `validate/traces.rs` `check_rule_tests`: `a_property_subject_read_in_an_observation_counts_in_each_trace`, `a_property_subject_with_neither_a_call_nor_a_read_is_refused` (each trace in its own position), `a_method_subject_read_in_an_observation_is_not_a_call`, `a_call_of_a_plain_property_subject_is_refused_at_the_stage`, `a_call_of_a_plain_property_that_is_not_the_subject_is_not_refused`, `a_cached_property_subject_read_in_an_observation_is_accepted_as_an_unsettled_read`, `a_property_inherited_by_a_subclass_counts_when_it_is_observed_through_the_subclass`, `a_property_with_an_unknown_decorator_is_not_certain_so_its_observation_is_not_a_call`; `repository/tests/symbols.rs`: `a_cached_property_is_a_property`, `a_plain_property_is_a_property_but_not_a_cached_one`, `an_aliased_cached_property_is_not_certainly_a_property`, `a_cached_part_of_a_property_name_is_not_folded_into_the_property_chain`; `tests/build.rs`: `a_checks_reply_that_calls_a_plain_property_subject_is_refused_and_its_repair_reads_it`. |
| O80 | (Closed by O82.) The transfer log keeps the reply facts of every HTTP reply, refused or not: `provider_request_id`, `response_digest` and `response_bytes`. The raw reply body is not kept. The claims-inferred `minItems` finding (open). **For the owner.** | Built on `engine-refused-reply-trace` (not pushed); review rounds 1 to 3 are applied. Rule: on every outcome whose exchange read an HTTP reply (accepted, refused, truncated, malformed, a schema mismatch, a reply that names another model, a reply above its bound, a rejected status, a body cut short, a read that timed out after the headers, a body over the read limit), the attempt's outcome entry carries the request id the provider sent (absent when it sent none), the SHA-256 of the body bytes received, and their number. Nothing is kept when no HTTP reply arrived: a transport failure before a response, a lookup that fails or times out, a refused connection, an unreadable credential. A refused call (attempt 0) and a budget stop keep none. Route (compile-time): `Provider::exchange` returns `Result<Response, Box<Failure>>`. `Failure` has `error` and `reply: Option<ReplyFacts>` with no default, so a provider states what it read for every failure, and `Failure::without_reply` is the explicit "no HTTP reply". `Response` carries `response_digest` and `response_bytes`, which are not optional, so an accepted reply always has its facts. The box keeps the result under clippy's `result_large_err`. The earlier side channel (`Attempt::note_reply`) is removed. Identifiers: a request id is a `RequestId`, a newtype with a private field, made only by `RequestId::new`, which applies the identifier rule (`identifier`, in `provider.rs`). `Response.provider_request_id` and `ReplyFacts` use it, so the rule holds on every path, the accepted one included, and a request id that carries the key is logged as `invalid`. `ReplyFacts` has private fields and accessors. `ReplyFacts::new` computes the digest and length of a body the provider read (`reply::success` takes the facts and does not hash the body again). `ReplyFacts::of_response` takes the facts of an accepted `Response`. Provider-asserted (LOW-4, documented): on an accepted reply, `Response.response_digest` and `response_bytes` are stated by the provider, as its usage is, and the gateway records them as given. The Claude and fake providers compute them from the body they read. The trust is the provider's, as for usage. Schema: `TransferEntry.response_bytes` is the one new field, and `Response` gains the same field. It is optional in the log and omitted when absent, the additive rule `elapsed_ms` and `cause` already follow (no version bump; the records are unstable until the schema freeze after the Iceberg-Go replay, Phase 5 of [the plan](v2-plan.md) as replanned on 2026-12-22). A build from before this change refuses a line that holds it. Read rule (MEDIUM-2): `read_log` refuses a line with `response_bytes` and no `response_digest`. It accepts a line with a digest and no length, which is what `main` writes on every accepted and bound-exceeded outcome, so a store on `main` still resumes. It accepts a request id with or without a digest. Test: `a_line_written_before_the_length_existed_still_reads`, and `a_reply_length_needs_its_digest_but_a_digest_may_stand_alone`. Spend: unchanged. No charge reads these fields. Raw body: not kept. The transfer log is outside the store (`state/transfer-logs/<target>.jsonl`, `commands.rs`), and the store defines no place for bodies. The crate's contract is that the log holds no provider text, and `cause` is a fixed phrase. A refused body can carry the key in a form the scrub does not catch (the model README's "Logging" and "Request ids" limits), and it carries the model's text, which can echo repository content. The request id is the handle in the provider's console, and the digest and length tie the log to the bytes. Over the read limit: the read keeps the first 8 MiB and fails. The digest and length cover those bytes (`response_bytes` is 8 MiB), and the classification is unchanged (`malformed`, "the reply is larger than the limit"). The error message of a failed status is taken from the same bytes as the log. Limits: (a) a body that could not be read whole has a digest of the bytes received, so the whole body's length is unknown. (b) A timeout before any header gives no facts, which is correct: no HTTP reply arrived. (c) A `Failure` built with `reply: None` after a reply was read is a visible choice in review, not a silent default. Investigation (open item, not fixed): the smoke's claims-inferred call was refused as "the reply is shorter than the schema allows" with 44 output tokens. The claims-inferred schema is the shared `claims_schema` (`prompt/claims_stated.rs`). Its only `minItems` is `minItems: 1` on each claim's `citations`, since `claims` has none. So that refusal can only come from a claim with `citations: []`. The validator applies the same rule per claim (`build/claims.rs`, `check_item`: "the claim has no citation"), so the rejection matches the rule and is not a bug in `check_bounds`. A valid empty answer, `{"claims": []}`, is accepted. The problem is the scope. The gateway refuses the whole reply, so one uncited claim discards every sibling claim in that file's call. The refusal is malformed, so it is never retried. The validator's per-claim rejection (`claims[i]`) would have dropped only that claim. The API does not enforce `minItems` (the constraints are stripped from the request), and the instruction asks for "one or more passages" without saying what to do with a claim the model cannot cite. Not verified: the smoke's reply body (its store is not in this worktree), so the 44-token call is inferred from the schema and not read. Options for the owner: remove `minItems` from `citations`, so the validator's per-claim rule applies (a claims-stage prompt-schema change, so the version moves); or keep it and tell the model to omit a claim it cannot cite. | `tests/claude_wire.rs` (loopback stub): `an_accepted_reply_logs_its_request_id_digest_and_length`, `a_refused_reply_logs_...`, `a_truncated_reply_logs_...`, `a_malformed_reply_logs_...`, `a_reply_that_breaks_the_schema_logs_its_facts_but_not_its_text`, `an_error_status_reply_logs_...`, `every_status_the_provider_answers_with_logs_its_reply_facts`, `a_body_cut_short_logs_the_request_id_and_the_bytes_received`, `a_timeout_after_the_headers_logs_the_request_id_and_the_bytes_received`, `each_attempt_of_a_retried_call_logs_its_own_reply_facts`, `a_reply_over_its_bound_logs_its_reply_facts`, `a_body_over_the_read_limit_keeps_its_classification_and_the_bytes_up_to_the_limit`, `a_request_id_that_carries_the_key_is_logged_as_invalid_and_the_key_is_not_logged`, `a_transport_failure_with_no_response_logs_no_reply_facts`. `src/fake.rs`: `a_failure_after_an_http_reply_logs_the_reply_facts` (`Step::FailWithReply`, a status error and a refusal). `tests/gateway.rs`: `an_accepted_reply_from_a_provider_with_no_request_id_still_logs_its_digest_and_length` (`Canned`). `src/provider.rs`: `a_request_id_is_kept_only_when_it_is_plausible_and_free_of_the_key`, `reply_facts_take_the_digest_and_length_of_the_body_as_read`. `src/transfer.rs`: `an_outcome_round_trips_with_and_without_its_optional_fields`, `a_reply_length_needs_its_digest_but_a_digest_may_stand_alone`, `a_line_written_before_the_length_existed_still_reads`. The `minItems` finding: `prompt/claims_stated.rs` (`claims_schema`) and `build/claims.rs` (`check_item`) read as described. |
| O81 | Revise findings carry the claim sentence. | Decided 2026-12-22 (Phase 1 rerun). Each `behavior_changed` finding in the revise report gains two fields beside `claim` and `checks`, which keep their shape: `sentence`, the claim's sentence copied from the claim record of the base network (`claim.sentence()`, never re-rendered; a finding raised for an orphan names a base claim, so the base network covers both cases), and `obligations`, a list of strings aligned with `checks`, each the sentence of the obligation that check discharges, read through its `discharges` edge in the base network. The fields are additive under `hypertrial-engine-report/1` and `hypertrial-cli/1`; the network digest does not change, the stored report's digest does. Without them a blind adjudicator cannot match a finding to a defect (Phase 1 result, `docs/v2-prototype.md`). | The end-to-end `defect` golden records both fields; the revise tests and the `bars.rs` unit test that build `FindingEntry::BehaviorChanged` literals; a test that the sentence equals the stored claim's sentence byte for byte and that `obligations` lines up with `checks`. |
| O82 | Closes O80: an uncited claim is an item refusal, not a malformed reply. | Decided 2026-12-22 (Phase 1 rerun). The shared claims schema (`prompt/claims_stated.rs`, `claims_schema`) drops `minItems: 1` on `citations` and `minimum: 1` on a citation's `start` and `end`, so the gateway no longer refuses the whole reply; the claims validator (`build/claims.rs`, `check_item`, and `LineRange::new`) refuses the one claim. The rule that a claim cites a source is unchanged. The instructions of the three stages that use the schema (claims-stated, claims-inferred, missing-claim) gain one sentence: omit a claim you cannot cite. Their repair asks only for corrections (`Repair::RefusedClaims`, `prompt/mod.rs`). The repair request names each refused item by its label, which is a JSON array of its subject, condition and guarantee, and gives the reason. It asks for a corrected version of each refused claim, keeping its subject, condition and guarantee unless the reason says one of them is wrong or does not match, and it asks for no other claim. The engine does not enforce that last rule: a claim the repair adds that the first reply did not refuse is kept, so a repair that re-words an accepted claim keeps both claims. A whole reply refused (`reply`) names no claim, so its repair is the complete-answer request whatever the stage's repair; other stages keep the complete-answer repair of section 2. The kept claims are the first reply's accepted claims and the repair's accepted claims, deduplicated by claim key, so no accepted claim is dropped. Records in `rejected/` for a claims stage follow these rules. A refused claim under a position label (`claims[i]`) names no claim the model can identify, so it is recorded at once and is not sent for repair; with no other refused claim, no repair call is made. Otherwise the repair request names each refused claim once, by its label: refusals that share a label in one reply are one refusal, and the first gives the reason. A refused label the repair refuses again gets the repair's refusal, once. A refused label the repair does not accept (it omits the claim) gets the first-reply refusal. A refused claim that the repair re-words and refuses again under the new label gives two records: the old label with its first reason, and the new label with the repair's reason. A refused claim that the repair re-words and accepts gives one first-reply record and a kept claim: the record shows the original was refused, and the kept claim is its fix. A repair refusal under a label the first reply accepted is not recorded, since the accepted claim stands; any other repair refusal is recorded. A whole reply refusal is recorded when the repair yields no item at all. In a repair request a reason is one line, cut at 400 characters, and a label is kept whole. A rejected record's item is at most 512 bytes; a longer label is cut, and the cut is marked with the label's length. The prompt versions move to `claims-stated/2`, `claims-inferred/2` and `missing-claim/2`, and claim records carry the version in their provenance, so every golden with a claims stage changes its `network`. The schema sent on the wire does not change, since the gateway already strips these bounds; the instruction text does. | The prompt pins in `each_prompt_is_pinned_to_its_version`, which reaches all eight stages. Five cited claims and one uncited claim: the repair fixes the uncited claim, so six are kept and nothing is recorded (`a_fixed_claim_in_the_repair_is_kept_with_the_first_reply_and_writes_no_record`); the repair omits it, so five are kept and one first-reply record is written (`a_repair_that_omits_the_uncited_claim_keeps_the_five_and_records_the_first_reply_refusal`); the repair re-words it and accepts it, so six are kept and one first-reply record is written (`a_reworded_fix_that_is_accepted_is_kept_and_the_first_reply_refusal_is_recorded`); the repair re-words it and refuses it again, so two records (`a_repair_that_refuses_a_reworded_claim_under_its_new_label_leaves_two_records`); the repair re-words an accepted claim, so both are kept (`a_repair_claim_that_rewords_an_accepted_claim_is_kept_beside_it`); the repair still uncited, so its refusal is the one record and the cited claim is kept (`an_uncited_claim_still_uncited_after_the_repair_is_rejected_and_the_cited_claim_is_kept`); a claims-inferred reply repaired the same way (`an_uncited_claim_inferred_and_fixed_by_the_repair_is_kept_with_the_first_reply`); a position-label refusal is recorded at once and not sent for repair (`a_position_label_refusal_is_recorded_now_and_not_sent_for_repair`); a reply whose refusals are all position labels makes no repair call (`a_reply_whose_refusals_are_all_position_labels_makes_no_repair_call`); two identical refused claims are asked once and recorded once (`two_identical_refused_claims_are_asked_once_and_recorded_once`); a repair refusal of a claim the first reply accepted is not recorded (`a_repair_refusal_of_a_claim_the_first_reply_accepted_is_not_recorded`); a whole reply refusal is repaired with the complete answer, and recorded when the repair yields nothing or answered when it yields an item (`a_whole_claims_reply_refused_is_repaired_as_a_whole_and_recorded_when_the_repair_yields_nothing`, `a_whole_claims_reply_refused_is_answered_by_a_repair_that_yields_an_item`); a long label is recorded within 512 bytes (`a_refused_claim_with_a_long_label_is_recorded_under_a_bounded_item`); a valid `{"claims": []}` is accepted (`an_empty_claims_reply_is_accepted_without_a_repair`). |
| O83 | A Sources Disagree passage that fails its quote check is an item refusal. | Decided 2026-12-22 (Phase 1 rerun). The sources-disagree schema drops `minimum: 1` on a passage's `start` and `end` (version `sources-disagree/2`), so a line 0 reaches the validator instead of stopping the stage at the gateway. In `build/disagree.rs` the judgement is checked in two parts. A shape fault the gateway lets through still refuses the whole reply, which section 2 says stops the stage after the repair; shape faults the gateway catches stop it with no repair, as before. A passage that fails the S1 citation check (including a line range `LineRange::new` refuses) or names the wrong file refuses only that pair. Every item of a sources-disagree reply, accepted or refused, is labelled with the pair (`pair <claim> <claim>`), so a pair the repair fixes is judged once and not written to `rejected/`; a pair still failing after the repair is written to `rejected/`, produces no suspected item, and the stage goes on. S9's rule that each quote exists in its source is unchanged. Sources Disagree is only ever `suspected[]` (O36), so a dropped pair loses at most one suspected item, and the drop is visible in `rejected/`. The statement is checked in the per-pair judgement, with the passages: a statement that is not valid text refuses only its pair. Its type is checked with the reply, so a statement that is not a string is a shape fault. A passage at line 0 is refused by `LineRange::new` for its pair, as any passage outside the file's lines is. The same-path case the decision crate cannot produce is an invariant error, not a skipped pair. | A pinned sources-disagree prompt (`each_prompt_is_pinned_to_its_version` reaching that stage); an unmatched quote twice rejects the pair and the build completes; an unmatched quote then a valid repair is judged and nothing is in `rejected/`; a shape fault twice in the orchestration fake still stops the stage. A passage at line 0 refuses only its pair (`a_sources_disagree_passage_on_line_zero_refuses_only_its_pair`). A statement ending in a question mark refuses only its pair (`a_sources_disagree_statement_ending_in_a_question_mark_refuses_only_its_pair`). |
| O84 | Sources Disagree candidates prefer two different files. | Decided 2026-12-22 (Phase 1 rerun). `source_candidates` (`decision/src/finding.rs`) kept the first pair of differing source records of two stated claims; when that pair was two ranges of one file, `build/disagree.rs` skipped the claim pair, so another pair of files the two claims cite (for example the README against a decision record) was never judged. The candidate is now the first pair, in the existing order, whose sources have different paths, and a claim pair with no such pair is not a candidate. The same-path case in `build/disagree.rs` is an invariant error, not a skipped pair, since the decision crate cannot produce it. | A new test in `decision/tests/findings.rs`: two stated claims citing two ranges of one file and two different files yield the pair of different files; `two_stated_claims_citing_one_file_are_not_sent_to_sources_disagree` (`orchestration/tests/build.rs`) stays green. |
| O85 | Claims-stated states each version of conflicting documents. | Decided 2026-12-22 (Phase 1 rerun, owner). The claims-stated instruction (`prompt/claims_stated.rs`) gains one sentence after "Do not repeat a claim.": "When files say different things about the same behaviour, state each version as its own claim, naming the same symbol, citing only its own file; do not reconcile, merge or drop any of them, since differing versions are not repeats." The prompt version moves to `claims-stated/3`. The claims-inferred and missing-claim instructions do not share this text and are unchanged. Why: in the three fresh builds of the contradictory case's changed revision in the first Phase 1 run, Sources Disagree ran and found no conflicting pair to judge, because the claims stage stated the majority reading of a behaviour and never stated the one document that said otherwise; O84 alone would not have changed that. The instruction was derived by inspecting that case, so the rerun's result on it is not a held-out measure; the prototype record says so. False-positive risk and cost: splitting agreeing documents yields agreeing claims. Each extra claim gets a fidelity call and possibly a re-derivation, its checks, and Sources Disagree pairs, which grow with the square of the claims per subject. Limits: claims with identical basis, subject, condition and guarantee text are deduplicated by the claim key (`build/claims.rs`), so two versions written identically collapse; the instruction argues against that, but the engine does not enforce it. "Different things" also splits complementary descriptions of one behaviour, not only contradictory ones. More claims raise the risk of a claims reply hitting the output cap. | `each_prompt_is_pinned_to_its_version` (digest re-pinned to `claims-stated/3`) and `the_claims_stated_instruction_states_each_version_of_conflicting_files` (new, `orchestration/tests/build.rs`). The golden reports' `network` digests moved with the version bump; the CLI spend literal in `cli/tests/e2e.rs` is 0.005541 for the longer instruction. |
| O86 | The remaining schema bounds become item refusals. | Decided 2026-12-22 (Phase 2A, orchestrator). As O82 and O83 did for claims and passages: the schemas of `checks` (`minItems` and `maxItems` on `steps`, `minimum` on `obligation`), `obligations` (`minimum` on `claim`), `edges` (`minimum` on `from` and `to`) and `fidelity` (`minimum` on `obligation`) drop these bounds, so the gateway no longer refuses a whole reply, with no repair, for one bad item. The stage's own validator refuses the item instead: an empty trace, a trace of more than 200 steps, or a number that names nothing in the list. The refusal follows section 2: one repair, then a record in `rejected/`, and the stage goes on. No acceptance rule is weakened. An obligation that ends with no check stays listed as a gap. **Fidelity** has one item per reply, the whole judgement of one claim, because the verdicts mean something only together. A judgement that names a number outside the list, judges an obligation twice, leaves one out or gives no `missing` text for an uncovered claim is refused as that item (label `judgements`), and not as a malformed reply. After a failed repair the claim has no judgement. `judge` in `build/obligations.rs` already has a branch for that, which no reply reaches until this change, because today every fault refuses the whole reply: it derives the obligations once more, judges again, and otherwise lists the claim as uncovered and holds it back. A fidelity reply that is not an object with the three fields, each of its schema type, still refuses the reply as a whole. The `enum` keywords stay, here on `verdict` and in `checks` on the two `kind` fields: they are sent to the provider, which limits the answer to them, so a value outside one is a malformed reply, which stops the stage, as before. The check in `verdicts_of` is a guard. The prompt versions of the four stages move, because the schema the engine checks a reply against changes. The schema on the wire does not, since the gateway already strips these bounds. | For `checks`, `obligations` and `edges`: a reply with one item outside the old bound and one good item keeps the good item, repairs the other, and completes when the repair fails too. For `fidelity`: a judgement numbered 0, twice, leaves the claim uncovered and the build completes. A test that no stage schema holds `minItems`, `maxItems`, `minimum`, `maximum`, `minLength` or `maxLength`. The prompt pins. |
| O87 | An answer cut off at the output limit does not stop the stages that can recover. | Decided 2026-12-22 (Phase 2A, orchestrator). It amends O28 and the stops and resume rule of section 2 for this one failure. **Port.** `ModelCallError` gains `Truncated { call, charged }`. The CLI maps `ProviderError::Truncated` to it, with the same charge as before; no other error changes. The journal's transfer stays `failed`, with its charge. **Which stages.** `checks`, `obligations`, `claims-stated` and `claims-inferred` recover as below. `edges`, `fidelity`, `sources-disagree` and `missing-claim` stop as today, write no `truncated` line, and are asked again on resume; their answers are short. **Index.** A recovering stage appends a line of kind `truncated` with the request's `key`, `call` and `charged`, before the call's transfer, as a reply line is. A resume that finds it makes no call, takes the same recovery path, and settles a missing transfer at the recorded charge. `void` accepts the key of a `truncated` line. The rules `verify` and the resume share (`IndexRules`) admit both. **Checks, and obligations with several claims.** A request over n > 1 items is replaced by two requests over its halves, the first with the larger half, and a half may be split again. Each half is a group of its own: its items are numbered from 1, and it has its own repair and labels. **One item left.** It is refused with the reason "the answer reached the output limit", and the stage goes on: the obligation stays a gap, or the claim has no obligation. Its item is named by the obligation's or claim's identifier. Its `rejected/` record has `reply: null`, because the engine kept no reply, so its bytes are the same on a resume. **A repair that is cut off** yields nothing. What the first reply had accepted is kept, and its refusals are recorded with their first reasons. The exception is a first reply that was refused as a whole: nothing was accepted, so its `reply` refusal is not recorded, and the group is handled as if its first request had been cut off (split, or refused if it has one item). **`claims-stated` and `claims-inferred`** cannot be split by item. The request is sent once more with one added sentence, which says that the last answer was cut off and asks for at most 30 claims, the most important first. When that answer is accepted, the rejected list gains an entry, item `reply`, which says that the answer was cut off and that claims may be missing. A second cut-off stops the stage and voids both keys, so a resume asks again. The added sentence does not move the prompt version, so the provenance of a retried answer names the version without it; the request key in the index and the call identifier tell them apart. **The limit stays 8,192.** The model crate allows up to 16,384 without streaming, but the client once lost a reply that took about a minute (O73 gives a possible cause, not a confirmed one), so [the plan](v2-plan.md#phase-3-go-support) puts streaming before longer answers. **Cost.** A cut-off answer is charged in full, about $0.16 for its output at the recorded prices. In the worst case, where every answer is cut off, a group of n items costs 2n - 1 of them, so nine for a group of five. Where first replies are refused as a whole and their repairs are cut off, each group costs two calls, so the bound is 4n - 2. Each call is reserved against the cap before it is sent, as any call is. | A five-obligation group cut off once gives checks for all five from groups of 3 and 2. A single obligation cut off is a gap, and the build completes. A resume after a stop later in the stage makes no second call for a request that was cut off, and one killed between the index line and the transfer settles it once. A cut-off repair keeps the accepted items. `claims-stated` cut off once completes and the rejected list says so; cut off twice, it stops, and a resume asks again. `edges` cut off stops, and a resume asks again. `verify` passes on a store with `truncated` lines. The CLI mapping test. |
| O88 | `revise` refuses a base whose checks ran under another harness or image. | Decided 2026-12-22 (Phase 2A, orchestrator). Behavior Changed compares a result at the base with one at the new revision. If the harness changed between them, the difference may be the harness's. The engine report gains `environment` (`harness_sha256`, `image_id`): for a `check` or a `revise`, the environment of the runner it was given, also when the network has no check; for a build, its run manifest's. A no-op's returned report carries the base's, and an already applied change's carries the one recorded for the stored head, since neither runs a check. The field is additive under `hypertrial-engine-report/1`, and it is `null` only where a report from before this change recorded none. It moves the bytes and digests of stored reports, so the end-to-end goldens change. `revise` reads the environment of the base's head, from the stored report the head names or the build's run manifest. It refuses with a typed error when that differs from the runner's, or is not recorded, before any check runs and before anything is written. The error names both environments and says what to do: run `check` on the base revision first. A no-op and an already applied change run no check, so they are not refused. `check` is not refused: it re-runs every check, and it records the current environment. **Limit.** `check` refuses a revision that another network was built from (`Superseded`), and a revision with a head is not built again (O49). So a base that already has a revise can be moved to a new harness only by building it in a new state directory. The error says so when the base has a successor. | A revise under another harness digest, and under another image, is refused and leaves the store byte-identical. After a `check` under the new environment it runs. A stored report without the field is read as not recorded, `verify` passes on it, and `report` returns it unchanged. A no-op under another harness still returns. A base with a successor gets the second message. |
| O89 | The obligation a changed check stands for is decided in `decision`. | Decided 2026-12-22 (Phase 2A, orchestrator). O81 picks that obligation in `revise/mod.rs` (`findings_of`): among the obligations the claim derives and the check discharges, the one with the lowest identifier. That is a judgement, so it moves to the decision crate: `Finding::BehaviorChanged` names each changed check with its obligation's identifier, and orchestration only copies the sentences. `carry_findings` takes the network the report was carried from and looks the obligation up there, so the carry-over report does not change. A changed check with no such obligation is a decision error, as it is an internal error today. Carry-over lists only checks that discharge one of the claim's obligations, so the error means that the network given is not the one the report was carried from. The `findings` of a report do not change by a byte. | The rule's tests move to `decision` and name identifiers; the sentence tests stay in orchestration. The end-to-end goldens' `findings` are unchanged. |
| O90 | Wider traces: repeats, assignments, lengths, lists, maps, bytes and kept results. | Decided 2026-12-23 (Phase 2A; the additions are the owner's, the forms the orchestrator's). Section 3a, trace content. `$`-tagged objects keep one encoding in the record, the trace document and the model's reply, and leave every existing record's bytes as they are. `completes`, keeping an exception and comparing with a kept result go beyond the approved table's words. They are what keeping a result needs on ledger, where a call returns an object, every refusal is one exception type told apart by a field, and transaction identifiers are random. | Every form round-trips and every refusal has a test in `contracts`; the Phase 1 fixture's digests do not move. |
| O91 | How the harness runs and reports the wider traces. | Decided 2026-12-23 (Phase 2A, orchestrator). Section 3a, harness and report. The skipped step and the subject-or-member rule go beyond the approved words. Without the first, a constructor that breaks is an error; without the second, a claim about a class can have no check. So do the limits on what a trace may touch: an assignment only on an instance of a class the package owns, `length` only through the package's `__len__`, and a missing attribute refusing the run at the base. | Harness tests for each form and refusal; a trace of 10,000 steps with observations within the limits; a constructor that breaks gives `failed`; a target that changes its argument; the control and body rules over repeats; a class subject. |
| O92 | A run at a changed revision is judged on its body. | Decided 2026-12-23 (Phase 2A; the owner approved the rule). Section 3a. It amends O76 for runs with purpose `changed` only. That a value with no form, or a missing attribute, is a mismatch there goes beyond the approved words. | A changed run whose control passes, whose control errors and whose witness fails each keeps its result; a missing attribute and a value with no form are mismatches; the same runs with purpose `base` do not change; a passing body that enters nothing does not stop the revise; a `revise` and then a `check`, with a missing attribute and a second passing check on the obligation, leave the claim uncorroborated. |
| O93 | Behavior Changed does not ask for the changed run's control or witness. | Decided 2026-12-23 (Phase 2A). The owner approved that the changed revision is judged on the body only. The orchestrator added that a failed run holds its claim back at a revision that has a base, in `revise` and in a later `check`, which the approved words do not cover. Section 3a. `changed_run_of` in `decision/src/carry.rs`. | A passing base and a failed changed run with a passed control, or an unreached witness, is a finding, and its claim is not corroborated, by the `revise` or by a `check` after it; a build with a failure that does not count is judged as today; a passed run that does not count corroborates nothing; a proposal still needs runs that count. |
| O94 | The checks reply: traces as text, and "cannot be expressed" as an answer. | Decided 2026-12-23 (Phase 2A; the owner approved the answer for the new step, and the orchestrator applies it to the build, which shares the stage). Section 3a. | A repeated key, a trace that does not parse, an obligation in both lists and an empty reason are each refused; a reason is listed and not repaired. |
| O95 | Which claims a change selects, and which get new ones. | Decided 2026-12-23 (Phase 2A, orchestrator, from the diagnosis). Section 3a, steps 1 and 2. Beyond the approved words: a file whose code changed outside every definition selects the claims in it, a removed or added member selects its class's claims, proposed claims are left out, the order within a tier, and the case in which step 2 is skipped. | Each tier, the order, the cap and each exclusion. |
| O96 | How a new check is written, run, compared and kept. | Decided 2026-12-23 (Phase 2A, orchestrator). Section 3a, steps 3 to 6 and 8. The second request in step 4, the question about unrelated expectations in step 5 and the repeated run in step 6 are additions to the brief. The first recovers checks lost to a wrong prediction; the other two guard against false findings. | Scripted models: a defect no stored check sees becomes a finding, on a stored claim and on an added one; a healthy rewrite gives none; a check that fails on the base, one the review refuses and an unstable one never do; a new check that times out makes no orphan; a budget stop keeps the stored findings and the finished groups; a crash and a resume pay nothing twice; two changes to one base do not affect each other; `verify` is clean after each. |
| O97 | Sources Disagree again on touched claims. | Decided 2026-12-23 (Phase 2A, orchestrator). Section 3a, step 7. It is narrower than the approved words: only pairs that cite a changed file are judged again. | A changed document re-judges only the pairs that cite it; an unchanged one makes no call. |

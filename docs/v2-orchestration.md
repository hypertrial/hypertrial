# Orchestration and CLI: specification (Phase 1)

Status: the store, ports and `verify` are built in the first slice. The build loop, the check and revision loop, the
budget, and the report are specified here and not built. This document is the specification the later slices are
written against. It was produced by a planning pass and then corrected against the crates on `main`, as noted in
[Corrections](#corrections-to-the-planning-pass). Where a point is an assumption, it is marked and listed in
[Open decisions](#open-decisions).

The crate is `engine/crates/orchestration` (`hypertrial-orchestration`). The binary is `engine/crates/cli`
(`hypertrial`). They implement [the prototype brief](v2-prototype.md) and [the plan](v2-plan.md).

## Decisions fixed by the orchestrator

These nine decisions bound the design. The build made each one. Each is listed for the owner to accept or change in
[Open decisions](#open-decisions).

1. The store lives in `orchestration::store`.
2. A directory change has no commit, so its revision is its snapshot digest.
3. Identifiers are per-target counters: `clm-0001`, `asm-0001`, `src-0001`, `obl-0001`, `chk-0001`. Result, edge and
   call identifiers follow the rules in section 6.
4. The basis of a claim (`stated` or `inferred`) is decided by the stage that produced it and the role of the files it
   cites, never by the model.
5. The search for useless implementations (V2-007) uses fixed, engine-written stubs. The pinned harness applies them,
   selected by data. No model proposes an implementation. This needs a harness change in the adapters crate, which is a
   later change and is recorded here.
6. Any non-empty change re-runs every check. An identical snapshot re-runs none.
7. The recheck cost of a change is the total model cost of its `revise` run, read from the transfer log.
8. The CLI emits its own neutral report. The mapping to the evaluation harness's result shape lives in the evaluation
   repository, not here.
9. Orchestration depends on the adapters and model crates only through two ports that it owns, `CheckRunner` and
   `ModelCalls`. So orchestration never mints a verdict, and its tests run with fakes.

## 1. Store

Owned by `orchestration::store`. The store is the only writer of the target's state. `cli` stays thin, and the
application reads the state only through the engine.

Layout, below `<state>/targets/<target>/`:

```
objects/<aa>/<sha256>.json   one record; the bytes are RFC 8785 canonical JSON; the name is SHA-256 of those bytes
logs/<aa>/<sha256>.log       one log; the bytes are stored verbatim; the name is SHA-256 of those bytes
networks/<sha256>.json       one network manifest, `hypertrial-network/1` (below); the name is SHA-256 of its bytes
revisions/<revision>/HEAD    the network digest that heads the revision: 64 hex digits, no newline
ids.json                     the id counters, `hypertrial-ids/1`, canonical JSON
.lock                        an advisory lock held by an open store
```

`<aa>` is the first two hex digits of the digest. The planned later additions (`search/`, `rejected/`, `runs/`) are not
built. A run manifest type exists, and a run directory is not written yet.

### Network manifest, `hypertrial-network/1`

Canonical JSON with exactly these fields:

| Field | Type | Meaning |
| --- | --- | --- |
| `format` | `"hypertrial-network/1"` | The format string. |
| `revision` | 40 or 64 lowercase hex | The revision the network is at. |
| `origin` | `"commit"` or `"directory"` | Where the snapshot came from. |
| `snapshot_digest` | 64 hex | The digest of the snapshot tree. |
| `previous` | `null` or `{revision, network}` | The network this one was built from. |
| `records` | `[{id, digest}]` | Sorted by id, with no id repeated. |
| `reused_results` | `[id]` | Sorted, with no id repeated. Each is a result in `records`. |

### Rules

- **Materialise.** Read the head, then the manifest. Check that the file name is the SHA-256 of the bytes, that the bytes
  are canonical, and that the fields are exactly those above. Read each record object: its bytes must hash to its name,
  parse strictly with `Record::from_json`, and re-serialise to the same bytes. Each record's id must equal the id the
  manifest gives it. The records must form a valid network at the manifest's revision (`Network::new`). Every result's
  `log_digest` must name a log in `logs/`. Every reused result must be a result of the network.
- **Commit order.** Objects, then logs, then the manifest, then `HEAD`. The manifest and `HEAD` are the commit points. A
  crash before `HEAD` moves leaves the previous head in force.
- **Status changes.** A changed status is a new record with the same id and a new digest. The manifest names the new
  digest and lists the head only.
- **Atomic writes.** A temp sibling in the same directory is written, synced, renamed over the name, and the directory is
  synced. Temp files have the form `.<name>.tmp-<pid>-<n>`. A temp file left by a crash is ignored by `verify` and listed
  as ignored. It is not a fault.
- **Idempotent objects.** Writing the same bytes under a name that exists writes nothing. Different bytes under an
  existing name are a conflict. The existing file is kept, and the write fails.
- **Locking.** An open store holds `.lock` with an exclusive advisory lock (`File::try_lock`, stable since Rust 1.89).
  Opening a target that another store holds fails at once. The lock is released when the store is dropped.
- **Symbolic links.** A symbolic link at any component below the target directory is refused. The state directory itself
  may be a link, because the operating system may place it behind one (macOS `/var`).
- **Names.** A target name is one path component: a letter or digit, then letters, digits, `_`, `.` or `-`, at most 63
  bytes. A revision is validated by `Revision::new` before it becomes a path component. Together these keep `..` and
  separators out of every path.
- **Directory changes.** A directory change has no commit, so its revision is its snapshot digest. The 64 hex digits
  are a valid revision (`Revision::new` accepts 40 or 64). Decision 2.
- **Identifiers.** `allocate_id` reads `ids.json`, increments the kind's counter, writes the file atomically, and only
  then returns the identifier. A crash after the write leaves a gap, never a reused identifier. Ids are never reused for
  the same target.
- **Log digests.** A log is stored verbatim, and its name is `Digest::of_bytes` of its bytes. An adapter stores the
  bytes it hashes, so a result's `log_digest` equals the digest of the stored log. The adapters crate stores each check's
  log as RFC 8785 canonical JSON and sets `result.log_digest = Digest::of_bytes(&log)`, as coordinated in the adapters
  branch. That branch is not on `main`, so this is not verified here.

### Verification

`Store::verify` walks the whole target and returns every fault, not only the first. It reports symbolic links, unexpected
entries and names, corrupt objects and logs, and every network that does not load, including a head that names a
network at another revision. Temp files are not faults. The CLI's `verify` command prints the report.

## 2. Build loop (revision 1)

Not built. Each model stage makes one call, its prompt builder returns the text together with the list of included files,
and the output passes deterministic validation. Refusals go to `rejected/`. One repair retry is allowed, and a stage that
still fails is listed in the report.

| Stage | Call (`prompt_version`) | Sent | Validation, then records |
| --- | --- | --- | --- |
| S0 inventory | none | none | `Repository::pin` and `export`, `SymbolIndex::build`. File roles: `tests/` is test, `*.md` and `*.rst` are doc, package `.py` is code. |
| S1a stated claims | `claims-stated/1`, one call | docs, tests and the symbol list | Claim, source, cites, assumption, `rests_on`. |
| S1b inferred claims | `claims-inferred/1`, one call per code file | one file and the symbol list | As S1a. |
| S2 edges | `edges/1`, one call | claim ids and sentences | Both ids exist and differ. Edges that close a cycle are dropped in id order, then the rest become `depends_on`. |
| S3 obligations | `obligations/1`, one call per file | claims and the file | Subject equals the claim's subject, `Text::new`. Held until S3f. |
| S3f fidelity | `fidelity/1`, one call per file | one claim and its obligations | Obligations are kept only when judged `part_of_claim`. |
| S4 checks | `checks/1`, one call per file | obligations and the file | Parsed by `Record::from_value`, then held until S5. |
| S5 execute | none | none | `CheckRunner::run_check`, then discharges, result, evidences and log. |
| S6 status | none | none | `decision::corroborate_all` gives new claim objects. |
| S7 search | none | none | `decision::judge_search`, into `search/`. |
| S8 missing claims | `missing-claim/1`, one call per survivor | claim, obligations and subject source | S1 validation, then a claim with status `proposed`. |
| S9 Sources Disagree | `sources-disagree/1`, one call per candidate | two statements and their cited lines | Each quote must exist in its source. |

**S1 schema.** Each claim has a subject, a condition, a guarantee, citations (path, start, end, quote) and assumptions
(condition, invalidated when). The schema is closed (`additionalProperties: false`). Other stages follow the same pattern.

**S1 validation.** `Symbol::new`, then `SymbolIndex::resolve` must give exactly one definition. `Snapshot::read_source`
must contain the quote after whitespace normalisation. The sentence comes from `Claim::new`, never from the model.

**Basis (decision 4).** A claim is `stated` when it comes from the stated stage and every citation's role is doc or test.
It is `inferred` when it comes from the inferred stage with code citations. A mix is refused. The model does not choose
the basis.

**Fidelity check.** Deterministic: same subject, valid text, no duplicates. Then a separate call returns, for each
obligation, `part_of_claim`, `stronger` or `unrelated`, and `claim_covered` with `missing`. Only `part_of_claim` obligations
are written. An uncovered claim is re-derived once, then listed. The same model judges itself, which V2-006 (a second
model family) is out of scope to fix.

**S4 checks.** `{checks:[{obligation, body, failing_control, witness}]}`, with traces in the contracts wire shape. Extra
checks: the body must differ from the control, and body and witness must call the subject.

**S5 acceptance (the Controls bar).** A check is written only if, at revision 1, the failing control failed and the
witness reached the case. A failing body on an inferred claim is refused (V2-004). On a stated claim it becomes a Sources
Disagree input.

**S7 search (V2-007).** No model proposes an implementation, and no model-written code runs. The five degenerate
implementations are fixed stubs, engine-written and selected by data in the trace document, for example
`replace: {symbol, with: empty | constant | identity | always_reject | always_abort}`. The pinned harness applies them.
Each implementation is named `<kind>@<subject>`, and its results cover only that subject's checks. This needs a harness
change and a re-pin in the adapters crate. Decision 5. The alternative, a source rewrite on `Snapshot::copy_directory`,
needs the body span of a definition. `Definition` gives the lines spanning the whole definition, decorators included, not
the body alone (`crates/repository/src/language.rs:23-35`). So the alternative is harder than it was stated.

Scale, for seven files and 49 definitions: about 25 to 35 model calls, roughly 0.2 to 0.3 million input tokens and under
0.1 million output tokens. This is an estimate, not a measurement. The stub runs are about 49 by 5 by the checks by 3
container runs. With `MAX_CONCURRENT_RUNS = 1` (`crates/runner/src/gate.rs:9`) that is likely hours.

## 3. Check and revision loop

Not built. The loop runs against a revision-1 network, with no model calls except for orphans.

1. `apply_change(base, Directory | Commit, out, &[&Python])` exports the changed tree and compares it with the base.
2. `SymbolChanges::new(r1, r2, …)` lists every symbol of the inventory. A symbol not listed is `Unknown`, and it is
   treated as changed.
3. The non-result records of revision 1 are re-stamped at revision 2, since a network holds one revision. Each
   `Source.content_digest` is recomputed. Lines are kept and their digest recomputed.
4. **Runs (decision 6).** The reuse key is (snapshot digest, harness SHA-256, image id, check digest ignoring revision). A
   hit gives a new result at revision 2 with the same `log_digest`, listed in `reused_results`. A miss calls
   `run_check`. Any non-empty change re-runs every check. Narrowing by which symbols were reached is unsound, because
   module-level state can change a result. An identical snapshot digest re-runs nothing.
5. `carry_over` drops the orphans' records from the revision-2 network and lists them. The succeeds edges, `check_succeeds`,
   `carry_findings`, `corroborate_all` and `evidence(...).gaps` then run, and the network is written. `carry_over` refuses
   equal revisions (`crates/decision/src/carry.rs:179`), which a snapshot-digest revision avoids.
6. Model calls happen only for orphans (`orphan-match/1`, then `judge_proposals`). Claims for added symbols are behind
   `--grow`, which is off by default.

**No-op.** An equal snapshot digest makes zero model calls and zero container runs. Every result is re-issued and 100%
carries over.

**Recheck cost (decision 7).** The total of `total_cost` over the transfer entries of that `revise` run, failed attempts
included. Container runs and wall time are reported, not gated. Expected to be zero for most changes.

## 4. Pass bars

The bars are fixed by [the prototype brief](v2-prototype.md). This section says which code computes each one.

| Bar | Computed by | Emitted |
| --- | --- | --- |
| Records | contracts tests; `Store::load_network` | `records{count, invalid}` |
| Controls | S5 acceptance; `CheckResult::counts_as_evidence` | `checks{accepted, refused_control, refused_witness}` |
| Identity | `check_succeeds().verified` divided by revision-1 claims; `orphans()` | `identity{previous, carried, orphans[], removed[]}` |
| Detection | `carry_findings` | `bugs[]`, adjudicated for `matches_defect` |
| Recheck cost | orchestration, from the transfer log | `spentDollars`; the harness takes the median against `costUsd` |
| False findings | count of findings | `bugs[]` on healthy and sound changes, as `false_finding` |
| Gaps | `judge_search`, `survivor_findings` | `search[{claim, implementation, verdict}]`, `suspected[]` |
| Sources Disagree | `source_candidates`, then S9 | `suspected[]` naming both sources |

The evaluation README requires these fields: `auditId`; `status` (`completed`, `held` or `error`); `statusReached`;
`holdReason`; `holdAction`; `resumes`; `spendStarted`; `spentDollars`; `error`; `bugs`; `staleBugs`; `rejected`;
`suspected`; `suspectedListed`; `exportedTo`. Each bug is `{obligation, obligationText, findings, disputed}`. Each finding
is `{id, obligation, verdict, state, statement, reproduction}`. Each suspected entry has `question`, `claims`, `sources`
and `reasons`. The v1 `verdict` and `state` values are an assumption (see below).

The CLI emits its own neutral report, and the Python driver in the evaluation repository maps it (decision 8). The
recommended mapping: one bug per obligation with a changed check; `reproduction` is the trace plus the log path;
`staleBugs: []`; `rejected: null`; `suspectedListed: true`; and `held` with `holdReason: "budget"` on a cap stop.

## 5. Budget and what may be sent

- One budget per invocation: the lesser of `--max-dollars` and the phase cap less all spend recorded so far.
- The allowed set is the target's configured globs, plus a predicate that allows only this store's records. Nothing else
  leaves the machine.
- The transfer sink is an append-only JSON-lines file that is synced on each write.
- The model port is `ModelCalls::call(&ModelRequest) -> Result<ModelReply, ModelCallError>`. A later model adapter
  implements it, and so does a cache. The response is written before it is parsed.
- `ModelCallError` has three variants. `BudgetStop { spent }` means the call was not made. `Refused { charged }` and
  `Failed { charged }` carry what the attempt cost, so the spend of a refused or failed attempt is never lost.
- A replay mode treats a cache miss as an error. No key is loaded.
- **Resume.** Before each call, journal an intent with the worst-case cost. An intent with no transfer entry is charged in
  full on resume, since a crash in the middle of an attempt leaves no entry. Completed stages replay from the cache at no
  charge.

## 6. Determinism

- Given the response cache, every record except a result is byte-identical. Results may differ if the nonce reaches the
  log (an assumption, below).
- Identifiers: per-target counters, allocated in sorted order after validation, never reused. The prefixes are `clm`,
  `asm`, `src`, `obl` and `chk`. A result is `res-<check>-<revision first 12>`. Edges are `<kind>-<from>-<to>`, the
  same form decision already uses (`succeeds-{claim}`). A call is `call-<run>-<stage>-<n>`.
- `Clock` and `NonceSource` are supplied by the caller. `Clock` feeds `recorded_at`-style fields and manifests only.
  Timestamps are a type of this crate (`ports::Timestamp`), because contracts has none.

## 7. CLI

```
hypertrial version
hypertrial build  --repo P --revision SHA --package N --state S --image ID --model M --max-dollars N
                  [--model-mode live|replay] [--resume RUN] [--no-search]
hypertrial revise --state S --target N --base REV (--change-dir D | --change-commit SHA) --max-dollars N [--grow]
hypertrial check  --state S --target N --revision REV
hypertrial report --state S --target N --revision REV
hypertrial verify --state S --target N
```

Built now: `--version --json` and `verify`. Each other command is unbuilt.

- **Stdout.** One JSON object. For `verify`: `{"format":"hypertrial-cli/1","command":"verify","ok":bool,"faults":[{"path","reason"}]}`.
  The planned build and revise objects also carry `run`, `revision`, `network`, `spent_usd`, `findings`, `suspected`,
  `identity`, `search`, `gaps` and `error`.
- **Stderr.** Diagnostics. Each line names the level, the stage and the message. `verify` also names each ignored temp
  file.
- **Exit codes.** `verify` uses 0 (valid), 1 (the store cannot be opened: missing, locked, or an I/O error), 2 (usage or
  an invalid target name), and 5 (invalid store, with the faults on stdout). The planned codes are 3 (budget stop,
  resumable) and 4 (runner unavailable). The design listed 1 as a general error. The build uses 1 for "cannot run" and 2
  for usage.
- The driver copies a built state for each run, calls `revise --change-dir`, and maps stdout.

## 8. Layout and build order

`orchestration/src/`:

- `lib.rs`: module docs, `Error`.
- `ports.rs`: `Clock`, `NonceSource`, `IdSource`, `CheckRunner`, `ModelCalls` and their data types.
- `fake.rs` (feature `fake`): one fake per port.
- `store/`: `mod.rs` (open, create, verify), `objects.rs`, `logs.rs`, `network.rs` (networks and heads), `manifest.rs`,
  `ids.rs`, `lock.rs`, `journal.rs`, `run.rs` (the run manifest type), `report.rs`.
- Planned, not built: `prompt/*.rs`, `validate/{citations,subjects,traces}.rs`, `build/*.rs` (one per stage),
  `revise/{apply,restamp,select,carry,orphans}.rs`, `report.rs` for the engine report.

Build order:

1. **Store, ports, `verify`.** Built. Tests cover the round trip of the contracts fixture, the refusals, crash
   simulation, temp files, id allocation, locking, symbolic links, target names, and a property test over hand-built
   networks.
2. **Check and revise loops, no model.** Hand-written network and `FakeChecks`. Tests: no-op (0 calls, 0 runs, 100%),
   Behavior Changed, orphan, and an errored check.
3. **Build S0 to S6.** Scripted `FakeModel`. Tests: wrong quote, unresolved subject, passing control refused, budget stop,
   and resume without double spend.
4. **S7 to S9, report, driver mapping.** End-to-end offline test on a small fixture target: build, no-op, defect, golden
   report.
5. **Live, `#[ignore]`.** The real harness on the VM, one capped live model call, and the Gaps precondition.

### Dependencies declared in the workspace

`engine/Cargo.toml` declares `hypertrial-repository`, `hypertrial-runner`, `hypertrial-decision` and
`hypertrial-orchestration` under `[workspace.dependencies]`. The first slice has no user of the runner and decision
crates yet, so the workspace allows the `unused_workspace_dependencies` cargo lint. The adapters and model crates are not on
`main`, so their two lines are not declared. Their own pull requests add them. Their lines are not placeholders.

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

Found when the spec was checked against `main` (commit `c521357`):

- **Log digest (C2).** The planning pass said the store must hash logs in a framed encoding. Nothing on `main` provides a
  framing function. `hypertrial_runner::log_digest` (`crates/runner/src/result.rs:55-75`) hashes a framed encoding of
  stdout and stderr, which is not the SHA-256 of any stored log. The store uses `Digest::of_bytes` of the stored bytes,
  as ruled. Adapters must set `log_digest` to the digest of the bytes they store. The runner's own digest does not follow
  that rule, so the runner and adapters must agree before results from both are mixed.
- **Timestamp (C1).** Contracts has no timestamp type, and no field named `recorded_at`. `ports::Timestamp` is defined in
  this crate.
- **Definition span (C5).** `Definition` exposes the lines of the whole definition, not its body
  (`crates/repository/src/language.rs:23-35`).
- **Refusal cost (C7).** `ModelCallError::Refused` carries `charged`, so a refused attempt's spend is recorded.
- **Store opening (C8).** `Store::create` creates the target directories. `Store::open` does not create them, and a write
  creates the directory it needs. Both return `Result`, since opening can fail.
- **Lock (C9).** The planning pass named `flock`. The store uses `File::try_lock`, which is stable on the pinned 1.100.1
  toolchain, and the crate builds with it.
- **Adapter signatures.** The planning pass cited adapters code in an uncommitted worktree. That code is not on `main`
  and is not checked here.

## Open decisions

The owner chose on 2026-12-19: design decisions are made by the build and listed here for the owner; changes to contracts
go through one serialized lane; any non-empty change re-runs every check. Each item below is decided by the build, for the
owner to accept or change.

| # | Decision or question | Build's choice | Cheapest check |
| --- | --- | --- | --- |
| D1 | The store lives in `orchestration::store`. | Yes (decision 1). | None. |
| D2 | A directory change's revision is its snapshot digest. | Yes (decision 2). | None. |
| D3 | Counter identifiers, per target. | Yes (decision 3). | None. |
| D4 | Basis is decided by stage and cited file roles. | Yes (decision 4). | Unit test on two contradictory stated claims. |
| D5 | Fixed engine stubs for V2-007, applied by the pinned harness. | Yes (decision 5). Needs an adapters change. | Stub `enqueue` in the adapters fixture. |
| D6 | Any non-empty change re-runs every check. | Yes (decision 6). | None. |
| D7 | Recheck cost is the `revise` run's total model cost. | Yes (decision 7). | None. |
| D8 | The CLI emits a neutral report; the evaluation repository maps it. | Yes (decision 8). | None. |
| D9 | Orchestration depends on adapters and model only through its two ports. | Yes (decision 9). | Compile without the adapters crate. |
| O1 | Survival needs a counting run, but a witness may not be reached under a stub, so survivors read `Inconclusive`. Do control and witness facts come from the revision-1 run? | Open. | The same fixture through `judge_search`. |
| O2 | The Gaps bar: the V2-004 gate holds back survivors of inferred claims, and a vacuous claim may derive no obligation (`NoObligation`, decision D5). | Report a stated `ClaimWithoutObligation` as a suspected item, and amend the bar. | Hand-write the vacuous claim, then run the search. |
| O3 | Decision has no `Finding::SourcesDisagree`, and a stated claim's failing check at revision 1 has no finding kind. | Add both to decision. Orchestration must not mint verdicts. | Unit test on two contradictory stated claims. |
| O4 | "2 of 3 runs": `revise` is deterministic on one network. | Three independent builds. | None. |
| O5 | Re-issued results on an identical snapshot. | Accept, and list them in the manifest. | None. |
| O6 | Correspondence. | Keep the adapters rule: `tested` when the subject was entered. | None. |
| O7 | Re-stamping and line drift in sources. | Keep lines, and recompute the digest. | None. |
| O8 | Identity is tested weakly (limit 1). | Add a rename case to the PR 2 tests, outside the bar. | None. |
| O9 | Worst-case reservation is body bytes plus 8,192 tokens. | Size the cap for it. | Dry-run sum. |
| O10 | Traces cannot express every obligation. | List as `ObligationWithoutCheck`. | None. |
| O11 | `Timestamp` is defined in this crate because contracts has no timestamp type. | Keep it here. Move it to contracts only through the serialized contracts lane. | None. |
| O12 | The planned exit codes 3 and 4, and the use of 1 for "cannot run". | As in section 7. | None. |
| O13 | Assumptions A1 to A5 above. | Unverified. | Each is marked where it is used. |

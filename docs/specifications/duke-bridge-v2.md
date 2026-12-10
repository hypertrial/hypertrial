# Duke bridge v2

Duke starts `mentat --state PATH bridge --stdio` as a private subprocess. Mentat owns assurance, evidence and every human decision record. Duke only requests them.

v2 replaces v1 completely. There is no compatibility with v1 clients, v1 decision records or older state directories, and a v2 state directory starts empty.

The CLI and the bridge are thin shells over `mentat.service`: they parse input, call the service and print the result. Decision logic lives only in the service.

This document defines the M1 surface. Later milestones add method families (`system.*`, `runner.*`, `settings.*`, `workspace.*`, `scope.*`, `audit.*`, `cohort.*` and more) by amending this document. Every method listed here is required, and there are no optional capabilities.

## Pairing

Duke and Mentat ship as an exact pair.

`mentat --version --json` and `initialize` both report the Mentat identity:
- `version`: the package version.
- `packageDigest`: the sha256 of every `*.py` file in the installed `mentat` package. Files are hashed in sorted relative-path order, and each one is framed as `path\0len\0bytes`, with `len` written as decimal ASCII.

Duke expects `{version, packageDigest, codex}`: the identity of the in-tree build in a source checkout, or the release manifest's `mentat.identity` in a release. It refuses to start the bridge on any mismatch.

## Wire contract

The wire format is the same as v1:
- Bounded newline-delimited JSON. Each frame is decoded as strict UTF-8 before JSON parsing, and frames are limited to 1 MB.
- Requests are `{id, method, params}`. Responses are `{id, result}` or `{id, error: {code, message}}`.
- Notifications are `{method, params}` with no `id`. The only notification is `operation.updated`.
- Diagnostics stay off stdout.

A frame that is oversized or not valid UTF-8 JSON gets an `invalid_request` error with `id: null`, and the stream continues with the next frame.

`initialize` takes `{protocol: 2}`. It returns `{protocol: 2, instanceId, mentat: {version, packageDigest}}`. Any other protocol value is rejected with `invalid_request` without executing anything.

**Scopes:**
- A project scope is `{repo, base}`, with an absolute `repo` and a full committed `base`. Docker is the only runner, so no method takes a runner parameter.
- A candidate scope adds a full committed `revision`.
- State always comes from `--state`. No method takes a per-call `state` parameter.

**Error codes.** Each error has one of these codes. A code either says the request was definitely not applied, or says the outcome is unknown and must be reconciled.

| Code | Meaning | Caller action |
| --- | --- | --- |
| `invalid_request` | Malformed frame or params, or a refused rule: not approved, run not eligible, journal invalid, unreadable evidence. Definite refusal; nothing was written. | Fix the request or the state. |
| `unsupported` | Unknown method. Definite refusal. | None. |
| `not_found` | `decision.get` for a `requestId` with no entry. Definite. | Prepare again if the decision is still wanted. |
| `conflict` | A `requestId` reused for other content, a commit `requestId` that differs from prepare, a review transition not allowed, a contract that is already approved, or the pending limit reached. Definite refusal. | Use a new `requestId` or a different action. |
| `stale` | The token is unknown, expired or already used, or the reviewed scope, evidence or approval changed between prepare and commit. Definite refusal. | Prepare again. |
| `internal` | Four cases. A transient failure before anything was written (a read, a git command, the lock) returns the token to pending, so the same token can be committed again until it expires. If returning the token to pending fails, its state is unknown. A token whose pending file is gone while its claim exists is being committed by another request. A journal write whose outcome is unknown, including any failure after the append, is rolled back to its last complete line where it was not durable, and reports this code. For the last three, reconcile with `decision.get` on the same `requestId`: found means the decision was recorded, and `not_found` means it was not; prepare again, because the token may already be consumed. | Retry the commit, or reconcile as described. |

`stale` means the reviewed subject changed between prepare and commit.

## Methods (M1)

| Method | Params | Result |
| --- | --- | --- |
| `initialize` | `protocol` | `protocol`, `instanceId`, `mentat` |
| `project.inspect` | project scope | `ContractSummary`, same fields as v1, with approval read from the journal |
| `verification.start` | candidate scope, `operationId` | `operationId` |
| `verification.cancel` | `operationId` | operation snapshot |
| `operation.get` | `operationId` | operation snapshot |
| `runs.list` | optional project scope | `runs` |
| `runs.get` | `runId`, optional `revision` or scope | `assurance`, `record` |
| `evidence.export` / `evidence.compare` / `evidence.inspect` | as in v1, without `state` | as in v1 |
| `decision.prepare` | `kind`, kind subject params, `requestId` | `DecisionReview`, or `{entry}` when this `requestId` already has an entry with identical identity (see Idempotency) |
| `decision.commit` | `token`, `requestId` | `{entry}` |
| `decision.get` | `requestId` | `{entry}`, or the error `not_found` |
| `decision.list` | optional `kind`, optional `subjectDigest`, optional `limit` (at most 500) | `{entries, truncated}`, newest first |

`decision.list` adds entries newest first until `limit` is reached or the entries so far would pass 500,000 bytes of canonical JSON (`MAX_MESSAGE // 2`, half the 1,000,000-byte frame limit). It then stops and returns `truncated: true`. Otherwise `truncated` is `false`.

Operation snapshots, statuses, cancellation, durability and the rule against redispatch are unchanged from v1. `assurance.reviewDecision` becomes `assurance.review: {status: pending|defer|reject, entry?}`, and `assurance.acceptance` is read from the journal.

`operation.get` on a completed operation returns `assurance` when its evidence and decision journal are valid. A malformed journal, unreadable evidence, or an assurance over 500,000 bytes is an error response, never a `completed` snapshot without assurance.

## Decision kinds (M1)

| Kind | Subject params | Choices | Notes |
| --- | --- | --- | --- |
| `contract.approval` | project scope | `approve` | The subject is the approval payload that v1 stored in `approvals/<fingerprint>.json` (`records.Approval`). Verification embeds the current approved subject in the run record exactly as before. A scope is `{repo, base, contract_digest}`. The chain allows one approval per scope: a second approval of the same scope is refused with `conflict` ("Contract is already approved") whatever its `approved_at`. A changed contract has a new `contract_digest`, so it is a new scope and can be approved; approvals never supersede each other. |
| `acceptance` | candidate scope, `runId` | `accept` | Allowed only when the run is acceptable under the current approval, its review status is `pending`, and it has no earlier acceptance. |
| `review` | candidate scope, `runId`, `action`, `reason` | `reject`, `defer`, `resume` | See the transition rules below. reject and defer need a non-blank reason of at most 2000 characters. |

**Review transitions** (per candidate, matching v1):
- `reject` is allowed from `pending` and is final.
- `defer` is allowed from `pending`.
- `resume` is allowed from `deferred` only.
- No review action is allowed once the candidate has an acceptance (v1 refused these with "Acceptance already recorded").
- `acceptance` is allowed only from `pending`, and at most once per candidate.

Later milestones add `scope.approval`, `rule.decision` and `intent.answers`.

`DecisionReview` is `{token, kind, subject, subjectDigest, choice, detail, artifacts, files, expiresAt}`. A `contract.approval` must show every committed verification input as a bounded review artifact, or it refuses.

## Journal

**File and write rules.** `STATE/decisions/journal.jsonl` is append-only and has mode 0600. `mentat/decisions.py` reads and validates the chain and never writes. `mentat/decision_store.py` is the only writer, and only `mentat.service` calls it.
- Every append holds an exclusive `flock` on `STATE/decisions/.lock`. Reads take a shared `flock` on the journal file, so they wait for an append in progress.
- Under the lock, an append checks the new entry against the chain rules below, over the entries it was given. A refusal is `conflict`, and nothing is written.
- The line is written with a `write` loop on a raw file descriptor, with no user-space buffering. Before writing, the append truncates any unterminated tail left by a failed write. It then flushes with `F_FULLFSYNC` where the platform has it, falling back to `fsync` when the volume refuses `F_FULLFSYNC` with `EINVAL` or `ENOTSUP`, and syncs the directory on every append.
- If anything fails after the write starts, the journal is truncated back to its length before the append and synced, and the call returns `internal`. A failure during that rollback is ignored, because the outcome is unknown either way.
- Pending-token files are written the same way, with the same flush.
- Git work and artifact generation never run under the lock. Commands first compute the project state and the values to revalidate, then take the lock and do only the journal checks and the append.

**Entry.** Each line is the canonical JSON (`evidence.json_bytes`) of:

```
{seq, prev, at, kind, subject, subjectDigest, choice, reason?, requestId, actor, digest}
```

- `seq` starts at 1 and has no gaps.
- `digest` is the sha256 of the canonical JSON of the entry without its `digest` field. Readers recompute it for every line.
- `prev` is the `digest` of the previous entry, and 64 zeros for the first entry.
- `at` is an ISO-8601 UTC time.
- `subjectDigest` is the sha256 of the canonical `subject`.
- `requestId` matches `[A-Za-z0-9_-]{1,128}` and is unique across the whole journal.
- `actor` is `cli_tty` or `duke_local_operator`.

**Chain rules.** Readers and the writer apply the same rules, in order, to every entry:
- `seq` and `prev` continue the chain, and `digest` is correct.
- `requestId` is unique.
- A contract approval is refused when its scope, `{repo, base, contract_digest}`, already has an approval. `approved_at` is ignored.
- A review or acceptance must be a transition that the candidate allows: reject and defer from pending, resume from deferred, and acceptance from pending once. No review action follows an acceptance.
- Each entry's kind schema holds, including the review reason.

**Reading.** Readers validate the entire chain on every read. Any defect fails closed: a malformed journal blocks every decision and every acceptance check until it is repaired. Reads are streamed with no fixed size cap. An unterminated final line is a write that never completed: readers ignore it, and the next append removes it. Nothing is rewritten or deleted otherwise.

**Tokens.**
- `decision.prepare` stores `STATE/decisions/pending/<sha256(token)>.json` with mode 0600. It holds `{kind, subject, subjectDigest, choice, reason?, requestId, expiresAt, revalidate}`, where `revalidate` is the HEAD, base, candidate, verifier fingerprint and manifest values to recheck. The token itself is never stored: only its hash names the file, and the token is returned once in the `prepare` result.
- Tokens last 300 s. At most 256 can be pending; the next prepare is refused with `conflict`.
- Pending files are swept at prepare. Expired claims are removed. Expired or permanently unreadable pending files are removed. A pending file that cannot be read yet is counted toward the limit and left for a later sweep. A claim is removed only after its token expires, because its commit may still be writing.
- Tokens survive bridge restarts and do not depend on the bridge instance.
- `decision.commit` claims a token by atomically renaming its pending file, so a token is single-use. A token that is unknown, expired or already used is `stale`. The commit then rechecks everything in `revalidate` and appends the entry under the lock. The claimed file is then deleted; if that deletion fails, the failure is logged and the commit's result does not change.
- A token is burned by any refusal after it is claimed, and by any error after the append. A transient failure before anything was written returns the claim to pending, so the same token can be committed again until it expires. If that return fails, the commit reports `internal` with the reconcile message, never a retryable error.
- A commit `requestId` that differs from the one given at prepare is a `conflict`, and the token stays valid.

**Idempotency and reconciliation.** Identity is the kind, the scope (`repo`, `base`, `contract_digest`), the `runId` for candidate kinds, the choice and the reason. An approval's `approved_at` is time, not identity.
- `decision.prepare` with a `requestId` already in the journal returns `{entry}` when the identity matches, and `conflict` otherwise. This check runs before anything is recomputed, so a replay still returns its entry after the journal has moved on.
- `decision.commit` with a `requestId` that already has an entry returns that entry, as `decision.get` does. The one exception: a live, unexpired token (pending, or claimed by a commit in progress) that was prepared for a different identity, or under a different `requestId`, is a `conflict`. Absent, expired and unreadable tokens are ignored. A `requestId` mismatch with the same identity is therefore a `conflict` while the token is live, and the entry is returned once it has expired. Lost commit replies are reconciled this way.
- `decision.get` returns the entry for a `requestId`, or `not_found`.

**No self-approval.** Agent processes and audit children never receive a code path that writes to the journal. `decision_store` is the writer, and `service`, `bridge` and `cli` are its only callers. The modules that run agents and audits (`autonomy*`, `audit*`, `local_*`, `verification`, `runner`, `evidence`) must not reach `decision_store`, `service`, `bridge` or `cli` through their imports, directly or transitively. A test checks the whole import closure. Reading the journal is allowed, because proof rechecks the current approval during verification.

## CLI parity

All of these call `mentat.service`.

| Command | What it does |
| --- | --- |
| `mentat spec approve DIGEST` | `contract.approval` |
| `mentat accept RUN_ID` | `acceptance` |
| `mentat review reject\|defer\|resume RUN_ID [--reason TEXT]` | `review` |
| `mentat decisions list [--kind K] [--json]` | lists entries, newest first. JSON is `{status, entries, truncated}`. Text mode prints a notice on stderr when the output was cut. |
| `mentat decisions verify` | validates the chain; exit 0 if valid, 1 if not |

The three decision commands (`spec approve`, `accept`, `review …`) record `actor: cli_tty`. Each one, in order:
1. Runs the terminal prompt. Without an interactive terminal it refuses before anything is written, so `pending/` stays empty.
2. Prepares, then commits, the decision.

`--trusted-chat-approval` is removed.

## Known deviations (M1)

- **Local trial code remains.** The `trial-run` command is removed, but the local-trial paths that it used are still present and are removed in M4. These files still contain them: `autonomy.py`, `autonomy_audit.py`, `autonomy_cli.py` (the trial store and its messages, the `trial state` and `unsafe trial database` errors), `autonomy_final_review.py`, `autonomy_integration.py` (the `trial_expired` event name), `autonomy_policy.py` (`local_trial`, `repair_paths`), `autonomy_state.py` and `local_command.py`.
- **`scripts/compare-audit-composition` still reads the local trial session.** Removed in M8; `mentat audit compare` replaces it.
- **`decision.commit` can burn a token on a transient git failure.** `gitio` reports transient git failures (timeouts and OS errors) as `ValueError`, so a commit that hits one burns its token and returns `stale`. Nothing was written, so the answer is truthful, but the operator must prepare again. Reclassifying `gitio` errors touches the whole codebase and is deferred to a later milestone.
- **A failed open or lock before the write returns `internal`.** Such a failure writes nothing, but the conservative code is used, so the caller reconciles with `decision.get` instead of assuming nothing happened.

## Residual risk

- **Journal integrity relies on operating-system file permissions.** The digests detect accidental and naive edits: an edited, reordered, removed or re-linked entry breaks the chain at the first bad line. A process running as the operator's uid can read the journal and rebuild every digest, and nothing detects that.
- **The docker runner mounts nothing from `STATE`.** Candidate code in a container cannot write the journal.
- **Residual risk: no runner executes candidate code as the operator.** The host runner is removed; candidate code runs only in Docker containers.
- **Tail truncation is not detectable without an external anchor.** Removing whole trailing lines leaves a valid chain. An anchor outside the state directory would be needed to detect it.

## Removed in v2

- Bridge v1, including `approval.*`, `acceptance.*` and `reviewDecision.*`
- The per-call `state` parameter
- `review_decisions.py`, `review-decisions.json`, `approvals/*.json` and `acceptances/*.json`
- `--trusted-chat-approval`
- The `trial-run` command (the trial-only paths that remain are listed under Known deviations)
- The specifications `cockpit-bridge-v1.md`, `cockpit-evidence-projection-v1.md` and `review-decisions-v1.md`, and the fixture `tests/fixtures/cockpit-bridge-v1.json`, which is replaced by `duke-bridge-v2.json`
- Saved evidence without `bundle_format: 2` (refused as an unsupported bundle), and the released and pre-split saved-record corpora with their regeneration script

## Verification

- **Journal tests** (`tests/test_decisions.py`): chain validation; tamper detection for an edited, non-canonical, removed, reordered or re-linked line; each field of the final line edited in turn; an unterminated final line; a partial write, a failed sync and a failed directory sync, each rolled back to `internal`; a failure that is not an ordinary error (such as an interrupt) re-raised after the rollback; a claimed token whose pending file is gone reported as in progress; the pending sweep; and a failed release reported as `internal`; a refused full fsync falling back to `fsync`; a second approval of a scope refused by the writer and the reader, with a changed contract approvable; repeated requestIds and review transitions refused by the writer; separate processes appending under the lock; the `decision.list` budget and its `truncated` output; and the import closure rule that keeps agent and evidence modules away from the writer.
- **Bridge tests** (`tests/test_bridge.py`): requestId idempotency and conflict; a replayed approval after the clock moves; commit after a lost reply; token expiry, single use and survival across a restart; a transient revalidation failure that keeps the token; the replay conflict rule, where only a live token for another decision conflicts; an error after the append that burns the token and reports `internal`; a failed removal of the claimed token that does not change the commit; the 256-pending cap; the 1 MB frame limit and non-UTF-8 frames; token secrecy; a malformed journal surfacing as an error; an assurance over budget surfacing as an error; review transitions and acceptance blocked by a review; and a second approval of a scope refused.
- **CLI tests** (`tests/test_project.py`): the TTY gate, which leaves `pending/` empty.
- **Pairing test** (`tests/test_cli_version.py`): `packageDigest` is stable across processes, and `mentat --version --json` matches `initialize`.
- **Wire fixture** (`tests/fixtures/duke-bridge-v2.json`): the method set equals `METHODS`, and the decision example is a valid journal entry with its real digest.
- **CLI/bridge agreement** (`tests/test_bridge.py`): approval, acceptance and review written through both paths are identical apart from `actor`, `at`, `prev` and `digest` (which hash the earlier line's time).
- **Repository gates:** `scripts/verify-fast` and `scripts/verify`.

## M2 amendment: runner and image operations

Docker is the only runner. The host runner, `hostConsent` and every `runner` parameter are removed from all methods. Requests that carry them are refused with `invalid_request`.

Amendments recorded for M2:
- `initialize` returns `mentat.codex`, the pinned Codex CLI version (`0.174.0`), next to `version` and `packageDigest`.
- Runner image requirement: an image must provide `python3` with its standard library (the modules the worker's REPRODUCE step imports: `ast`, `base64`, `hashlib`, `json`, `operator`), `sh` and `tar`, and run as uid 65534. `mentat image build` probes these and fails the build otherwise.
- Reproducible image ID: `mentat image build` and `runner.image.build` pass `--provenance=false --sbom=false`, so without attestations `imageId` is the image manifest itself. It stays stable while the image config and layers are unchanged, and a rebuild of the same Dockerfile and context gives the same ID (verified live on 2026-12-07: `sha256:b16c08df…` from two repositories), so the pin check holds on rebuild.
- `verification.cancel` refuses runner and image operations with `invalid_request`; they run to completion or failure. A completed outcome is never overwritten by a cancellation message. There is no `operation.cancel` method.
- `runner.start`, `runner.image.build`, and `runner.stop` are refused with `conflict` while a verification receipt is in progress, and `runner.stop` is serialized with runner operations by the bridge reservation lock. The gate reads durable receipts, so it also sees verifications started by another bridge process. Cross-process runner changes made directly with the CLI are not gated. A receipt that cannot be parsed blocks runner changes until it is repaired.
- `runner.stop` is not a durable operation and has no receipt. A failure of the runner is reported as `internal`; only caller errors are `invalid_request`.
- Known deviation: build-flow containers keep a writable root filesystem. Spike on the runner (Colima profile `mentat-runner`): `docker cp` into a `--read-only` container was refused for every path, including tmpfs mounts ("container rootfs is marked read-only"). Build containers still have no network, no capabilities, a non-root user and resource limits.

| Method | Params | Result |
| --- | --- | --- |
| `system.status` | none | `{mentat, codex, runner, operations}` (see below) |
| `runner.start` | `operationId`, optional `recreate` | `operationId`; an operation whose snapshot reports the runner VM state |
| `runner.stop` | none | the runner status after stopping |
| `runner.image.build` | `operationId`, `repo`, optional `revision`, optional `pin` (boolean; true writes the built image into the workspace configuration, as `mentat image build --pin`) | `operationId`; the snapshot's result carries `imageId`, `dockerfileSha256` and `revision` |

`runner.start` and `runner.image.build` are operations: they use the same receipts, snapshots, cancellation and `operation.updated` notifications as verification.

**`operations`.** `system.status` reports the runner and image operations still in progress, derived from their durable receipts, so the answer survives a bridge restart. An entry is omitted when nothing is in progress:

- `operations.runner` is the `operationId` of a running `runner.start`.
- `operations.image` is `{operationId, repo}` for a running `runner.image.build`.

**`conflict` for runner changes.** While any runner or image operation is in progress, `runner.start`, `runner.stop` and `runner.image.build` for a different operation are refused with `conflict`. The error object names the in-progress operation in `operationId`, so Duke can attach with `operation.get`. Replaying the `operationId` that is already running returns it as usual. `conflict` is a definite refusal; nothing was written.

**`next`.** Runner, Codex and runner-preflight failures carry a structured `next` field next to the human `detail` or `error` text. Duke keys its UI on `next`, never on message text. Values:

| `next` | Meaning |
| --- | --- |
| `install_colima` | Colima is not installed. |
| `start_runner` | The runner VM is missing or stopped, its status could not be read, or its host mounts could not be verified. |
| `recreate_runner` | The VM drifted from the pinned configuration, or confirmed host mounts were found. |
| `build_image` | No runner image is pinned: `mentat image build --pin`. |
| `install_codex` | The pinned Codex CLI is missing, unusable or not the pinned version. |
| `sign_in_codex` | Codex is not signed in with ChatGPT. |
| `none` | Nothing to do. |

An unknown mount probe result is non-destructive: `runner.start` re-probes the VM and succeeds once it is reachable and unshared, without recreating it.

`next` appears on `system.status` `runner` and `codex`, on a failed `runner.start` or `runner.image.build` operation (`next` beside `error`), and on an error response whose cause has a next action. `detail` may keep CLI hints for terminal users.

**Error object.** `{code, message}` gains two optional fields, and neither is present on other errors:

- `operationId`: present only on `conflict` (see above).
- `next`: present only when the failure has a next action.

## S1 amendment: exchange slice

This amendment adds the workspace, scope, audit and decision surface for milestone S1. It is normative. The wire format, the notification rule and the error codes are unchanged, except that `not_found` also covers unknown workspaces and audits. Every method is strict: an unknown key, or a missing required key, is `invalid_request`. Duke's routes are documented in `duke/docs/interfaces.md`.

**Identifiers.** A `workspaceId` is a lowercase, hyphenated UUID. An `auditId` is 32 lowercase hex characters (`[a-f0-9]{32}`), chosen by the caller. Operation IDs follow M1.

**State layout.** STATE is the `--state` directory. Duke passes `<dataDir>/assurance`.

```
STATE/runner.lock                              flock held by an audit child from lock acquisition to exit
STATE/workspaces/<wid>/record.json             0600, written once, last, by workspace.create
STATE/workspaces/<wid>/scope.json              0600, audit-scope v1; source_revision is the copy HEAD at save
STATE/audits/.lock                             flock serialising audit.start reservations
STATE/audits/<aid>/receipt.json                0600, atomic write with fsync (evidence.write_record)
STATE/audits/<aid>/receipt.lock                flock for every receipt read-modify-write
STATE/audits/<aid>/owner.lock                  flock taken by the parent before spawn and inherited by the child
STATE/audits/<aid>/cancel                      O_EXCL marker, written once when a cancel is first requested
STATE/audits/<aid>/progress.jsonl              events; the child is the only writer
STATE/audits/<aid>/run.log                     child stdout and stderr (O_APPEND)
STATE/local/<sha16(copy)>/runs/audit-<aid>/    local_command run directory: composition.json, cost.json, audit-scope.json, report.json, state/
STATE/bridge-operations/<opId>/                operation receipts, including workspace.create
<STATE>-copies/.<wid>.partial/                 creation in progress; never read
<STATE>-copies/<wid>/                          the isolated copy
```

The copies root is `<STATE>-copies`, a sibling of STATE, so that no copy sits under STATE. For Duke that is `<dataDir>/assurance-copies/<wid>`. `workspace.create` refuses a repo that is inside STATE or the copies root, or that contains either.

**`record.json`:** `{version:1, workspaceId, sourceRepo, sourceHead, copy, branch:"mentat-coverage", template, createdAt, configCommit, pinCommit, imageId, dockerfileSha256}`. Timestamps use the journal's form (`+00:00`).

**Copy commits.** All commits in the copy use the identity from `_snapshot_env`, with `--no-verify` and `commit.gpgsign=false`. The copy has no remotes. Its branch `mentat-coverage` starts at `sourceHead`.
1. `workspace.create` commit 1 (configuration): `.mentat/workspace.json` and `.mentat/Dockerfile`. The Dockerfile is the `image.init` template, unless the source already has one. `workspace.json` is `default_config`, or the source's file after `validate_config`, with `base_branch` set to `mentat-coverage`, `auto_merge` false, `local_checks`, `source_checks` and `worker_checks` empty, and `scope` set to "Scope not yet defined".
2. `workspace.create` commit 2 (pin): `image.build(copy, HEAD)`, then `image.pin`, which writes `runner.image` into `.mentat/workspace.json`.
3. `scope.save` commit 3, only when a byte changed: `.mentat/workspace.json` (with `worker_checks` set to the plan and `scope` set to the summary), `.mentat/fas.json` and `openspec/specs/<cap>/spec.md`.

**Seeded FAS.** `scope.save` writes `.mentat/fas.json` with `claims: []` and `surfaces: []`, and one record per obligation:
```
{id: requirement_id (given, else uuid5(UUID(workspaceId), obligation.id)), area: "functional",
 statement: <verbatim>, origin: "intended", spec_path: notes_path, status: "unattempted",
 citations: [{path: source, revision: sourceHead, source: "lines A-B, blob <git blob sha at sourceHead>"}]}
```
- For each of the six areas that no obligation covers, it adds a placeholder: `{id: uuid5(UUID(workspaceId), "area:" + area), area, statement: "No <area> requirement is stated in the approved scope; this area is unknown.", origin: "uncertain", spec_path: notes_path, status: "unattempted", citations: []}`.
- `spec_path` of every record is `notes_path`. `spec.md` holds one `<!-- mentat:requirement-id=<uuid>; area=<area> -->` block per record.
- The statement must occur exactly once in the source file at `sourceHead`. The line range comes from that match. Zero or several matches is an `invalid` result.

**Decision kinds (S1)**

| Kind | Subject params | Choices | Notes |
| --- | --- | --- | --- |
| `scope.approval` | `workspaceId` | `approve` | Gate A. Stored with no `reason`. |
| `rule.decision` | `auditId`, `obligationId` | `approve`, `suggest`, `unresolved` | Gate B. `action` is the choice. |

**`scope.approval` subject:** `{workspaceId, copy, revision, scopeDigest, fasDigest, workspaceDigest, imageId}`, computed by `scope.approval_subject(state, workspaceId)`:
- `revision` is the copy HEAD. `scopeDigest` is the sha256 of the `scope.json` bytes. `fasDigest` and `workspaceDigest` are the sha256 of the bytes of `HEAD:.mentat/fas.json` and `HEAD:.mentat/workspace.json`. `imageId` is `runner.image`.
- It refuses when the copy is dirty, when the manifest's `source_revision` is not HEAD, when the image is unpinned, or when `load_scope` fails.
- Any edit changes `revision` or `scopeDigest`, so an earlier approval no longer matches. No explicit invalidation is needed.

**`rule.decision` subject:** `{auditId, obligationId, compositionDigest}`, where `compositionDigest` is the sha256 of the `composition.json` bytes.

**Chain rules.** These apply to the writer and to readers, in addition to the M1 rules:
- `scope.approval` is allowed once per `subjectDigest`. A second is `conflict` ("Scope is already approved").
- `rule.decision` is keyed by `(auditId, obligationId)`. It is allowed when the key has no entry, or when its last entry is `unresolved`. Anything else is `conflict`.
- `reason` is at most 2000 characters. A `rule.decision` entry always carries `reason`, and it is `""` when none was given. `suggest` requires a non-blank reason.
- Request identity for both kinds is the kind, the subject, the choice and the reason.
- `standing()` folds only `review` and `acceptance`, so neither new kind changes review or acceptance status.
- `decision_store.append` writes `reason` for `review` and `rule.decision`.

**Audit receipt (`receipt.json`):**
```
{version:1, auditId, workspaceId, copy, seconds, backend:"codex", createdAt,
 approval:{requestId, entryDigest, subjectDigest}, subject:<scope.approval subject>,
 status, pid?, pgid?, startedAt?, finishedAt?, cancelRequestedAt?, exitCode?, runDir?, compositionDigest?, error?}
```
`backend` is `codex` in S1. `pid` and `pgid` are used only for signalling, never to judge liveness.

**Receipt states**

| `status` | Meaning | Terminal |
| --- | --- | --- |
| `queued` | Reserved and spawned; the child has not yet taken `runner.lock`. | no |
| `running` | The child holds `runner.lock` and is running. | no |
| `cancel_requested` | A cancel was accepted and SIGINT was sent once. | no |
| `completed` | Exit 0 or 3 with `composition.json` present, and the scope digest matches. | yes |
| `failed` | Exit 2, a spawn failure, a scope changed after approval, or a scope digest mismatch. | yes |
| `canceled` | Exit 130, or `KeyboardInterrupt`. | yes |
| `interrupted` | The child exited without a final write. | yes |

**Process model.**

**Start (`audit.start`).**
1. A replay of an existing `auditId` is checked before preflight. If `{workspaceId, seconds}` match, it returns the current snapshot. Otherwise it is `conflict`.
2. Preflight writes nothing on failure. It checks, in order: the workspace exists (`not_found`); no runner-kind operation (`runner.start`, `runner.stop`, `runner.image.build`, `workspace.create`) is in progress (`conflict`, "Wait for the runner operation to finish"); `approval_subject` holds and a `scope.approval` entry matches it (`invalid_request`, "Approve the current scope at Gate A"); `worker_docker.runner_ready(config)` passes (`invalid_request`, with `next`); `codex_status()["ready"]` is true (`invalid_request`, with `next` from `colima.RunnerError`).
3. Under `STATE/audits/.lock`, a copy that already has a `queued`, `running` or `cancel_requested` audit is `conflict` ("An audit is already active for this copy"). Then it creates `audits/<aid>/`, creates and locks `owner.lock`, and writes the receipt as `queued`. A concurrent start that loses this reservation returns the winner's snapshot or `conflict`, by the same comparison as step 1.
4. It spawns the child with `Popen([sys.executable, "-I", "-m", "mentat.audit_run", "--state", STATE, "--owner-fd", N, auditId], cwd=copy, start_new_session=True, stdin=DEVNULL, stdout=run.log, stderr=run.log, pass_fds=(owner_fd,), env={PATH, HOME, TMPDIR, LANG} plus CODEX_HOME, DOCKER_CONFIG, DOCKER_HOST and XDG_* when set, and never API keys or tokens)`, so the child sees the same Codex and Docker settings as preflight. The child is not `mentat audit _run`, so the journal writer stays out of its import closure.
5. Under `receipt.lock`, it writes `pid` and `pgid`, then closes the parent's copy of the owner descriptor. The child keeps the lock, because a flock belongs to the open file description.
6. A spawn failure writes `failed`.

**Child (`mentat.audit_run`).**
1. It emits `phase waiting_for_runner`, takes `flock(runner.lock)` (blocking) and writes `running` with `startedAt`.
2. It recomputes `approval_subject`. If the result differs from `receipt.subject`, it exits `failed` with "Scope changed after approval".
3. It calls `local_command.run(STATE, cost_cap=None, seconds, backend="codex", open_report=False, audit_scope=STATE/workspaces/<wid>/scope.json, run_id="audit-<aid>", progress=Progress(...))`.
4. It maps the exit code:

   | Exit code | Status |
   | --- | --- |
   | 0 or 3, with `composition.json` present | `completed` (3 is a time or plan limit) |
   | 2 | `failed` |
   | 130, or `KeyboardInterrupt` | `canceled` |

5. On `completed`, it checks that `composition.scope_digest` equals `subject.scopeDigest`, and marks `failed` otherwise. It then writes `compositionDigest`, `runDir`, `exitCode` and `finishedAt`, and the final `usage` and `exit` events.

**Cancel (`audit.cancel`).** The cancel first reconciles, as `audit.get` does. Then, under `receipt.lock`, for `queued` or `running` only, and only while `owner.lock` is held, it writes `cancel_requested`. Only a `running` audit is also sent `os.killpg(pgid, SIGINT)`, once; a `queued` child polls `runner.lock` without blocking, re-reads the receipt, and settles `canceled` without running. The child maps a `KeyboardInterrupt` anywhere to `canceled` and ignores SIGINT before its final writes. A repeated cancel does not signal again, because a second SIGINT aborts hard. A terminal status returns the snapshot unchanged.

**Reconcile (every `audit.get` and `audit.list`, and the runner guard).** For `queued`, `running` or `cancel_requested`, the bridge tries `flock(owner.lock, LOCK_EX|LOCK_NB)`. If that succeeds, the child is gone without a final write, and the status becomes `interrupted` with the error "Mentat stopped before the audit finished; start a new audit".

**Survival.** The child runs in its own session, so restarts of the bridge or Duke do not affect it.

**Runner guard.** While any audit is `queued`, `running` or `cancel_requested` (after reconcile), `runner.start`, `runner.stop`, `runner.image.build` and `workspace.create` are refused with `conflict`. The error object is `{code: "conflict", message: "An audit is active; cancel it or wait for it to finish before changing the runner"}`, with no `operationId`.

**Events (`progress.jsonl`).** Each line is `{"seq": n, "at": iso8601Z, "type": ...}`. `seq` starts at 1 and increases by one per line.

| `type` | Fields |
| --- | --- |
| `phase` | `name`: `waiting_for_runner`, `preflight`, `snapshot`, `session`, `report` or `finished` |
| `job` | `jobId`, `kind`, `role`, `loop`, `item`, `status` (`queued`, `running`, `succeeded`, `failed`, `retrying` or `stale`), `attempt` |
| `usage` | `tokens`, `calls`, `failed`, `elapsedSeconds`, `limitSeconds`, `spent`, `cap` (`spent` and `cap` are null on Codex) |
| `exit` | `code`, `status`, `stop` (null, or `"time or plan limit"`, `"interrupted"` or `"failed"`) |
| `truncated` | Written once, as the 20,000th line. After it, only `usage` and `exit` are written. |

Job events come from `Progress.attach(store, meter)`, which reads store events every 1 s and maps them to job statuses (`job_enqueued` to queued, `job_claimed` to running, `job_finished` to its own status, and so on). A `usage` event is written every 5 s from the meter.

**Snapshot (`audit.get`, `audit.start`, `audit.cancel`).** The snapshot is folded from the receipt and `progress.jsonl`:
- `phase` is the latest phase name, or null before the first one.
- `jobs` holds the latest status per `jobId`, at most 500 entries.
- `usage` is the latest usage event without its `type`, `seq` and `at` fields, or null before the first.
- `exit` is the `exit` event, when one exists.
- `logTail` is the last 4 KiB of `run.log`, only when the status is `failed` or `interrupted`.

**Bridge methods.** Each method below is added to the wire.

| Method | Params | Result |
| --- | --- | --- |
| `workspace.create` | `operationId`, `repo` (absolute), `template` (`rust`, `python` or `node`) | `{operationId}` |
| `workspace.get` | `workspaceId` | the record plus `{head, clean, imageId}` |
| `workspace.list` | optional `repo` (absolute) | `{workspaces, creating}` |
| `scope.get` | `workspaceId` | `{status, summary?, plan?, manifest?, scopeDigest?, revision?, fas?, approval, detail?}` |
| `scope.save` | `workspaceId`, `summary`, `plan`, `manifest` | `{status:"saved", scopeDigest, revision, committed, fas, subjectDigest}` or `{status:"invalid", errors}` |
| `audit.start` | `auditId`, `workspaceId`, optional `seconds` | audit snapshot |
| `audit.get` | `auditId` | audit snapshot |
| `audit.events` | `auditId`, optional `after`, optional `limit` | `{events, next, done}` |
| `audit.cancel` | `auditId` | audit snapshot |
| `audit.result` | `auditId` | the result below |
| `audit.list` | `workspaceId` | `{audits}` |
| `decision.prepare` | amended: `scope.approval` and `rule.decision` params below; contract kinds unchanged | `DecisionReview`, or `{entry}` on replay |

**`workspace.create`** is an operation, so it uses receipts, `operation.get` and `operation.updated`. Its binding is `{kind, state, repo (realpath), template}`. Replaying the same `operationId` returns its snapshot. A different binding is `invalid_request`, as in M1.
- It is added to `_RUNNER_KINDS`. It cannot be cancelled, it gates the runner changes listed under the runner guard, and it appears as `operations.image` (`{operationId, repo}`) in `system.status`.
- Refused before an operation exists, with `invalid_request` and nothing written: the repo has no commits, or the repo is inside STATE or the copies root, or contains either.
- If the runner is not ready, the operation ends `failed` with `error` and `next`.
- Its result is `{workspaceId, copy, sourceRepo, sourceHead, branch, head, imageId, dockerfileSha256, logTail}`.
- It builds the copy in `<STATE>-copies/.<wid>.partial/`, renames the directory to `<STATE>-copies/<wid>/`, and only then writes `record.json`. A failure leaves no final directory and no record. The source repo is never written.

**`workspace.get`** returns the record, with `head` (the copy HEAD), `clean` (no uncommitted or untracked changes) and `imageId` (the `runner.image` in HEAD's `.mentat/workspace.json`, or null when unpinned). `not_found` for an unknown workspace.

**`workspace.list`** returns `workspaces`, the records newest first, filtered by `sourceRepo` when `repo` is given. `creating` lists the running `workspace.create` operations as `{operationId, repo}`.

**`scope.get`** returns:
- `status`: `empty` (no `scope.json`), `saved`, or `stale` (the copy is dirty, or `source_revision` is not HEAD). When stale, `detail` names the next action.
- `manifest`: the stored `scope.json` without `source_revision`, with `requirement_id` on every obligation.
- `fas`: `{records, areas}` counts from HEAD's `.mentat/fas.json`.
- `approval`: `{status, subject?, subjectDigest?, entry?}`. `status` is `approved` (a `scope.approval` entry matches; `entry` is included), `needs-approval`, or `unavailable` (`approval_subject` refuses; `detail` says why).

**`scope.save`**
- `summary` is 1–500 characters on one line. `plan` is 1–32 argv lists that satisfy the `validate_config` rules. `manifest` is audit-scope v1 without `source_revision`. `requirement_id` is optional; when absent it is the uuid5 used for its FAS record, so the stored manifest always has one. `notes_path` is required.
- A param that fails these checks is `invalid_request`, as is a dirty copy.
- Validation runs in this order and writes nothing on failure: (1) `load_scope` against the current HEAD; (2) the verbatim search; (3) `validate_specification` on a temporary directory. Any failure returns `{status:"invalid", errors}`.
- On success it writes the seeded FAS and `spec.md`, commits when any bytes changed, and writes `scope.json` with `source_revision` set to the new HEAD, re-checked by `load_scope`.
- It has no `requestId` and is idempotent by content. An identical save makes no commit and returns the same `scopeDigest`, with `committed: false`.

**`audit.start`**
- `seconds` is an integer from 60 to 3600, default 1800. A boolean is `invalid_request`.
- A runner or Codex preflight failure is `invalid_request` with `next`. The `auditId` may be retried, because nothing was written.
- The result is the snapshot, normally `queued`.

**`audit.get`** returns the snapshot: `{auditId, workspaceId, status, createdAt, startedAt?, finishedAt?, seconds, phase, jobs, usage, exit?, exitCode?, compositionDigest?, error?, logTail?, approval}`. It reconciles first. `not_found` for an unknown audit.

**`audit.events`** returns the events with `seq` greater than `after` (default 0), at most `limit` (1–1000, default 1000). `next` is the last returned `seq`, or `after` when none is returned. `done` is true when the status is terminal and no event follows `next`. `not_found` for an unknown audit.

**`audit.cancel`** returns the snapshot, and is idempotent (see Cancel above). `not_found` for an unknown audit.

**`audit.result`** returns:
```
{auditId, compositionDigest, scopeDigest, sourceRevision, checkpoint, exitCode,
 rules: [{obligationId, requirementId, statement, source, components, status, gaps, checks, decision}]}
```
- `status` is `pass`, `violation` or `incomplete`. `gaps` and `checks` (`[{command, status}]`) come from `composition.json`.
- `decision` is `{status, entry?}`. `status` is `none`, or the choice of the latest `rule.decision` entry for `(auditId, obligationId)`; `entry` is that entry.
- `invalid_request` ("No results yet") when `composition.json` is absent. `not_found` for an unknown audit.

**`audit.list`** returns `{audits}`, summaries of the workspace's audits newest first, at most 100 and reconciled as in `audit.get`. A summary is the snapshot without `phase`, `jobs`, `usage`, `exit` and `logTail`, so the response stays within the message limit. `audit.result` reads statements from the run's own `audit-scope.json`, whose digest must equal the composition's `scope_digest`. `not_found` for an unknown workspace.

**`decision.prepare` (S1 kinds).** Params are strict per kind. `contract.approval`, `acceptance` and `review` are unchanged.
- `scope.approval`: `{kind, workspaceId, requestId}`. The result is a `DecisionReview` with `choice: "approve"` and `detail: "Approve the audit scope for this copy"`. Its `artifacts` are, in order: the manifest as pretty JSON (path `audit-scope.json`), `.mentat/fas.json`, `.mentat/workspace.json`, and the `notes_path` spec file. `files` is `[]`. Refused with `invalid_request` when `approval_subject` refuses, and with `conflict` ("Scope is already approved") when the subject already has an approval.
- `rule.decision`: `{kind, auditId, obligationId, action, reason?, requestId}`, where `action` is `approve`, `suggest` or `unresolved`. The result is a `DecisionReview` with `detail: "Record the decision for this rule of the completed audit"`, and `artifacts` and `files` both `[]`. Refused with `not_found` for an unknown audit, and with `invalid_request` when the audit is not `completed`, the obligation is not in the composition, `suggest` has a blank reason, or the reason is over 2000 characters.
- Both kinds replay as in M1: a `requestId` with an entry of identical identity returns `{entry}`; otherwise `conflict`.
- `decision.commit` revalidates by rebuilding the subject from the pending one. Any difference is `stale`.

**Notifications.** The only notification is still `operation.updated`. Audits are polled, and no new notification is added.

**Verification.** The S1 examples in `tests/fixtures/duke-bridge-v2.json` are valid requests and responses. Their digests are real: `subjectDigest` is the sha256 of the canonical JSON of `subject`, and `digest` is `mentat.decisions.digest_of(entry)`. The fixture's method list must equal `METHODS`.

## H1 amendment: scope hardening

This amendment adds the scope draft, dry run, owner requirements and diff to the scope surface for milestone H1. It is normative. The wire format, the notification rule and the error codes are unchanged. Every method is strict, as in S1, so an unknown key is `invalid_request`. Duke's routes are documented in `duke/docs/interfaces.md`.

**Scope form.** A scope form is `{summary, plan, manifest, requirements}`. `summary`, `plan` and `manifest` are as in S1. `requirements` is required and may be `[]`. It holds at most 64 owner requirements, each `{id?, area, statement, origin, source?}` with strict keys. Its manifest holds at most 64 components and 500 obligations; a larger manifest is `invalid_request`.
- `area` is one of the six FAS areas, and `origin` is one of `intended`, `observed`, `inferred` or `uncertain`. A bad value is an `invalid` result.
- `statement` is 1 to 1000 characters and not blank.
- `source`, when given, is a tracked regular file at HEAD, and the statement must occur in it exactly once at `sourceHead`, as for obligations.
- A missing `id` is `uuid5(UUID(workspaceId), "requirement:" + statement)`. IDs are distinct from each other and from every obligation `requirement_id`.

The stored form is normalised: every obligation `requirement_id` and requirement `id` is filled in. Seeding adds one FAS record per requirement after the obligation records and before the area placeholders. Its `citations` is `[]` when `source` is absent.

**Draft record.** `scope.get` returns the stored draft as `draft`: `{version:1, operationId, workspaceId, createdAt, revision, status: valid|invalid, form, errors:[string], agent:{backend, model, tokens, seconds}}`. `revision` is the copy HEAD that was drafted. `form` is normalised whenever it parses, and `errors` are the errors that scope validation reports for it, at most 200; when there are more, the last one reads `... and N more errors`. A draft is never applied to the copy or approved. One draft is kept per workspace, and the next draft replaces it.

**Dry-run record.** `scope.get` returns the record for the current subject as `dryRun.record`: `{version:1, workspaceId, subjectDigest, revision, imageId, scopeDigest, startedAt, finishedAt, checks:[{command, status: passed|failed|incomplete, exitCode: int|null, stdoutTail, reason?}], obligations:[{id, checks:[{command, predicted: pass|violation|incomplete}]}]}`.
- Each distinct plan command runs once, in plan order, with a 600-second timeout, sequentially at the copy HEAD.
- `stdoutTail` is the last 4096 characters of stdout.
- `predicted` is the verdict that the audit's native check rule gives the obligation's check on the full stdout: `pass` for exit 0, `violation` when the exit code and the stdout line match the obligation's witness, and `incomplete` otherwise.

**Change.** A diff entry is `{path, before, after}`, where `before` or `after` is `null` for an added or removed item. Paths are `summary`, `plan/<i>`, `notes_path`, `components/<id>`, `obligations/<id>`, `obligations/<id>/<field>`, `requirements/<id>` and `requirements/<id>/<field>`. Lists keyed by `id` are matched by `id`, and a change list is sorted by path. `against: draft` compares the saved form (`before`) with the draft form (`after`). `against: approved` compares the approved form (`before`) with the saved form (`after`). A side with no form is empty, so every item of the other side is an addition.

**Runner-kind operations.** `scope.draft` and `scope.dryRun` are operations: they use receipts, `operation.get` and `operation.updated`, and they are runner-kind operations.
- Each is refused with `conflict` while an audit or another runner-kind operation is active.
- While either is in progress, `audit.start`, `runner.start`, `runner.stop`, `runner.image.build` and `workspace.create` are refused with `conflict`, and `scope.draft` and `scope.dryRun` refuse each other the same way.
- They cannot be cancelled: `verification.cancel` refuses them with `invalid_request`.
- `system.status` does not report them.
- There are no new notifications.

| Method | Params | Result |
| --- | --- | --- |
| `scope.draft` | `operationId`, `workspaceId` | `{operationId}`. Operation result: `{workspaceId, status: valid\|invalid, errors, revision, tokens}` |
| `scope.dryRun` | `operationId`, `workspaceId` | `{operationId}`. Operation result: `{workspaceId, subjectDigest, passed, failed, incomplete}` |
| `scope.save` (amended) | `workspaceId`, `summary`, `plan`, `manifest`, `requirements` | as S1 |
| `scope.get` (amended) | `workspaceId` | S1 fields, plus `requirements?`, `draft?`, `approved?`, `dryRun`, `changes` and `running` |
| `scope.diff` | `workspaceId`, `against`: `draft` or `approved` | `{changes: Change[]}` |
| `decision.prepare` `scope.approval` | unchanged | the review adds artifact `dry-run.json` |

**`scope.draft`**
- A replayed `operationId` returns its snapshot. A different binding is `invalid_request`. The binding is `{kind, state, workspaceId, revision: HEAD}`.
- Refused before an operation exists, with `invalid_request` and nothing written, when the copy is dirty.
- The operation is uncancellable and runs at most 900 seconds. It fails with `error` and `next` (`install_codex` or `sign_in_codex`) when Codex is not ready.
- The agent answer must be exactly one `write` change to `.mentat/scope-draft.json`, whose content decodes to a JSON object with exactly the four form keys. Otherwise the operation fails with "The agent returned no usable draft" and the previous draft is kept.
- A draft that is stored with validation errors completes with `status: invalid`. It is not a failed operation.
- `scope.get` returns `draft` after completion, and `running.draft` while the operation is in progress.

**`scope.dryRun`**
- A replayed `operationId` returns its snapshot. The binding is `{kind, state, workspaceId, subjectDigest}`.
- `invalid_request` when the scope is unsaved, stale (dirty, or not at HEAD) or unpinned (`approval_subject` refuses). Nothing is written.
- `conflict` when the subject already has a `scope.approval` entry. An approved subject's dry run is final.
- Before approval, a new run replaces the record for that subject. A run whose subject changes before it ends fails with "The scope changed during the dry run; run it again" and writes nothing.
- The operation fails with `error` and `next` when the runner is not ready. The result counts the distinct plan commands as `passed`, `failed` and `incomplete`.

**`scope.save` (H1)**
- `requirements` is required. Unknown keys inside a requirement, and a non-array value, are `invalid_request`. Requirement semantics (area, origin, duplicate IDs, the `source` rule) are `{status:"invalid", errors}`, and nothing is written.
- Otherwise the result is as in S1.

**`scope.get` (H1)**
- `requirements` is the stored form's requirements, when a scope is saved.
- `draft` is the stored draft record, when one exists.
- `approved` is `{subjectDigest, requestId, form}` from the newest `scope.approval` entry for the workspace, with `form` as saved at approval. It is present exactly when there is an approval, that is, when `changes.approved` is not null. Every approval has a saved form, written at save before approval, so an approval without one is `internal`.
- `dryRun` is `{status:"none"}`, or `{status:"done", record}` when a record exists for the current subject. After an edit it is `none`.
- `changes` is `{draft, approved}`. Each is a `Change[]`, or `null` when that side does not exist (no draft, or no approval).
- `running` holds the operation IDs of in-progress `draft` and `dryRun` operations, and is `{}` when neither runs.

**`scope.diff`** returns `{changes}`, computed by Mentat. It is `invalid_request` when that side does not exist.

**`decision.prepare` `scope.approval` (H1)**
- The subject is unchanged from S1.
- It is refused with `invalid_request` ("Run the dry run before approving this scope") when there is no dry-run record for the current subject.
- The artifacts are the four S1 artifacts, then `dry-run.json` (the pretty record).
- The pending `revalidate` holds the sha256 of the record bytes, so a record replaced between prepare and commit is `stale`.

Each H1 example in the fixture is a real wire value. Digests come from `mentat.canonical`, and `scopeGetH1` is the H1 `scope.get` result, while `scopeGet` remains the S1 result.

## H2 amendment: run hardening

This amendment adds the runner queue, reattach, the `responses` backend, the Keychain API key, caps, the streaming audit log and audit notifications for milestone H2. It is normative. It supersedes the S1 statements that audits are polled, that `operation.updated` is the only notification, that `audit.start` takes no backend, and the S1 `exit.stop` values. Every method is strict: an unknown key, or a missing required key, is `invalid_request`. Error codes are unchanged. Duke's routes are in `duke/docs/interfaces.md` (H2 section).

**Queue and tickets.** The queue is per user, because the runner VM is per user. It is not per STATE.
- Root `Q = ~/Library/Application Support/Hypertrial/queue`, taken from `Path.home()`.
- `Q/.lock` is a flock that serialises ticket allocation and listing. `Q/next` holds the last allocated sequence number in decimal.
- `Q/<seq:010d>.json` is a 0600 ticket `{version:1, seq, kind: audit|verification|autonomy, ref, state, label, owner, createdAt, startedAt?}`.
- `Q/runner.lock` is held by the running ticket. It replaces `STATE/runner.lock`.
- `Q/owners/<seq>.lock` is the owner lock of a CLI ticket (`verify`, autonomy). Audits and bridge verifications use their own `owner.lock`.
- A ticket is live while its owner lock is flock-held. Listing unlinks dead tickets.
- The head is the live ticket with the lowest `seq`. Only the head takes `runner.lock`. Order is FIFO by reservation, with no priority.
- `ref` is an `auditId`, an `operationId` or a CLI label. `label` is the copy path or repo path. `state` is the absolute STATE path.
- Queued work: audits, verifications (bridge and `mentat verify`) and autonomy runs. Build-flow Codex tasks never queue, because they run on the host only; their verifications do queue.
- Lock order extends S1: `bridge-operations/.reservation.lock` → `audits/.lock` → `Q/.lock` → `receipt.lock`.

**Keychain.** The API key is a generic password, service `org.hypertrial.mentat.openai`, account `api-key`. It is the only key source. The environment and dotfile sources are removed, but Codex's own environment scrub stays.
- Every access goes through `/usr/bin/security`. The secret enters only on stdin. Set runs `security -i` with `add-generic-password -U -s … -a … -w <key>`. Read runs `find-generic-password -s … -a … -w`. Clear runs `delete-generic-password -s … -a …`.
- The accepted format is `sk-[A-Za-z0-9_-]{20,200}`. The key never appears in argv, in an error, in a log or in SQLite.
- A set reads the key back and requires it to equal the new key. A clear requires the key to be absent. Any `security:` diagnostic on stderr is a failure, even when the exit code is 0. A failure other than "not found" is `internal`.

**Backends and caps.**
- `backend` is required and is `codex` or `responses`.
- Both backends: `seconds` is 60–3600, default 1800.
- `responses` only: `costCap` is in dollars, 0.50–50, default 2.00. On `codex`, `costCap` is refused with `invalid_request`.
- Preflight: on `codex`, `codex_status().ready` must be true. On `responses`, a key must be set; otherwise `invalid_request` with "Set the OpenAI API key in Setup". The key check runs before the runner guard, so a Keychain read never holds the runner.
- Each in-flight call on `responses` holds a reservation of $0.50 (a shortcut, see `local_command`), and a call starts only when its reservation fits under the cap beside settled spend and the other reservations. Spend therefore stays within the cap when each call costs no more than its reservation.
- Usage: on `responses`, `tokens` is null and `spent` and `cap` are numbers. On `codex`, `spent` and `cap` are null.

**Process model.**
- `runqueue.py` (no journal imports) provides `enqueue(kind, ref, state, label, owner) -> seq`, `turn(seq, cancelled)`, `entries()` and `position(seq)`.
- `turn` is a context manager. It polls every 0.2 s, takes `runner.lock` only at the head, writes `startedAt` into the ticket and, on exit, unlinks the ticket and then releases the lock. It raises `Canceled` when `cancelled()` is true. A verification cancelled before its turn settles `canceled`.
- `position` is the 1-based index of a ticket among live tickets in `seq` order. The head is position 1, whether it runs or is about to start.
- `audit.start`, after its reservation under `audits/.lock`, enqueues the audit with `owner = audits/<aid>/owner.lock` and stores `queueSeq` in the receipt before the spawn. A spawn failure prunes the ticket.
- The child first starts a reaper, `python -I -m mentat.reaper --owner-pid <pid>`, with `start_new_session=True` and a stdin pipe the child keeps open. Every spawn writes `+<pgid>` to the reaper and every reap writes `-<pgid>`.
- The reaper, on EOF (the child exited, including by SIGKILL), sends SIGKILL to each registered group still live, then runs `docker --context colima-mentat-runner rm -f -v` for containers labelled with the owner pid. It exits 0 and never reads STATE.
- The child emits `phase waiting_for_runner`, and `queue {position}` whenever its position changes, then waits in `turn`. A cancel while queued settles `canceled` without running.
- Reconcile to `interrupted` is unchanged. It also prunes the ticket.
- Verification: `operation_start(kind=verification)` enqueues under the reservation lock with `owner = <op>/owner.lock`. `operation_run` wraps the verification in `turn`, with `cancelled` = the cancel file exists. While waiting, the snapshot carries `queuePosition`.
- `mentat verify` and `mentat autonomy run|resume` hold a CLI ticket for the whole command.
- Runner guard: while any live ticket exists, in any STATE, `runner.start`, `runner.stop`, `runner.image.build`, `workspace.create`, `scope.draft` and `scope.dryRun` are refused with `conflict`: "The runner queue is not empty; wait for queued work to finish before changing the runner". The error has no `operationId`. This replaces the S1 audit guard.
- `audit.start` is not refused by the queue. While a `scope.draft` or `scope.dryRun` operation runs, it keeps the H1 refusal.

**Audit receipt.** Adds `backend: codex|responses`, `costCap: number|null` (dollars; null on `codex`) and `queueSeq: int`. Replay identity is `{workspaceId, seconds, backend, costCap}`, where `costCap` is the stored value (2 on `responses` when omitted). The audit directory gains `reaper.pid`, which is informational. Receipt states are unchanged.

**Policy.** `policy.json` has exactly one schema, `schema_version: 4`. It has the fields of v2, a required `review_rounds` (1–5), an optional `merge_policy` (whose presence means controller-private merge), and `audit: {base, request_id}` in audit mode, which replaces `local_trial`. Any other version is refused with "unsupported local policy; use a new --state".

**Events (`progress.jsonl`).**
- New `queue {position}`.
- `usage.tokens` is `int|null`. `spent` and `cap` are as in the Usage rule above.
- `exit.stop` is `time limit | plan limit | cost cap | interrupted | failed | null`, taken from the `reason` that `cost.json` records. `time limit` is a timeout, `plan limit` is the ChatGPT plan limit, and `cost cap` is a capped run. The exit code mapping is unchanged from S1. Exit 3 with `composition.json` is `completed`.
- Ordering invariants, checked by `tests/audit_events.py::assert_ordered` and mirrored in TypeScript:
  1. `seq` starts at 1 and increases by 1.
  2. The first event is `phase waiting_for_runner`.
  3. Phases never repeat and follow `waiting_for_runner < preflight < snapshot < session < report < finished`. Any phase may be missing on an early failure.
  4. `queue` events occur only before `preflight`.
  5. `job` events occur only after `phase session`, and `session` precedes `attach`.
  6. There is exactly one `exit`, and it is the last line. The line before it is `phase finished`, and the line before that is the final `usage`.
  7. Across a queue, B's `preflight.at` is at or after A's `exit.at` when `B.queueSeq > A.queueSeq`, and B's `startedAt` is at or after A's `finishedAt`.
- `run.log` also gets one line per `phase`, `job` and `queue` event: `HH:MM:SSZ phase <name>`, `HH:MM:SSZ job <item> <kind> <status> (attempt <n>)` or `HH:MM:SSZ queue <position>`.

**Notifications.** The bridge sends these only from `serve()`, and they are the only notifications besides `operation.updated`.
- `audit.updated {auditId, workspaceId, status, progressBytes, logBytes}`. An `AuditWatcher` thread polls every 0.5 s. It sends the notification for each audit of this STATE that is queued, running, `cancel_requested` or was active on the previous tick, whenever `(status, progressBytes, logBytes)` changes. `progressBytes` and `logBytes` are the sizes of `progress.jsonl` and `run.log`. The first tick after the bridge starts sends every active audit, which is how a restarted bridge reattaches.
- `queue.updated {entries}` whenever the `queue.list` entries change.
- `operation.updated` is unchanged, except that `operation_get` inside `operation_run` is wrapped in `try`. On failure the bridge sends `{operationId, kind, status:"failed", error}` built from the raw receipt.

**Bridge methods.** Strict params as stated.

| Method | Params | Result |
| --- | --- | --- |
| `audit.start` (amended) | `auditId`, `workspaceId`, `backend`, `seconds?`, `costCap?` | audit snapshot |
| `audit.get` (amended) | `auditId` | snapshot, with `backend`, `costCap` (null on `codex`) and `queuePosition` (int, only while queued) |
| `audit.log` | `auditId`, `after?`, `limit?` | `{text, next, size, done}` |
| `queue.list` | none | `{entries}` |
| `settings.setApiKey` | `key` | `{set:true, last4}` |
| `settings.clearApiKey` | none | `{set:false, last4:null}` |
| `system.status` (amended) | none | adds `apiKey: {set, last4, error?}` (`last4` null when unset; `error` only when the Keychain could not be read, with its message and never the key) and `queue: {length}` |
| `operation.get` (amended) | `operationId` | verification snapshots add `queuePosition` while waiting |

- **`audit.start`**: `backend` must be `codex` or `responses`. `costCap` is valid only on `responses`, and a missing `costCap` is stored as 2.00. The `seconds` and `costCap` rules are in Backends and caps. Preflight writes nothing on failure. A reused `auditId` with another `{workspaceId, seconds, backend, costCap}` is `conflict`.
- **`audit.log`**: `after` is a byte offset, an integer from 0 to `size`; a larger value is `invalid_request`. `limit` is 1–65536, default 65536. `size` is the length of `run.log` and `done` is true when the audit is terminal and `next == size`. The status is read before the file, so a terminal audit's log is complete.
  - With `after`, `text` is the bytes from `after` up to `limit`. When the audit is not terminal and the window holds a `\n`, `text` is cut back to its last `\n`. `next` is `after + len(text)`. With no `\n` in the window, `text` is the whole window and `next` advances past it, so a terminal unterminated tail is never dropped.
  - Without `after`, the window is the last `limit` bytes. If the window does not start at offset 0 and the byte before it is not `\n`, `text` starts after the window's first `\n`, and the same cut applies. With no `\n` in the window, `text` is the whole window.
  - `text` is decoded as UTF-8 with `replace`. `not_found` for an unknown audit.
- **`queue.list`**: `entries` is ordered by `position` and holds `{position, kind, ref, label, local, running, createdAt}`. `local` is true when the ticket's `state` is this bridge's STATE. A foreign entry shows only `kind`, `position`, `running` and `local: false`.
- **`settings.setApiKey`**: the key must match `sk-[A-Za-z0-9_-]{20,200}`, or the result is `invalid_request` with "The key must be sk- followed by 20 to 200 letters, digits, - or _". The error never echoes the key. Keychain failure is `internal`.
- **`settings.clearApiKey`** is idempotent.
- **`system.status`**: `apiKey` is read from the Keychain on first use and then kept current by `settings.setApiKey` and `settings.clearApiKey`, so a status poll never runs `security`. `queue` comes from the queue.
- **`operation.get`**: a verification waiting in the queue has `status: running` and `queuePosition`.
- Methods with no params (`queue.list`, `settings.clearApiKey`, `system.status`) refuse any key with `invalid_request`.
- Each error code is as in the table at the top. `conflict` is used for the runner guard and for a reused `auditId`. No new codes are added.

**CLI parity.**

| Command | Service |
| --- | --- |
| `mentat audit start WID [--backend codex\|responses] [--time N] [--cost-cap USD] [--wait] [--json]` | `audit.start`. `--cost-cap` is refused with Codex. |
| `mentat audit log AID [--follow]` | `audit.log`. `--follow` pages until `done`. Ctrl-C stops following without cancelling. |
| `mentat queue [--json]` | `queue.list` |
| `mentat settings api-key set` | `settings.setApiKey`. Reads the key with `getpass` on a TTY, or one line from stdin when there is no TTY. It never takes the key in argv. |
| `mentat settings api-key clear\|status` | `settings.clearApiKey`, or the `system.status` `apiKey` field |
| `mentat workspace create`, `runner start`, `image build` | operation receipts through `Bridge.operation_start`, polled with `operation_get` every 1 s. Ctrl-C ends the CLI, and the receipt reconciles to `interrupted`. |
| `mentat verify`, `mentat autonomy run\|resume` | hold a queue ticket |
| **Deleted:** bare `mentat` and `mentat check`, and their root options `--cost-cap`, `--time`, `--no-open`, `--keep-snapshot` and `--agent-backend` | replaced by `workspace` → `scope` → `audit start` |

Each H2 example in `tests/fixtures/duke-bridge-v2.json` is a wire value under this amendment. The S1 examples `auditStartRequest`, `auditQueued`, `auditRunning`, `auditCompleted` and `auditInterrupted` predate `backend` and `costCap`. They are superseded by the H2 examples. The implementation removes them, and updates the tests that assert their key sets, in the same change.

## H3 amendment: results hardening

This amendment adds intent answers, Run Again campaigns, the owner context, carried reviewed requirements and audit questions for milestone H3. It is normative. It supersedes the S1 `audit.result` result, and the H2 `audit.start` params and replay identity for Run Again, as stated below. The wire format, the notification rule and the error codes are unchanged. Every method is strict, as in H2. Duke's routes are in `duke/docs/interfaces.md` (H3 section).

**Identifiers.** A `campaignId` is 64 lowercase hex characters, `[a-f0-9]{64}`. A `questionId` is `Q-[a-f0-9]{10}`. `auditId` and `requestId` are as before.

**Campaigns.** A campaign is the set of audits of one approved scope. Its `campaignId` is the `subjectDigest` of that scope's `scope.approval` entry. The chain allows one such entry per subject digest, so each approved scope has one campaign. Editing the scope and approving it again starts a new campaign, and nothing carries over. Membership is read from each audit receipt's `campaignId`, over every receipt of the workspace with no page limit. A receipt without one is not a member.

State, added to the S1 layout:
```
STATE/campaigns/<campaignId>/campaign.json    0600, written once, with the first audit of the campaign (evidence.write_record)
STATE/audits/<aid>/owner-context.json         0600, written by the parent in the reservation, before spawn; immutable
STATE/audits/<aid>/reviewed/manifest.json     0600, written by the child after a completed run whose composition has a checkpoint
STATE/audits/<aid>/reviewed/<sha256>          carried bytes, named by their sha256
```
`campaign.json` is `{version:1, campaignId, workspaceId, approval:{requestId, entryDigest, subjectDigest}, cap:3, createdAt}`. Membership is never stored; it is derived from receipts.

**Receipt fields.** The audit receipt gains `campaignId`, `run`, `againOf` (null for run 1) and `ownerContextDigest` (the sha256 of the `owner-context.json` bytes). It gains `stop`, the run's `exit.stop` (`time limit`, `plan limit`, `cost cap`, `interrupted`, `failed`, or null), set when the audit settles. It gains `reviewed` (boolean) when the completed run has a checkpoint. The snapshot and the `audit.list` summary carry `campaignId`, `run` and `againOf`.

**Run number and cap.** `run` is the number of completed members created before the audit, plus 1. Only completed members count toward the cap. A failed, canceled or interrupted run is retried from the same `againOf` and keeps its run number.

**Stop rules.** These are evaluated over the completed members in `createdAt` order, and the first rule that matches applies.

| Reason | Condition | `detail` |
| --- | --- | --- |
| `all_pass` | every rule of the latest completed run has status `pass` | Every rule passes. |
| `run_cap` | three completed runs | Three runs reached. |
| `two_cutoffs` | the last two completed runs both have `stop` `time limit`; a plan limit or cost cap stop does not count | Two runs in a row stopped at the time limit. |

**Run Again** is allowed when there is a latest completed run L, no stop rule applies, no member is active, and every rule of L has a `rule.decision`. `unresolved` counts as decided.

### Decision kind `intent.answers`

| Kind | Subject params | Choices | Notes |
| --- | --- | --- | --- |
| `intent.answers` | `auditId`, `questionId`, `reportDigest` | `answer` | An Owner's answer to one question of a completed run. The `reason` carries the answer. |

- `reportDigest` is the sha256 of the run's `report.json` bytes.
- The `reason` is required. It must be non-blank, at most 2000 characters, and free of NUL.
- The chain allows at most one entry per `(auditId, questionId)`. A second one is `conflict` ("Question already answered for this run").
- `decision.prepare` is refused with `not_found` for an unknown audit. It is refused with `invalid_request` when the audit is not `completed`, when `questionId` is not among that run's `report.json` questions, or when the reason is not valid.
- `decision.commit` rebuilds the subject. A different `reportDigest` is `stale`.
- Request identity is `(kind, {auditId, questionId}, None, "answer", reason)`, as for `rule.decision`.
- `decisions.REASON_KINDS` is public and covers `intent.answers`. `decision_store.append` uses it.
- `standing()` still folds only `review` and `acceptance`.

### Campaign start, Run Again and the owner context

**`audit.start` with `againOf`.** The H2 preflight runs first and is unchanged. Under the audit reservation lock (`STATE/audits/.lock`), `campaign.admit` runs these checks in order. Each refusal writes nothing.

| Condition | Code | Message |
| --- | --- | --- |
| `againOf` is unknown | `not_found` | Audit not found |
| `againOf` belongs to another workspace | `invalid_request` | That audit belongs to another workspace |
| `againOf`'s approval `subjectDigest` is not the current one | `conflict` | The scope changed after that run. Start a new audit. |
| a member is active | `conflict` | An audit is already active for this copy |
| no `againOf`, but a completed member exists | `conflict` | This scope already has results. Use Run Again. |
| `againOf` is not the latest completed member | `conflict` | Run Again starts from the latest completed run (run N). |
| a stop rule applies | `conflict` | Campaign finished: `<detail>` |
| a rule of `againOf` has no decision | `conflict` | Decide every rule of run N before running again. |

- Run Again takes its `backend` and `costCap` from the parent. With `againOf`, the params are `{auditId, workspaceId, againOf, seconds?}`, and `backend` or `costCap` is `invalid_request`.
- `seconds` defaults to the parent's value on Run Again, and to 1800 otherwise. It is still 60 to 3600.
- The replay identity is `{workspaceId, seconds, backend, costCap, againOf}`, using the stored values. This supersedes S1's `{workspaceId, seconds}` and H2's identity without `againOf`.
- Once admitted, the service writes `campaign.json` if it is absent. It writes `owner-context.json` inside the reservation, before the spawn, and puts `campaignId`, `run`, `againOf` and `ownerContextDigest` in the queued receipt.

**Owner context.** `owner-context.json` is:
```
{version:1, auditId, campaignId, run, againOf,
 suggestions:[{obligationId, feedback, entryDigest}],
 answers:[{questionId, question, answer, auditId, entryDigest}],
 carried: null | {fromAudit, checkpoint, files:[{path, sha256}]}}
```
- `suggestions` holds the latest `rule.decision` of `againOf` for each rule, where its choice is `suggest`. `feedback` is its reason.
- `answers` holds the latest `intent.answers` entry for each `questionId` over all completed members of the campaign. `auditId` names the run it was given on.
- `carried` comes from the newest member with a version 2 `reviewed/manifest.json`, and is null when there is none. Run 1 has empty lists and `carried: null`.
- The parent builds the file from Mentat's journal. The audit child never reads the journal.

**Reviewed FAS carry-forward.** When a run completes and its composition has a checkpoint, the child copies the checkpoint's file mappings into `reviewed/`. The copy is `reviewed/manifest.json`, which is `{version:2, checkpoint, files:[{path, sha256, bytes}]}`, plus one file per path, named by its sha256. Only mappings are carried, never observations; see `local-audit-mapping-carry.md`.
- The requirements and the specs they cite are read from the run's base revision (`composition.snapshot_revision`). `.mentat/fas.json` is rebuilt from them: the base requirements unchanged, `claims` empty, and the checkpoint's surfaces. A surface keeps its `mapped` status and the requirement IDs that are in the base; every other surface, and any mapped surface with no base ID left, is `unexamined` with no IDs. Notes are dropped.
- The paths are `.mentat/fas.json` and every distinct `spec_path` of the base FAS's requirements. Each `spec_path` matches `openspec/specs/[^/]+/spec\.md`, the `notes_path` grammar.
- At most 32 files including the FAS, and each at most 1,000,000 bytes, which is the committed-file read limit of `gitio`.
- Every path must be a safe relative path (`safe_relative_path`) that matches the grammar above, or nothing is carried.
- The copy is staged in `reviewed.partial/` and renamed to `reviewed/` only when every file and the manifest are written, so `reviewed/` is never partial.
- On any refusal, nothing is written, the receipt gets `reviewed: false`, and the run's status does not change.
- The carried files are never committed to the copy. Commit gates depend on the copy's revision, so an overlay is used instead.

**Trust model.** A Run Again carries the last reviewed FAS forward, as the Owner decided. The Owner's Run Again action is the consent for that carry. The carried FAS is produced by Mentat's review jobs, and it is not approved at Gate A. Run N+1 audits it. The approval's `fasDigest` stays the seeded one. The carried file digests are in `owner-context.json`, and the receipt binds that file through `ownerContextDigest`, so the run's FAS is fixed by the receipt. `audit_run.result` reports it as `carried: {fromAudit, fasSha256}` or null. The wire `audit.result` does not carry that field yet, because Duke's `auditResult` schema is strict and has no such field.

**Child.** `audit_run` does the following.
1. It reads `owner-context.json`. It fails the run with "Owner context does not match its receipt" when the sha256 is not `ownerContextDigest`, or when a carried file is missing or its sha256 differs.
2. It builds `OwnerContext(feedback, answers, overlay)` and passes it as `local_command.run(owner=...)`.
3. On `completed` with a non-null checkpoint, it extracts `reviewed/` from `runDir/repo` at `composition.checkpoint`.

**`local_command.run(owner=...)`.** The owner path is used by audits only.
- `intent.md` is not read. Answers, messages and retained questions come from the owner context. Messages carry the origin "from Mentat's decision journal".
- The overlay is written into the private snapshot after the copy. Overlay paths must match the manifest grammar above, and `.mentat/workspace.json` is refused. The copy is never changed. The source check still applies, so an overlay cannot change an approved obligation source.
- The Coordinator receives `owner_feedback`. Each text is 1 to 2000 characters, and each key must be an obligation ID in the scope. Each obligation with feedback gets an `owner_feedback` field in its source context, and the prompt says the feedback does not change approved statements.
- The Coordinator records an `owner_context` event in its run's state event store, with `feedback`. This is internal and is not a `progress.jsonl` event. The answers the run saw are recorded in `owner-context.json`, which the receipt binds through `ownerContextDigest`.
- Without `owner`, behaviour is unchanged. Bare `mentat` still reads `intent.md`.

### Methods (H3)

| Method | Params | Result | Errors |
| --- | --- | --- | --- |
| `audit.start` (amended) | `auditId`, `workspaceId`, `backend`, `seconds?`, `costCap?`; or with `againOf`, `auditId`, `workspaceId`, `againOf`, `seconds?` | audit snapshot | The H2 preflight, and the `againOf` table above. A reused `auditId` with other content is `conflict`. |
| `audit.get` and `audit.list` (amended) | unchanged | the snapshot and summary gain `campaignId`, `run` and `againOf` | unchanged |
| `audit.result` (amended) | unchanged | adds `campaignId`, `run`, `reportDigest` and `questions` (below) | unchanged; `invalid_request` ("No results yet") when there is no composition |
| `campaign.get` (new) | `campaignId` | `{campaignId, workspaceId, cap: 3, runs, stop, again}` (below) | `invalid_request` for a malformed `campaignId`; `not_found` ("Campaign not found") when no `scope.approval` entry has that subject digest |
| `decision.prepare` (amended) | adds `intent.answers`: `{kind, auditId, questionId, reason, requestId}`, strict, with `reason` required | `DecisionReview`, or `{entry}` on replay | the `intent.answers` rules above |

**`audit.result` questions.** Each rule is as in S1. The result also has:
- `campaignId` and `run`.
- `reportDigest`, the sha256 of `report.json`.
- `questions`: `[{questionId, question, source, requirementId, answer}]`, from `report.json`. `source` is `uncertain_requirement`, `deferral` or `agent`. `requirementId` is `null` when the question has none. `questions` is `[]` when the report has no questions.
- `answer` is `{status: "none"}`, or `{status: "answered", entry, auditId}`. `entry` is the campaign's latest `intent.answers` entry for that `questionId`, and `auditId` names the run it was given on. An answer therefore stands across runs when a later run has the same question ID.

**`campaign.get` result.**
```
{campaignId, workspaceId, cap: 3,
 runs: [{auditId, run, againOf, status, exitCode?, passed, rules: [{obligationId, status, decision}]}],
 stop: null | {reason, detail},
 again: {allowed, from, detail?, carries?: {suggestions, answers, fasFrom}}}
```
- `runs` holds every member in creation order, and is `[]` when nothing has run. `status` is the receipt's status, and `exitCode` is present once the run has one.
- `passed` is true only for a completed run in which every rule has status `pass`. `rules` is `[]` unless the run is completed.
- Each rule's `status` is `pass`, `violation` or `incomplete`. Its `decision` is `none` when it has no `rule.decision`, and otherwise the latest choice: `approve`, `suggest` or `unresolved`.
- `stop` is the first stop rule that applies, or null.
- `again.from` is the `auditId` of the latest completed run, or null when there is none. `again.allowed` follows the Run Again rule above.
- `again.detail` is present when Run Again is not allowed and a completed run exists. It is the message of the first failing condition in the `audit.start` table.
- `again.carries` is present only when allowed. `suggestions` and `answers` are the counts in the owner context. `fasFrom` is the `auditId` of the newest member with a version 2 `reviewed/`, or null.

### CLI parity (H3)

All of these call `mentat.service`, so the cap is enforced in the service for both shells.

| Command | Service |
| --- | --- |
| `mentat audit again AID [--time N] [--wait] [--json]` | `audit.start{againOf: AID}` with a new `auditId` in the workspace of AID. A refusal prints the detail and exits non-zero. `--wait` works as in `audit start`. |
| `mentat campaign show CAMPAIGN_ID [--json]` | `campaign.get{campaignId}`, the same `campaignId` as the method |
| `mentat intent answer AID QUESTION_ID --answer TEXT` | `intent.answers`. Without a TTY it refuses before anything is written, so `pending/` stays empty. With a TTY it prints the question and asks for confirmation. |
| `mentat audit result AID [--json]` | unchanged command; the output includes `questions` |

### Supersedes

- The S1 `audit.result` shape is extended as above. The S1 example `auditResult` is kept unchanged, and it is a subset of the H3 result. `auditResultWithQuestions` is the complete H3 result.
- The H2 `audit.start` params and replay identity are extended for `againOf`.
- The audit path no longer reads `.mentat/intent.md`. Answers come from `intent.answers`.

### Verification

- Every H3 example is a wire value. `subjectDigest` is the sha256 of the canonical JSON of `subject`, and `digest` is `decisions.digest_of(entry)`.
- `reportDigest` is the sha256 of `json.dumps(report, indent=2, sort_keys=True) + "\n"`, which is the `report.json` format of `local_report`. The example report is the `auditReportExample` entry, which holds only the `questions` field.
- The fixture's method list equals `METHODS`, and includes `campaign.get`.
- The examples are `campaignGetRequest`, `campaignEmpty`, `campaignOpen`, `campaignStopped`, `campaignAgainBlocked`, `auditAgainRequest`, `auditAgainQueued`, `auditAgainCapConflict`, `auditList`, `intentAnswerRequest`, `intentAnswerReview`, `intentAnswerEntry` and `auditResultWithQuestions`. The three H2 snapshots `auditQueuedPosition`, `auditRunningResponses` and `auditCompletedCostCap` gain `campaignId`, `run` and `againOf`.

## M8 amendment: cohort runs and evidence

This amendment adds blind cohort import and runs, the composition check fields, evidence bundles and their verification for milestone M8. It is normative. It amends the `evidence.export` shape of S1, and it supersedes the S1 composition check shape `{command, status}`. The wire format, the notification rule and the error codes are unchanged. Every method is strict, as in H2. Duke's routes are in `duke/docs/interfaces.md` (M8 section).

**Identifiers.** A `cohortId` is 32 lowercase hex characters (`[a-f0-9]{32}`), chosen by the caller, as `auditId` is. A `slot` is `control` or matches `[a-f0-9]{8,64}`. `control` is the labelled reference run and is not blind. A slot's `auditId` is not chosen by the caller: it is the first 32 hex characters of the sha256 of `<cohortId>/<slot>`, so a replayed start finds its own receipts. `campaignId` and `auditId` are as before.

**State layout.** The cohort state is added to the S1 layout.
```
STATE/cohorts/<cohortId>/cohort.json              0600, written once and last at import (evidence.write_record)
STATE/cohorts/<cohortId>/cases/<slot>/scope.json  canonical.json_bytes({**approved form manifest, source_revision: <case revision>})
STATE/cohorts/<cohortId>/files/<sha256>           applied bytes: workspace.json, fas.json and every carried spec file
<STATE>-copies/cohorts/<cohortId>/<slot>          git clone --no-hardlinks of the case folder, remotes removed; never committed to
```

`cohort.json`:
```
{version:1, cohortId, workspaceId, folder, createdAt,
 approval:{requestId, entryDigest, subjectDigest},          // the source workspace's current scope.approval at import
 applied:{config:{path:".mentat/workspace.json", sha256},
          files:[{path, sha256}],                           // .mentat/fas.json plus spec paths (H3 carried grammar)
          fas:{origin:"reviewed"|"approved", fromAudit: aid|null, checkpoint: sha|null}},
 obligations:[obligationId…],                               // approved manifest order
 cases:[{slot, copy, revision, scopeDigest}],              // control first, then hex ascending
 deviations:[{kind:"source_revision_replaced",
              detail:"Each case runs the approved scope with source_revision set to the case's commit."}]}
```

Where the applied files come from:
- `config` is the bytes of `.mentat/workspace.json` at the approved revision of the source copy (`gitio.read_file`).
- `fas` is the newest member of the approved scope's campaign that has a version 2 `reviewed/manifest.json` (the H3 rule). A version 1 manifest is ignored. Its files are copied from `audits/<aid>/reviewed/`.
- If no member has one, `fas` is the approved FAS and the `notes_path` spec at the approved revision, with origin `approved`.

**Case subject.** This is a cohort audit's `receipt.subject`:
```
{cohortId, slot, copy, revision, scopeDigest, fasDigest, workspaceDigest, imageId}
```
- `copy` is the case copy, and `revision` is its HEAD.
- `scopeDigest` is the sha256 of the case `scope.json`. `fasDigest` is the sha256 of the applied FAS.
- `workspaceDigest` and `imageId` are the approved subject's values. The sha256 of the applied config must equal `workspaceDigest`.
- `case_subject(state, cid, slot)` recomputes the subject. It fails when the copy is dirty, when HEAD is not the recorded revision, or when an applied file or a case scope differs from its recorded digest.

**Cohort audit receipt.** This is the S1/H3 receipt plus `cohortId` and `slot`.
- `workspaceId` is the source workspace, and `approval` is the source approval. `subject` is the case subject, and `copy` is the case copy.
- `campaignId`, `run` and `againOf` are `null`.
- `backend`, `seconds` and `costCap` are the values given to `cohort.start`.
- `audit_run.list(state, wid)` excludes every receipt with a `cohortId`, so cohort runs are never campaign members and never Results rows.

**Cohort `owner-context.json`:**
```
{version:1, auditId, cohortId, slot, suggestions:[], answers:[], carried:null,
 applied:{config: sha256, files:[{path, sha256}]}}
```
`applied` names bytes in `cohorts/<cohortId>/files/`. The child fails the run with "Owner context does not match its receipt" when a digest differs, as in H3.

**Control gate.** When a non-control case's turn comes, after its queue turn and before its audit runs:
- The case reads the control's receipt. Unless the control is `completed` and every rule of its result is `pass`, the case settles `canceled` with exit code 130 and `error: "The control did not pass, so the cohort stopped."`. It makes no model call.
- `cohort.get` reports such a case as `skipped`.

### Methods (M8)

| Method | Params | Result | Errors |
| --- | --- | --- | --- |
| `cohort.import` (new) | `cohortId`, `workspaceId`, `folder` (absolute) | cohort (below) | `invalid_request`: the folder is not a directory, or is inside or contains STATE or the copies root; no `control/`; no case; more than 32 cases; an entry that is not `control` or a matching hex name ("The cohort folder may hold only control/ and hexadecimal case folders", naming no entry); a slot that is not the root of a Git repository with a commit ("Case <slot> is not a Git repository with a commit"); "Approve the current scope at Gate A"; an approval with no saved form (made before H1). `not_found`: workspace. `conflict`: `cohortId` reused with another `{workspaceId, folder}`. A replay with the same `{workspaceId, folder}` returns the stored cohort. A refusal writes nothing, and a failed clone removes its partial copies. |
| `cohort.start` (new) | `cohortId`, `backend` (required: `codex` or `responses`), `seconds?` (60–3600, default 1800), `costCap?` (`responses` only) | cohort | `not_found`. `conflict`: already started with other `{backend, seconds, costCap}` (the same values replay); "The cohort copy changed; import the cohort again" when any case subject does not hold; "Wait for the runner operation to finish" while a runner-kind operation runs. Preflight errors as for `audit.start`. |
| `cohort.get` (new) | `cohortId` | cohort | `not_found` |
| `cohort.list` (new) | `workspaceId` | `{cohorts:[{cohortId, createdAt, status, cases}]}`, newest first | `not_found` |
| `evidence.export` (amended) | `{runId, out, repo?, base?}` (unchanged); or `{campaignId, out}`; or `{cohortId, out}`. Strict and disjoint. | `{path, runId}` for `runId`, unchanged. The new shapes return `{path, kind:"campaign"\|"cohort", id, manifestDigest, files}`. | `not_found`. `invalid_request` when `out` is not absolute, its parent is not an existing directory, or `out` exists; when `campaignId` or `cohortId` is malformed; when `out` is inside or contains Mentat state, the copies root, a workspace copy or a cohort folder; and when the campaign has an approval but no audits yet ("The campaign has no audits yet"). |
| `evidence.verify` (new) | `path` (absolute) | `{status:"pass"\|"violation", kind, id, checks:[{name, status, detail}], counts:{audits, entries, files}}` | `invalid_request` when `path` is not absolute, or when it has no `manifest.json` in the layout below. |

- A malformed `cohortId` is `invalid_request` for every `cohort.*` method.
- `evidence.verify` is pure: it reads only the bundle, and it creates no state.
- Other changes:
  - `audit.result` and the composition's checks gain `exitCode` and `failedLine` (see Composition).
  - `audit.get` and `audit.result` on a cohort audit return `campaignId: null` and `run: null`. Duke never requests either for a cohort audit.
  - `audit.list` and campaign membership exclude cohort receipts.
  - Notifications are unchanged. `audit.updated` covers cohort audits, with the source `workspaceId`.

### Cohort result

```
{cohortId, workspaceId, folder, createdAt, status:"imported"|"running"|"stopped"|"finished",
 approval:{requestId, entryDigest, subjectDigest}, fas:{origin, fromAudit},
 obligations:[…], deviations:[…], start: null|{backend, seconds, costCap},
 cases:[{slot, revision, auditId|null,
         status:"not_started"|"queued"|"running"|"cancel_requested"|"completed"|"failed"|"canceled"|"interrupted"|"skipped",
         queuePosition?, phase?, exitCode?, rules:[{obligationId, status:"pass"|"violation"|"incomplete"}]}],
 stop: null | {reason:"control_failed", detail:"The control did not pass: XCHG-005.", rules:[…]}
              | {reason:"control_incomplete", detail:"The control run did not complete."}}
```

- `status` is the first of these that holds: `imported` (no receipts), `stopped` (the control is terminal and either did not complete or has a rule that does not pass), `running` (any member is active), `finished` (every member is terminal and the control passed).
- `start` is read from the receipts of the cohort. It is `null` until `cohort.start` has written one.
- A case is `skipped` when it is `canceled` with the control-gate error. A case behind a stopped control stays `queued` until its turn, and then settles `skipped`.
- `stop.rules` is the control's `rules`. `stop.detail` lists the failing obligations in manifest order.
- `rules` is `[]` unless the case is completed.

### Composition (M8)

Each `obligations[].checks[]` in `composition.json` becomes `{command, status, exitCode, failedLine}`. `audit.result` returns the same fields in `rules[].checks`.
- `exitCode` is the worker result's `returncode` when the row matches the base and head; otherwise `null`.
- `failedLine` is the witness `stdout_line` when that line is among the stdout lines; otherwise `null`. It is always `null` for a check that is not the witness.
- Compositions written before M8 have neither field. M8 does not migrate them.

### CLI parity (M8)

| Command | Service |
| --- | --- |
| `mentat cohort import FOLDER --workspace WID [--json]` | `cohort.import`, with a new `cohortId` |
| `mentat cohort start COHORT --backend codex\|responses [--time N] [--cost-cap USD] [--wait] [--json]` | `cohort.start`. `--wait` follows each case in order, and exits 0 when finished, 1 when stopped and 2 on error. |
| `mentat cohort get COHORT [--json]` | `cohort.get` |
| `mentat evidence export [RUN_ID] [--campaign CID \| --cohort ID] --out DIR` | `evidence.export`, with exactly one source |
| `mentat evidence verify DIR [--json]` | `evidence.verify`. Exit 0 for pass, 1 for violation. It creates no STATE. |
| `mentat audit compare A B [--json]` | Service only; there is no bridge method. Both audits must be completed. Each rule compares `status`, and each check compares `exitCode` and `failedLine`. `inputs.same` compares the two subjects without `copy`, `cohortId` and `workspaceId`, plus `seconds`, `backend` and `costCap`. Exit 0 when everything matches, 1 otherwise. |

### Evidence bundles (M8)

`evidence.export` writes this layout. `manifest.json` is `canonical.json_bytes` of `{version:1, kind, id, exportedAt, mentat:<service identity>, files:[{path, sha256, bytes}]}`.
```
manifest.json
decisions/journal.jsonl                                 the full journal, complete lines only; decisions.read(bundle) reads it
approvals/<subjectDigest>/{form.json, fas.json, workspace.json}   the saved form; FAS and config at the approved revision
campaigns/<campaignId>/campaign.json                    (campaign kind)
cohorts/<cohortId>/{cohort.json, cases/<slot>/scope.json, files/<sha256>}   (cohort kind)
audits/<aid>/{receipt.json, owner-context.json, composition.json, audit-scope.json, report.json, cost.json?,
              reviewed/manifest.json, reviewed/<sha256>}
```
- A campaign bundle holds every member. A cohort bundle holds every case, plus the `fromAudit` provenance member's `receipt.json` and `reviewed/` files.
- No `run.log`, no `progress.jsonl` and no copies.
- A member's files come from `audits/<aid>/` and from its receipt's `runDir`. A file that does not exist is left out, which is not a failure.
- The approval directory is written for each approval the bundle names: the campaign's approval, or the cohort's.

`evidence.verify` runs these checks in order. Each check is pass or violation with a detail. A failure does not stop later checks. The bundle passes only when checks 1-5 all pass.

1. **`files`**: the manifest lists exactly the regular files of the bundle, except `manifest.json`, with matching sha256 and byte counts. A symlink is a violation and is not followed. A file that cannot be read is a violation, `unreadable <path>`, and the other checks still run. Each `files/<sha256>` and `reviewed/<sha256>` hashes to its name.
2. **`journal`**: `decisions.read(bundle)` succeeds, which validates the hash chain, kind schemas and transitions. A journal that cannot be read is a violation with the read error.
3. **`approved_scope`**:
   - Every receipt's `approval` names the `scope.approval` journal entry with its `requestId`, whose `digest` is `entryDigest` and whose `subjectDigest` is `subjectDigest`. The approved subject is that entry's `subject`.
   - The approved subject's `scopeDigest` equals `digest(json_bytes({**form.manifest, source_revision: subject.revision}))`. Its `fasDigest` and `workspaceDigest` equal the sha256 of the approval's `fas.json` and `workspace.json`. Its `imageId` equals `runner.image` in `workspace.json`.
   - For a campaign audit, `digest(receipt.subject) == approval.subjectDigest`.
   - For a cohort audit, the case subject's `workspaceDigest` and `imageId` equal the approved subject's, and the receipt's `workspaceId` equals the approved subject's. `cases/<slot>/scope.json` minus `source_revision` equals `form.manifest`, and `source_revision == subject.revision`.
   - The approved subject's `imageId` equals `runner.image` in the approval's `workspace.json`.
   - `cohort.json` names a scope approval entry, and its `approval` equals each case receipt's `approval`. For each case, `revision` and `scopeDigest` equal its receipt's `subject.revision` and `subject.scopeDigest`, and `scopeDigest` is the sha256 of `cases/<slot>/scope.json`, which must be in the bundle. Its `obligations` equal the approved form manifest's obligation `id`s, in order.
4. **`gate_b`**: an audit is bundled when its `composition.json` is in the bundle.
   - Every `rule.decision` for a bundled audit has `compositionDigest` equal to `sha256(composition.json)`, and an `obligationId` that is in that composition.
   - Every `intent.answers` entry for a bundled audit has a `reportDigest` equal to `sha256(report.json)`.
   - Entries for audits that are not bundled are counted in the detail, not checked.
5. **`inputs`**:
   - For each bundled audit, `sha256(audit-scope.json)`, `composition.scope_digest` and `receipt.subject.scopeDigest` are equal.
   - `owner-context.json` hashes to `ownerContextDigest`.
   - Every carried or applied file exists at its bundle path with its sha256. The applied config is one of them.
   - The FAS a run used is the `.mentat/fas.json` of its carried files (campaign) or of its applied files (cohort), or the approved `fas.json` when there is none. It must match the `reviewed/` file of the audit the run names (`carried.fromAudit`, or the cohort's `applied.fas.fromAudit`), or the approved `fas.json`. For a cohort case it must also equal `subject.fasDigest`. The manifest version is not checked, so bundles with version 1 or version 2 reviewed manifests both verify.
   - Every receipt's `imageId` equals the approved one.
   - Every receipt has `owner-context.json`, except a cohort's `applied.fas.fromAudit` provenance member, which has only its receipt and `reviewed/`.
   - For a cohort case, the owner context's `applied` equals `cohort.json`'s `applied.config.sha256` and `applied.files`.
6. **`deviations`**: informational, and always passes. A cohort bundle lists `source_revision_replaced` for every case, the control included. A campaign bundle reports "No deviations."

The `counts` are these. `audits` is the number of audit directories that hold a receipt. `entries` is the number of journal entries `decisions.read` returns, and it is 0 when the journal check fails. `files` is the number of manifest entries. When the journal check fails, `approved_scope` and `gate_b` report violation with "Not checked: the journal did not verify."

### Resolved gaps

These are the gaps found in the M8 draft, and how this amendment settles each one.
1. `cohort.json` `cases[].tree` had no definition. It is removed. The HEAD commit fixes the tree, and `case_subject` checks HEAD.
2. The methods table refused dot-entries, but the test plan ignored them. They are ignored, because macOS writes `.DS_Store` into folders. Any other entry that does not match is refused without its name.
3. `cohort.import` now also refuses a folder that is inside or contains the copies root, as `workspace.create` does.
4. The approved subject is the journal entry's `subject`, found by `requestId` (see `approved_scope`).
5. A case subject has no `workspaceId`. The "equal apart from" comparison therefore covers `workspaceDigest` and `imageId`, and the receipt's `workspaceId` is compared with the approved subject's.
6. A case's `auditId` is derived from `<cohortId>/<slot>`, and no start state is stored. The start parameters are read from the slot receipts.
7. A replayed `cohort.start` creates receipts only for slots that have none, in slot order, so a start that fails part way is completed by its replay. Every receipt of a start is written before any queue ticket, and a failure part way removes the receipts that start wrote, so the replay reserves them again.
8. When one slot's spawn fails, its receipt is `failed`, and the other slots still take their turns. A stopped control makes every later case `skipped`.
9. `cohort.start` parameters follow `audit.start`: `backend` is required, `seconds` defaults to 1800, `costCap` is refused on `codex`, and on `responses` it defaults to 2.00.
10. The `status` rules are checked in the order listed, and the first that holds applies. Without the order, a cohort with a stopped control and a queued case would match two rules.
11. A case behind a stopped control stays `queued` until its turn, then settles `skipped`.
12. `skipped` is `canceled` with the control-gate error exactly. A case the Owner cancels is `canceled`.
13. `stop.rules` is the control's `rules`, and `stop.detail` lists the failing obligations in manifest order.
14. `cohort.list`'s `cases` is the number of slots, control included.
15. `cohort.json` is written last, so an interrupted import leaves no cohort. A retry with the same `cohortId` first removes its leftover directories and imports again. A replay of a stored cohort returns it, whatever the current approval is.
16. A cohort owner-context mismatch uses the H3 message, not a separate code. A case whose subject fails at its turn settles `failed` with "The cohort copy changed; import the cohort again."
17. `evidence.export` takes exactly one of `runId`, `campaignId` or `cohortId`. `repo` and `base` are accepted only with `runId`.
18. A campaign with an approval but no `campaign.json` has no audits, so its export is `invalid_request` ("The campaign has no audits yet"). A campaign with no approval is `not_found`.
19. The export's `files` is the number of manifest entries. `manifestDigest` is the sha256 of `manifest.json`, which is canonical JSON, and `mentat` is the service identity.
20. The parent of `out` must be an existing directory, and a failed export removes what it wrote.
21. Members still active at export are exported as they stand. No check requires a terminal status.
22. A file missing from a member is left out. A failed run has no `composition.json`, for example.
23. `gate_b` and the answers check apply to bundled audits only. The provenance member contributes only its receipt and `reviewed/`, so its entries are counted.
24. When the journal check fails, `approved_scope` and `gate_b` report violation, and the other checks still run.
25. `files` excludes `manifest.json`, does not follow symlinks, and checks that content-addressed names hash to their names.
26. The FAS check is defined for campaign and cohort runs separately, because a campaign run's receipt names the approved FAS even when the run carried a reviewed one.
27. The `counts` fields are defined in the verification section above.
28. `audit compare` has no bridge method (D10), so its result is defined under CLI parity.

### Supersedes

- The S1 composition check `{command, status}` is superseded by the M8 check shape above. The S1 `auditResult` example and the H3 `auditResultWithQuestions` example are updated to match.
- The S1 `evidence.export` shape `{runId, out, repo?, base?}` is kept. Two shapes are added.

### Verification

- Every M8 example is a wire value. `subjectDigest` is the sha256 of the canonical JSON of `subject`, and `digest` is `decisions.digest_of(entry)`, as in H3.
- `manifestDigest` is the sha256 of the canonical JSON of the example bundle manifest. The fixture does not carry that manifest.
- The fixture's method list equals `METHODS`, and includes `cohort.import`, `cohort.start`, `cohort.get`, `cohort.list` and `evidence.verify`.
- The examples are `cohortImportRequest`, `cohortImported`, `cohortImportFolderInvalid`, `cohortStartRequest`, `cohortRunning`, `cohortStopped`, `cohortFinished`, `cohortList`, `evidenceExportCampaignRequest`, `evidenceExportCohortResult`, `evidenceVerifyPass` and `evidenceVerifyViolation`.
- Every check in `auditResult` and `auditResultWithQuestions` has `exitCode` and `failedLine`. The H1 dry-run record checks are not compositions, and they keep their shape.

## M9 amendment: autonomy sessions on Docker

This amendment moves autonomy onto the bridge for milestone M9. A session is started, followed, stopped and resumed through the H2 run path: the runner queue, receipts, `progress.jsonl`, `run.log`, the watcher and reattach. Reads come from the session ledger through the projection. The integration server and Duke's `MentatSessionMonitor` are removed. It is normative. It supersedes the statements that autonomy runs in the foreground and is not bridge-driven. The wire format, error codes and lock rules are unchanged. Every method is strict, as in H2. Duke's routes are in `duke/docs/interfaces.md` (M9 section).

Autonomy runs on the Duke project's repository, as `mentat run --repo` does today. It keeps the existing gates, base, GitHub publication and merging, merge policies and `workspace.json` schema 2. It uses no workspace copy and no Gate A, and it adds no approval gate.

**Identifiers.** A `runId` is 32 lowercase hex characters (`[a-f0-9]{32}`), chosen by the caller, as `auditId` is. A `sessionId` is the ledger's session ID: 32 lowercase hex characters (`[a-f0-9]{32}`).

**Repository.** `repo` is an absolute path, checked with the bridge's path rule. It must be the root of a Git repository outside Mentat state. Every method that takes `repo` refuses another one with `invalid_request` and the message of the first failing check: "repo must be a Git repository", "repo must be the root of a Git repository", or "repo must not be inside or contain Mentat state" (the checks of `workspace.check_source`).

**State.** Added to the S1 layout. The session Store path is unchanged.
```
STATE/workspaces/<sha256(repo)>/state.db, policy.json, worktrees/   the session Store (unchanged)
STATE/workspaces/<sha256(repo)>/state.termination-unconfirmed        the termination marker (unchanged)
STATE/autonomy/runs/.lock                                           reservation lock (as audits/.lock)
STATE/autonomy/runs/<runId>/receipt.json, receipt.lock, owner.lock, progress.jsonl, run.log
```
- Lock order is `bridge-operations/.reservation.lock`, then `autonomy/runs/.lock` (or `audits/.lock`), then `Q/.lock`, then `receipt.lock`.
- The queue ticket is `kind:"autonomy"`, `ref:runId` and `label:repo`. Its owner lock is the run's `owner.lock`.

**Run receipt.** It has the H2 audit receipt shape. Only the child writes `status` after `queued`.
```
{version:1, runId, repo, mode:"run"|"resume", sessionId:null|id, specSurface:null|path,
 seconds, backend:"codex"|"responses", costCap:null|number, head, createdAt, queueSeq,
 pid?, pgid?, startedAt?, finishedAt?, cancelRequestedAt?,
 status:"queued"|"running"|"cancel_requested"|"completed"|"failed"|"canceled"|"interrupted",
 exitCode?, stop?, sessionStatus?:null|"paused"|"blocked"|"completed"|"invalidated", error?, next?}
```
- `head` is the repo's HEAD at reservation. The child refuses to start if HEAD moved: `failed`, "The repository changed after the run was queued; start again".
- `sessionId` is set at reservation for `resume`. For `run` the child sets it once, when the Coordinator creates the session, and it never changes after that.
- `specSurface` is a repo-relative tracked path of at most 1024 bytes, passed unchanged to `Coordinator.run(spec_surface=…)`. A refusal by the Coordinator is a `failed` run.
- `exitCode`, `stop` and `sessionStatus` are written with `finishedAt` when the run settles. Each is null when it has no value. `sessionStatus` is null when the run never had a session status.
- Replay identity is `{repo, mode, sessionId (resume), specSurface, seconds, backend, costCap}`, using the stored values. `mode` is part of it, so a run and a resume never share a `runId`.

**Statuses.**
- `completed`: `Coordinator.run` returned. The session outcome is `sessionStatus` and the exit code.
- `canceled`: a cancel was requested before the run finished. A running run has `sessionStatus: paused`.
- `failed`: a refusal or an exception. `error` is Mentat's `ValueError` text, because those messages name the next action. Any other failure gives "The run stopped unexpectedly".
- A runner refusal (`RunnerError`) is also `failed`, with its text in `error` and its next action in `next` (the `system.status` next-action values). No other failure has `next`.
- Worker tasks still running after the cancel wait (60 s), or a second stop during that wait, settle the run `failed` with "Worker termination could not be confirmed; inspect the worker before starting another run" and write the termination marker, so Resume and Start are refused until `runner.start {recreate:true}` clears it.
- `interrupted`: set by reconcile, as for audits, and its ticket is pruned.

**Exit codes.**

| Code | Status | Meaning |
| --- | --- | --- |
| 0 | `completed` | The session completed. |
| 1 | `completed` | The session is blocked. |
| 3 | `completed` | The session paused at a limit. `stop` is `time limit`, `plan limit` or `cost cap`. |
| 130 | `canceled` | Canceled. `stop` is `interrupted`. |
| 2 | `failed` | Failed. |

`stop` is the H2 enum. It comes from the `_CostCap` reason, or from the child's timer, which sets `time limit`. Otherwise it is null.

**Events (`progress.jsonl`).** The H2 grammar, with the M9 phases.
- Phases run `waiting_for_runner < preflight < session < finished`. There is no `snapshot` or `report` phase.
- The other events are `queue {position}`, `job` (mapped as for audits), `usage` (the H2 fields) and `exit {code, status, stop, sessionStatus}`.
- The `assert_ordered` invariants of H2 apply, with the M9 phase list.
- `run.log` gets the H2 line for each `phase`, `job` and `queue` event.

**Child.** `python -I -m mentat.autonomy_run --state S --owner-fd N RUNID`. It refuses a moved HEAD before any model call. It does not start its timer or its Coordinator until `phase session`. Canceling a queued run settles it as `canceled` without a session. A cancel of a running run gives one SIGINT, and the session is checkpointed as `paused`. The journal file is never written by the child, and a test checks its sha256 across every mode.

**Run snapshot.** The receipt summary, plus `phase`, `jobs` (the last 500), `usage`, `exit?` (the `exit` event body), `queuePosition?` (queued only) and `logTail?` (the last 4096 bytes of `run.log`, when failed or interrupted). The receipt summary is the receipt without `version`, `pid`, `pgid`, `queueSeq` and `cancelRequestedAt`. The run list is `runs:[summary]`.

### Methods (M9)

Params are strict. The run and resume preflight steps are listed below the table, and each refusal writes nothing.

| Method | Params | Result | Errors |
| --- | --- | --- | --- |
| `autonomy.init` | `repo`, `mergePolicy?` (`github-protected`, the default, or `controller-private`), `trustConfiguredChecks?` (default `false`) | `{repo, configCommitted, policy:{mergePolicy, autoMerge, sessionSeconds, concurrency, maxAttempts, reviewRounds, localChecks, workerChecks, sourceChecks, imageId}}` | `invalid_request`: the repository rule, or "mergePolicy must be github-protected or controller-private". `conflict`: "An autonomy run is already active for this repository"; the refusals of `pin_policy`, such as "merge authority changed; …" and "configured checks are not pinned; …". The same pin replays. |
| `autonomy.run` | `runId`, `repo`, `backend`, `seconds?` (60–7200, default 3600), `costCap?` (`responses` only), `specSurface?` | run snapshot | The preflight errors below. `conflict`: "The run ID was already used with other settings", and "An autonomy run is already active for this repository". |
| `autonomy.resume` | `runId`, `repo`, `sessionId`, `backend`, `seconds?`, `costCap?` | run snapshot | As `autonomy.run`, plus `not_found` ("Session not found") and `invalid_request`: "The session is completed; start a new session" or "The session is invalidated; start a new session". |
| `autonomy.get` | `runId` | run snapshot | `not_found` |
| `autonomy.events` | `runId`, `after?`, `limit?` (1–1000, default 1000) | `{events, next, done}` | As `audit.events` |
| `autonomy.log` | `runId`, `after?`, `limit?` (1–65536, default 65536) | `{text, next, size, done}` | As `audit.log` |
| `autonomy.cancel` | `runId` | run snapshot | `not_found` |
| `autonomy.list` | `repo` | `{initialized, configCommitted, policy: policy \| null, policyError: string \| null, runs:[summary], sessions:[{sessionId, status, head, base, createdAt, deadline}]}` | `invalid_request` (repository rule) |
| `autonomy.status` | `repo`, `sessionId` | `{sessionId, status, head, base, revision, freshness, counts, blockedBy, publications, merges, pendingFeedback}` | `invalid_request` (repository rule), `not_found` ("Session not found") |
| `autonomy.records` | `repo`, `sessionId`, `resource` (one of the seven count keys), `offset?` (default 0), `limit?` (1–100, default 25), `revision?` | `{resource, offset, total, next, revision, items}` | `invalid_request` for a bad field; `not_found`; `conflict`: "The session changed; reload from the first page" when `revision` is given and differs |
| `autonomy.feedback` | `repo`, `sessionId`, `requestId`, `message` | `{status:"recorded", seq}` | `not_found`; `invalid_request` for a completed or invalidated session; `conflict`: "The request ID was already used for another message" |

**Preflight of `autonomy.run` and `autonomy.resume`.** Each step refuses with the code shown, and nothing is written before the reservation.
1. Params and the repository rule.
2. A `runId` that already has a receipt: the same identity returns its snapshot (a replay, even when the run is no longer active). A different identity is `conflict`. Later steps are skipped.
3. The repository is initialized (`policy.json` exists). Otherwise `invalid_request`: "Initialize autonomy for this repository".
4. `.mentat/workspace.json` at HEAD loads. Otherwise `invalid_request`: "Commit .mentat/workspace.json first".
5. The termination marker is absent. Otherwise `invalid_request`: "Restart the Runner in Setup, then resume".
6. The working tree is clean. Otherwise `invalid_request`: "commit or preserve working-tree changes before running autonomous work".
7. `check_policy(config, policy)` holds. Otherwise `invalid_request` with its message.
8. For `resume`: the session exists in the repository's Store (`not_found`), and it is neither `completed` nor `invalidated` (`invalid_request`, as in the table).
9. `responses` only: the API key is set (`_key_preflight`), outside the runner guard. The runner guard of `audit.start` applies (`conflict`: "Wait for the runner operation to finish" while a runner-kind operation runs; the H1 scope refusal).
10. `runner_ready(config)` and the backend preflight, as for `audit.start`.
11. Under `autonomy/runs/.lock`: an active run for this repository is `conflict`. Otherwise the receipt is written as `queued`, with `head` read now, the ticket is enqueued, and the child is spawned. A failed spawn prunes the ticket and sets `failed`, "The autonomy process could not be started".

Notes on the methods:
- `autonomy.init` refuses an active run before it writes anything. It writes `.mentat/workspace.json` only when it is missing, as `mentat init` does today.
- `autonomy.feedback` writes the session ledger's `human_feedback` event through `Store.integration_control(…, "feedback", {message}, None, active=True)`. It never writes the journal.
- `autonomy.cancel` returns the snapshot. A terminal run, or one whose owner has exited, is unchanged. A queued run becomes `cancel_requested`, and its own poll settles it.
- Changes to existing methods: `runner.start` with `recreate:true` deletes every `STATE/workspaces/*/state.termination-unconfirmed` after the VM is recreated.

### Notifications (M9)

- `autonomy.updated {runId, repo, sessionId, status, progressBytes, logBytes}`. An `AuditWatcher` tick also walks the active autonomy runs (`queued`, `running`, `cancel_requested`, and those active on the previous tick). It sends the notification whenever `(status, sessionId, progressBytes, logBytes)` changes. `sessionId` is null until the session exists. The first tick after a start sends every active run, which is how a restarted bridge reattaches. The terminal change is sent, because the run was active on the previous tick.
- `queue.updated` is unchanged. Autonomy tickets appear with `kind:"autonomy"` and `ref:runId`.
- `audit.updated` and `operation.updated` are unchanged.

### Autonomy results (M9)

**`autonomy.init`.** `configCommitted` is true when `.mentat/workspace.json` at HEAD loads. The `policy` fields come from the pinned `policy.json`: `mergePolicy` is the pinned merge mode (`github-protected` when the pin has no merge authority), `autoMerge` is `auto_merge`, `sessionSeconds` is `session_seconds`, `concurrency`, `maxAttempts` and `reviewRounds` are as pinned, `localChecks` is `mandatory_local_checks`, `workerChecks` is `mandatory_worker_checks`, `sourceChecks` is `mandatory_source_checks` and `imageId` is `worker_profile.image_id`.

**`autonomy.list`.** `initialized` is true when `policy.json` exists; `policy` is the pinned policy (the `autonomy.init` view) when it does, and null otherwise. `runs` are the receipts with this `repo`, newest first by `createdAt`, at most 100. `sessions` are the Store's sessions, newest first, at most 100, with `createdAt` and `deadline` as ISO-8601 UTC strings from `started_at` and `deadline`. Both lists are empty when the repository has no Store.

**`autonomy.status`.** It is built from `autonomy_projection.project(store.integration_snapshot(sessionId))`, with the same bounds and killable subprocess as the projection.
- `status`, `head` and `base` come from the projection's `session`, so `status` is `invalidated` when the source or policy changed.
- `revision` is the snapshot's `revision`, the newest event `seq` (0 when there are none).
- `freshness` is the projection's `freshness`, unchanged: `{status, observed_at}`.
- `counts` has the seven lengths of the projection's lists, the same as `records` `total`.
- `blockedBy` is the `blocked_by` list of the latest `session_checkpoint` event, sorted, and empty when there is none. The values are `failed_jobs`, `deferred_decisions`, `gap_findings` and `unresolved_claims`.
- `publications` has one entry per `publication` event, in seq order: `{head, status: result.status}`, plus `url` when `result.url` is present. `merges` has one entry per `merge` event: `{head, status: result.status}`.
- `pendingFeedback` is the count of `Store.pending_feedback(sessionId, limit=100)`, at most 100.

**`autonomy.records`.** Items are the projection's records of that resource, in projection order, unchanged. Their keys stay as the projection names them, so the multi-word key is `unavailable_fields`. The page is the items from `offset`, at most `limit`. Trailing items are dropped until the encoded result is at most 524288 bytes. An item that alone exceeds the bound is replaced by `{id, unavailable_fields: ["item"]}`, where `id` is its own, or `"unavailable"`. `next` is the offset of the following item, or null when none remains. An `offset` past `total` gives an empty page with `next: null`.

**`autonomy.feedback`.** `requestId` matches `[A-Za-z0-9._~-]{1,128}`, as the integration server's rule. `message` is non-blank after trimming, and at most 8192 UTF-8 bytes. A completed or invalidated session is refused before the write. A replay with the same `requestId` and `message` returns the original `seq`.

### CLI parity (M9)

| Command | Service |
| --- | --- |
| `mentat autonomy init --repo PATH [--merge-policy github-protected\|controller-private] [--trust-configured-checks] [--json]` | `autonomy.init` |
| `mentat autonomy run --repo PATH [--backend codex\|responses] [--time N] [--cost-cap USD] [--spec-surface PATH] [--wait] [--json]` | `autonomy.run` with a new `runId`. `--backend` defaults to `codex` and `--time` to 3600. `--wait` prints the events as `audit start --wait` does, and exits with the exit codes above. |
| `mentat autonomy resume --repo PATH [--session ID] [--backend codex\|responses] [--time N] [--cost-cap USD] [--wait] [--json]` | `autonomy.resume`, with a new `runId`. The default session is the newest, and `--backend` defaults to `codex`. |
| `mentat autonomy status --repo PATH [--session ID] [--resource R [--offset N]] [--json]` | `autonomy.status`, or `autonomy.records` with `--resource`. The default session is the newest. |
| `mentat autonomy list --repo PATH [--json]` | `autonomy.list` |
| `mentat autonomy log RUN [--follow]` | `autonomy.log`. `--follow` pages until `done`. Ctrl-C stops following without cancelling. |
| `mentat autonomy cancel RUN` | `autonomy.cancel` |
| `mentat autonomy feedback --repo PATH --session ID MESSAGE` | `autonomy.feedback`, with a new `requestId` |

Ctrl-C during `--wait` stops following. The run keeps going, because it is a detached child.

**Deletions (M9).**
- Mentat: `mentat init|run|resume|status` at the top level; `mentat integration serve`; `--integration-file`, `--allow-origin` and the autonomy `--agent-backend`; `MENTAT_AGENT_BACKEND` for autonomy (bare `mentat` keeps it); `autonomy_integration.py`; `autonomy_cli.py`, after its helpers move to `autonomy_policy.py` and `cli.py`; the Store methods `integration_store_id` and `integration_changes`; and `docs/integration-v1.md`.
- Duke: `MentatSessionMonitor` and the rendezvous file read; the `/api/v1/mentat-session*` routes; `DUKE_MENTAT_SESSION_FILE` and `mentatSessionFile`; the contracts `MentatSession*`, `MentatResource` and `mentatSessionMonitoring`.
- Nothing is removed from the bridge wire. The integration server was never a bridge method.

### Resolved gaps (M9)

These are the choices the M9 draft left open, and how this amendment settles each one.
1. **Returned runs.** `completed` means `Coordinator.run` returned, whatever the session status. A session that the Coordinator returns as `invalidated` is `failed` (exit 2) with "The session is invalidated; start a new session".
2. **Cancel.** A queued run settles `canceled` without a session, with exit 130, `stop: interrupted` and `sessionStatus` null. A running run gets one SIGINT, and settles `canceled` with `sessionStatus: paused`.
3. **Timer.** The child's timer sets `stop` to `time limit`, and the Coordinator pauses the session. The run is `completed`, exit 3.
4. **Termination marker.** It is refused in the preflight, so nothing is reserved, with the message in step 5 of the preflight. The Coordinator's own refusal can only occur after the preflight, and it is then a `failed` run with its `ValueError` text.
5. **`sessionId` in notifications.** The watcher compares `sessionId` too, so the change from null to the session's ID is sent.
6. **Active-run message.** `autonomy.init` and `autonomy.run` both use "An autonomy run is already active for this repository". The draft had two spellings. The init check runs before any write.
7. **`specSurface`.** A repo-relative tracked path of at most 1024 bytes. Wire and CLI only, as D8 says.
8. **Backend and time defaults.** `backend` is required on the wire for run and resume. The CLI defaults it to `codex`, as `audit start` does, and defaults `--time` to 3600 for autonomy.
9. **Init result.** `policy` fields map to the pinned keys as listed under Autonomy results.
10. **Init errors.** Refusals from `initialize` are `invalid_request`. Refusals from `pin_policy` are `conflict`, with their messages.
11. **Session times.** `createdAt` and `deadline` are ISO-8601 UTC strings converted from the session's `started_at` and `deadline`.
12. **Run list.** Summaries are filtered by `repo` and ordered by `createdAt`.
13. **Unavailable fields.** Record items keep the projection's snake_case key `unavailable_fields`. The draft's Duke section wrote `unavailableFields`, and the Duke validator must match the projection.
14. **Page bound.** The encoded result is at most 524288 bytes (512 KiB). The integration server used a 240000-byte page. An oversized item is replaced by `{id, unavailable_fields: ["item"]}`.
15. **Offset past the end.** An empty page with `next: null`.
16. **Feedback validation.** The `requestId` pattern is the integration server's. `message` must be non-blank, and a completed or invalidated session is refused before the write.
17. **Feedback capacity.** The store's 1000-control limit is reported as `conflict`: "The session has too many feedback messages".
18. **Run identity.** `mode` is part of replay identity, and replay is checked before the preflight.
19. **Queue order.** Autonomy tickets join the H2 FIFO queue. Their queue order is by reservation, as for audits.

### Decisions (M9)

- **D-a. Child environment.** The autonomy child's environment is the audit child's allowlist plus `SSH_AUTH_SOCK`, which git push and the controller-private merge need over SSH. It never gets `GH_TOKEN`, `GITHUB_TOKEN`, `OPENAI_API_KEY` or `CODEX_API_KEY`. The audit child's allowlist is unchanged.
- **D-b. A stop refunds the attempt.** When the owner stops a session, or a limit is hit, the in-flight job is requeued and its interrupted attempt is refunded, so it does not count toward `max_attempts`. An expired lease still counts.
- **D-c. Worker wait.** The autonomy child waits up to 60 seconds for the Coordinator's worker tasks before it releases the runner ticket. If they are still running, the receipt is `failed` with exit 2 and the error "Worker termination could not be confirmed; inspect the worker before starting another run".

### Supersedes (M9)

- The S1 and H2 statements that autonomy runs in the foreground, and the top-level `mentat init|run|resume|status` commands, are superseded by the methods and CLI above.
- The H2 `audit.updated` rule and the notification list gain `autonomy.updated`.

### Verification (M9)

- Every M9 example is a wire value. No example needs a digest, because autonomy writes no journal entry.
- The fixture's `methods` equals `METHODS`, and includes the eleven autonomy methods above.
- The examples are `autonomyInitialized`, `autonomyNotInitializedError`, `autonomyRunRequest`, `autonomyQueued`, `autonomyRunning`, `autonomyCanceledPaused`, `autonomyCompletedBlocked`, `autonomyResumeRequest`, `autonomyList`, `autonomyStatus`, `autonomyRecordsPage`, `autonomyRecordsChanged`, `autonomyFeedbackRecorded` and `autonomyUpdatedNotification`.
- `autonomy.run` replays and conflicts, each refusal leaves STATE unchanged, and the journal sha256 is unchanged across every child mode.

## M10 amendment: evidence parity, contract review and Polaris decisions

This amendment makes evidence export, verify and compare one set of service operations, adds contract review to the bridge, and moves Polaris approval and acceptance into the decision journal for milestone M10. It is normative. It supersedes the M8 `evidence.export` run shape and the M1 `specification.get` and `evidence.compareScoped` methods. The wire format, the notification rule and the error codes are unchanged. Every method is strict, as in H2. Duke's routes are in `duke/docs/interfaces.md` (M10 section).

### Methods (M10)

| Method | Params | Result | Errors |
| --- | --- | --- | --- |
| `spec.check` (new; replaces `specification.get`) | `repo`, `base`, `against?`: a full commit ID or `"approved"` | `{repo, base, contract_digest, contract, approved_files, base_files, review, delta}`. These are the CLI `spec check` JSON fields, without `schema_version` and `status`. `delta` is `null`, or the `spec_review.compare` shape: `against`, `against_digest`, `base`, `contract_digest`, `claims`, `formal`, `behavior`, `order`, `settings`, `approved_files`, `base_files` and `git_diff`. Each of `claims`, `formal`, `behavior`, `order`, `settings`, `approved_files` and `base_files` maps each changed key to `{before, after}`. The keys of `approved_files` and `base_files` are paths under `.mentat/`, such as `contract.json` and `check.sh`. | `invalid_request`: bad `repo`, `base` or `against`; "base has no .mentat/contract.json"; "Contract review exceeds the size limit" (over 900,000 bytes) |
| `spec.importOpenspec` (new) | `repo`, `base` | `{schema_version:1, status:"pass"\|"incomplete", revision, claims:[{claim, requires_behavior_check}], diagnostics:[{path, line, detail}]}`, unchanged | `invalid_request`: bad `repo` or `base`; the listing limits; "OpenSpec import timed out" |
| `evidence.export` (amended) | exactly one of `{runId, out}`, `{campaignId, out}` or `{cohortId, out}`. `repo` and `base` are removed. | One shape for every kind: `{path, kind:"run"\|"campaign"\|"cohort", id, manifestDigest, files}` | as M8, plus `not_found` for an unknown run and `invalid_request` for a run that is not a project verification or fails its integrity check |
| `evidence.verify` (amended) | `path` | as M8; `kind` may be `run` | as M8 |
| `evidence.compare` (renamed from `evidence.compareScoped`; the M1 full `evidence.compare` is deleted) | `repo`, `before`, `after` (pinned refs `{runId, base, revision, contractDigest}`), `acrossContracts?` | the M1 `evidence.compareScoped` result. Same-scope claims gain `statement`. | unchanged |
| `evidence.inspect` | unchanged | unchanged | unchanged |
| `decision.prepare` | unchanged | unchanged | `invalid_request` "Polaris decisions are made in the terminal" for `polaris.*` kinds |

**`against: "approved"`** resolves to the base of the newest `contract.approval` entry for the same `repo` whose `base` differs from `base`. When there is none, `delta` is `null`. A full commit ID behaves as `--against` does today.

**`spec.importOpenspec` without specs.** A repository with no `openspec/specs` capability files answers `status:"incomplete"`, with `claims:[]` and the diagnostic `{path:"openspec/specs", line:1, detail:"no capability specs found"}`.

### Evidence bundles (M10)

A run bundle is `kind: "run"`, and it has the M8 manifest format: `{version:1, kind, id, exportedAt, mentat:<service identity>, files:[{path, sha256, bytes}]}`. The run part mirrors STATE, so the existing readers run on the bundle unchanged.
```
manifest.json                      {version:1, kind:"run", id:<runId>, exportedAt, mentat:{version, packageDigest}, files:[…]}
decisions/journal.jsonl            the full journal, complete lines only (as M8)
runs/<runId>/manifest.json         byte copies, read through the digest-checked, O_NOFOLLOW path of the M1 run export
runs/<runId>/<artifact>…
receipts/<runId>                   the manifest digest
```
- Only `project-verification` runs can be exported as a run bundle. A Polaris run is refused with `invalid_request`.
- `evidence.verify` runs these checks for `kind: "run"`, in order. The bundle passes only when all five pass. A failure does not stop later checks.
  1. **`files`**: as M8.
  2. **`journal`**: as M8.
  3. **`run`**: `decision.saved_run_snapshot(bundle, id)` succeeds. This checks the receipt, the artifact digests, the record schema and the proof evidence. The kind must be `project-verification`.
  4. **`approved_contract`**: some `contract.approval` entry has `subject == record.approval`, and its scope equals the record's `{repo, base, contract_digest}`.
  5. **`decisions`**: every `acceptance` or `review` entry with `subject.runId == id` has `subject.manifest == receipt` and `subject.approval == record.approval`. The detail reports the counts: accepted 0 or 1, and reviews N.
- `counts.audits` is 0 for a run bundle.

### Polaris decisions (M10)

Polaris decisions are CLI only. `decision.prepare` refuses them, and Duke never lists them. They are entries in `STATE/decisions/journal.jsonl`, and `mentat decisions list` and `decisions verify` cover them.

| Kind | Subject | Choice | Chain rule |
| --- | --- | --- | --- |
| `polaris.approval` | `{spec, contractDigest}`. `spec` is the absolute path of the contract JSON; `contractDigest` is the Polaris `pack_digest`. | `approve` | One per `contractDigest` ("Contract is already approved") |
| `polaris.acceptance` | `{spec, runId, manifest, revision, contractDigest, approval}`. `approval` is the `digest` of the `polaris.approval` entry. | `accept` | One per `runId`. `approval` must name an earlier `polaris.approval` entry with the same `contractDigest`. |

- **Identity** is the target `{spec}` or `{spec, runId}`, as for `scope.approval`. A Polaris run record's `approval` field becomes `{requestId, entryDigest, contractDigest}`.
- **Prepare, approval.** It runs `load_spec`, then `load_cases`, then `run_formal` (outside the lock). It refuses unless every formal check passes. Its artifacts are the contract JSON and the model checks.
- **Prepare, acceptance.** It needs the current approval entry for `pack_digest`. The run must have kind `verification` and status `pass`, its `contract_digest` must equal the current digest, its `approval.entryDigest` must equal that entry's digest, and `manifest` is `receipts/<runId>`.
- **Commit** rebuilds the subject from the digest and the run only. Formal checks are not rerun.
- **Under the lock**: an approval that already exists is a `conflict`; an acceptance that already exists is a `conflict`; an approval entry that is missing or changed is `stale`.

### State (M10)

Nothing is added to STATE. `STATE/approval.json` and `STATE/acceptances/` are removed, and they are not migrated. Polaris runs whose `approval` has the old shape are ignored, so they must be approved and verified again.

### CLI parity (M10)

Every command calls `mentat.service`. JSON output is the service result plus `status`.

| Command | Service or bridge |
| --- | --- |
| `mentat spec check --repo R --base B [--against COMMIT\|approved] [--json]` | `spec_check` / `spec.check` |
| `mentat spec approve DIGEST --repo R --base B [--against …]` | shows `spec_check`, then `contract.approval` (otherwise unchanged) |
| `mentat spec import-openspec --repo R --base B [--json]` | `spec_import_openspec` / `spec.importOpenspec` |
| `mentat evidence export (RUN_ID \| --campaign CID \| --cohort ID) --out DIR [--json]` | `evidence_export` / `evidence.export` |
| `mentat evidence export RUN_ID` (no `--out`) | `evidence_check`: the local integrity check, kept. It is not an export. |
| `mentat evidence verify DIR [--json]` | `evidence_verify` / `evidence.verify`. Exit 0 for pass, 1 for violation. |
| `mentat evidence inspect RUN_ID [--json]` (new) | `evidence_inspect` / `evidence.inspect` |
| `mentat evidence compare A B [--across-contracts] [--json]` | `evidence_compare`: the full comparison, with its text output unchanged. The bridge applies the `evidence.compare` projection to the same result. |
| `mentat showcase polaris spec approve DIGEST` and `accept RUN_ID` | A TTY prompt, then `prepare` and `commit` of `polaris.approval` or `polaris.acceptance` with `actor: cli_tty`. There is no bridge method. |
| `mentat decisions list [--kind K]`, `mentat decisions verify` | unchanged; they cover the Polaris kinds |

A command refuses without an interactive terminal before anything is written, so `pending/` stays empty.

### Supersedes (M10)

- The M8 `evidence.export` run shape `{runId, out, repo?, base?}` and its `{path, runId}` result are replaced by the one shape above.
- The M1 `specification.get` method and `evidence.compareScoped` method are removed. `evidence.compare` is the pinned comparison above.
- The Known deviation "Polaris showcase decisions remain outside the journal" is removed.

### Verification (M10)

- Every M10 example is a wire value, except `polarisApprovalEntry`, which is a journal entry. Its `subjectDigest` is the sha256 of the canonical JSON of `subject`, and its `digest` is `decisions.digest_of(entry)`. Its `contractDigest` is the `pack_digest` of the bundled pack. A change to a Polaris module changes that digest, so the fixture is regenerated with it.
- The fixture's `methods` equals `METHODS`, and includes `spec.check`, `spec.importOpenspec`, `evidence.export`, `evidence.verify`, `evidence.compare` and `evidence.inspect`.
- The examples are `specCheckFirst`, `specCheckChanged`, `openspecDraft`, `openspecEmpty`, `evidenceExportRunResult`, `evidenceVerifyRunPass`, `evidenceVerifyRunViolation`, `evidenceCompareRequest`, `evidenceCompare` and `polarisApprovalEntry`. `evidenceCompare` replaces `compareScopedResponse`, and `evidenceCompareRequest` replaces `compareScopedRequest`.
- The M8 examples `evidenceExportCampaignRequest`, `evidenceExportCohortResult`, `evidenceVerifyPass` and `evidenceVerifyViolation` are unchanged.

## M11 amendment: Lean proofs in the Docker runner

This amendment moves proof checking into the Docker runner for milestone M11. Each Lean step runs in its own container from a Mentat-owned Lean image, and the bubblewrap, systemd and Linux VM checker is removed. It is normative. It supersedes the statements that protected proof checks run under systemd-run and bubblewrap on a Linux VM, and the checker identity keys that describe them. The wire format, the notification rule and the error codes are unchanged. Every method is strict, as in H2. Duke's routes are in `duke/docs/interfaces.md` (M11 section).

### State (M11)

- `STATE/proof-campaigns/<id>/manifest.json` gains `task_directory`, an absolute path: the `out` the campaign was prepared into.
- Nothing else is added to STATE. The Lean image is found by its tag, `mentat-lean:4.35.0`, and its label. Its image ID is recorded in each campaign's `checker_identity`.
- Campaigns and saved proofs made by the bubblewrap checker stop validating. They are not migrated: prepare a new campaign and check it again, and verify again any run that cited one.

### Lean image (M11)

`proof.image.build` builds the image from a Dockerfile that Mentat owns, so the Dockerfile is part of the Mentat package. It fetches the official Lean 4.35.0 release archive from `github.com/leanprover/lean4/releases`, and checks its sha256 before use. Network is available only during the build. The image has no toolchain manager and runs as user 65534. Rebuilding replaces the tag. The image label holds the sha256 of the Dockerfile. A missing tag or a label that differs from the Dockerfile's sha256 is refused with "Build the Lean image: mentat proof build-image" and `next: build_lean_image`.

### Methods (M11)

Params are strict. Each refusal writes nothing.

| Method | Params | Result | Errors |
| --- | --- | --- | --- |
| `system.status` (amended) | none | adds `lean: {version: "4.35.0", imageId: string or null, next: "build_lean_image"\|"start_runner"\|"recreate_runner"\|"none"}` and `operations.leanImage: operationId` while the build runs | none |
| `proof.image.build` (new; operation, runner kind) | `operationId` | the snapshot result `{imageId, version, archiveSha256, dockerfileSha256}` | `conflict` as for `runner.image.build`, and "The runner queue is not empty; wait for queued work to finish before changing the runner" while the queue is not empty. A runner failure fails the operation with `next` |
| `proof.prepare` (new; operation, queue ticket) | `operationId`, `repo`, `base`, `revision`, `out` (absolute, must not exist), `targets?` (distinct `lean-comparator` check IDs) | the CLI `proof prepare --json` result `{schema_version, status, campaign_id, targets, task_directory}` | `invalid_request`: `out` is inside the repository or Mentat state; no `lean-comparator` target; the targets are not distinct declared IDs; no current approval. A failed operation with `next: build_lean_image` when the image is missing |
| `proof.check` (new; operation, queue ticket) | `operationId`, `campaignId`, `submission` (an absolute directory) | the CLI `proof check --json` result, unchanged | `invalid_request`: the submission grammar, or an invalid campaign. `not_found`: the campaign |
| `proof.get` (new) | `campaignId` | the shape under Proof results (M11) | `not_found`; `invalid_request` with the integrity message |
| `proof.list` (new) | `repo`, `base?`, `revision?` | `{campaigns:[{campaignId, base, revision, targets, status:"open"\|"invalid", detail?}]}`. An invalid campaign is listed with its `detail`, not refused | the repository rule (M9) |
| `verification.start` (amended) | adds `proofCampaigns?`: 1 to 8 distinct campaign IDs | `{operationId}`, unchanged | the existing `proof.recheck` errors |

**Operations.** `proof.image.build`, `proof.prepare` and `proof.check` reuse the receipts, `operation.get`, `verification.cancel` (the cancel of a non-runner operation) and `operation.updated`. `proof.image.build` is a runner kind. `proof.prepare` and `proof.check` take the runner queue turn through the operation's `queueSeq`, as `verification.start` does, and the service takes none.
- A cancel while waiting for a turn settles `canceled` and writes nothing.
- A cancel while running removes the step containers by name. The reserved attempt is charged 120 seconds, as today.
- `next` gains the value `build_lean_image`, meaning the Lean image is missing or its label does not match.

**Locks (M11).** The per-operator host lock in `/tmp` is removed. The runner queue turn serializes proof work across states. The per-state `proof-build.lock` and `ledger.lock` stay.

### Proof results (M11)

`proof.get` returns:
```
{campaignId, repo, base, revision, taskDirectory, checker:{version, imageId, current: bool},
 targets:[{id, claim, theorem, selected, rounds, latest: null|{attempt, status, detail, durationSeconds}}],
 usage:{seconds, limitSeconds:1800, attemptSeconds:120, maxRounds:3}}
```
- `latest.status` is `accepted`, `rejected` or `incomplete`. `latest` is null when the target has no attempt.
- `rounds` is the target's round count, as the round limit uses it. `usage.seconds` is the checking time the campaign budget has charged.
- `checker.current` is false when `checker.imageId` differs from the current Lean image. Duke then says "Prepare a new campaign".

The CLI `proof check` result keeps the statuses `pass`, `violation` and `incomplete`, and each target keeps `accepted`, `rejected` or `incomplete`.

### CLI parity (M11)

Every bridge method has a CLI command that calls the same service function. The commands are as follows.

| Command | Service or bridge |
| --- | --- |
| `mentat proof build-image [--json]` | `lean_image_build` / `proof.image.build` |
| `mentat proof prepare --repo R --base B --rev C --out DIR [--target ID]... [--json]` | `proof_prepare` / `proof.prepare`, inside the queue turn |
| `mentat proof check CAMPAIGN_ID --submission DIR [--json]` | `proof_check` / `proof.check`, inside the queue turn. Exit 0 for accepted, 1 for rejected and 2 for incomplete. |
| `mentat proof get CAMPAIGN_ID [--json]` | `proof_get` / `proof.get` |
| `mentat proof list --repo R [--base B] [--rev C] [--json]` | `proof_list` / `proof.list` |
| `mentat verify ... --proof-campaign CAMPAIGN_ID` | `verification.start` with `proofCampaigns`, unchanged |

### Supersedes (M11)

- The statements that protected proof checks run under systemd-run and bubblewrap on a Linux VM, and that the checker needs a root-owned toolchain under `/opt`, are removed. The Lean image replaces them.
- The checker identity keys `toolchain_sha256`, `bwrap_sha256`, `python_sha256`, `systemd_*`, `apparmor_profile_sha256`, `userns_restriction` and `kernel` are removed. The identity records `engine`, `version`, `image_id`, `dockerfile_sha256`, `archive_sha256`, `policy_sha256`, `limits`, `network` and `runner`.
- The per-operator host lock in `/tmp` is removed, as described under Locks (M11).
- `verification.start` forwards `proofCampaigns` to the verifier, where it previously passed none.

### Verification (M11)

- Every M11 example is a wire value. The fixture's `methods` equals `METHODS`, and includes `proof.image.build`, `proof.prepare`, `proof.check`, `proof.get` and `proof.list`.
- The examples are `leanImageBuilt`, `systemStatusLean`, `proofPrepareRequest`, `proofPrepared`, `proofCheckAccepted`, `proofCheckRejected`, `proofGet`, `proofList` and `verificationStartWithProofs`.
- The proof examples follow one campaign. `proofCheckAccepted` accepts `offers.capacity-proof`, `proofCheckRejected` rejects `offers.fee-proof`, and `proofGet` shows both latest attempts.

## M12 amendment: Claims Spec in Duke and the Notion token in the Keychain

This amendment makes the Claims Spec a bridge surface and moves the Notion token into the macOS Keychain for milestone M12. Duke can render the Claims Spec for a project's committed base, check it against a Notion page and publish it there. It is normative. It supersedes the `MENTAT_NOTION_TOKEN` environment variable, which is no longer read. The wire format, the notification rule and the error codes are unchanged. Every method is strict, as in H2. Duke's routes are in `duke/docs/interfaces.md` (M12 section).

### Methods (M12)

Params are strict. `base` on every `claims.*` method must match `^([0-9a-f]{40}|[0-9a-f]{64})$`. `notion` is a Notion page URL or ID of at most 2048 characters, parsed as the CLI parses it. Each refusal writes nothing.

| Method | Params | Result | Errors |
| --- | --- | --- | --- |
| `claims.render` (new; sync, read-only) | `repo`, `base` | `{base, digest, claims, inSync, markdown}`. `digest` is the sha256 of the rendered bytes, `claims` is the claim count, and `inSync` says whether the committed `.mentat/claims.md` at `base` equals the rendering. | `invalid_request`: no contract at base, invalid contract, bad base |
| `claims.check` (new; operation) | `operationId`, `repo`, `base`, `notion` | `{operationId}`. The completed snapshot's `result` is a claims result (below). | Checked synchronously at start, each `invalid_request`: bad base or page; "Set the Notion token in Setup" when it is unset (status only, the value is not read) |
| `claims.publish` (new; operation) | `operationId`, `repo`, `base`, `notion` | the same as `claims.check` | the same as `claims.check` |
| `settings.setNotionToken` (new) | `token` | `{set:true, last4}` | `invalid_request`: "The token must be ntn_ or secret_ followed by 20 to 200 letters or digits" (never echoes it). `internal` when `security` fails. |
| `settings.clearNotionToken` (new) | none | `{set:false, last4:null}` | Idempotent |
| `system.status` (amended) | none | adds `notionToken:{set, last4}` | none |

### Claims result (M12)

`operation.get` returns this as `result` for both claims kinds:
```
{local: "pass"|"violation", notion: "pass"|"violation"|null, pageId, detail}
```
- `pageId` is the normalized page ID, a UUID.
- `detail` is "Notion Claims Spec is in sync" or "Notion Claims Spec is missing or stale" when Notion was checked. It is "missing or stale .mentat/claims.md; run mentat claims render" when `local` is `violation`.
- When `local` is `violation`, Notion is not contacted and `notion` is `null`.
- `claims.publish` writes only when `local` is `pass` and Notion is stale. It reads the page back and returns `notion:"pass"`. A page already in sync is left unchanged.
- Notion failures complete the operation as `failed`, with the existing sanitized messages (for example "Notion API returned HTTP 404; check page access or retry later"). These messages never contain the token.

### Operations (M12)

- `claims.check` and `claims.publish` reuse `operation.get` and `operation.updated`. `kind` is the method name.
- **Operation binding:** `{kind, state, repo, base, pageId}`. The page ID is normalized. Replaying the same `operationId` with the same binding returns the existing operation. A different binding is refused with `invalid_request`.
- Claims kinds skip the runner exclusion (D6). They make no runner or queue calls.
- Receipts hold no token.

### Notifications (M12)

`operation.updated` as today. No new notification kinds.

### Token (M12)

- The token is stored in the macOS Keychain, set and cleared as the OpenAI key is. Only `{set, last4}` leaves Mentat.
- The token is never in argv, logs, receipts, SQLite or a Duke response, including an error. `settings.setNotionToken` takes it once and returns `{set, last4}`.
- A claims start with the token unset is refused before any Notion request. The token is read once per claims operation.

### CLI parity (M12)

| Command | Service or bridge |
| --- | --- |
| `mentat claims render --repo R [--base B] [--json]` | Without `--base`, writes `.mentat/claims.md` in the working tree, as today. With `--base`, `claims_render` / `claims.render`, and writes nothing. |
| `mentat claims check --repo R [--base B] [--notion N] [--json]` | Without `--notion`, the local check only, with no token read. With `--notion`, `claims_sync` with `publish` false / `claims.check`. Exit codes are unchanged. |
| `mentat claims publish --repo R --base B --notion N [--json]` | `claims_sync` with `publish` true / `claims.publish` |
| `mentat settings notion-token set` | `set_secret("notion")` / `settings.setNotionToken`. The value is read with a hidden prompt on a TTY, or from one stdin line, never from argv. |
| `mentat settings notion-token clear` | `clear_secret("notion")` / `settings.clearNotionToken` |
| `mentat settings notion-token status` | `secret_status("notion")` / `system.status` |

`mentat settings api-key` is unchanged.

### Supersedes (M12)

- The `MENTAT_NOTION_TOKEN` environment variable and its "set MENTAT_NOTION_TOKEN" error are removed. The Notion token comes only from the Keychain.
- The Claims Spec is no longer CLI only. `claims.render`, `claims.check` and `claims.publish` are bridge methods, and Duke reaches them through the routes in `duke/docs/interfaces.md`.

### Verification (M12)

- Every M12 example is a wire value. The fixture's `methods` equals `METHODS`, and includes `claims.render`, `claims.check`, `claims.publish`, `settings.setNotionToken` and `settings.clearNotionToken`.
- The examples are `claimsRenderRequest`, `claimsRenderResult`, `claimsCheckRequest`, `claimsResultStale`, `claimsResultInSync`, `claimsResultLocalStale`, `claimsTokenUnsetError`, `notionTokenSet`, `notionTokenCleared`, `notionTokenInvalidError` and `systemStatusWithNotionToken`.
- `claimsRenderResult.digest` is the sha256 of its `markdown`. Its `markdown` is a short example, not a render of a real contract.

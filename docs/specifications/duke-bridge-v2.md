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
| `specification.get` | project scope | `claims`, `files`, optional `digest` |
| `verification.start` | candidate scope, `operationId` | `operationId` |
| `verification.cancel` | `operationId` | operation snapshot |
| `operation.get` | `operationId` | operation snapshot |
| `runs.list` | optional project scope | `runs` |
| `runs.get` | `runId`, optional `revision` or scope | `assurance`, `record` |
| `evidence.export` / `evidence.compare` / `evidence.inspect` / `evidence.compareScoped` | as in v1, without `state` | as in v1 |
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
- **Polaris showcase decisions remain outside the journal.** `mentat showcase polaris spec approve` and `accept` still write their own `approval.json` and `acceptances/`. Both still require an interactive terminal confirmation, and the Polaris contract is not a Mentat project, so the journal does not apply yet. They move to the journal in M10.
- **`scripts/compare-audit-composition` still reads the local trial session.** It calls `store.trial_session_id`, so it is removed with the local trial code in M4.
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
| `runner.image.build` | `operationId`, `repo`, optional `revision` | `operationId`; the snapshot's result carries `imageId`, `dockerfileSha256` and `revision` |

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

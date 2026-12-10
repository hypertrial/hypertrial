# Duke v0.1 interfaces

The browser uses `/api/v1`. GET `/state` returns `Snapshot`; GET `/events` carries revisioned SSE refresh notifications. GET `/session` returns the CSRF token for a valid session cookie, or 401. POST `/launch` `{nonce}` exchanges a one-use nonce for that cookie; see [Launch](#launch). Every other mutation needs the session and `X-CSRF-Token`, exact allowed Origin and Host.

Project contract claims in `Snapshot` may include `title`, `expectedOutcome`, `plannedChecks`, and `plannedSignals` for display. These fields describe matching claims and check definitions committed at the current project base. Duke advances the project base along the registered local branch on fast-forwards. Task bases remain fixed. Mentat provides the contract and remains the authority for approval, verification results, and acceptance.

Snapshots optionally carry `observation` with a service generation and observed time. The web client refreshes the authoritative snapshot after each SSE connection and retains last-known data when observations are disconnected. Events are invalidations without a replay promise.

GET `/state` accepts optional `projectId` and `taskId` hints for prioritizing assurance refresh. The response uses the latest local observation while a bounded background refresh checks the bridge. A selected task takes precedence over its project peers. Refresh for archived or historical tasks requires the explicit task hint. Decision requests still validate the exact evidence scope.

Event streams close on client disconnect or service shutdown, releasing their subscriptions and heartbeat timers. A closed app rejects subsequent requests with HTTP 503.

POST `/projects` `{path}` registers an explicit local repository. POST `/demo` creates a real disposable clamp project. POST `/tasks` uses `createTaskSchema`. `backend` is `claude` (the default) or `codex`; `model` and `effort` are checked against that backend's models, `claudeModels` for Claude and `models` for Codex. A Claude task needs `readiness` entries `claude` (signed in) and `claude-sandbox` (sandbox probe passed) to be `ready`; Codex needs `codex` and `sandbox`. Both backends run in the task's own git worktree. `Task.backend` is set on coding tasks and absent on verification-only baseline tasks; a record without a backend reads as `codex`. GET `/tasks/:id` returns `TaskDetail`. POST `/tasks/:id/message` uses `messageSchema`; POST `/tasks/:id/interrupt` accepts the reviewed execution identity from `TaskDetail.controlTarget` and a client request ID. Queue incarnations, runtime generations, turns, and verification operations have distinct identities. An identical request ID and intent return the previously recorded receipt. A second request for the same execution, even from a different browser tab, is refused with a pointer to the recorded receipt. Requested and unknown outcomes do not confirm interruption. Older clients may omit the optional fields; POST `/tasks/:id/verify` takes no body and verifies the pinned candidate. POST `/tasks/:id/requests/:requestId` uses `requestDecisionSchema`. PATCH `/settings` uses `settingsSchema`. The browser omits reverted edits and sends the effort together with a model change.

GET `/system` returns `SystemStatus` from the bridge's `system.status`, cached for 5 seconds. POST `/runner/start` takes optional `{recreate?}` and returns `{operationId}`; POST `/runner/stop` returns the runner status; POST `/projects/:id/image` builds the project's verifier image at its base and returns `{operationId}`; GET `/operations/:id` returns the `OperationReceipt` for runner and image operations only; other IDs return 404. `system.status` lists runner and image operations still in progress, and a Mentat `conflict` attaches Duke to the operation it names. A receipt that fails the schema is reported as `incomplete` with its reason. Setup progress arrives as SSE revisions, so open views refresh as an operation advances.

GET `/projects/:id/readiness` requires an authenticated session and returns `{status,base,digest?,detail}` for the displayed project scope. Duke asks the installed Mentat `doctor --json` about the registered repository, committed base, and the Docker runner. `ready` requires a successful, matching report. Specific Docker setup errors can provide recovery guidance while the result stays `unknown`. The check creates no tasks and grants no approval.

GET `/tasks/:id?view=summary` loads controls and evidence references. The `history` view also includes system messages. GET `/tasks/:id/log` returns a bounded page as `{messages,nextBefore}` and accepts an optional `before` cursor and `limit`. GET `/tasks/:id/changes` computes the diff on demand and accepts the candidate `revision` to keep it matched to the current selection.

When the contract approval scope changes during verification, a completed result still settles the operation. If the result matches the original dispatch, Duke records it as historical and ineligible under the new scope.

POST `/projects/:id/baseline` requests a verification-only task for the project's committed baseline. The browser sends `{base,digest}`. A stale or unapproved scope returns HTTP 409 before a task is saved, and a retry for an in-flight matching scope returns the existing task. The service checks the scope again before dispatching verification, including after time in the queue. A request without a body retains the existing baseline behavior.

POST `/tasks/:id/recover` requires `{confirmedStopped:true}` after the operator has checked that prior processes stopped. Uncertain work is never replayed. POST `/tasks/:id/archive` toggles the archived flag on settled work. POST `/tasks/:id/cleanup` removes an archived task's managed workspace only after the service confirms it is safe to remove. Recovery, archive and cleanup reject active or otherwise ineligible tasks.

Capture checks the shared Git configuration and the registered task worktree’s attributes. A clean task HEAD that advances beyond the previous candidate or base receives a Duke checkpoint with the same tree.

Recovery reconciles only an existing canonical, registered task worktree. A new checkpoint must match its persisted pre-capture parent and Duke commit identity, or have an existing exact task/SHA protection ref for a legacy capture. Reconciliation pins the committed SHA idempotently and drops prior assurance when the candidate changes. It never commits dirty files, creates a missing worktree, or replays verification. An unproven changed HEAD returns HTTP 409 and preserves the workspace, intent and interrupted state. This includes an advanced pre-capture HEAD that never became a checkpoint. Shutdown during recovery returns HTTP 503. A missing workspace with unfinished capture intent remains quarantined until the workspace is restored. Queued verification intent is discarded on restart, cancellation and fresh coding direction. Internal capture intent survives restart until reconciliation succeeds.

POST `/decisions/prepare` takes `{kind:'contract.approval',projectId}`, `{kind:'acceptance',taskId}` or `{kind:'review',taskId,action,reason?}`, where `action` is `reject`, `defer` or `resume`. It returns `PreparedDecision` with a `requestId`. POST `/decisions/commit` takes `{requestId,token}` and submits the exact reviewed token; Mentat revalidates the reviewed subject. POST `/decisions/reconcile` takes `{requestId}` and resolves an uncertain attempt through Mentat's `decision.get`. Duke records each attempt durably, keyed by `requestId`, before the bridge write, and marks it `unknown` until Mentat confirms or refuses it. `TaskDetail.decisionAttempts` lists those attempts. Duke never stores decision tokens. POST `/tasks/:id/export` returns `{downloadUrl, verify}` for an authenticated download (M10). Mentat's authoritative comparison is served by `GET /tasks/:id/evidence/compare`; the earlier `GET /tasks/:id/compare` route is removed in M10.


GET `/projects/:id/requirements?base=...` projects the committed `.mentat/fas.json` at the exact registered base. It reads optional version 1 links from the separate committed `.mentat/project-contract-links.json` file. Links bind claim IDs and exact statements to requirements and carry partial correspondence notes. Each link may also include `expected_outcome` (nonempty plain text, at most 160 characters) and an ordered `assumptions` snapshot. The outcome is presentation only and is shown only when the ID, exact statement, and ordered assumptions match the contract at that same committed base. Missing, stale, invalid, or duplicate claim metadata falls back to the exact statement without affecting requirement links. Approval responses may include a separate `presentation` array; the client first parses the prepared execution summary and applies an outcome only on the same exact match. The Mentat autonomy FAS schema stays unchanged. A linked requirement describes scope, not proof or approved intent.

GET `/tasks/:id/evidence` projects the current task's exact validated Mentat run. It exposes bounded provenance such as artifact names and recorded tool versions. Per-method details absent from the producer remain unreported. The browser can inspect the recorded export separately. `TaskDetail.runHistory` records runs Duke observed, preserving exact revision and historical acceptance independently of current eligibility. Errors are `{error:string}` with meaningful HTTP status.

Mentat's `mentat bridge --stdio` uses bridge protocol 2: newline JSON requests `{id,method,params}` and responses `{id,result}` or `{id,error:{code,message}}`; notifications are `{method,params}`. Error codes are `invalid_request`, `unsupported`, `not_found`, `conflict`, `stale` and `internal`; `stale` means the reviewed subject changed between prepare and commit, or a token is expired, used or unknown. `internal` means the write outcome is uncertain, so Duke treats it as unknown and reconciles it with `decision.get`. Methods: `initialize`, `project.inspect`, `spec.check`, `spec.importOpenspec`, `verification.start`, `verification.cancel`, `operation.get`, `runs.list`, `runs.get`, `evidence.export`, `evidence.verify`, `evidence.compare`, `evidence.inspect`, `proof.image.build`, `proof.prepare`, `proof.check`, `proof.get`, `proof.list`, `decision.prepare`, `decision.commit`, `decision.get`, `decision.list`, `workspace.create`, `workspace.get`, `workspace.list`, `scope.get`, `scope.save`, `scope.draft`, `scope.dryRun`, `scope.diff`, `audit.start`, `audit.get`, `audit.events`, `audit.cancel`, `audit.result`, `audit.list`, `audit.log`, `campaign.get`, `cohort.import`, `cohort.start`, `cohort.get`, `cohort.list`, `queue.list`, `settings.setApiKey`, `settings.clearApiKey`, `autonomy.init`, `autonomy.run`, `autonomy.resume`, `autonomy.get`, `autonomy.events`, `autonomy.log`, `autonomy.cancel`, `autonomy.list`, `autonomy.status`, `autonomy.records` and `autonomy.feedback`. Scope params use `repo`, `base`, `revision` and `runner`; op identity is `operationId`. `verification.start` acknowledges `{operationId}` and notifies `operation.updated`; `operation.get` reconciles. Fixed operation IDs are idempotent; never replay unknown side effects.

The browser is not evidence authority. The server never reads private Mentat stores. Coding completion, check verdict, source qualification, eligibility and human acceptance remain separate.

## Launch

`POST /api/v1/launch {nonce}` starts a browser session. The nonce is a 43-character base64url value from the launch socket, valid for 15 seconds and accepted once. The middleware still requires the exact Origin and Host. Success sets `duke_session` (HttpOnly, SameSite=Strict, Path=/, Max-Age=43200) and returns `{csrfToken}`. Failure is 401 "This sign-in link expired. Click Duke in the Dock again."

The session expires after 12 hours without an authenticated API request, and each request renews it. The cookie is re-set at most once a minute. Sessions are in memory, so a server restart signs the browser out until the next Dock click.

The launch socket is `<root>/run/launch.sock`, where `<root>` is `~/Library/Application Support/Hypertrial`. The socket is mode 0600 inside the 0700 `run/` directory. Each connection sends one JSON line of at most 1 KiB within 2 seconds and receives one JSON line, then the server closes it:

- `{"op":"nonce"}` returns `{"nonce":"<43 characters>","pairSha":"<sha>","expiresInMs":15000}`.
- `{"op":"shutdown"}` returns `{"ok":true}`, then the server stops and removes the socket.
- Any other request returns `{"error":"unknown request"}`.

A connection from another user is closed without a reply.

## Bridge protocol 2 method shapes

Repository scopes are `{repo,base}` with absolute `repo` and full committed `base`. Candidate methods additionally take a full `revision`. State comes from the global CLI `--state`; no method takes a per-call state.

| Method | Extra parameters | Result |
| --- | --- | --- |
| initialize | `{protocol:2}` | `{protocol:2,instanceId:string,mentat:{version,packageDigest,codex}}` |
| system.status | none | `SystemStatus` |
| runner.start | `{operationId,recreate}` | `{operationId}` |
| runner.stop | none | runner status |
| runner.image.build | `{operationId,repo,revision,pin?}` | `{operationId}` |
| project.inspect | none | `ContractSummary` directly, with approval read from the journal |
| spec.check | `{repo,base,against?}`, where `against` is a full commit or `approved` (M10) | `{repo,base,contract_digest,contract,approved_files,base_files,review,delta}` (M10) |
| spec.importOpenspec | `{repo,base}` (M10) | `{schema_version,status,revision,claims,diagnostics}` (M10) |
| verification.start | `{operationId,revision,proofCampaigns?}` (`proofCampaigns` is M11) | `{operationId}` |
| verification.cancel | `{operationId}` | operation snapshot |
| operation.get | `{operationId}` | `{operationId,kind?,status,runId?,assurance?,result?,error?}` |
| runs.list | optional repository scope | `{runs:[{runId,revision,status}]}` |
| runs.get | `{runId}` | `{assurance:Assurance,record:object}` |
| evidence.export | exactly one of `{runId,out}`, `{campaignId,out}` or `{cohortId,out}`, with `out` a new server-owned directory (M8; `repo` and `base` removed in M10) | `{path,kind,id,manifestDigest,files}` for every kind (M10) |
| evidence.verify | `{path}` absolute bundle directory (M8); `kind` may be `run` (M10) | `{status,kind,id,checks,counts}` |
| evidence.compare | `{repo,before,after,acrossContracts?}`, where `before` and `after` are pinned refs `{runId,base,revision,contractDigest}` (M10) | path-free comparison projection (M10) |
| proof.image.build | `{operationId}` (M11) | `{operationId}`; the operation result is `{imageId,version,archiveSha256,dockerfileSha256}` |
| proof.prepare | `{operationId,repo,base,revision,out,targets?}` (M11) | `{operationId}`; the operation result is the CLI prepare result `{schema_version,status,campaign_id,targets,task_directory}` |
| proof.check | `{operationId,campaignId,submission}` (M11) | `{operationId}`; the operation result is the CLI check result |
| proof.get | `{campaignId}` (M11) | campaign with `checker`, `targets` and `usage` |
| proof.list | `{repo,base?,revision?}` (M11) | `{campaigns}` |
| decision.prepare | `{kind,...kind subject params,requestId}` | `DecisionReview`, or `{entry}` when this `requestId` is already committed with identical content |
| decision.commit | `{token,requestId}` | `{entry}` |
| decision.get | `{requestId}` | `{entry}`, or `not_found` |
| decision.list | optional `kind`, optional `subjectDigest`, optional `limit` (at most 500) | `{entries,truncated}`, newest first |
| workspace.create | `{operationId,repo,template}` | `{operationId}`; the operation result is the workspace record fields |
| workspace.get | `{workspaceId}` | the workspace record with `head`, `clean` and `imageId` |
| workspace.list | optional `repo` | `{workspaces,creating}` |
| scope.get | `{workspaceId}` | scope `status`, `manifest`, `fas` and `approval`, plus `draft`, `approved`, `dryRun`, `changes` and `running` |
| scope.save | `{workspaceId,summary,plan,manifest,requirements}` | `{status:"saved",...}` or `{status:"invalid",errors}` |
| scope.draft | `{operationId,workspaceId}` | `{operationId}`; the operation result is `{workspaceId,status,errors,revision,tokens}` |
| scope.dryRun | `{operationId,workspaceId}` | `{operationId}`; the operation result is `{workspaceId,subjectDigest,passed,failed,incomplete}` |
| scope.diff | `{workspaceId,against}`, where `against` is `draft` or `approved` | `{changes}` |
| audit.start | `{auditId,workspaceId,backend,seconds?,costCap?}`, or `{auditId,workspaceId,againOf,seconds?}` for Run Again (H3) | audit snapshot |
| audit.get | `{auditId}` | audit snapshot, with `backend`, `costCap` and `queuePosition` while queued |
| audit.events | `{auditId,after?,limit?}` | `{events,next,done}` |
| audit.cancel | `{auditId}` | audit snapshot |
| audit.result | `{auditId}` | rules with verdicts, gaps, checks and decision standing, plus campaign fields, report digest and questions (H3) |
| audit.list | `{workspaceId}` | `{audits}`, newest first |
| audit.log | `{auditId,after?,limit?}` | `{text,next,size,done}` |
| campaign.get | `{campaignId}` | `{campaignId,workspaceId,cap,runs,stop,again}` (H3) |
| cohort.import | `{cohortId,workspaceId,folder}` | cohort (M8) |
| cohort.start | `{cohortId,backend,seconds?,costCap?}` | cohort (M8) |
| cohort.get | `{cohortId}` | cohort (M8) |
| cohort.list | `{workspaceId}` | `{cohorts:[{cohortId,createdAt,status,cases}]}`, newest first (M8) |
| autonomy.init | `{repo,mergePolicy?,trustConfiguredChecks?}` | `{repo,configCommitted,policy}` (M9) |
| autonomy.run | `{runId,repo,backend,seconds?,costCap?,specSurface?}` | run snapshot (M9) |
| autonomy.resume | `{runId,repo,sessionId,backend,seconds?,costCap?}` | run snapshot (M9) |
| autonomy.get | `{runId}` | run snapshot (M9) |
| autonomy.events | `{runId,after?,limit?}` | `{events,next,done}` (M9) |
| autonomy.log | `{runId,after?,limit?}` | `{text,next,size,done}` (M9) |
| autonomy.cancel | `{runId}` | run snapshot (M9) |
| autonomy.list | `{repo}` | `{initialized,configCommitted,policy,policyError,runs,sessions}` (M9; `policy` is the pinned policy or null, and `policyError` is why it cannot be read) |
| autonomy.status | `{repo,sessionId}` | session status, counts, blockers, publications and merges (M9) |
| autonomy.records | `{repo,sessionId,resource,offset?,limit?,revision?}` | `{resource,offset,total,next,revision,items}` (M9) |
| autonomy.feedback | `{repo,sessionId,requestId,message}` | `{status,seq}` (M9) |
| queue.list | none | `{entries}` |
| settings.setApiKey | `{key}` | `{set,last4}` |
| settings.clearApiKey | none | `{set:false,last4:null}` |
| settings.claudeSignIn | none | `{started:true}`; Mentat starts `ant auth login` detached |

The method shapes are defined in `docs/specifications/duke-bridge-v2.md`, in the S1, H1, H2, H3, M8, M9, M10 and M11 amendments.

Decision kinds: `contract.approval` takes repository scope and chooses `approve`; `acceptance` takes candidate scope and `runId` and chooses `accept`; `review` takes candidate scope, `runId`, `action` and `reason`, and chooses `reject`, `defer` or `resume`. Reject and defer need a nonblank reason of at most 2000 characters. Mentat's decision journal is the authority for approval, acceptance and review status. The H3 kind `intent.answers` takes `auditId`, `questionId` and `reason`, and chooses `answer`.

`POST /api/v1/decisions/prepare` accepts the kind fields only.

Errors from Mentat are classified as follows. Definite refusals (`invalid_request`, `unsupported`, `not_found`, `conflict`, `stale`) settle the attempt as refused. Any other failure, including `internal` and a transport failure or lost reply, leaves the attempt `unknown`; Duke then blocks new decisions for that subject and recovers the outcome with `decision.get` through `POST /api/v1/decisions/reconcile`, which settles it confirmed, or refused on `not_found`. Confirmed outcomes are never overwritten, and unknown outcomes are never replayed as new writes.

Operation status is `running|completed|failed|incomplete|cancel_requested|interrupted|canceled`. A completed verification with an evidenced violation is an operation `completed` with assurance `fail`, not an infrastructure failure. A cancellation not known to have stopped all checks cannot become `canceled`. `operation.updated` notification params are the operation snapshot. Decision tokens are single-use and owned by Mentat. Native human provenance is `duke_local_operator`; it is a local authenticated-session assertion, not cryptographic proof of human identity.

Duke requires a protocol 2 `initialize` response whose `mentat.version`, `mentat.packageDigest` and `mentat.codex` equal the identity Duke expects. That identity is the in-tree build's `mentat --version --json`: in an installed pair, `<env>/src/.venv/bin/mentat`; in a source checkout, the repository's `.venv`. Any mismatch stops the bridge before Duke calls another method.

### Recorded evidence inspection

`GET /api/v1/tasks/:id/evidence/inspect?run=<runId>` inspects a task's current or observed historical run when the bridge is connected. The server resolves and pins its repository, base, revision, run ID and contract digest against the saved record. The projection is historical and does not establish present eligibility.

`GET /api/v1/tasks/:id/evidence/compare?before=<runId>&after=<runId>` compares observed task runs when the bridge is connected. The comparison control requires two distinct observed runs. Both exact references must still match; different bases or contract digests select cross-contract history, while different runners are rejected. The projections report unavailable when the bridge is disconnected. These projections omit artifact contents, local paths, commands and logs.

`GET /api/v1/tasks/:id/evidence/diff?before=<runId>&after=<runId>` validates both scoped run references before returning a bounded Git diff between their recorded revisions. It is available only with scoped comparison support.

## Audit workspaces, scope and runs (S1)

Every mutation below needs the session and `X-CSRF-Token`. Each route calls the bridge method of the same purpose, whose shape is in `docs/specifications/duke-bridge-v2.md` (S1 amendment).

`POST /api/v1/projects/:id/workspace {template}` starts `workspace.create` through `startOperation` and `followOperation`, and returns 202 `{operationId}`. `operation()` also allows kind `workspace.create`. `GET /api/v1/projects/:id/workspace` calls `workspace.list` with the project path and returns `{workspace, creating}`, where `workspace` is the newest record or null, and `creating` is `{operationId}` or null. Duke stores no workspace IDs.

`GET /api/v1/workspaces/:id/scope` calls `scope.get` and adds `unknownDecision?` from Duke's decision records whose target is the workspace ID. `POST /api/v1/workspaces/:id/scope` takes `{summary, plan, manifest, requirements}` and calls `scope.save`.

`GET /api/v1/workspaces/:id/audits` calls `audit.list`. `POST /api/v1/audits` calls `audit.start`; its body is amended in the H2 section below. `GET /api/v1/audits/:id` calls `audit.get`, and `POST /api/v1/audits/:id/cancel` calls `audit.cancel`. `GET /api/v1/audits/:id/result` calls `audit.result`, and each rule gets `unknownDecision?` with target `aid:obligationId`.

`POST /api/v1/decisions/prepare` also accepts `{kind:'scope.approval', workspaceId}` and `{kind:'rule.decision', auditId, obligationId, action, reason?}`. Their targets are the workspace ID and `aid:obligationId`. `commit` and `reconcile` are unchanged. A `MentatError` with code `not_found` maps to HTTP 404.

The browser polls the workspace operation every 2 s. Audit progress is pushed in H2 (see below), and its S1 1 s polling is removed.

## Scope hardening (H1)

Every mutation below needs the session and `X-CSRF-Token`. Each route calls the bridge method of the same purpose, whose shape is in `docs/specifications/duke-bridge-v2.md` (H1 amendment).

| Route | Bridge | Notes |
| --- | --- | --- |
| `POST /api/v1/workspaces/:id/scope/draft` | `scope.draft` | 202 `{operationId}` through `startOperation` and `followOperation` |
| `POST /api/v1/workspaces/:id/scope/dry-run` | `scope.dryRun` | 202 `{operationId}` through `startOperation` and `followOperation` |
| `POST /api/v1/workspaces/:id/scope` | `scope.save` | The body is `{summary, plan, manifest, requirements}`, and `requirements` may be `[]` |
| `GET /api/v1/operations/:id` | `operation.get` | Also allows kinds `scope.draft` and `scope.dryRun`, and parses their results with the H1 schemas |

`GET /api/v1/workspaces/:id/scope` is unchanged. The diff comes from `scope.get` `changes`, so Duke has no diff route and does not call `scope.diff`.

`POST /api/v1/decisions/prepare` with `{kind:'scope.approval', workspaceId}` is refused with Mentat's `invalid_request` when no dry run exists for the current scope. The review's artifacts include `dry-run.json`.

## Run hardening (H2)

Every mutation below needs the session and `X-CSRF-Token`. Each route calls the bridge method of the same purpose, whose shape is in `docs/specifications/duke-bridge-v2.md` (H2 amendment).

| Route | Bridge | Notes |
| --- | --- | --- |
| `POST /api/v1/audits {auditId, workspaceId, backend, seconds?, costCap?}` | `audit.start` | The browser sends `auditId`, so a retried request keeps its identity. 202 `{auditId}`. `backend` is `claude` (default in Duke), `codex` or `responses`; `costCap` is valid only for `claude` and `responses` |
| `GET /api/v1/audits/:id/log?after=` | `audit.log` | `after` must match `^(0\|[1-9][0-9]{0,15})$`. Without `after`, the tail of the log is returned |
| `GET /api/v1/queue` | `queue.list` | — |
| `PUT /api/v1/settings/api-key {key}` | `settings.setApiKey` | Returns `{set, last4}`. The body schema is `z.string().regex(/^sk-[A-Za-z0-9_-]{20,200}$/)`. The key is never logged, stored in SQLite or put in an error |
| `DELETE /api/v1/settings/api-key` | `settings.clearApiKey` | Idempotent. Returns `{set, last4}` |
| `POST /api/v1/settings/claude-sign-in` | `settings.claudeSignIn` | 202 `{started: true}`. Setup then reads `GET /api/v1/system` until `claude.signedIn` is true |
| `GET /api/v1/events` (amended) | — | Besides `{revision}` data frames, sends `event: audit` (the `audit.updated` params) and `event: queue` (the `queue.updated` params) |

No route returns the key. `GET /api/v1/system` includes `apiKey: {set, last4}` and `queue: {length}` from `system.status`. It also includes `claude: {installed, signedIn, model, detail}`, the Claude sign-in state that gates the Claude backend.

**Service:**
- `DukeService` subscribes to `audit.updated` and `queue.updated` on the bridge and fans them out through `subscribeRun(listener)`.
- It calls `queue.list` when it is constructed, and again 1 s after any `disconnected` event, with backoff up to 30 s, until it is closed.

**Browser:** `App.tsx` listens for the `audit` and `queue` named events. Each one invalidates `['audit', id]`, `['audits', workspaceId]` or `['queue']`, and appends to the log for that audit. `onopen` refetches everything, which covers reattach after a Duke restart. While an audit is active, the browser refetches every 15 s as a safety net.

## Results and campaigns (H3)

Every mutation below needs the session and `X-CSRF-Token`. Each route calls the bridge method of the same purpose, whose shape is in `docs/specifications/duke-bridge-v2.md` (H3 amendment).

| Route | Bridge | Notes |
| --- | --- | --- |
| `GET /api/v1/campaigns/:id` | `campaign.get` | `:id` is validated as 64 hex. Duke calls it with the workspace's approval `subjectDigest` |
| `POST /api/v1/audits/:id/again {auditId, seconds?}` (the browser generates `auditId` per form, so a retry cannot start a second run) | `audit.get` for the parent, then `audit.start{auditId, workspaceId: parent.workspaceId, againOf: id, seconds?}` | 202 `{auditId}`. A Mentat `conflict` is 409 with its message |
| `POST /api/v1/decisions/prepare {kind:'intent.answers', auditId, questionId, reason}` | `decision.prepare` | Target `aid:questionId`. `decisionCurrent` returns true and `refreshDecided` does nothing, as for `rule.decision` |
| `GET /api/v1/audits/:id/result` | `audit.result` | Each question also gets `unknownDecision?` with target `aid:questionId` |

`POST /api/v1/audits` is unchanged. A plain start is refused with "Use Run Again" once the scope has results.

**Views.** `AuditResults.tsx` holds the Results view, and `AuditRun.tsx` holds Run.

| View | State | Copy and action |
| --- | --- | --- |
| Results | header | "Run N of 3". A **Run** select appears when the campaign has more than one completed run. The latest run is the default. |
| Results | questions | A table with Question, Requirement, Answer and Action columns. The action is **Answer Question**, then "Recorded", or **Check Decision** when the outcome is unknown. With no questions: "No questions in this run." |
| Answer dialog | choose | A textarea (required, at most 2000 characters), then **Review Answer** |
| Answer dialog | review | `DecisionDialog` shows the audit ID, question ID, report digest and answer, with **Record Answer** |
| Results | Run Again allowed | "Run Again starts run N+1 of 3 with a fresh state. It carries X suggestions, Y answers and the reviewed file mappings from run K." A time limit select, then **Run Again**. On success, the view navigates to Run. |
| Results | rules undecided | "Decide every rule above to run again." **Run Again** is disabled. |
| Results | stopped | "Campaign Finished: Every Rule Passes", "…: Three Runs" or "…: Two Time-Limit Stops in a Row", followed by "Edit and approve the scope to start a new campaign." |
| Results | older run selected | "Run Again is available from the latest run." |
| Results | member active | "Run N+1 is in progress. Follow it in Run." |
| Run | terminal, and the campaign has a completed run | **Start Audit** is replaced by "Next: Review Results, Then Run Again", with a link to Results |
| Run | running | The meter adds "Run N of 3" |

`ProjectPanel` fetches `/campaigns/<approval.subjectDigest>` and passes `hasResults` to `RunView`. Its `auditReview` state serves both `rule.decision` and `intent.answers`. Both commit the same way and invalidate `['audits', wid]`, `['audit', aid]`, `['audit-result', aid]` and `['campaign', cid]`.

## Cohorts and evidence (M8)

Every mutation below needs the session and `X-CSRF-Token`. Each route calls the bridge method of the same purpose, whose shape is in `docs/specifications/duke-bridge-v2.md` (M8 amendment).

| Route | Bridge | Notes |
| --- | --- | --- |
| `GET /api/v1/workspaces/:id/cohorts` | `cohort.list` | |
| `POST /api/v1/cohorts {cohortId, workspaceId, folder}` | `cohort.import` | 201. The browser names the cohort, so a retry replays. |
| `GET /api/v1/cohorts/:id` | `cohort.get` | `id` checked against `^[a-f0-9]{32}$` |
| `POST /api/v1/cohorts/:id/start {backend, seconds?, costCap?}` | `cohort.start` | 202. A Mentat `conflict` maps to 409. |
| `POST /api/v1/exports` with `{campaignId}` or `{cohortId}` | `evidence.export` into `dataDir/exports/<exportId>`, then `evidence.verify` | 201, returning `{downloadUrl, verify}`. Reuses the tar and download code of the contract-run export. |

Cohorts are read from Mentat on every request. Duke stores no cohort records.

## Autonomy sessions (M9)

Every mutation below needs the session and `X-CSRF-Token`. Each route calls the bridge method of the same purpose, whose shape is in `docs/specifications/duke-bridge-v2.md` (M9 amendment). Duke resolves `repo` from the project's `path`, so the browser never sends a path. IDs are checked against `^[a-f0-9]{32}$`.

| Route | Bridge | Notes |
| --- | --- | --- |
| `GET /api/v1/projects/:id/autonomy` | `autonomy.list` | |
| `POST /api/v1/projects/:id/autonomy/init {mergePolicy?, trustConfiguredChecks?}` | `autonomy.init` | |
| `POST /api/v1/projects/:id/autonomy/runs {runId, backend, seconds?, costCap?, sessionId?}` | `autonomy.run`, or `autonomy.resume` when `sessionId` is present | 202. The browser names the run, so a retry replays. |
| `GET /api/v1/autonomy/runs/:id`, `GET …/:id/log?after=`, `POST …/:id/cancel` | `autonomy.get`, `autonomy.log`, `autonomy.cancel` | `after` is checked as on the audit log route |
| `GET /api/v1/projects/:id/autonomy/sessions/:sid` | `autonomy.status` | |
| `GET …/sessions/:sid/records?resource=&offset=&revision=` | `autonomy.records` | A Mentat `conflict` maps to 409 |
| `POST …/sessions/:sid/feedback {requestId, message}` | `autonomy.feedback` | |
| `GET /api/v1/events` (amended) | | Adds `event: autonomy`, carrying the `autonomy.updated` params with `repo` replaced by `projectId` |

**Service.** `DukeService` subscribes to `autonomy.updated`, maps `repo` to the project and fans out through `subscribeRun('autonomy', …)`. It stores nothing in SQLite: every value is read from Mentat. The records endpoint is paged by ledger `revision`. A changed revision is a 409, and the view resets to the first page.

**Contracts.** The run snapshot, list, status, records page, feedback result and `autonomyUpdatedSchema` are schemas. Record items keep only `id`, `unavailable_fields` and the bounded strings `status`, `freshness`, `summary`, `statement`, `role`, `loop`, `severity`, `method` and `reason`. Duke omits `decisions`, so its tabs are not confused with journal decisions.

**Views.** `Autonomy.tsx` holds the view, and its `.autonomy-*` rules live in `autonomy.css`. `ProjectPanel` lists it as a project view, not an exchange view. The copy is Chicago title case, and every state names its next action.

| State | Copy and action |
| --- | --- |
| Not initialized | "Autonomy Not Initialized". The **Merge Policy** select (GitHub Protected, Controller Private), the **Trust Configured Checks** checkbox, then **Initialize Autonomy** |
| Configuration not committed | "Commit the Autonomy Configuration". "Mentat wrote .mentat/workspace.json. Review and commit it in the repository, then start a session." **Check Again** |
| Ready, no session | Run settings with time limits of 30, 60 and 120 minutes. **Start Session** |
| Queued | "Queued: Position N. Waiting for the runner." **Cancel Run** |
| Running | The meter, the job table and the log. "Stopping pauses the session; you can resume it." **Stop Session** |
| Stopping | "Stopping agents and containers…" |
| Paused | "Session Paused", with the stop note. **Resume Session** and **Start New Session** |
| Blocked | "Session Blocked", with each `blockedBy` reason in words. A feedback field, **Send Feedback**, **Resume Session** and **Start New Session** |
| Completed | "Session Completed". "Pull Request Opened" with its link, or "Publication Unconfirmed: Check the Pull Request on GitHub", and "Merged" where a merge succeeded. **Start New Session** |
| Invalidated | "Session Invalidated: The Source or Policy Changed". **Start New Session** |
| Run failed | "Run Failed" and the `error`. **Start New Session** or **Resume Session**, whichever the error names |
| Interrupted | "Mentat Stopped Unexpectedly. Resume the Session." **Resume Session** |

Feedback is also offered while a run is Running or Paused. The records tabs are Claims, Requirements, Findings, Evidence, Jobs and Inventory, 25 per page, with **Previous** and **Next**.

## Contract review and evidence parity (M10)

Every mutation below needs the session and `X-CSRF-Token`. Each route calls the bridge method of the same purpose, whose shape is in `docs/specifications/duke-bridge-v2.md` (M10 amendment).

| Route | Bridge | Notes |
| --- | --- | --- |
| `GET /api/v1/projects/:id/contract/changes` | `spec.check {repo, base: project.baseRevision, against:"approved"}` | Returns `{base, contractDigest, delta}`. 409 when the project's base or digest moved during the call. |
| `GET /api/v1/projects/:id/openspec` | `spec.importOpenspec {repo, base: project.baseRevision}` | Read-only |
| `POST /api/v1/tasks/:id/export` | `evidence.export {runId, out}`, then `evidence.verify` | Returns `{downloadUrl, verify}`, through the M8 `exportEvidence` path. |
| `GET /api/v1/tasks/:id/evidence/compare` | `evidence.compare` (renamed from `evidence.compareScoped`) | Unchanged otherwise |
| `GET /api/v1/tasks/:id/compare` | deleted | Removed with `service.compare` |

## Proofs (M11)

Every mutation below needs the session and `X-CSRF-Token`. Each route calls the bridge method of the same purpose, whose shape is in `docs/specifications/duke-bridge-v2.md` (M11 amendment). Campaign IDs are checked against `^[a-f0-9]{32}$`. The browser never sends a task path: Duke sets `out` to `dataDir/proof-tasks/<uuid>`, and `submission` is the absolute folder the user types.

| Route | Bridge | Notes |
| --- | --- | --- |
| `POST /api/v1/proof/image` | `proof.image.build` | 202 `{operationId}` through `startOperation` and `followOperation` |
| `GET /api/v1/projects/:id/proofs?revision=` | `proof.list {repo, base}` | `repo` and `base` come from the project |
| `POST /api/v1/projects/:id/proofs {revision, targets?}` | `proof.prepare` with `out = dataDir/proof-tasks/<uuid>` | 202 `{operationId}` |
| `GET /api/v1/proofs/:campaignId` | `proof.get` | |
| `POST /api/v1/proofs/:campaignId/check {submission}` | `proof.check` | 202 `{operationId}` |
| `POST /api/v1/operations/:id/cancel` | `verification.cancel` (only `proof.prepare` and `proof.check` operations; other kinds 404) | 202 `{operationId}` |
| `POST /api/v1/tasks/:id/verify {proofCampaigns?}` (amended) | `verification.start` with `proofCampaigns` | `proofCampaigns` is optional, with 1 to 8 distinct campaign IDs |

`GET /api/v1/operations/:id` also allows kinds `proof.image.build`, `proof.prepare` and `proof.check`. `GET /api/v1/system` includes `lean: {version, imageId, next}` from `system.status`.

SQLite stores nothing new. Campaigns are always read from Mentat.

## Claims and Notion (M12)

Every mutation below needs the session and `X-CSRF-Token`. Each route calls the bridge method of the same purpose, whose shape is in `docs/specifications/duke-bridge-v2.md` (M12 amendment). `base` is the project's `baseRevision`, and the browser never sends a path.

| Route | Bridge | Notes |
| --- | --- | --- |
| `GET /api/v1/projects/:id/claims` | `claims.render {repo, base: baseRevision}` | Read-only. Returns the render result, with `page: project.claimsPage ?? null` added |
| `POST /api/v1/projects/:id/claims/check {page}` | `claims.check` | 202 `{operationId}`. After Mentat accepts the start, the server saves `page` as `project.claimsPage`. The page is not secret |
| `POST /api/v1/projects/:id/claims/publish {page}` | `claims.publish` | 202 `{operationId}`, as check |
| `PUT /api/v1/settings/notion-token {token}` | `settings.setNotionToken` | Returns `{set, last4}`. The body schema is `z.string().regex(/^(ntn\|secret)_[A-Za-z0-9]{20,200}$/)`. The token is never logged, stored or echoed, including in zod errors |
| `DELETE /api/v1/settings/notion-token` | `settings.clearNotionToken` | Idempotent. Returns `{set, last4}` |

`GET /api/v1/operations/:id` also allows kinds `claims.check` and `claims.publish`. `GET /api/v1/system` includes `notionToken: {set, last4}` from `system.status`.

# Cockpit v0.1 interfaces

The browser uses `/api/v1`. GET `/state` returns `Snapshot`; GET `/events` carries revisioned SSE refresh notifications. GET `/session` returns a CSRF token after bootstrap. POST `/session` consumes a one-use launch token. Every other mutation needs the session and `X-CSRF-Token`, exact allowed Origin and Host.

Project contract claims in `Snapshot` may include `title`, `expectedOutcome`, `plannedChecks`, and `plannedSignals` for display. These fields describe matching claims and check definitions committed at the current project base. Cockpit advances the project base along the registered local branch on fast-forwards. Task bases remain fixed. Mentat provides the contract and remains the authority for approval, verification results, and acceptance.

Snapshots optionally carry `observation` with a service generation and observed time. The web client refreshes the authoritative snapshot after each SSE connection and retains last-known data when observations are disconnected. Events are invalidations without a replay promise.

GET `/state` accepts optional `projectId` and `taskId` hints for prioritizing assurance refresh. The response uses the latest local observation while a bounded background refresh checks the bridge. A selected task takes precedence over its project peers. Refresh for archived or historical tasks requires the explicit task hint. Decision requests still validate the exact evidence scope.

Event streams close on client disconnect or service shutdown, releasing their subscriptions and heartbeat timers. A closed app rejects subsequent requests with HTTP 503.

POST `/projects` `{path}` registers an explicit local repository. POST `/demo` creates a real disposable clamp project. POST `/tasks` uses `createTaskSchema`. GET `/tasks/:id` returns `TaskDetail`. POST `/tasks/:id/message` uses `messageSchema`; POST `/tasks/:id/interrupt` accepts the reviewed execution identity from `TaskDetail.controlTarget` and a client request ID. Queue incarnations, runtime generations, turns, and verification operations have distinct identities. An identical request ID and intent return the previously recorded receipt. A second request for the same execution, even from a different browser tab, is refused with a pointer to the recorded receipt. Requested and unknown outcomes do not confirm interruption. Older clients may omit the optional fields; POST `/tasks/:id/verify` takes no body and verifies the pinned candidate. POST `/tasks/:id/requests/:requestId` uses `requestDecisionSchema`. PATCH `/settings` uses `settingsSchema`. The browser omits reverted edits and sends the effort together with a model change.

GET `/system` returns `SystemStatus` from the bridge's `system.status`, cached for 5 seconds. POST `/runner/start` takes optional `{recreate?}` and returns `{operationId}`; POST `/runner/stop` returns the runner status; POST `/projects/:id/image` builds the project's verifier image at its base and returns `{operationId}`; GET `/operations/:id` returns the `OperationReceipt` for runner and image operations only; other IDs return 404. `system.status` lists runner and image operations still in progress, and a Mentat `conflict` attaches Cockpit to the operation it names. A receipt that fails the schema is reported as `incomplete` with its reason. Setup progress arrives as SSE revisions, so open views refresh as an operation advances.

GET `/projects/:id/readiness` requires an authenticated session and returns `{status,base,digest?,detail}` for the displayed project scope. Cockpit asks the installed Mentat `doctor --json` about the registered repository, committed base, and the Docker runner. `ready` requires a successful, matching report. Specific Docker setup errors can provide recovery guidance while the result stays `unknown`. The check creates no tasks and grants no approval.

GET `/tasks/:id?view=summary` loads controls and evidence references. The `history` view also includes system messages. GET `/tasks/:id/log` returns a bounded page as `{messages,nextBefore}` and accepts an optional `before` cursor and `limit`. GET `/tasks/:id/changes` computes the diff on demand and accepts the candidate `revision` to keep it matched to the current selection.

When the contract approval scope changes during verification, a completed result still settles the operation. If the result matches the original dispatch, Cockpit records it as historical and ineligible under the new scope.

POST `/projects/:id/baseline` requests a verification-only task for the project's committed baseline. The browser sends `{base,digest}`. A stale or unapproved scope returns HTTP 409 before a task is saved, and a retry for an in-flight matching scope returns the existing task. The service checks the scope again before dispatching verification, including after time in the queue. A request without a body retains the existing baseline behavior.

POST `/tasks/:id/recover` requires `{confirmedStopped:true}` after the operator has checked that prior processes stopped. Uncertain work is never replayed. POST `/tasks/:id/archive` toggles the archived flag on settled work. POST `/tasks/:id/cleanup` removes an archived task's managed workspace only after the service confirms it is safe to remove. Recovery, archive and cleanup reject active or otherwise ineligible tasks.

Capture checks the shared Git configuration and the registered task worktree’s attributes. A clean task HEAD that advances beyond the previous candidate or base receives a Cockpit checkpoint with the same tree.

Recovery reconciles only an existing canonical, registered task worktree. A new checkpoint must match its persisted pre-capture parent and Cockpit commit identity, or have an existing exact task/SHA protection ref for a legacy capture. Reconciliation pins the committed SHA idempotently and drops prior assurance when the candidate changes. It never commits dirty files, creates a missing worktree, or replays verification. An unproven changed HEAD returns HTTP 409 and preserves the workspace, intent and interrupted state. This includes an advanced pre-capture HEAD that never became a checkpoint. Shutdown during recovery returns HTTP 503. A missing workspace with unfinished capture intent remains quarantined until the workspace is restored. Queued verification intent is discarded on restart, cancellation and fresh coding direction. Internal capture intent survives restart until reconciliation succeeds.

POST `/decisions/prepare` takes `{kind:'contract.approval',projectId}`, `{kind:'acceptance',taskId}` or `{kind:'review',taskId,action,reason?}`, where `action` is `reject`, `defer` or `resume`. It returns `PreparedDecision` with a `requestId`. POST `/decisions/commit` takes `{requestId,token}` and submits the exact reviewed token; Mentat revalidates the reviewed subject. POST `/decisions/reconcile` takes `{requestId}` and resolves an uncertain attempt through Mentat's `decision.get`. Cockpit records each attempt durably, keyed by `requestId`, before the bridge write, and marks it `unknown` until Mentat confirms or refuses it. `TaskDetail.decisionAttempts` lists those attempts. Cockpit never stores decision tokens. POST `/tasks/:id/export` returns `{downloadUrl}` for an authenticated download. GET `/tasks/:id/compare?run=...&against=...` requests an authoritative Mentat comparison. The optional `against` pins the current endpoint and a mismatch returns 409.


GET `/projects/:id/requirements?base=...` projects the committed `.mentat/fas.json` at the exact registered base. It reads optional version 1 links from the separate committed `.mentat/project-contract-links.json` file. Links bind claim IDs and exact statements to requirements and carry partial correspondence notes. Each link may also include `expected_outcome` (nonempty plain text, at most 160 characters) and an ordered `assumptions` snapshot. The outcome is presentation only and is shown only when the ID, exact statement, and ordered assumptions match the contract at that same committed base. Missing, stale, invalid, or duplicate claim metadata falls back to the exact statement without affecting requirement links. Approval responses may include a separate `presentation` array; the client first parses the prepared execution summary and applies an outcome only on the same exact match. The Mentat autonomy FAS schema stays unchanged. A linked requirement describes scope, not proof or approved intent.

GET `/tasks/:id/evidence` projects the current task's exact validated Mentat run. It exposes bounded provenance such as artifact names and recorded tool versions. Per-method details absent from the producer remain unreported. The browser can inspect the recorded export separately. `TaskDetail.runHistory` records runs Cockpit observed, preserving exact revision and historical acceptance independently of current eligibility. Errors are `{error:string}` with meaningful HTTP status.

Mentat's `mentat bridge --stdio` uses bridge protocol 2: newline JSON requests `{id,method,params}` and responses `{id,result}` or `{id,error:{code,message}}`; notifications are `{method,params}`. Error codes are `invalid_request`, `unsupported`, `not_found`, `conflict`, `stale` and `internal`; `stale` means the reviewed subject changed between prepare and commit, or a token is expired, used or unknown. `internal` means the write outcome is uncertain, so Cockpit treats it as unknown and reconciles it with `decision.get`. Methods: `initialize`, `project.inspect`, `specification.get`, `verification.start`, `verification.cancel`, `operation.get`, `runs.list`, `runs.get`, `evidence.export`, `evidence.compare`, `evidence.inspect`, `evidence.compareScoped`, `decision.prepare`, `decision.commit`, `decision.get`, `decision.list`. Scope params use `repo`, `base`, `revision` and `runner`; op identity is `operationId`. `verification.start` acknowledges `{operationId}` and notifies `operation.updated`; `operation.get` reconciles. Fixed operation IDs are idempotent; never replay unknown side effects.

The browser is not evidence authority. The server never reads private Mentat stores. Coding completion, check verdict, source qualification, eligibility and human acceptance remain separate.

## Bridge protocol 2 method shapes

Repository scopes are `{repo,base}` with absolute `repo` and full committed `base`. Candidate methods additionally take a full `revision`. State comes from the global CLI `--state`; no method takes a per-call state.

| Method | Extra parameters | Result |
| --- | --- | --- |
| initialize | `{protocol:2}` | `{protocol:2,instanceId:string,mentat:{version,packageDigest,codex}}` |
| system.status | none | `SystemStatus` |
| runner.start | `{operationId,recreate}` | `{operationId}` |
| runner.stop | none | runner status |
| runner.image.build | `{operationId,repo,revision}` | `{operationId}` |
| project.inspect | none | `ContractSummary` directly, with approval read from the journal |
| specification.get | none | `{claims:Claim[],files:string[],digest?:string}` |
| verification.start | `{operationId,revision}` | `{operationId}` |
| verification.cancel | `{operationId}` | operation snapshot |
| operation.get | `{operationId}` | `{operationId,kind?,status,runId?,assurance?,result?,error?}` |
| runs.list | optional repository scope | `{runs:[{runId,revision,status}]}` |
| runs.get | `{runId}` | `{assurance:Assurance,record:object}` |
| evidence.export | `{runId,out}` new server-owned directory | `{path:string,runId:string}` |
| evidence.compare | `{before,after}` run IDs in same state | authoritative JSON comparison object |
| decision.prepare | `{kind,...kind subject params,requestId}` | `DecisionReview`, or `{entry}` when this `requestId` is already committed with identical content |
| decision.commit | `{token,requestId}` | `{entry}` |
| decision.get | `{requestId}` | `{entry}`, or `not_found` |
| decision.list | optional `kind`, optional `subjectDigest`, optional `limit` (at most 500) | `{entries,truncated}`, newest first |

Decision kinds: `contract.approval` takes repository scope and chooses `approve`; `acceptance` takes candidate scope and `runId` and chooses `accept`; `review` takes candidate scope, `runId`, `action` and `reason`, and chooses `reject`, `defer` or `resume`. Reject and defer need a nonblank reason of at most 2000 characters. Mentat's decision journal is the authority for approval, acceptance and review status.

`POST /api/v1/decisions/prepare` accepts the kind fields only.

Errors from Mentat are classified as follows. Definite refusals (`invalid_request`, `unsupported`, `not_found`, `conflict`, `stale`) settle the attempt as refused. Any other failure, including `internal` and a transport failure or lost reply, leaves the attempt `unknown`; Cockpit then blocks new decisions for that subject and recovers the outcome with `decision.get` through `POST /api/v1/decisions/reconcile`, which settles it confirmed, or refused on `not_found`. Confirmed outcomes are never overwritten, and unknown outcomes are never replayed as new writes.

Operation status is `running|completed|failed|incomplete|cancel_requested|interrupted|canceled`. A completed verification with an evidenced violation is an operation `completed` with assurance `fail`, not an infrastructure failure. A cancellation not known to have stopped all checks cannot become `canceled`. `operation.updated` notification params are the operation snapshot. Decision tokens are single-use and owned by Mentat. Native human provenance is `cockpit_local_operator`; it is a local authenticated-session assertion, not cryptographic proof of human identity.

Cockpit requires a protocol 2 `initialize` response whose `mentat.version`, `mentat.packageDigest` and `mentat.codex` equal the committed `mentat-pair.json` (`version`, `packageDigest` and `codex`). Any mismatch stops the bridge before Cockpit calls another method. `scripts/pair-mentat.mjs` writes that file from an installed Mentat build; until a build is paired it holds `UNPINNED` values and the bridge refuses to start.

## Mentat session monitoring

An operator can set `COCKPIT_MENTAT_SESSION_FILE` to the absolute path of a
private rendezvous file created by a separately launched Mentat integration
server. Its parent must be a canonical owner-only 0700 directory beneath trusted
ancestors; the file must be a caller-owned, single-link 0600 regular file. Cockpit
revalidates it for every request and connects only to the literal IPv4 loopback
origin recorded there. The capability and local path are never returned to the
browser. Cockpit does not launch or control that server.

Authenticated, no-store `GET /api/v1/mentat-session` returns an available
session and an expiring snapshot ID, or a sanitized unavailable/not-configured
status. `GET /api/v1/mentat-session/{jobs|findings|evidence}?snapshot=ID&offset=0`
returns at most 25 projected items from that snapshot. A 409 means the client
must acquire a fresh snapshot and reset pagination. Cockpit keeps the first
page’s snapshot ID, summary, and counts when displaying later pages. Returning
to the first page uses the latest snapshot. Unknown or expired snapshots and changed server
generations require a reset. These projections contain only
allowlisted fields. Evidence shows the status recorded by Mentat, and Cockpit
labels source-proof qualification details as unavailable in this view.
Upstream omissions are also shown.
`GET /api/v1/state` includes `mentatSessionMonitoring: true` only when configured.

### Recorded evidence inspection

`GET /api/v1/tasks/:id/evidence/inspect?run=<runId>` inspects a task's current or observed historical run when the bridge is connected. The server resolves and pins its repository, base, revision, run ID and contract digest against the saved record. The projection is historical and does not establish present eligibility.

`GET /api/v1/tasks/:id/evidence/compare?before=<runId>&after=<runId>` compares observed task runs when the bridge is connected. The comparison control requires two distinct observed runs. Both exact references must still match; different bases or contract digests select cross-contract history, while different runners are rejected. The projections report unavailable when the bridge is disconnected. These projections omit artifact contents, local paths, commands and logs.

`GET /api/v1/tasks/:id/evidence/diff?before=<runId>&after=<runId>` validates both scoped run references before returning a bounded Git diff between their recorded revisions. It is available only with scoped comparison support.

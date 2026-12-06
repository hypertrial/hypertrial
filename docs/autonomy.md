# Session-scoped application assurance

The development checkout adds a durable SCL/IVL/IIL workflow beside the legacy approved-contract CLI. The [product baseline](vision.md) and [implementation acceptance gate](implementation-plan.md) describe the intended behavior and remaining readiness work. Historical contract approvals and reports retain their original meaning.

## Initialize a repository

From a development install (`uv sync --locked --extra polaris`), run:

```sh
uv run --locked mentat init --repo /absolute/path/to/application
```

Review and commit `.mentat/workspace.json`. It selects GPT-6.1 Terra at high effort, a two-hour session, at most three concurrent jobs, the base branch, and the required local completion commands. Do not substitute a trivial command for the application's completion gate. A missing command or unavailable worker is a gap, not a pass.

The application does not import Mentat. OpenSpec CAS documents, `.mentat/fas.json`, and isolated verification artifacts are versioned beside application source. Local controller state and raw logs live outside the repository. Use global `--state /absolute/private/directory` to choose a writable location.

## Agent backends

Autonomous agent jobs use the OpenAI Responses API by default
(`--agent-backend responses`, or `MENTAT_AGENT_BACKEND=responses`). Each request
uses the pinned model `gpt-6.1-terra` with `high` reasoning effort, `store: false`,
and a strict JSON schema for the answer. No tools are offered: the prompt contains
all source, and Mentat validates the returned structure and applies any changes itself.
A generator answer with `decision: "defer"` and proposed `changes` is not applied. Mentat
privately retains the original answer as `rejected-result-<sha256>.json`, records the discarded
paths and that digest on the job outcome, and continues with the deferral, its summary and findings,
and empty `changes`. The job succeeds on its first attempt and is not retried. A `generate_verification`
deferral records an `inconclusive` finding; claims stay unresolved and nothing is published from it.
The retained artifact shows why. Reviewer answers that propose changes are retained and rejected.
Malformed answers remain failed runs without artifacts.

In read-only local Audit, the controller queues the pinned native checks and verification on the latest accepted
specification checkpoint when mapping ends with the final batch. If mapping stops early, because a generation attempt
is exhausted, context limits or a lack of bounded progress stop the batches, or half the cost cap or half the session
time is spent, the controller queues the same work once per accepted checkpoint and records an `inconclusive` gap that
states the reason and the number of tracked paths not mapped; the session then ends blocked. An early stop waits while
other specification work or owner feedback is queued, running or pending, and a final batch accepted later is verified as
usual. A checkpoint that cannot be validated gets an `inconclusive` finding and no checks or verification. The checks run on
that accepted commit even when verification generation defers. Their results appear as
`local-audit-configured-checks` evidence in the retained session, and an unsuccessful run leaves a gap. Candidate checks still run on the proposed commit.
The Audit generator reports missing claim proofs and can propose additional executable checks.
Only a reviewed specification can supply formal contracts.

With `--agent-backend codex`, the private `codex-events.jsonl` keeps the raw Codex event stream, which can
also contain the original answer text; `codex-result.json` holds only the stripped result.
Responses are checked against the requested model; a different model fails the job.
Transient `429` and `503` responses and connection resets are retried within the job
timeout. Billing and quota errors (any code or type containing `quota`, or a
spend/usage limit) and other `4xx` responses are not retried.

The API key is read from, in order:

1. `OPENAI_API_KEY` in the environment.
2. The file named by `MENTAT_OPENAI_ENV_FILE`, or `~/.config/mentat/openai.env` by default.
   It must contain a line `OPENAI_API_KEY=...` (optionally quoted). The file must be a
   regular file owned by you with no group or other permissions (`chmod 600`); otherwise
   it is refused.

When no key is found, the job fails and names both sources. Mentat never falls back to
Codex or another credential. Keys are never printed or written to artifacts, and
`worker doctor` reports only whether a key is present and its source.

The Codex backend (`--agent-backend codex`, or `MENTAT_AGENT_BACKEND=codex`) is optional
and uses only the ChatGPT sign-in of the Codex CLI (`codex login`). Mentat removes
`OPENAI_API_KEY` and `CODEX_API_KEY` from the Codex process and refuses to run unless
`codex login status` reports a ChatGPT login. The Codex-only controls (sandbox, the
`features list` probe and `command_execution` rejection) do not apply to the Responses
backend, because it sends no tools.

An unknown backend value is an error. The backend used is recorded in each agent result
as `backend`, and `worker doctor` reports the selected backend.

The backend is chosen per process invocation (the flag or `MENTAT_AGENT_BACKEND`), not pinned
per session. Each job records the backend that ran it in its agent result. Resuming a session
with a different backend is therefore allowed and visible in the per-job records.

The Responses request sets no `max_output_tokens`, so output is limited only by the model's
own limit and the job deadline. The deadline is enforced per socket operation for reads: a
response that trickles slowly can run past the nominal `timeout_seconds`.

## Local analysis

Bare `mentat` and `mentat check` analyze the current Git repository in one bounded session.
The default backend is Responses with an API key, under a dollar cap (`--cost-cap`, default 2.00).

With `--agent-backend codex` (or `MENTAT_AGENT_BACKEND=codex`) the run uses the Codex CLI under its
ChatGPT sign-in, and no API key is read. Before the snapshot, Mentat runs this local preflight once: it checks that the CLI is present,
that its isolation switches exist and that `codex login status` reports a ChatGPT sign-in; any failure is one
line and exit 2. Each Codex call then repeats its own sign-in and isolation probes, as the hosted path does.
On Codex, `--cost-cap` is a usage error (exit 2), there is no dollar cap, and only `--time` bounds the run. Tokens are the input plus output tokens of each succeeded call's `turn.completed`
events. A succeeded call with no usage stops the run as unmetered (exit 2). A failed call whose error text
names a plan usage or rate limit stops new calls: the report is partial with a gap naming the ChatGPT plan
usage or rate limit, and the exit code is 3. An unmetered call (exit 2) takes precedence over a plan limit (exit 3).
Codex failure text is redacted before it is shown in the terminal, written to the report or returned to the coordinator (keys, bearer tokens, JWTs and the values of JSON fields named as tokens, secrets or passwords; the private `codex-events.jsonl` still holds the raw event stream) and cut to 300 characters. The stop reason is "ChatGPT plan usage or rate limit reached".
The terminal summary and `report.html` show tokens used instead of the spend.
`report.json` records `backend` and `model`; Codex runs record `gpt-6.1-terra`, because local Codex calls
pass `--model gpt-6.1-terra` at high reasoning effort, as hosted Codex calls do.

Known limitations of the Codex backend:

- Codex reads `AGENTS.md` and `.codex` files in the snapshot and may be steered by them. The Responses backend has no such exposure.
- The Codex event stream does not echo the model, so `report.json` records the requested model, `gpt-6.1-terra`.
- Plan-limit detection matches error text; other wording ends through the ordinary failure path (exit 2).
- A ChatGPT login status that mentions an API key anywhere is refused: the login check matches "api key" first, so it fails closed.
- A failed Codex call reports no tokens, so the total can be understated.
- Whether `reasoning_output_tokens` is included in `output_tokens` is not established; the total counts `input_tokens + output_tokens` only.
- Parallel Codex processes share `~/.codex`.
- Codex CLI 0.153.4 refuses the pinned model for ChatGPT accounts and 0.174.0 accepts it, for local and hosted Codex alike.

## Module-scoped local Audit

Run `mentat check --audit-scope PATH` from a clean Git checkout to use a
reviewed module scope. The manifest selects source groups and native
obligations. Mentat still inventories the whole repository and reports
unexamined paths. The flag is optional.

Set the manifest's `notes_path` to an OpenSpec capability document when
generation needs to record observations separately from a pinned contract.
The approved source is read-only throughout the run. Mentat checks the
configured destination and pinned source contents before starting the audit.
Use `--whole-repo` with the same manifest to keep its contracts, notes,
and checks while using standard repository-wide source selection.

The private run directory contains `audit-scope.json` and
`composition.json`. Read the obligations in `composition.json` for
registered outcomes. A complete run report can still contain evidence gaps.
See the [manifest and outcome contract](specifications/local-audit-composition.md).

## Inspect prerequisites

```sh
uv run --locked mentat worker doctor --repo /absolute/path/to/application
uv run --locked mentat worker provision
```

Codex CLI 0.153.4 refuses `gpt-6.1-terra` for ChatGPT accounts, 0.174.0 accepts it, and no version is enforced: an older CLI fails each call. Mentat probes the isolation switches it needs (`codex exec --help` and `codex features list`).
`worker doctor` reports the selected backend and its prerequisites without making network calls.
See the [Codex model instructions](https://learn.chatgpt.com/docs/models#choose-a-model-2).

Install Lima on the controller before provisioning. The managed Ubuntu ARM64 VM has no host directory mounts or port forwarding. The pinned image digest is published in [Canonical's checksums](https://cloud-images.ubuntu.com/releases/noble/release-20261017/SHA256SUMS). Generated verification and application execution belongs inside its bounded guest sandbox. The Lean checker retains its separately pinned toolchain and axiom policies.

Git operations use the existing SSH remote. PR metadata and protected merges use existing `gh` authentication. Missing CLI authentication, unreadable branch rules in protected mode, stale checks, or unavailable worker tools prevent the corresponding operation; errors never select another enforcement policy or host execution. Provision the application's development dependencies in the trusted worker environment before requiring its checks.

For a local Audit that requires `scripts/verify-worker`, run the controller from
its clean, matching Git source checkout. Mentat pins that checkout's commit
independently of the application being evaluated. The protected worker validates
candidate checker inputs against the pinned controller and runs its trusted
fixtures. An installed package without a verifiable source checkout records the
protected check as incomplete. Start with fresh local state when introducing or
changing a source pin.

Writable build caches stay outside the application checkout. Provisioning seeds
the pinned isolated-build dependency closure before freezing the trusted cache.
Installed-artifact checks ignore inherited Python import overrides so that they
validate the installed artifact. A changed worker profile requires explicit trusted
initialization; an old session is not silently repinned or presented as resumed.

A change to the worker baseline (`pyproject.toml`, `uv.lock` or the bundled
`worker_assets`, including a version bump) changes the worker profile, so pinned
state fails closed until it is refreshed:

1. Start new sessions. A session begun before the change cannot resume, and its evidence is stale.
2. Stop any session that uses the worker, then remove the old baseline in the VM:
   `limactl shell mentat-autonomy sudo rm -rf /opt/mentat-tools`. Provisioning
   refuses to replace an existing `/opt/mentat-tools`.
3. Provision again with `uv run --locked mentat worker provision`, then confirm with
   `uv run --locked mentat worker doctor --repo /absolute/path/to/application`.
   A worker still reporting "worker baseline does not match pinned profile" was not refreshed.
4. Start each local trial with a new private `--state` directory. A `policy.json` already
   in a state directory is never rewritten, so an old pin in that directory keeps failing.

## Run and resume

```sh
uv run --locked mentat run --repo /absolute/path/to/application
uv run --locked mentat status --repo /absolute/path/to/application --json
uv run --locked mentat resume --repo /absolute/path/to/application
```

Run from a clean committed tree. `run` and `resume` are headless by default and
produce no rendered report. The independent AI Cockpit owns all presentation.
Resume and publication check the execution fingerprint, which includes the
source-correction and review-input validators. If trusted source changes while
Mentat is running, restart the process to load the new code. A session pinned to
an earlier execution fingerprint cannot resume under the new one.

For a committed FAS-only change to one mapped tracked surface, use
`mentat run --repo PATH --spec-surface TRACKED_PATH` for a read-only
qualification. Resume retains the selected scope. All configured checks and
independent reviews still apply, and unrelated inventory gaps remain visible.
For an optional local adapter, create an operator-owned mode-0700 directory outside
the repository and pass `--integration-file /private/path/connection.json`.
The new file is mode 0600 and contains the loopback URL and bearer capability;
never put the capability in a URL or log. Closing a client does not stop work.
`mentat integration serve --repo PATH --session ID --connection-file PRIVATE_FILE`
inspects saved work and can queue optional feedback; it cannot stop another
controller. See [integration v1](integration-v1.md) for exact schema, discovery,
paging/cursors, freshness, lifecycle, authorization, bounds and migration.
The former `ui` and `--ui/--no-ui` surfaces are removed. Optional feedback remains
untrusted task data and never authorizes policy, proof or publication changes.

For a disposable checkout without Git remotes, use `mentat --state PRIVATE_STATE
trial-run --repo PATH --base FULL_COMMIT --request-id REQUEST_ID`. Use one private
state directory per base and request. This path keeps proposals local and uses
the built-in minimum shell checks. Extra shell checks in committed configuration
block trial startup. Repairs require explicit `--repair-path`
arguments. With `--integration-file`, typed feedback may resume an eligible
session within its original deadline. Queueing a clarification is distinct from
reviewing and retaining an updated requirement.
A local trial may run up to five review rounds (`review_rounds` in its pinned policy) for
specification and verification review cohorts, including verification repair retries, the
source-correction pass limit and the capacity-split retry. Round 0 is the initial generation;
trial corrections are rounds 1 to 4. Ordinary sessions and job failure retries keep `max_attempts`
(3). A failed Git command during job execution uses that same attempt limit. A trial policy pinned
before this option keeps its `max_attempts` as the review-round limit (3 by default). Every reviewer must still accept. Limits nest: a trial source cycle can run 5
passes with 4 corrections, and each correction can run up to 5 SCL rounds, with up to 3 attempts per
job; that is up to 210 model calls for one batch, bounded by the 3600-second session limit. See
[local trial review rounds](decisions/local-trial-review-rounds.md).

In a read-only local Audit, a deferred verification pair can nominate a defect for
a separate reproduction using a Python source contract or a single unittest or
pytest case on the original application snapshot. Two independent reviewers must
approve the artifact. If at least one reviewer requests a correction and neither
defers, Mentat gives the author one more round with both review summaries and
requires a fresh pair of approvals. A question about intended behavior stays
open for the owner. Original decisions remain visible. A verification generation
that defers with a defect on a requirement of the accepted checkpoint is nominated the
same way, once per generator job, including a retry round that generated from its own
proposal. Its changes and command requests stay discarded, and a reproduction returned
under that generator's author id is refused; author ids are per call, so this catches only
a reused id. A native test file stays
in a disposable commit, and the
isolated worker runs the case through a Mentat-owned adapter. A failure from the
selected test assertion or a standard `unittest` assertion helper can become a
confirmed finding when independent adjudication connects it to the accepted
documented requirement. Application exceptions during the test, skips, runner
errors, and unsupported cases are gaps. The native case and the application share
the worker's Python interpreter, so adjudicators check the observed result against
the pinned source and test.
This evidence path does not grant repair or delivery authority.

SCL maintains all six CAS areas and records observed, intended, inferred, and uncertain requirements. IVL separately records formal obligations, models, implementation connections, executable checks, and unsupported scope. IIL handles evidenced violations of established requirements. Each generator is independently reviewed; consequential checker, CI, acceptance, and guarantee changes require two independent reviews. Application rewrites solely to ease verification are excluded.

Specification generators can propose small FAS record upserts with `patch_fas`
instead of reconstructing the whole file. This data-only operation binds to the
exact previous file SHA-256 and existing record digests; inserts require an absent
stable identifier or surface path. It cannot delete records or edit another file.
The controller validates the complete resulting FAS, lineage and candidate inventory,
then gives independent reviewers the full committed diff. Existing full-file
write/delete proposals remain supported.

Source observations cite the immutable revision or file blob the generator
inspected. The proposal produced from those observations has a separate commit
identity. Reviewers check the observed ancestor and relevant changed content;
a versioned specification does not need to embed its own resulting commit hash.
Execution results and approvals still bind to the exact candidate head and base.

When a run starts from a feature commit ahead of the remote base, its initial
specification review covers that cumulative difference, including pre-authored
CAS/FAS. Generation and capacity recovery keep the committed feature or approved
repair as their actual input. Later batches use incremental bases only after a
validated ancestral specification cohort; a feature commit alone establishes no
review authority. Oversized or uninspectable initial content remains an explicit
bounded gap.

Later reviews carry bounded controller-validated evidence of earlier source
correspondence reviews. It binds the reviewed records and source blobs to actual
independent decisions; unchanged baseline records retain their unreviewed status.
This process evidence accompanies the complete final diff and current proof
source, contracts, frontend and check results. Changed content requires fresh review.

Before final aggregate review, the controller partitions required current source
into bounded correspondence reviews. Coverage derives from the baseline and
candidate FAS and the actual Git changes, including removed mappings, renames and
file modes. Each batch needs two independent non-author reviewers and receives
the complete source and specification records for its declared scope. An
indivisible source or relationship that exceeds the existing limits remains a
gap. Source review establishes an inspected correspondence contribution; it
does not prove the application mathematically.

The controller privately records each source reviewer's exact supplied prompt
and a manifest bound to the job attempt, source, records, candidate, checks and
policy. Earlier reviews without these manifests remain historical. Final
reviewers receive validated current coverage and complete bounded findings,
alongside the full cumulative diff, CAS/FAS and current proof and check evidence.
They assess consistency and outstanding gaps without claiming to have personally
reread every source in one prompt. Coverage is checked again before publication;
missing, stale or mismatched inputs cannot authorize it. Raw prompts stay in
private local state.

An IIL repair queued before SCL accepts a newer specification can start from that
accepted checkpoint while retaining the original witness, reproduction and
adjudicator identities. Reuse currently requires byte-unchanged application and
CAS context and unchanged linked obligations; changed or incomparable context
remains explicitly inconclusive and needs fresh assessment. Correction retries
retain the already repaired head. Protected checks and independent reviews bind
the resulting candidate, and later accepted work is checked again before publishing.
A check record is `failed` when the worker reports a nonzero exit code for a completed command, and `incomplete`
when it could not run or its result is unusable; either blocks the proposal. The pre-review, final and configured
Audit findings name up to five non-passing checks, each with its command, whether it is configured or was added by the
generator, and its outcome. A failed pre-review round is retried only when the session time left covers the check calls
that round took; generator and source-check time are not counted. With no timing events for that round, the retry is
queued as before. Otherwise the finding is `inconclusive` and says so.

Review context prioritizes the complete sources needed to assess changed FAS
mappings and source contracts, alongside mandatory specifications and the full
proposal diff. A mapping is not accepted when its required source cannot be
inspected within the supported context bounds; the proposal must be split or revised.
Changed-record repository citations may use path objects or path strings with
supported line anchors. Missing, unsafe or malformed local citations fail explicitly;
HTTP(S) references are identified as uninspected external metadata.

New verification artifacts receive explicit unexamined inventory entries from the
controller. This does not establish a requirement link or proof. The complete
candidate inventory is validated again before publication.

When a specification is generated against a committed FAS, tracked paths that the
committed FAS never listed receive the same unexamined entries instead of blocking
generation; a path the committed FAS lists must still appear in the candidate. Read-only `--spec-surface` runs do not adopt. A requested revision reads its committed base without requiring a complete inventory, and so does a correction's capacity retry whose input is that accepted base. Any other correction input stays strict.

Specification corrections reserve the sources needed for the draft under review
as well. A correction is not asked to edit a mapped observation without receiving
the corresponding source; genuine capacity uses the same bounded recovery path.

When a specification proposal exceeds review capacity, the controller records
the constraint and gives the generator bounded split/revise feedback from the last
accepted code and specification base. Recovery must retain approved application fixes;
ambiguous older state does not authorize a rollback. Rejected drafts remain in history and unreviewed
source paths remain pending. This consumes the existing round budget and creates
no reviewer approval; fitting proposals still require fresh independent reviews.

When work is stable, deferred, cancelled, or out of budget, the controller checkpoints. Resumption preserves attempt counts and fences old workers. Changed source or policy makes prior evidence stale; it must not be displayed as current assurance. Review material fixes again and rerun the required local gate at the final candidate revision.

The `session_checkpoint` event records `blocked_by` when its status is `blocked`: a sorted list of `failed_jobs`, `deferred_decisions` (a recorded job whose result decision is `defer`), `gap_findings`, and `unresolved_claims`. It is computed over all recorded jobs and findings, including history, and is `[]` otherwise. In local trials only, reviewers record claim proof gaps as formal gaps instead of deferring for them; they still defer for counterexamples, refuted claims and evidenced violations. Hosted reviewer prompts and publication are unchanged. Publication does not depend on claim status: `_publication_guard` never checks it, and hosted publication is stopped only indirectly, when a reviewer defers. Local trials never publish. Extending the local-trial rule to hosted sessions would remove that indirect gate, so it needs a publication decision first. See `docs/decisions/formal-gaps-are-recorded-not-deferred.md`.

Each verification command sent to the worker is bracketed by `worker_call_started` (`job`, `command`, `head`, `at`) and `worker_call_finished` (the same fields plus `status` and `seconds`; written also when the call raises). No gate or report reads them. A guest command whose trusted runner reports its own exit (code 125 with a `MENTAT_INCOMPLETE:<unit>:` line) stops only its own unit when the host confirms that unit is inactive. Otherwise, including host timeouts, output overflow, other exit codes and a runner that fails before reporting, the worker VM is stopped and the worker stays cancelled for the rest of the session. See `docs/specifications/worker-call-timing-and-failure-isolation.md`.

## Direct Python source evidence

Configured source checks can declare `counterexample_cases` as a bounded list of
`{path, function}` objects. Each committed negative-control fixture uses the
positive check's inputs, precondition and postcondition. The controller requires
an actual solver counterexample, binds its exact source and typed witness, and
replays it with the trusted harness in the isolated worker. Case results remain
separate from positive claim proofs and application-defect handling. Generators
see the pending plan; acceptance reviewers receive the actual current results.

New local policies use version 2 and pin the ordered configured source checks,
including their case controls and requirement links. Existing version 1 policies
continue for configurations without cases. To enable cases, initialize explicitly
with a new `--state` directory; the controller preserves older policies and
session records. Add and commit the reviewed descriptors and fixtures before
running the new session. Recognized Mentat repositories require the clamp proof
and its faulty-clamp control at new policy initialization.

The first backend parses committed source without importing or executing it. It supports a small typed pure subset: exact integer/Boolean inputs, assignments, arithmetic addition/subtraction, branching, comparisons, returns, and restricted literal string outputs. Calls, heap effects, loops, dynamic dispatch, floating point, and other unsupported constructs produce incomplete evidence.

```sh
REV=$(git rev-parse HEAD)
uv run --locked mentat source-verify --repo . "$REV" \
  examples/source-proof/clamp.py clamp --spec examples/source-proof/contract.json
```

Exit 0 means the declared obligation was proved within the reported assumptions, 1 is a counterexample, and 2 is incomplete. A satisfiable precondition is required before checking that no violating execution exists. The audited frontend, selected Python semantics, solver, and unmodified function binding are trusted. Input assumptions and caller reachability are separate obligations. This is not a proof of an entire application or of CPython.

## Local acceptance and publishing

Run `scripts/verify` locally, with additional application, worker, proof, browser, and packaging commands as required by the configured gate. GitHub's small syntax/whitespace job is not evidence that those local checks ran.

The controller records local command results and independent reviews against the exact PR head and base, publishes a compact PR summary through `gh`, and merges only while its session remains active. The default protected mode checks enforced branch protection and required checks again before a match-head squash merge. If strict freshness cannot be established, the PR remains unmerged. Raw logs and large artifacts stay local; review them before sharing.

Protected auto-merge requires the target's `main` rules to apply to repository
administrators. With administrator bypass enabled, Mentat reports
`branch protection is not strict or permits bypass` and leaves the PR unmerged.
Enable **Do not allow bypassing the above settings** in the target's classic
branch protection before a protected merge.

The controller, its local records, and the authenticated GitHub account are trusted. There is no separate signer, signed receipt, or independent remote attestation of a local run. Legacy evidence receipts continue to serve their existing integrity role.

## Explicit private repository enforcement

A private GitHub repository on a free organization can use a separately pinned controller policy without paid upgrades or public visibility. This policy trusts the local controller, its authenticated checks and independent reviews, and the GitHub account; GitHub does not enforce branch-protection rules for this mode. The protected mode remains the default, and a 403 never enables this mode automatically.

Set the versioned workspace `auto_merge` to true before initializing a fresh state, then explicitly select the policy:

```sh
mentat --state /absolute/new/private-state init --repo /absolute/repo --merge-policy controller-private
```

Initialization pins the private repository and owner IDs/node IDs, name and visibility and the merge policy alongside the existing minimum checks in local policy version 3. The workspace schema stays unchanged. An existing state cannot switch policies; use a new state and session. Review and commit the workspace before running the controller.

After all current checks and reviews qualify, the controller validates its private repository and PR identities and prepares a merge commit whose tree exactly matches the tested candidate and whose ordered parents are the verified base and head. One SSH receive-pack transaction explicitly submits both expected-old ref updates, fast-forwarding main and the controller-owned PR branch to that derived commit. The server must advertise atomic and report-status support; both exact old values are checked in the atomic server transaction even if a concurrent update reaches the intended target. Missing capabilities or a stale head or base prevents the transaction. The controller rechecks session and repository/PR metadata before dispatch; those metadata observations are outside the atomic ref transaction. No history rewrite, branch deletion, admin bypass or paid API is used.

The PR head becomes the authorized derived commit. Success requires GitHub to confirm that exact PR and mode-specific merge shape. An uncertain push response or delayed GitHub state remains incomplete and uses the existing durable reconciliation path; the controller never repeats a write merely because its response was lost. Full local controls and independent review are required before activating this feature.

Private merge intents are durably journaled before dispatch, including the exact derived OID and raw commit bytes. The controller revalidates its publication checks, source barrier/epoch, local policy and tools at that boundary. Recovery accepts only that recorded intent, including when a push acknowledgement is lost; an unrelated same-shape commit is insufficient. Repository-local Git redirection/includes and implicit transport commands are rejected; inherited Git overrides are neutralized while trusted SSH authentication remains available.

The two-ref transaction does not lock GitHub PR state, visibility or permissions. Those are rechecked observations. A late closure or access change can leave applied refs with an unconfirmed PR result; the controller preserves the intent and checkpoints rather than claiming success or rolling back history. GitHub may report the original approved or the derived PR head; the confirmed merge OID must still equal the exact intended two-parent commit. This is Mentat-operated delivery, not GitHub's paid native auto-merge feature.

The intent pins the original PR number and immutable PR ID/node ID. A separate durable dispatch marker is written exactly once immediately before sending both update commands in the same bounded SSH process that supplied the capability advertisement. Pack construction and capability negotiation happen before that marker. Protocol status for both refs is required; process exit code zero alone does not establish success. Prepared and undispatched work may proceed through fresh guards. Once dispatched, unchanged/open observations remain unknown and never permit another write or a replacement PR/intent. An uncertain network outcome may therefore remain an honest checkpoint until the exact intended result is positively observed. This first mode implements strict no-replay, not bounded idempotent transport retries.

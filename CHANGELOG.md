# Changelog

## Unreleased

- Breaking: Cockpit is renamed to Duke, and Duke lives in this repository under `duke/`. Mentat and Duke are one repository, and Duke pairs with the in-tree Mentat build. Cockpit-era state is not read: `cockpit.sqlite`, `refs/cockpit/tasks`, `cockpit/<id>` branches and decision journals whose actor is `cockpit_local_operator` are ignored, so start fresh. No aliases are kept for the old names, including the `hypertrial-cockpit` package (now `hypertrial-duke`) and `COCKPIT_*` environment variables (now `DUKE_*`).

- Docker is the only runner. Verification and image commands run in Docker containers on the `colima-mentat-runner` profile (`mentat runner start`, `mentat runner status`, `mentat image build`), with no network, a read-only root and user 65534. The host runner, the Lima worker, `--runner`, `--docker-context`, `MENTAT_DOCKER_CONTEXT`, `allow_host`, `host_requirements`, `host_environment` and the `hostConsent` bridge field are removed. `workspace.json` schema 2 adds `runner`; schema 1 is refused. Lean still runs on the host until its checker moves into the runner.

- Breaking: Lean proof checks run in the Docker runner from a Mentat-owned Lean 4.35.0 image (`mentat proof build-image`, tag `mentat-lean:4.35.0`), one fresh container per Lean step, with no network. The bubblewrap, systemd and Linux VM checker, `scripts/install-proof-checker` and `scripts/verify-worker` are removed. This is a one-time invalidation with no migration: campaigns and saved proofs made by the bubblewrap checker stop validating, so prepare each campaign again and verify again any run that cited one. The bridge adds `proof.image.build`, `proof.prepare`, `proof.check`, `proof.get` and `proof.list`, and `verification.start` takes `proofCampaigns`.

- Duke bridge v2 (protocol 2) replaces v1, with no compatibility. Every human decision (contract approval, acceptance, review) is one line of an append-only, hash-chained journal at `STATE/decisions/journal.jsonl`, written by `mentat spec approve`, `mentat accept`, `mentat review reject|defer|resume` or the bridge, and listed or checked with `mentat decisions list|verify`. `mentat --version --json` reports the pairing identity that `initialize` also returns. Removed: `--trusted-chat-approval`, the `trial-run` command, the per-call `state` bridge parameter, the `approvals/` and `acceptances/` records, saved evidence without `bundle_format: 2`, the released and pre-split saved-record corpora, and the v1 specifications and fixture. A state directory from an earlier release has no journal and must be approved again. The `decision`, `decisions`, `decision_store` and `service` modules are verifier modules, so the verifier digest and execution identity change, and approvals and proof manifests bound to the old identity must be renewed.

- Fixes for the findings recorded on two earlier reviews. The projection withholds `sk-` text only when it is not preceded by a letter or digit, so "task-level" and "risk-free" no longer make it drop a summary, while `sk-` followed by key characters is still withheld at any length, including after `_` or `-`. In `.mentat/report.json`, a reviewer deferral with neither a statement nor a summary shown adds one gap, "a reviewer deferral could not be shown", however many are withheld; a deferral whose text is nested too deeply to parse is asked as written instead of failing the report; and an owner question or answer in a non-Latin script is measured by its characters against the 8192-character feedback limit, so an answer refused as too long only because of escaping is now sent. The answer message text for a non-ASCII question or answer changes, so it is delivered again once. In specification review, a document citation that several specification documents write, including one written with a line anchor or a malformed revision that normalizes to the same key, gets a gap row in each of them when it is dropped for the context budget; when those rows do not fit either, one row for path `openspec/specs` is tried before the continuity entries are sent alone. Report text redacts an `sk-` key of 20 or more characters, and Codex error text an `sk-` key of 8 or more characters or a JWT, unless it directly follows a letter or digit; before, a key or JWT that followed `_` or `-`, as in `KEY_sk-…`, was shown. A hyphenated name with a standalone `sk` segment and a long tail is now redacted too. The schema version stays 1. `autonomy`, `autonomy_projection`, `autonomy_spec_scope`, `local_command` and `local_report` are verifier modules, so the verifier digest and execution identity change, and approvals, proof manifests and in-flight autonomy sessions bound to the old identity must be renewed or restarted.

- Each local run or autonomy session runs one guest command at a time in the managed Lima worker: a second check, trusted checker run or witness replay of the same session waits for the first. Two sessions that share the VM can still overlap, and a check that waits keeps the time budget it was given before the wait, so near the session deadline it can end `incomplete`. Two full test suites at once exhausted the 6 GiB worker and the kernel killed one, which a local Audit recorded as a configured check that "could not run". Recorded worker-call seconds now include the wait. In `.mentat/report.json`, a reviewer deferral written as a JSON object is listed as a question with the text of its `findings` field instead of being left out; the schema version stays 1. `autonomy_runtime` and `local_report` are verifier modules, so the verifier digest and execution identity change, and approvals, proof manifests and in-flight autonomy sessions bound to the old identity must be renewed or restarted.

- `.mentat/report.json` lists every open ledger finding as a gap, not only `inconclusive` ones: findings with status `gap` or `unsupported` now appear with sources `gap_finding` and `unsupported_finding`, and unless the session completed, findings with status `awaiting-context` or `revision-requested` appear as `awaiting_context_finding` and `revision_requested_finding`. Before, a session blocked by a `gap` finding could report "0 gaps". The schema version stays 1. `local_report` is a verifier module, so the verifier digest and execution identity change, and approvals, proof manifests and in-flight autonomy sessions bound to the old identity must be renewed or restarted.

- Bare `mentat` and `mentat check` accept `--agent-backend codex` (or `MENTAT_AGENT_BACKEND=codex`) and run on the Codex CLI under a ChatGPT sign-in, with no API key. This reverses "Local runs use the Responses backend only" in the entry below: the default stays the Responses backend with an API key, and there is no fallback between backends. On Codex, `--cost-cap` is a usage error (exit 2) before any snapshot, the placement usage message also names `--agent-backend`, and there is no dollar cap; the terminal summary and `report.html` show the tokens used (input plus output tokens of each succeeded call). A succeeded call without usage stops the run with exit 2, and a failed call whose error names a plan usage or rate limit stops new calls and exits 3 with a stop reason and a gap naming the ChatGPT plan usage or rate limit. Codex runs pass `--model gpt-6.1-terra` at high reasoning effort, as hosted Codex does, and are recorded as `gpt-6.1-terra`; Codex reads `AGENTS.md` and `.codex` files in the snapshot. `report.json` gains top-level `backend` and `model` on both backends; its schema version stays 1. Hosted autonomy keeps its pinned model; its output changes are that a Codex failure result carries `cancelled: true` when the call was cut short, and that a login status naming both ChatGPT and an API key is classified as an API key and refused. The `autonomy_cli`, `autonomy_runtime`, `cli`, `local_command`, `local_report`, `pricing` and `report_html` modules are verifier modules, so the verifier digest and execution identity change, and approvals, proof manifests and in-flight autonomy sessions bound to the old identity must be renewed or restarted. The pinned model needs a Codex CLI that offers it to ChatGPT accounts (0.174.0 does, 0.153.4 does not); an older CLI fails every call and there is no fallback.

- In specification review, citations written in an OpenSpec document to several revisions of one path are each checked on their own (`unchanged`, `changed` or `unverified` per revision) instead of being reported as one `unverified` entry with `malformed or ambiguous citation revision`; a specification revised over several rounds cites a file at each round's revision, and reviewers deferred on that entry even when the file never changed. A single citation that names two revisions, or a malformed one, is unverified as before. `autonomy_spec_scope` is a verifier module, so the verifier digest and execution identity change, and in-flight autonomy sessions bound to the old identity must be restarted.

- In a read-only local Audit, a verification generation that defers with a defect naming a requirement of the accepted checkpoint now nominates that defect for the same reproduction chain as a reviewer deferral: one reproduction job per generator job, including a retry round generated from its own proposal, then reviewed, run and adjudicated as before. A reproduction returned under the deferring generator's author id is refused, which guards only against a reused per-call author id and is not proof of independence; reviewer-nominated reproductions get the same refusal. The deferral is still recorded as an inconclusive finding, and its changes and command requests are still discarded. The verification generation prompt carries the nomination instruction in an enabled Audit only. `autonomy.py` and `autonomy_audit.py` are verifier modules, so the verifier digest and execution identity change, and in-flight autonomy sessions bound to the old identity must be restarted.

- A verification check that the worker reports as failed with a nonzero exit code is recorded as `failed` instead of `incomplete`, and the pre-review, final and configured Audit findings name up to five non-passing checks, each with its command (as JSON, or "a command not shown" when it looks like a secret or host path, or "a long command not shown" when the JSON is over 120 characters), whether the session configured it or the generator added it, and whether it failed with an exit code or could not run. Evidence still passes only when every check passes, so every gate decides as before. A failed pre-review round is retried only when the session time left covers the check calls that round took (generator and source-check time are not counted); with no timing events the retry is queued as before, and otherwise the finding is `inconclusive` and says so. The verification generation prompt states that added files run through the configured checks. `autonomy.py` and `autonomy_final_review.py` are verifier modules, so the verifier digest and execution identity change, and in-flight autonomy sessions bound to the old identity must be restarted.

- Move the specification review composition (`_review_records`, `_review_blob`, `_check_sibling_specification`, `_review_composition` and `_review_cohort`) from the controller to `autonomy_review_composition`, with no behavior change; `Coordinator` keeps the same methods as one-line delegates, and `autonomy.py` still exports the `inventory` and `_diff` helpers that the moved code now shares. The new module is a verifier module and trusted execution source, so the verifier digest and the execution identity change. Approvals, proof manifests and in-flight autonomy sessions bound to the old identity are invalidated and must be renewed or restarted.

- Guest runner status lines now start on their own line, so unterminated candidate stderr cannot hide the completion marker, and an unconfirmed worker VM stop is retried by later cancellation instead of being skipped.

- Verification worker calls now record `worker_call_started` and `worker_call_finished` ledger events (read only by the verification retry rule, which retries when they are missing), and a check that exceeds its own time limit (the guest runner reports `MENTAT_INCOMPLETE` and exits 125) stops only its own worker unit once the host confirms it inactive. Previously any call ending without its completion marker force-stopped the worker VM and cancelled every later worker call in the session. Host timeouts, output overflow, other exit codes and unconfirmed stops still stop the VM, and a child that cannot be reaped within 10 seconds no longer holds the worker lock. `autonomy_runtime` and `autonomy` are verifier modules, so the verifier digest and execution identity change, and in-flight autonomy sessions bound to the old identity must be restarted.

- In read-only local Audit, specification mapping that stops early (a generation attempt exhausted, a context limit or a lack of bounded progress ending the batches, or the mapping share of the cost cap or session time spent) queues the configured checks and verification on the latest accepted specification checkpoint, once per accepted checkpoint, and adds a gap that states the reason and the number of tracked paths not mapped, so the session ends blocked. An early stop waits while other specification work or owner feedback is queued, running or pending, and a final batch accepted later is verified as usual. A checkpoint that cannot be validated gets an inconclusive finding and no checks or verification. `autonomy.py`, `autonomy_final_review.py` and `local_command.py` are verifier modules, so the verifier digest and execution identity change, and in-flight autonomy sessions bound to the old identity must be restarted.

- A specification generation attempt that the controller rejects after the generator returned now passes that rejection to the retry, as citation feedback already did, so the retry is no longer identical; failures before the generator runs are not forwarded. A linked-obligation rejection names the mapped surface and the linked requirements or claims that changed. The `autonomy` and `autonomy_spec_scope` modules are verifier modules, so the verifier digest and execution identity change, and in-flight autonomy sessions bound to the old identity must be restarted.

- Specification generation adopts tracked paths that the committed `.mentat/fas.json` never listed as `unexamined` inventory rows instead of failing with `surface inventory omits tracked paths`, and a requested revision or capacity retry can run over such a base; a path the committed FAS lists is still rejected when dropped, and `--spec-surface` runs do not adopt. The `autonomy_spec_scope` and `autonomy` modules are verifier modules, so the verifier digest and execution identity change, and in-flight autonomy sessions bound to the old identity must be restarted.

- Each local `mentat` run also writes `.mentat/report.html`, a self-contained page rendered only from `report.json`: verdict, bugs with `path:line` links, questions with the heading to paste into `.mentat/intent.md` (and a copy button), requirements by area, and collapsible gaps. It loads no external resources and has a dark mode. The browser opens it when stdout is a terminal and a desktop opener is available (`open` on macOS; `xdg-open` with `DISPLAY` or `WAYLAND_DISPLAY` set), launched without waiting; `--no-open` on bare `mentat` or `mentat check` skips that. The new `report_html` module is a verifier module and trusted execution source, so the verifier digest and execution identity change, and approvals, proof manifests and in-flight autonomy sessions bound to the old identity must be renewed or restarted.

- Each local `mentat` run writes `.mentat/report.json` (schema version 1) with confirmed bugs, questions, requirements and gaps, and keeps the last report per repository for a later `--block` comparison. The working-tree report is git-excluded. Confirmed bugs need reviewer domain adjudication after a trusted reproduction and carry a verified `path:line` location. Questions come from uncertain requirements, intent deferrals, and agent `intent_question` findings. Answers in `.mentat/intent.md` are sent to the session as owner feedback. The autonomy agent schema gains a required `location` field on defects, and the verifier digest and execution identity change, so approvals, proof manifests and in-flight sessions must be renewed or restarted.

- Add the local `mentat` command: bare `mentat` or `mentat check` snapshots the current Git repository, runs one bounded analysis session with the autonomy coordinator under a dollar cap (`--cost-cap`, default 2.0) and time limit (`--time`, 60 to 3600 seconds, default 1800), and prints a short summary. Local runs use the Responses backend only, never publish, and discover the repository's own test command (Makefile, pytest, unittest or npm) as the pinned local checks. The new `pricing`, `check_discovery` and `local_command` modules are verifier modules and trusted execution sources, and a failed billed Responses call now reports its usage. The verifier digest and execution identity change, so approvals, proof manifests and in-flight autonomy sessions bound to the old identity are invalidated and must be renewed or restarted.

- Move the controller's workspace configuration helpers (`MODEL`, `default_config`, `validate_config`,
  `validate_source_checks`) to `autonomy_config` and `project_snapshot` to `autonomy_snapshot`, with no behavior
  change; `autonomy.py` still exports the same names. Both are verifier modules and part of the trusted execution
  identity, so the verifier digest and the execution identity change. Approvals, proof manifests and in-flight
  autonomy sessions bound to the old identity are invalidated and must be renewed or restarted.

- Count citations written in OpenSpec specifications toward citation continuity in specification review. A citation
  object such as `{"path":"app.py","revision":"<sha>"}` in an included `openspec/specs/**/spec.md` now gets a
  `cited_source_continuity` entry judged by the FAS revision rules and by endpoint identity. It is `unchanged` when the
  cited and candidate blobs match and the file is in the review context, `changed` (without content) when the blobs
  differ, and otherwise `unverified`, a gap. No file is
  loaded for these citations, so they never change the files, omissions or budget of a review. They never receive cited
  content. They are appended last, and if they would overflow the context JSON they become one gap per specification.
  Citations beyond the 64-reference limit become a gap. Generation, verification, final and final source contexts are
  unchanged. See `docs/decisions/document-citation-continuity.md`.

- Give final source reviewers the context a revised requirement needs. A `review_final_source` job now carries the
  cited specification text or FAS records of changed citations (`cited_content`, `cited_records`), as already happened for
  specification reviews. Each requirement or claim revised to version 2 or later also gets its immediately previous version,
  found by its `previous_digest` in the session's FAS commits, as `source_batch.records.prior` with the spec text at the
  newest FAS commit holding it. Prior payload is capped at 96,000 bytes per plan. Unavailable or over-budget entries are reported with a reason
  and do not raise, but a single-obligation batch that still exceeds capacity blocks the session as before. Sessions with
  revisions get new plan, batch and review cohort ids. The final source prompt now names the source batch once in its
  task; jobs recorded before this change fail prompt validation and must be re-run. Plans without revisions keep their
  plan id. See `docs/decisions/final-source-prior-records.md`.

- In local trials (`trial-run`) only, stop reviewers deferring solely because a claim proof gap (a claim that is
  unattempted, unsupported, lacks a `formal_contract`, or is outside the trusted source verifier's language) is unproved.
  Verification, fix, final and final source reviewers are told that the controller records each such claim as a formal
  gap, and to name it in a finding. Counterexamples, refuted claims and evidenced violations still defer, and so do
  genuine defects, unresolved intent, weakened requirements and missing evidence. Hosted reviewer prompts and publication are unchanged, so a
  reviewer deferral still stops their acceptance and publication. Publication does not check claim status, and local
  trials never publish, so this change has no merge effect; extending the rule to hosted sessions needs a publication
  decision first. Sessions stay `blocked` while gaps remain. The `session_checkpoint` event now records `blocked_by`
  (`failed_jobs`, `deferred_decisions`, `gap_findings`, `unresolved_claims`) when blocked, and `[]` otherwise. Tests
  never prove a claim. See `docs/decisions/formal-gaps-are-recorded-not-deferred.md`.

- Let local trials (`trial-run`) run up to five review rounds for specification (SCL) and verification (IVL) review
  cohorts, through a pinned `review_rounds` policy key. The limit also governs the verification repair retry after
  failed protected checks, the source-correction pass limit and the capacity-split retry in trials. Ordinary
  sessions, job failure retries (`max_attempts`, 3) and acceptance (every reviewer must accept) are unchanged. Trial
  policies pinned before this change keep their `max_attempts` (3 by default) as the review-round limit and are not
  rewritten. See `docs/autonomy.md` and `docs/decisions/local-trial-review-rounds.md`.

- Stop failing generator jobs that defer while proposing file changes. The job now succeeds on its first attempt
  instead of failing three attempts and exhausting. The deferral is recorded with its summary and findings, the
  proposed changes are discarded and listed on the job outcome, and the original answer is retained privately as
  `rejected-result-<sha256>.json`. A verification deferral records an `inconclusive` finding, claims stay
  unresolved, and nothing is published from it. Reviewer changes are still rejected and retained. See `docs/autonomy.md`.

- Give specification reviewers the predecessor FAS records of a changed cited FAS: a `cited_records` entry holds
  the cited revision's `requirements` and `claims` (not surfaces or indexes), subject to the same 240,000-byte cap
  and context budget as cited specification text.

- Give verification, fix and final reviewers the controller's check records for evidence IDs that a proposal's defects
  cite, such as a failed protected check from an earlier round. Each `cited_evidence` entry holds a bounded check
  summary (first 20 checks, sources counted but omitted) with an `ancestor` flag for its commit, or a `stale`,
  `unavailable` or `omitted` marker. At most 8 entries and 64,000 bytes are sent, and the list is placed in the
  untrusted feedback block as data. Previously reviewers rejected a passing round for citing evidence absent from
  its own check summary.

- Fix the specification intent guard to compare origin downgrades against established intent, the `observed`
  or `intended` requirements of reviewed checkpoints, instead of the unaccepted draft. Reviewers can now correct
  a generator's own `observed` labels without blocking the session. See `docs/decisions/intent-guard-accepted-baseline.md`.

- Make the OpenAI Responses API the default agent backend for autonomous jobs (`--agent-backend responses`,
  `MENTAT_AGENT_BACKEND`), using `OPENAI_API_KEY` or a private key file (`MENTAT_OPENAI_ENV_FILE`, default
  `~/.config/mentat/openai.env`). Codex remains optional with `--agent-backend codex`, limited to a ChatGPT
  sign-in; its process no longer receives `OPENAI_API_KEY` or `CODEX_API_KEY`. See `docs/autonomy.md`.

- Breaking development interface: Mentat is a headless assurance engine. All
  presentation moves to the independent Duke; this repository provides
  the versioned, bounded local JSON integration described in `docs/integration-v1.md`.
  Remove UI/HTML/report commands and new Markdown report generation. New evidence
  manifests explicitly use bundle format 2; historical reports, receipts and
  manifests remain intact and readable under their original integrity checks.
  Integration/evidence identities change; renew approvals and use a fresh actual
  self-run before Titanic readiness. Hosted CI remains syntax/whitespace only.

- Change the development version to `0.1.3.dev0`. The worker baseline files in
  `src/mentat/worker_assets` follow the root `pyproject.toml` and `uv.lock`, so the packaged worker
  profile, the execution (tool) identity and the local trial policy pin all change. Existing state
  fails closed: a local trial policy pinned before this change reports `trusted worker profile
  differs from pinned policy`; resuming a session started before it reports `source proof toolchain
  changed; prior evidence is stale, start a new session`; and a provisioned worker reports `worker
  baseline does not match pinned profile` until `/opt/mentat-tools` is removed and the worker is
  provisioned again. Recovery steps are in `docs/autonomy.md`.
- Add the Duke stdio bridge v2 (protocol 2) methods for evidence and decisions. `evidence.inspect` and
  `evidence.compareScoped` return one validated saved project-verification run and compare two exactly
  pinned runs. `decision.prepare`, `decision.commit`, `decision.get` and `decision.list` record contract
  approval, acceptance and review through the journal described above. See
  `docs/specifications/duke-bridge-v2.md`.
- Preserve replaced integration connection files on shutdown. The integration adapter keeps its
  published rendezvous file descriptor until shutdown, leaves a replacement file in place, and closes
  descriptors after a failed publication.
- Include the trusted source-correction and review-input validators in the execution fingerprint, so
  an update invalidates the prior execution identity and an in-process change to trusted execution
  code requires a restart. Protected proof campaigns for the same operator share one host lock
  (`/tmp/mentat-proof-build-<uid>.lock`) across temporary directories and state roots, so contention
  is refused before an attempt is recorded.
- Bound bridge evidence reads and session monitoring. A saved run is validated in one integrity pass
  per bridge read, session metadata and pending feedback use bounded, purpose-specific queries, and
  monitoring reuses a published snapshot only within its five-second freshness window.
- Add the local trial coordinator behind `mentat trial-run`, which starts or resumes a bounded
  analysis of one clean checkout at an exact base under a request ID, with a private `--state`
  directory. The trial is not yet qualified: full verification, the dedicated Linux-worker gate and
  independent review remain outstanding (see `openspec/specs/local-trial/spec.md`).
- Omit an empty `host_environment` from serialized behavior checks, so claim fingerprints match runs
  recorded before that field existed (commit `90d9e04`). `evidence compare --out` prints the report
  path in text mode, and a claim whose definition fingerprint is unavailable is labeled
  "Definition unavailable" instead of "Unchanged".
- Verified Git reads start one `git cat-file --batch` process instead of two, and the object
  format is looked up once per repository per process instead of on every snapshot. Object size
  limits and the integrity check keep their messages. A batch header that does not name its
  object is now refused as `invalid Git object`, and a short or mismatched batch reports
  `truncated Git object` or `invalid Git object` instead of `incomplete Git objects`. An
  oversized object is refused after it is read, still bounded by the caller's total limit.
  `gitio` is a verifier module, so the verifier
  digest changes, and the Polaris pack digest changes too (it covers `gitio.py`). So approvals,
  proof campaigns and pending acceptances must be renewed.

- Fix defects found by a repository audit. No stored-format change; well-formed runs, records
  and contracts give the same results.
  - Lean formal checks re-check the compiled model with the toolchain's `leanchecker` before the
    axiom audit. A declaration the kernel rejects now makes the check incomplete. `leanchecker`
    must sit beside the `lean` Mentat runs.
  - Snapshots verify every Git object they use (the commit, each tree on the way to the files,
    and every blob) against its object ID, for SHA-1 and SHA-256 repositories, in the core
    reader and the Polaris showcase. A mismatch is refused with
    `Git object failed integrity validation`.
  - `evidence export`, `accept`, `evidence pr-summary` and `evidence compare` (including
    `--across-contracts`) refuse malformed saved runs with exit 2 instead of a traceback.
    `evidence export` no longer creates a missing state directory.
  - Proof checks take the machine-wide checker lock before recording an attempt, so contention
    is refused without using a round. Ledger entries are written to a temporary file and linked
    into place, so an interrupted write no longer blocks the campaign or its siblings. Prepared
    targets now live under `targets/<id>/` in the task directory, so formal check IDs such as
    `manifest.json` and `TASK.md` can be prepared.
  - A Polaris export with an explicitly tagged YAML scalar is recorded as an invalid export
    (a violation) instead of crashing `verify` or `evaluate`.
  - A Colima VM with host mounts gets the "host mounts disabled" refusal instead of a raw
    command error.
  - Claim text that would render as a setext heading or an indented code block stays a
    paragraph in `claims.md`. Notion publish accepts legacy claim IDs such as `7.`, and a
    non-HTTP reply from Notion is reported as an unavailable service (exit 2).
  - `XDG_STATE_HOME` is used only when it is an absolute path.
  - End of input or an interrupt at the approval or acceptance prompt is treated as a decline
    (exit 2).
  - JSON numbers that overflow to infinity are refused when read, and non-finite numbers are
    refused when written.
  - The verifier digest changes (the verifier modules `canonical`, `claims`, `cli`, `colima`,
    `command`, `gitio`, `project`, `project_formal`, `proof` and `proof_checker` and the approved
    `.mentat/selfcheck.py` changed), and the Polaris pack digest changes. Approvals, proof
    campaigns and pending acceptances must be renewed.

- Add pyright (basic mode) and the ruff `B` (bugbear) and `UP` (pyupgrade) rule groups to the gate.
  `tests/test_static_checks.py` runs pyright once over `src/mentat` (`showcases/` stays excluded). Pyright
  and its Node engine come from the `dev` group (`pyright[nodejs]`), so no download happens after `uv sync`.
  The changes are type annotations, `# pyright: ignore[rule]` comments with reasons, and an explicit
  `strict=False` on existing `zip` calls; no runtime behavior changes. The verifier digest changes (the
  verifier modules `claims`, `evidence`, `gitio`, `process`, `project`, `proof`, `runner`, `spec_review`
  and `verification` changed), and the Polaris pack digest changes too (it covers `claims`, `evidence`,
  `gitio`, `process` and `project`). So approvals, pending acceptances and proof campaigns must be renewed.
- Add typed validation for proof campaign manifests and ledger entries. `mentat.records` now
  models the manifest fields and target entries, the ledger entries and the checker results
  that `proof` reads, and the saved lean-comparator checks that `evidence.proof_evidence`
  reads. The hash chain, receipts, budgets and every comparison still run on the raw dicts,
  and the existing error messages are kept. There is no stored-format change: campaign and
  ledger files written before this change still parse. The verifier digest changes (the
  verifier modules `evidence`, `proof` and `records` changed), and the Polaris pack digest
  changes too (it covers `evidence.py` and `records.py`). So approvals, pending acceptances
  and proof campaigns must be renewed: a campaign prepared before this change is refused by
  `check` and `recheck` ("Proof campaign inputs changed") and must be prepared again.
- Add typed validation for check results and the run record. `mentat.records` now models
  formal and behavior check results, negative controls, case inventories and the saved
  `project-verification` run, and `evidence.validate_run_record` replaces the hand validator
  that lived in `evidence_html`. The saved dicts, hashes and comparisons are unchanged, and the
  existing error messages are kept. There is no stored-format change. Two intended changes for
  saved run manifests: a manifest that repeats a JSON key is refused with `duplicate JSON key`,
  and a manifest with a `NaN` or `Infinity` constant is now refused (it loaded before), while
  nesting too deep for the parser is reported as an error instead of crashing. Large valid manifests still load. `SourceQualification`
  bindings no longer constrain their key types, so keys that JSON can carry, such as lone
  surrogates, are accepted as they were before the models. The verifier modules `canonical`,
  `cli`, `evidence` and `records` changed, and the Polaris pack digest changes, so approvals,
  proof campaigns and pending acceptances must be renewed.
- Add typed validation for approval, acceptance and source-qualification records. A new
  verifier module, `mentat.records`, holds pydantic models that check these records at each
  boundary; the raw saved dicts stay what is stored, hashed and compared, and the existing
  error messages are unchanged. There is no stored-format change. Because `records` is a new
  verifier module, the verifier digest changes, and the Polaris pack digest changes too (it
  now covers `records.py`). Approvals, proof campaigns and pending acceptances must be renewed.
- Make the names that Mentat modules share public, with no runtime behavior change. `gitio`
  exports `MAX_FILE`, `MAX_TOTAL`, `MAX_FILES`, `MAX_PATH`, `ls_tree`, `read_blobs`,
  `verify_revision` and `repo_root`; `project` exports `NAME_PATTERN`,
  `safe_relative_path`, `safe_git_path`, `tree_digest` and `validate_staged`;
  `project_formal` exports `LEAN_NAME_PATTERN`; `claims` exports `code_span`,
  `inline_prose` and `escape_prose`; `runner` exports `MAX_RUN_OUTPUT`; `evidence_html`
  exports `acceptance_status`; and the Polaris `replay` module
  exports `MAX_CANDIDATE_FILE`. The old underscore names are removed without aliases. A boundary
  test now fails when code under `src/mentat` imports another module's private name or
  reads one through an import alias.
  `.mentat/selfcheck.py` now patches `project.tree_digest`, which changes Mentat's own
  contract inputs. The verifier modules changed (`claims`, `cli`, `evidence`,
  `evidence_report`, `gitio`, `project`, `project_formal`, `qualification` and `runner`),
  and the Polaris pack digest changes, so approvals, proof campaigns, and pending
  acceptances must be renewed.
- Move canonical JSON, digests and verdict status into a stdlib-only `mentat.canonical`
  module, and move the verifier's Git reads into `mentat.gitio`. Core Git reads (snapshots,
  OpenSpec import, claim checks) now run through the bounded process runner, with no
  inherited stdin, in their own session, and with output caps sized from what each read
  expects.
  The streamed tree listing still starts `git` directly, with the same environment and
  now also `--no-replace-objects`. Polaris Git calls now set both no-replace protections
  (`GIT_NO_REPLACE_OBJECTS=1` and `--no-replace-objects`), and the Polaris upstream test
  read is capped at 2 MiB and passes `--no-textconv`. Some function-local imports are now
  module-level, and the others stay where they are. `canonical` and `gitio` are new
  verifier modules. The Polaris pack digest now also covers `claims.py` and `project.py`,
  so approvals, proof campaigns, and pending acceptances must be renewed. The
  `mentat.evidence` helpers keep their names.
- Run the formal runner, behavior runner, Polaris Docker and Colima helpers' child
  processes through one module, `mentat.process`. Each child runs in its own session
  with no controlling terminal, and any process left in its group is killed when the
  call returns. A timeout kills the whole group, and Polaris Docker calls now do too.
  Colima validation no longer inherits the operator's stdin. Its output is capped at
  1 MiB per stream, and overflow reports "Colima validation output exceeded limit".
  Every clean formal run uses a fresh private 0700 directory as `HOME`, and as its
  working directory where the run does not set its own; the Lean dependency, compile
  and audit steps keep their staged directory as working directory, with a private
  `home` inside it. A Lean toolchain launcher still gets the operator's `HOME` to find
  its toolchain. The verifier modules changed (`process` is new; `colima`,
  `project_formal` and `runner` changed), and the Polaris pack digest changes, so
  approvals, proof campaigns, and pending acceptances must be renewed.
- Extend the developer runtime profiler to time the runner's process, staging,
  and Docker CLI helpers (`runner.process`, `runner.stage`, and
  `runner.docker.<operation>`), and add a **Profile Docker runner**
  workflow. Developer tooling only: verifier code is unchanged, so approvals and
  pending acceptances need no renewal.
- Allow the HTML run report's script only by its SHA-256 hash in the page policy,
  instead of allowing any inline script.
- Retry a failed `mentat spec import-openspec` blob batch one file at a time. A file
  that still fails gets a diagnostic naming that file, its neighbors still import,
  and later batches keep running. A batch in which no file can be read still stops
  the import with one diagnostic on its first path. Batch reads remain the fast path.
  The OpenSpec import is presentation code, so approvals do not need renewal.
- Count proof round and time budgets from earlier campaigns in the same state folder
  with the same approved contract digest and candidate snapshot digest. This stops a
  reset only by preparing again for the same candidate; a new candidate commit, base,
  runner, repository path or verifier version starts a new budget. Verification
  rechecks are charged only to their own campaign. An unreadable or malformed
  campaign entry in the state, or an invalid campaign with the same contract and
  candidate, blocks checks until it is removed. Malformed proof campaign
  manifests and ledger entries fail as user errors. The verifier modules changed, so
  approvals and proof campaigns must be renewed.
- Make Polaris native pytest results advisory. Native pytest runs candidate code
  inside its container, which prints the result marker, so its result may be
  influenced by the candidate. It no longer decides a Polaris verification or
  evaluation status, and no longer decides whether the regression file is kept.
  Every supported oracle violation produces a pytest file, labeled advisory.
  Verdicts come from the live oracle's comparison. Evaluation status still turns
  incomplete when a baseline is incomplete; baseline counts are comparison data
  labeled as candidate-influenced and never decide pass or violation. Records
  written by this version name advisory results in `advisory_results`. Older
  records render unchanged. Replay servers accept writes from candidate code
  through the replay credential, so the oracle's result still depends on operator
  review of the candidate. Mentat's own contract changed. `command.py` and
  `evidence.py` are verifier modules, and the Polaris pack digest changes, so all
  approvals, proof campaigns, and pending acceptances must be renewed.
  `evidence compare` across this change needs `--across-contracts`.
- Separate the product verdict from source-mutation qualification. The run
  `status` and the `verify` exit code (`0` pass, `1` violation, `2` incomplete)
  now come only from formal and behavior checks, so a surviving mutant exits `0`
  and a real violation is no longer reported as incomplete because of a
  qualification. An incomplete qualification, which previously exited `2`, also
  exits `0` when the product checks pass. Records of contracts with `source_mutations` carry
  `source_qualification_status` (`pass`, `violation`, `incomplete`, or `skipped`
  when no qualification ran). `accept` requires a passing product verdict and a
  passing qualification, and reports and terminal output state both verdicts.
  Scripts or CI that relied on exit `1` for a qualification failure must check
  `source_qualification_status` or use `accept`. Verifier modules and Mentat's
  own contract changed, so all approvals and pending acceptances must be renewed.
- Pin the proof checker's Lean toolchain. The checker refuses a toolchain whose
  files or links differ from the official 4.35.0 x86_64 or aarch64 archive, and the
  expected digests are part of the verifier source, so approvals and proof
  campaigns must be renewed.
- Narrow the verifier fingerprint to an explicit list of verifier modules plus
  the installed Z3 version. Edits to the HTML report, Notion publishing, and
  OpenSpec import no longer invalidate approvals; code under `showcases/` remains
  outside the verifier digest. This is a one-time invalidation of approvals, proof
  campaigns, and pending acceptances, and `evidence compare` across the upgrade
  needs `--across-contracts`. The Polaris pack digest also changes, because it
  covers the edited files, so Polaris approvals must be renewed. Saved proofs
  from Lean 4.35.0 keep loading; a checker bump must add its version to the
  saved-version set.
- Stop the Polaris native regression from reporting a cleanup failure when
  container creation failed and no container exists to remove.
- Isolate the Lean proof checker's submission sources and exporter: submissions
  pass a command allowlist and screen for code-running forms (`unsafe`, `run_tac`,
  `by_elab`, `include_str`, `bv_check`, `bv_decide`, `bv_decide?`, `native_decide`, non-allowlisted
  attributes and `set_option`), and the exporter reads only
  the compiled module from a fresh folder. The checker policy digest and verifier
  fingerprint change, so approvals and proof campaigns must be renewed; submissions
  using macros, custom syntax, evaluation commands or other attributes are now rejected.
- Let host behavior checks declare approved `host_environment` variable names.
  Each check receives only its own operator-supplied values; doctor, evidence,
  and local and Notion Claims Specs show names and availability, never values.
- Add `mentat evidence render` for a standalone offline HTML report of saved runs.
- Add approved Lean proof campaigns (`mentat proof prepare` and `proof check`)
  on a dedicated Linux checker, plus explicit claim assurance and
  source-mutation qualification, with bounded diagnostics for checker failures.
  Checking and verification take campaign targets and approved proof source
  from the approved contract, so edited campaign state cannot weaken a target.
- Add `--trusted-chat-approval` to `spec approve` and `accept` for an agent
  relaying the user's explicit decision. Mentat cannot verify the relay and
  records its source as `unverified_agent_relay`.
- Show a relayed approval as an unverified agent relay in `report.md`, the HTML
  overview and comparison, `spec check` (terminal and `--json`), and `verify`
  output. The label is display only: no verdict depends on it, and stored approval
  and acceptance records are unchanged. Newly saved runs under a relayed approval
  carry one extra line in their saved `report.md`. The HTML acceptance row now
  shows any recorded decision source, not only the relay. Verifier modules changed,
  so approvals, proof campaigns, and pending acceptances must be renewed, and
  `evidence compare` across the change needs `--across-contracts`.
- Install the proof checker with a restrictive bubblewrap policy on hosted CI
  runners (`scripts/install-proof-checker --ci-profile`). The hosted check is now
  syntax/whitespace only; the gate is local `scripts/verify`.
- Batch OpenSpec blob reads while preserving valid neighboring specs, ordered
  diagnostics, provenance, and input limits.
- Explain incomplete Polaris native regressions by stage in JSON, terminal
  output, and exported reports, including failures during cleanup.
- Escape control characters in terminal evidence comparisons while preserving
  the original JSON claim text.
- Add developer-only runtime profiling and a repeatable OpenSpec import
  benchmark, with no timing fields added to verification evidence.
- Repair Mentat's own `check.formal.lean-audit` self-check, which asserted
  audit source text that the trusted Lean driver no longer emits, and run every
  self-check case in the test suite. Approvals of Mentat's own contract must be
  renewed because an approved check file changed.
- Accept Lean installed through a toolchain launcher such as elan, found
  through an absolute `PATH` entry. When the launcher exits with an error in
  the clean environment, Mentat asks it once for the selected toolchain,
  passing only `PATH`, `HOME`, `ELAN_HOME`, `ELAN_TOOLCHAIN` and a fixed
  locale, then runs that toolchain's own `lean` under the clean environment.
  Evidence records that toolchain binary, so comparing runs across a switch
  between a direct install and elan shows a tools change. Direct installs are
  unaffected.
- Run the test suite in parallel by default, and have CI call `scripts/verify`
  so the local gate and the required check cannot drift apart. The hosted check is now
  syntax/whitespace only; the gate is local `scripts/verify`.
- Add a corpus of saved records from v0.1.2 and the pre-split main revision.
  Tests check that these records are read, round-tripped through the current
  writer, compared, and rendered, and that their receipts and integrity checks
  hold. The corpus is generated by the Record fixtures workflow.
- Split the behavior runner's per-check closure into host and Docker phase functions, and
  move the verify orchestration out of the CLI into a new `mentat.verification` verifier
  module. Apart from the contract and verifier digests, which change with the verifier sources, verification records, outputs and exit codes are unchanged. Because `verification`
  is a new verifier module and the verifier sources changed, the verifier digest changes.
  Approvals, proof campaigns and pending acceptances must be renewed.

## v0.1.2

- Inspect compiled Lean theorem metadata from a trusted runtime driver without
  loading model-defined command extensions. Keep the theorem-origin, checked
  declaration, axiom allowlist, and process limits in force.
- Reject extra audit output and add real Lean regressions for command shadowing,
  private and opaque proof dependencies, Unicode names, and failed drivers.
- Record opt-in formal process diagnostics in the Iceberg CI integration.

## v0.1.1

- Preserve confined candidate symlinks to tracked regular files in snapshots
  and both runners. Keep approved inputs regular-only and reject unsafe targets.

- Add the Iceberg-Go compaction replay pack, with pinned historical revisions,
  eight native row-preservation cases, committed-snapshot observations, and
  separate Lean and Z3 specification checks.
- Prepare verified Go module and build caches explicitly before offline
  verification. Each run compiles its own staged candidate and approved probe.
- Generate a public comparison summary and checksummed paired evidence bundle
  from intact Mentat records. Keep runtime errors distinct from row violations.

## v0.1.0

First public prerelease of Hypertrial Mentat. Install the `hypertrial-mentat`
Python distribution from the GitHub tag and run the `mentat` command.

- Approve a contract pinned to a Git base commit, then verify an exact candidate
  commit with Z3 or Lean and behavior checks. Read grouped claim results,
  compare saved runs, and export a report with replay instructions.
- Render a Claims Spec locally, publish its managed section to one Notion page,
  or draft cited claims from committed OpenSpec scenarios.
- Try the clamp quickstart or replay the historical Nano ID CLI bug. The Nemo
  and Apache Polaris showcases document their pinned workflows and historical
  results.

See the [README](README.md) for install instructions and the
[contract guide](docs/contracts.md) for scope and runner requirements.

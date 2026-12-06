# Local report and intent questions

Status: implemented for local `mentat` runs (item 5 of the local command plan). Owner decisions are recorded below as given; implementation choices where the plan was silent are marked as such.

## Owner decisions

- A confirmed bug is adjudicated and reproduced. Adjudicated-only bugs are listed as gaps.
- Defects carry a validated `location` (path:line).
- Questions come from three sources: `uncertain` requirements, intent deferrals (decision records with `decision: "defer"`), and agent-raised intent questions. Question IDs are `Q-` plus a short hash of the requirement ID and the normalized question text.
- `.mentat/intent.md` may be committed by the user; Mentat only reads it. Each answer goes through `human_feedback`, then spec regeneration and normal review, and is tagged `intended`.
- Only `.mentat/report.json` and `.mentat/report.html` enter the working tree, and both are added to `.git/info/exclude`.
- The last report is kept in the per-repository state directory for the future pre-push `--block` comparison.

## Report format

`.mentat/report.json` has `schema_version: 1`; readers check it before reading other fields. Fields:

- `generated_at`, `status` (`complete` or `partial`), `stop` (a fixed reason or null), `answers_sent`.
- `repo`: `name` (basename only), `head` and `uncommitted` at snapshot capture, and `snapshot` (the private snapshot commit).
- `verdict`: `confirmed_bugs`, `questions`, `gaps` and a one-line `summary`.
- `bugs`, `questions`, `requirements`, `gaps`, `cost` (the run's cost record).

`status` is `complete` only when the session is completed or blocked, nothing stopped the run, and no model call failed. Any cap, time limit, interrupt, unmetered call, failed call, or error leaves it `partial`. A report is written on every exit after the snapshot exists. When the session never started or its projection fails, the report is partial and `stop` names the reason.

`answers_sent` lists `{id, digest}` for each owner answer this run's session has consumed. Every run sends every known answer again, because each run starts a new session that has no memory of earlier feedback, until persistent per-repository state exists (item 4, incremental runs). The digest is the SHA-256 of the normalized answer text.

The report holds no prompts, commands or argv. Every display string is scrubbed in this order: the known host roots (the repository, the state root, the run directory, the snapshot repository and the home directory) are replaced with `<path>`; each `sk-` key-shaped token of 20 or more key characters is replaced with `<omitted>`, and only that token; any other absolute path, which starts at the string start or after whitespace or a quote, or a `~user/` path, becomes `<path>`. Bug and question IDs are hashed from the text after host-root replacement only, so distinct items stay distinct. This is a best-effort text filter, not a guarantee. The tests check the run, state, home and snapshot paths. Citations are repository paths only. The no-host-paths rule covers `report.json`, `last-report.json` and the exception text `_describe` prints; fix-it guidance printed to the user's own terminal, such as the key-file path or the `--state` refusal, names paths on purpose. A run that never starts a session keeps the previous `last-report.json` questions, so the next run still matches their answers.

## Confirmation rules

- A bug is a `domain_adjudicated` event. That event follows a trusted reproduction, so reproduction is never skipped.
- A `defect_adjudicated` event with no `domain_adjudicated` for the same `evidence_id` is a gap: "suspected bug, not confirmed: <summary>".
- A ledger finding with status `inconclusive`, `unsupported` or `gap` is a gap, with its own summary; so is one with status `awaiting-context` or `revision-requested` unless the session completed ([`local-report-open-findings.md`](../specifications/local-report-open-findings.md)).
- A failed model call is a gap ("N of M model calls failed") and makes the report partial.

## Stable IDs

- Bug: `B-` plus the first ten hex digits of SHA-256 over the location path, a newline, and the normalized summary (lowercased, whitespace collapsed and trimmed). Without a verified location the key is the normalized summary alone. Bugs are deduplicated by ID.
- Question: `Q-` plus the first ten hex digits of SHA-256 over the requirement ID (empty if none), a newline, and the normalized question. Questions are deduplicated by ID.

Shortcut: rewording a summary changes the bug ID, and a line change keeps it. A canonical defect key from the agent would make IDs stable across rewording.

## Location validation

The controller does not validate locations. The report does, against the snapshot commit: the path must be a safe relative POSIX path (no absolute path, no `..`, no `.git` component, no backslash, no NUL), it must be a blob in that commit, and the 1-based line must lie in 1 to the line count. A valid location becomes `path:line`. Otherwise the bug's `location` is null and a gap "bug location not verified: <id>" is added.

The adjudication prompts ask for `path:line`, or an empty string when unknown. The agent schema requires `location` on every defect item, so an older defect without it fails validation.

## Agent-raised intent questions: findings, not a new schema field

The plan asked for a new `intent_questions` field. The schema is strict and every agent result must carry every top-level array, so a new required array would change every agent result and fixture. Instead, the spec generation and spec review instructions ask agents to raise a question only the owner can answer as a finding with `severity: "intent_question"`, `summary` set to the question, and `requirement_ids` set to the related requirements.

Agent findings are persisted only inside review decisions and review records, not as records of their own. The report therefore reads them from `jobs[].outcome.result.findings` of the stored session.

## intent.md flow and trust model

- Read at the start of a run from `.mentat/` in the user's working tree. The `.mentat` directory must be a real directory, and the file is opened with `O_NOFOLLOW`. A symbolic link, a non-regular file, an unreadable file, or a file over 64 KiB is not read; the run continues with a gap.
- A leading byte-order mark is ignored. Section headings are ATX headings of one to six `#`, with up to three leading spaces; a bare `##` counts. Lines inside a ``` or ~~~ fenced block are text, not headings. Any heading outside a fence ends the body of the answer above it, and only a `## Q-` heading starts an answer. When such a heading cuts an answer and text follows it, the gap "answer to Q-… was cut at a heading" is added; the answer is still used. Heading IDs match case-insensitively and are normalized to the report's lowercase form. An ID longer than 64 characters is cut to 64 in gaps.
- A duplicate ID keeps its last non-empty body. An empty body means unanswered.
- Trust: the file is the repository owner's own text, which the owner may commit. Mentat does not verify its provenance. The controls are these. An answer is used only when its ID is a question in the owner's own previous local report, so an ID the owner has not been asked is a gap ("answer to unknown question …"). The feedback message says the answer comes from the repository's `.mentat/intent.md` and is treated as the owner's answer, and it asks for origin `intended` after normal review. Every answer still goes through spec generation and normal review before it becomes a requirement.
- A known answer is sent to the session as `human_feedback` through `coordinator.control("feedback", ...)`, once the session exists. The helper stops sending when the run ends. An answer is delivered only when the session records `feedback_consumed` for its message. An answer that is not consumed is a gap: "answer to Q-… was not delivered; it will be sent next run", and it is not listed in `answers_sent`.
- Every run sends every known answer again. The private last-report cache retains each recognized answer's question even when a session omits it, so subsequent sessions can recognize the answer. The current report shows a question only when the current session asks it. Its answer and the `answers_sent` entry require consumption in the current session.
- A feedback message over 8192 characters is not sent; the answer is a gap.

## Writes

Only these writes go to the user's repository: `.mentat/report.json` and `.mentat/report.html` (both atomic, 0644; the page is rendered from the JSON by `report_html.render`, and a stale page is removed before the new one is rendered) and the two lines appended to the Git exclude file (`git rev-parse --git-path info/exclude`, so linked worktrees share one file). A symbolic link at `.mentat`, `report.json`, the exclude file, or the exclude directory is refused. `.mentat` is created 0755 if absent. The run copy and `last-report.json` are atomic and 0600. A malformed `last-report.json` counts as no previous report and adds the gap "previous report unreadable". A write failure prints one `mentat:` warning and never changes the exit code. If only the page fails, `report.json` is still written and `mentat: report.html not written: <class>` is printed. Every refusal is checked before the run copy and `last-report.json` are written. Git failures print a fixed message, never Git's stderr.

## Snapshot capture and retention

Local analysis copies up to 256 MiB and 16,384 selected entries per run.
If the checkout changes during capture, the selected content exceeds the
budget, or the private snapshot cannot be written, the command exits before
using the model. The previous report stays available. Unreadable source files
are recorded as omissions. Edits made after capture do not change the
report's source identity.

The managed snapshot budget is 2 GiB per checkout and state root. Each new
capture reserves 640 MiB. A completed run is charged for its snapshot's
logical file bytes, including Git objects. Mentat removes eligible managed
snapshots oldest first when it needs space, while retaining session state and
reports. Earlier snapshots, active or unresolved runs, and the snapshots
referenced by the latest reports are protected. Pass `--keep-snapshot` to
bare `mentat` or `mentat check` to retain that run's snapshot for replay.
A completed snapshot archived outside the managed cache releases its charge
when both the snapshot and any interrupted-prune directory are absent.

## Automatic test discovery

With no `.mentat/workspace.json`, Mentat gives literal Makefile `check` or
`test` rules precedence, including rules with multiple targets. Text inside
Make `define` blocks is ignored, including definitions with punctuation in
the variable name. Mentat recognizes standalone pytest functions
and plain `Test*` classes in both pytest filename conventions under `tests/`.
Automatic pytest discovery preserves unittest's legacy `test*.py` filenames.
When a test module or package initializer defines, imports, or assigns
`load_tests` at module scope, unittest discovers its usual files and applies
the hooks. Comments, strings, and definitions in nested scopes do not trigger
this split. Pytest runs standalone tests and collects `TestCase` classes
from files outside unittest's discovery paths. An empty pytest run in this
paired check is valid because the unittest result is reported separately.
An explicit hook that adds cases from outside those discovery paths can make
the same cases eligible for both checks.
When bounded discovery cannot finish, the report records a check-discovery gap.

Regression coverage executes the discovered commands for root pytest imports,
failing hooks and legacy filenames, hybrid suites with hook-excluded cases,
plain pytest classes, and nested Make `define` blocks. Explicit check commands
and pytest configuration keep their existing precedence. Verification uses
`scripts/verify-fast`, `scripts/verify`, and `scripts/verify-worker` on the
dedicated Linux worker.

### Verification evidence

The initial code and test delta against `4a1cf658c6259643ac1a665a535b88d584562f24`
had SHA-256 `c173d0b0d61412c1ca276ed312cc7de691a5b4a4d6aa5c75d837e2d88d477861`
from `git diff --binary -- src/mentat/check_discovery.py tests/test_check_discovery.py`.

- `PYTHONDONTWRITEBYTECODE=1 .venv/bin/python -B -m pytest -n 0 -q -p no:cacheprovider tests/test_check_discovery.py`
  passed all 84 cases. Running the 11 new cases with the base revision's
  discovery code produced 10 failures and one passing hook-exclusion check.
  Independent acceptance ran the same command with `tests/test_local_command.py
  tests/test_local_report.py tests/test_audit_regressions.py` and passed all 225
  cases. Independent review found no actionable issues.
- `scripts/verify-fast`, Pyright on `src/mentat/check_discovery.py`, and the
  hosted CI equivalent of compiling all 163 tracked Python files and running
  `git diff --check` passed.
- `UV_OFFLINE=true PIP_NO_INDEX=1 PYTHONDONTWRITEBYTECODE=1 RUFF_NO_CACHE=true
  PYTEST_XDIST_AUTO_NUM_WORKERS=8 PYTEST_ADDOPTS='--dist=worksteal --tb=short -r fEs -p no:cacheprovider'
  scripts/verify` passed on macOS with 3,126 tests passing and 53 skipped.
  Timing and Hypothesis output went to temporary storage. The skips cover
  Lean 4.31.0, local Nano ID and Iceberg Go replay mirrors, and Linux-only
  checker fixtures.
- `UV_OFFLINE=true PIP_NO_INDEX=1 PYTHONDONTWRITEBYTECODE=1
  PYTEST_ADDOPTS='-p no:cacheprovider' scripts/verify-worker` passed on the
  dedicated Linux worker with 45 tests passing and zero skips. The worker ran
  an archive of the base revision with the checked delta applied, the worker's
  provisioned environment, and `PYTHONPATH` directed to the archived `src`.

The working-tree review fixed false hook detection and the handling of Make
definitions whose variable names start with punctuation. The reviewed code
and test delta against the same base has SHA-256
`bab0702a375d45d36ea371885cef2c0e83d64ceb3ddceac17c14edb8099e9151`.

- `PYTHONDONTWRITEBYTECODE=1 .venv/bin/python -B -m pytest -n 4 -q -p no:cacheprovider
  --tb=short tests/test_check_discovery.py tests/test_local_command.py
  tests/test_local_report.py tests/test_audit_regressions.py` passed all 317
  tests. Five new regression cases failed on the initial delta. Imported and
  assigned hooks and ordinary assignments to the Make variable `define` have
  coverage as compatibility controls.
- The ordinary review uses `scripts/verify-fast`, focused Pyright, and local
  syntax, documentation link, and whitespace checks. The recorded full macOS
  and Linux gates above apply to the initial delta. The updated delta is
  pending those completion gates before publication.

### Discovery test cleanup

The test-only patch against `b304a211d269f1184fd955379662fdc9521ae716` has SHA-256 `d5928e0c0f885a58d253fb470b001651efeb958ead99c7f55ebc0150e4883796` from `git diff --binary -- tests/test_check_discovery.py`. It reuses the existing runner for four test definitions and keeps all 51 discovery test definitions, assertions, and parameter sets.

- `scripts/test-dev tests/test_check_discovery.py` passed all 92 tests. Local CI-equivalent Python syntax and `git diff --check` passed.
- `UV_OFFLINE=true PIP_NO_INDEX=1 PYTHONDONTWRITEBYTECODE=1 RUFF_NO_CACHE=true PYTEST_XDIST_AUTO_NUM_WORKERS=8 PYTEST_ADDOPTS='--dist=worksteal --tb=short -r fEs -p no:cacheprovider' /usr/bin/time -p scripts/verify` passed on macOS in 887.34 seconds. Pytest reported 3,138 passed and 53 skips for Lean 4.31.0, local Nano ID and Iceberg Go replay mirrors, or Linux-only fixtures. Timing and Hypothesis output went to temporary storage.
- `UV_OFFLINE=true PIP_NO_INDEX=1 PYTHONDONTWRITEBYTECODE=1 PYTEST_ADDOPTS='-p no:cacheprovider' /usr/bin/time -p scripts/verify-worker` passed 45 tests with zero skips on the dedicated Linux worker in 497.08 seconds. The worker used an archive of the base revision with the hashed test patch applied.

## Implementation choices not in the plan

- The `adjudicate_defect` sentence is appended in `autonomy.py` (the prompt text is built there), and the intent-question sentence lives in `autonomy_spec_scope.py` beside the generation instructions.
- The check-discovery gap is labelled as its own source. Other snapshot gaps are labelled `snapshot`.
- `local_report` is an execution source, like `local_command`. Its output is the feedback the controller consumes, and the report decides which answers count as delivered. Adding it changes the execution digest, so approvals, proof manifests and in-flight sessions must be renewed or restarted.
- Gaps are deduplicated by source and summary.
